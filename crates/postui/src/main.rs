use futures::StreamExt;
use postui::action::Action;
use postui::app::App;
use postui::app::start_at::StartAt;
use postui::cli::AppError;
use postui::components::toast::ToastKind;
use postui::ui;
use ratatui::crossterm::SynchronizedUpdate;
use ratatui::crossterm::cursor::SetCursorStyle;
use ratatui::crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, Event, EventStream, KeyEventKind,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{EndSynchronizedUpdate, EnterAlternateScreen, SetTitle};
use std::process::ExitCode;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

fn main() -> anyhow::Result<ExitCode> {
    use postui::cli_out::{print_err, print_out};
    let cli = postui::config::parse_cli(std::env::args_os().skip(1).collect());
    let (cli_root, debug_ai) = match cli {
        postui::config::CliParse::Help => {
            return Ok(print_out(postui::config::USAGE).unwrap_or(ExitCode::SUCCESS));
        }
        // A mistake, not a request: scripts see a failure (#144).
        postui::config::CliParse::Usage { reason } => {
            print_err(&format!("postui: {reason}\n\n{}", postui::config::USAGE));
            return Ok(ExitCode::from(2));
        }
        postui::config::CliParse::Version => {
            let version = format!("postui {}\n", env!("CARGO_PKG_VERSION"));
            return Ok(print_out(&version).unwrap_or(ExitCode::SUCCESS));
        }
        postui::config::CliParse::Keydump { flags } => return postui::keydump::run(flags),
        // Started by `Clipboard::copy_and_leave`, which gives it the text.
        postui::config::CliParse::HoldClipboard => {
            let text = std::io::read_to_string(std::io::stdin());
            return Ok(text.map_or(ExitCode::FAILURE, postui::clipboard::hold));
        }
        postui::config::CliParse::Setup => {
            let setup = postui::setup::setup_text(
                cfg!(target_os = "macos"),
                postui::setup::detect_from_env(),
            );
            return Ok(print_out(&setup).unwrap_or(ExitCode::SUCCESS));
        }
        postui::config::CliParse::CommandHelp(text) => {
            return Ok(print_out(text).unwrap_or(ExitCode::SUCCESS));
        }
        postui::config::CliParse::Command(command) => return cli_command(command),
        postui::config::CliParse::CommandUsage { reason, json, usage } => {
            return Ok(postui::cli::out::fail_usage(&reason, json, usage));
        }
        postui::config::CliParse::Root { root, debug_ai } => (root, debug_ai),
    };
    without_waiting(app(cli_root, debug_ai, None))?.map_err(AppError::into_cause)?;
    Ok(ExitCode::SUCCESS)
}

/// A CLI command, run [`without_waiting`]. One can open the app on a request
/// (triage spec 2026-12-30 O1).
fn cli_command(command: postui::cli::Command) -> anyhow::Result<ExitCode> {
    let host = postui::cli::Host {
        open_app: |start| Box::pin(app(Some(start.root.clone()), false, Some(start))),
    };
    Ok(without_waiting(postui::cli::run(command, host))?)
}

/// Runs `work` on a new Tokio runtime, then shuts the runtime down without
/// waiting for what is still on it. Dropping the runtime would wait for
/// every job on its blocking pool to return: a dropped send's DNS lookup (a
/// cancelled suite, a request that timed out), or in the TUI a jq run, a
/// response's checks or a body parse. Nothing reads their results once
/// `work` is done; a `--debug-ai` log append still going is cut off (#308
/// spec B7). A panic in `work` is caught for the shutdown, then goes on.
fn without_waiting<T>(work: impl std::future::Future<Output = T>) -> std::io::Result<T> {
    let runtime = tokio::runtime::Runtime::new()?;
    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| runtime.block_on(work)));
    runtime.shutdown_background();
    match out {
        Ok(out) => Ok(out),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// The TUI on the project `cli_root` names (or none), on `start`'s request
/// when it is given. A command may open it more than once, and goes on after
/// it: however it ends, the terminal is given back.
async fn app(
    cli_root: Option<std::path::PathBuf>,
    debug_ai: bool,
    start: Option<StartAt>,
) -> Result<(), AppError> {
    let no_terminal = |e: std::io::Error| {
        AppError::NotOpened(anyhow::Error::new(e).context("failed to initialize terminal"))
    };
    install_panic_hook();
    // If entering fails, it failed at raw mode or the alternate screen,
    // which `ratatui::restore` undoes.
    enter_terminal().inspect_err(|_| ratatui::restore()).map_err(no_terminal)?;
    HAS_TERMINAL.store(true, Ordering::SeqCst);
    let backend = ratatui::backend::CrosstermBackend::new(std::io::stdout());
    let result = match ratatui::Terminal::new(backend) {
        Ok(mut terminal) => run(&mut terminal, cli_root, debug_ai, start).await,
        Err(e) => Err(no_terminal(e)),
    };
    reset_pointer_shape();
    disable_terminal_modes();
    drain_pending_input();
    ratatui::restore();
    HAS_TERMINAL.store(false, Ordering::SeqCst);
    result
}

/// Whether the app has the terminal, for the panic hook. A command's results
/// view has a hook of its own, and the terminal, before the app and after
/// it.
static HAS_TERMINAL: AtomicBool = AtomicBool::new(false);

/// Swallows the mouse reports the terminal emits between the app's last
/// read and its processing of `DisableMouseCapture` — the pointer is
/// usually moving right as the user quits. Left in the tty buffer, those
/// bytes would be typed at whatever reads stdin next (the shell after exit,
/// `$EDITOR` during a round-trip) as `35;196;23M` garbage. Must run while
/// raw mode is still on, i.e. before `ratatui::restore()`, and after the
/// `EventStream` is gone (it is, once `run` has returned): this reads the
/// tty directly, and crossterm's reader must not be competing for it.
///
/// Uses a DA1 fence rather than waiting for the input to go quiet: the
/// terminal answers the query only after it has processed the disable
/// written just before it, so everything it emitted with reporting still on
/// is guaranteed to arrive ahead of the answer, however long it took. The
/// previous "25 ms of silence" heuristic leaked whenever the pointer paused
/// for that long and then moved again before the terminal had caught up —
/// a click on a quit control followed by a flick away is exactly that shape.
/// The deadline only bites on a terminal that never answers DA1; it is the
/// same one the startup colour query already waits on, so a terminal slow
/// enough to need it there gets the same allowance here.
fn drain_pending_input() {
    let deadline = std::time::Instant::now() + postui::theme::osc::QUERY_DEADLINE;
    let _ = postui::theme::osc::drain_until_da1_fence(
        &mut std::io::stdout(),
        &mut postui::theme::osc::RawStdin,
        deadline,
    );
}

/// Writes a Kitty pointer-shape hint (OSC 22, task 8d): `\x1b]22;{shape}\x07`,
/// BEL-terminated exactly as Textual's own writer uses. Ignored outright by
/// terminals that don't support the protocol, so this has no fallback path
/// to maintain.
fn write_pointer_shape(shape: postui::hit::PointerShape) {
    use std::io::Write;
    let _ = write!(std::io::stdout(), "\x1b]22;{}\x07", shape.as_str());
}

/// Resets the pointer to the terminal's own default shape. Called from the
/// normal shutdown path and the panic hook, mirroring their existing
/// `let _ = execute!/write` restore pattern — a crash must not leave a
/// hand cursor hanging over whatever the terminal shows next.
fn reset_pointer_shape() {
    write_pointer_shape(postui::hit::PointerShape::Default);
    let _ = std::io::Write::flush(&mut std::io::stdout());
}

/// Raw mode, the alternate screen, and the modes the app runs with: mouse
/// capture, focus-change reporting (which drives
/// `Action::ReloadProjectFiles` on `Event::FocusGained`), bracketed paste,
/// the bar cursor, the keyboard enhancement flags and the window title.
/// Called at start-up and after every `$EDITOR` round trip. It installs no
/// panic hook, unlike `ratatui::init()`: `app` installs the one hook, once
/// (#171).
fn enter_terminal() -> std::io::Result<()> {
    ratatui::crossterm::terminal::enable_raw_mode()?;
    execute!(std::io::stdout(), EnterAlternateScreen)?;
    // Bracketed paste makes a terminal-level paste (cmd+V on macOS,
    // ctrl+shift+V on Linux) arrive as one `Event::Paste` instead of a
    // flood of synthetic keypresses — without it, any newline in the
    // pasted text acts as a real Enter (committing cells, firing modals).
    let _ =
        execute!(std::io::stdout(), EnableMouseCapture, EnableFocusChange, EnableBracketedPaste);
    // The terminal cursor is hidden everywhere but the focused jq filter
    // bar (`ui::draw`), where it stands in for the painted caret so the
    // completion ghost can trail a thin bar. Shaped once here — the shape
    // persists — and put back to the user's own by `disable_terminal_modes`.
    let _ = execute!(std::io::stdout(), SetCursorStyle::SteadyBar);
    // Ctrl+Shift+Z is only distinguishable from Ctrl+Z with the kitty
    // keyboard protocol; without it Ctrl+Y is the redo binding that works.
    // The tier pushed lives in `keys::app_enhancement_flags` (shared with
    // `--keydump` so the diagnostic reproduces the app's input conditions).
    if matches!(ratatui::crossterm::terminal::supports_keyboard_enhancement(), Ok(true)) {
        let _ = execute!(
            std::io::stdout(),
            PushKeyboardEnhancementFlags(postui::keys::app_enhancement_flags())
        );
    }
    // The app name lives in the window title, not the header bar.
    let _ = execute!(std::io::stdout(), SetTitle("postui"));
    Ok(())
}

/// Turns off the modes `enter_terminal` turns on and puts back the user's
/// own cursor shape. Raw mode and the alternate screen are
/// `ratatui::restore()`'s.
fn disable_terminal_modes() {
    let _ = execute!(
        std::io::stdout(),
        SetCursorStyle::DefaultUserShape,
        PopKeyboardEnhancementFlags,
        DisableMouseCapture,
        DisableFocusChange,
        DisableBracketedPaste
    );
}

/// Installs the panic hook that gives the terminal back before the panic
/// report prints. Installed once in a process, however often the app is
/// opened: each installing wraps the hook already there in another layer
/// (#171). While the app doesn't have the terminal it leaves a panic to that
/// hook.
fn install_panic_hook() {
    static ONCE: Once = Once::new();
    ONCE.call_once(set_panic_hook);
}

fn set_panic_hook() {
    let prev_hook = std::panic::take_hook();
    let main_thread = std::thread::current().id();
    std::panic::set_hook(Box::new(move |info| {
        if !HAS_TERMINAL.load(Ordering::SeqCst) {
            return prev_hook(info);
        }
        // Only the main thread — the one drawing — owns the terminal. A
        // panic on a tokio worker (a jq run, a body parse) ends only that
        // task; restoring the terminal for it would leave the
        // still-running main loop drawing into a cooked-mode primary
        // screen. Print the report and leave the terminal alone. A failed
        // write is dropped: `eprintln!` would panic inside this hook, and
        // that aborts the app (#169).
        if std::thread::current().id() != main_thread {
            use std::io::Write;
            let _ = writeln!(std::io::stderr().lock(), "{info}");
            return;
        }
        // `stdout().sync_update(...)` around `terminal.draw` (main.rs's
        // event loop) sends EndSynchronizedUpdate only when its closure
        // *returns* — a panic inside `terminal.draw` unwinds straight past
        // that, so the terminal is left in synchronized-update mode with
        // no other code path to clear it. Neither `ratatui::restore()` nor
        // the rest of this hook's own escape sequences touch that mode, so
        // without this the terminal would come back from a draw panic
        // frozen on its last synced frame. Cleared first, before the other
        // restores, on the same reasoning as those: nothing else in this
        // hook depends on sync mode being on or off, so order among them
        // doesn't matter, but doing it up front means every restore that
        // follows is unambiguously outside a synchronized update.
        let _ = execute!(std::io::stdout(), EndSynchronizedUpdate);
        reset_pointer_shape();
        disable_terminal_modes();
        ratatui::restore();
        prev_hook(info);
    }));
}

async fn run(
    terminal: &mut ratatui::DefaultTerminal,
    cli_root: Option<std::path::PathBuf>,
    debug_ai: bool,
    start: Option<StartAt>,
) -> Result<(), AppError> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Action>();
    let mut app = App::new(tx, cli_root);
    // Whoever asked for the request says why it isn't here; the app would
    // open on something else.
    if start.is_some()
        && let Some(why) = app.why_not_open()
    {
        return Err(AppError::NotOpened(anyhow::Error::msg(why)));
    }
    // Same probe `enter_terminal` keys the enhancement push off: where the
    // terminal can report Shift+Enter, advertise it as the send key;
    // elsewhere the footer keeps showing ^R.
    app.shift_enter_send =
        matches!(ratatui::crossterm::terminal::supports_keyboard_enhancement(), Ok(true));
    let events = EventStream::new();

    match start {
        Some(start) => app.start_at(start),
        None => {
            app.update(Action::ShowToast("Welcome to postui".into(), ToastKind::Info));
        }
    }
    app.check_clipboard();
    if debug_ai {
        let toast = match postui::ai::debug_log_path() {
            Some(path) => {
                let toast = (format!("AI debug log: {}", path.display()), ToastKind::Info);
                app.ai_log = Some(path);
                toast
            }
            None => {
                ("--debug-ai: no state directory for this platform".to_string(), ToastKind::Error)
            }
        };
        app.update(Action::ShowToast(toast.0, toast.1));
    }

    let ended = until_quit(terminal, &mut app, events, rx).await;
    // However it ended: the process may go on, and a send with it.
    app.session.reset();
    ended.map_err(AppError::Stopped)
}

/// Draws `app` and gives it what happens, until the user quits it or an
/// error ends it.
async fn until_quit(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
    mut events: EventStream,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<Action>,
) -> anyhow::Result<()> {
    let mut redraw = true;
    while !app.should_quit {
        if redraw {
            // Wrapped in a synchronized-update guard (crossterm's BSU/ESU,
            // `\x1b[?2026h`/`l`): without it, a terminal that samples the
            // screen mid-write can paint a partially-applied frame — the
            // multi-cell regions an animation repaints every tick (like
            // the list-travel band) are exactly where that tearing shows.
            // Terminals that don't support the mode simply ignore the
            // escape sequences, so this is a no-op fallback everywhere
            // else. Writes straight to stdout rather than through the
            // backend's own writer: both land on the same fd, and BSU is
            // flushed (queued then `execute!`d) before `terminal.draw`
            // writes anything, with ESU flushed only after `draw`
            // returns, so ordering on the single-threaded fd is preserved
            // either way.
            std::io::stdout().sync_update(|_| -> anyhow::Result<()> {
                terminal.draw(|frame| {
                    ui::draw(frame, app);
                })?;
                // Kitty pointer-shape hint (task 8d): piggybacks on the hover
                // state `ui::draw` just styled from, and only writes when it
                // changed. Harmless inside the synchronized-update window —
                // OSC 22 has no effect on layout — and keeping it there means
                // the hint lands atomically with the frame it matches.
                if let Some(shape) = app.pointer_shape_update() {
                    write_pointer_shape(shape);
                }
                Ok(())
            })??;
            // The frame may have added or removed a control under a resting
            // pointer (hover-revealed buttons, view switches); re-resolve
            // hover against the fresh hit map and repaint if it changed.
            redraw = app.resync_hover();
            // A narrower terminal can leave an open grid edit off screen:
            // it commits here, after the draw that hid it (task #199).
            redraw |= app.commit_grid_edit_off_screen();
        }

        tokio::select! {
            maybe_event = events.next() => {
                match maybe_event {
                    None => {
                        // The event stream ended, which means stdin/the terminal input
                        // source is gone. There's nothing left to read events from, so
                        // continuing the loop would busy-spin forever re-selecting on an
                        // already-terminated stream. Quit cleanly instead.
                        app.should_quit = true;
                        redraw = true;
                    }
                    Some(Ok(event)) => {
                        match event {
                            Event::Key(ev) if ev.kind == KeyEventKind::Press => {
                                redraw |= app.handle_key(ev);
                            }
                            Event::Mouse(m) => {
                                redraw |= app.handle_mouse(m);
                            }
                            Event::Resize(..) => {
                                redraw = true;
                            }
                            Event::FocusGained => {
                                redraw |= app.on_focus_gained();
                                app.vim_catch_up();
                            }
                            // The window lost focus with a button possibly
                            // still held: the release will land somewhere
                            // else and never arrive here, which would leave
                            // a live drag stuck (rows displaced, keyboard
                            // swallowed) until the next click.
                            Event::FocusLost => {
                                redraw |= app.on_focus_lost();
                            }
                            // A terminal-level paste (bracketed): the whole
                            // text in one event, routed to the live caret.
                            Event::Paste(text) => {
                                redraw |= app.handle_paste(&text);
                                // A paste into the sidebar imports, which
                                // can raise a prompt.
                                app.vim_catch_up();
                            }
                            _ => {}
                        }
                    }
                    Some(Err(_)) => {}
                }
            }
            Some(action) = rx.recv() => {
                redraw |= app.update(action);
                // Keys and clicks sync the vim field session themselves;
                // an async result can move the caret or raise a modal too.
                app.vim_catch_up();
            }
            // Adaptive tick period: ~60fps while an animation is easing so
            // motion reads as smooth (a short, eased move sampled at 33ms
            // could collapse into one or two visible steps — task 8e's
            // list-travel flicker), ~10fps the rest of the time so an
            // idle app costs almost nothing.
            _ = tokio::time::sleep(if app.animating() {
                Duration::from_millis(16)
            } else {
                Duration::from_millis(100)
            }) => {
                redraw |= app.update(Action::Tick);
            }
        }

        // Actions that need the terminal suspended are parked by `App::update`
        // rather than applied there, so `update` stays pure and testable.
        // This is the one place allowed to tear the TUI down and rebuild it.
        if let Some(pending) = app.pending_terminal_action.take() {
            match pending {
                Action::OpenBodyInEditor => edit_body_externally(terminal, app)?,
                Action::OpenResponseInEditor => view_response_externally(terminal, app)?,
                Action::EditConfigFile(file) => edit_config_externally(terminal, app, file)?,
                other => debug_assert!(false, "not a terminal action: {other:?}"),
            }
            // The `$EDITOR` round-trip replaced the body under its session.
            app.vim_catch_up();
            redraw = true;
        }

        // Diffs the open request against its shadow copy once per loop
        // iteration, after both the event branch and the terminal-action
        // branch have had their chance to mutate it — the one place
        // keystroke- and mouse-path edits get captured as undo steps.
        redraw |= app.capture_undo();
        // What this iteration did to `.`, settled now that its change is
        // captured (plan M5b Deviation 8): a change a later event records
        // is never credited to this one's key.
        app.vim_settle_dot();
    }
    Ok(())
}

/// Hands the request body to `$EDITOR` (falling back to `vi`), then reads it
/// back. What the file holds, and what comes off it on the way back (the
/// final newline, #29), is a pair: `Editor::body_editor_file` and
/// `Editor::set_body_from_editor_file`. Nothing is added or stripped here.
/// The TUI is fully torn down for the duration so the child editor owns
/// the terminal, and rebuilt afterwards. If the editor cannot be run or exits
/// non-zero the body is left untouched and the failure is toasted, because
/// silently discarding a half-written body would be the worst outcome here.
fn edit_body_externally(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
) -> anyhow::Result<()> {
    let file = app.editor.body_editor_file();
    let path = postui::hostfs::editor_tempfile("postui-body-", ".json", &file)?;
    let edited = run_editor(terminal, app, &path)?;
    postui::hostfs::remove_tempfile(&path);
    if let Some(text) = edited {
        app.editor.set_body_from_editor_file(&text);
    }
    Ok(())
}

/// Hands the response pane's active tab's text to `$EDITOR`, view-only:
/// the temp file is discarded on exit, nothing is read back. The tab's
/// text (pretty / raw / headers) and the file extension both follow the
/// active view, exactly like the toolbar's copy and save.
fn view_response_externally(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
) -> anyhow::Result<()> {
    let Some(view) = app.session.response.view() else {
        return Ok(()); // gated in App::update; races to nothing here
    };
    let is_json_body = view.mode.is_body()
        && matches!(
            app.session.response.state(),
            postui::components::response::ResponseState::Ready(d)
                if d.content_type.as_deref().is_some_and(|c| c.contains("json"))
        );
    let suffix = if is_json_body { ".json" } else { ".txt" };
    let path = postui::hostfs::editor_tempfile("postui-response-", suffix, &view.view_text())?;
    spawn_editor(terminal, app, &path)?; // view-only: nothing is read back
    postui::hostfs::remove_tempfile(&path);
    Ok(())
}

/// Tears the TUI down, runs `$EDITOR` (falling back to `vi`) on `path`,
/// rebuilds the TUI, and returns the file's text on a clean exit.
///
/// Deliberately does two things less than it used to. It does not remove
/// `path`: the config round-trip keeps its temp file alive across a
/// "Keep editing" answer, so removal belongs to whoever knows the
/// outcome. And it does not know what the text is *for* -- feeding the
/// request body was one caller's business, not this function's.
///
/// `None` means the editor could not be run or exited non-zero. Callers
/// treat that as "change nothing", because silently discarding a
/// half-written file is the worst available outcome.
fn run_editor(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
    path: &std::path::Path,
) -> anyhow::Result<Option<String>> {
    if !spawn_editor(terminal, app, path)? {
        return Ok(None);
    }
    match postui::hostfs::read_tempfile(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) => {
            app.update(Action::ShowToast(
                format!("could not read back the edited file: {e}"),
                ToastKind::Error,
            ));
            Ok(None)
        }
    }
}

/// Runs `$EDITOR` on `path` around a TUI teardown/rebuild, reporting
/// whether it exited cleanly. The half of [`run_editor`] that does not
/// care what is in the file: the view-only caller would otherwise read
/// the whole response back off disk only to drop it.
fn spawn_editor(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
    path: &std::path::Path,
) -> anyhow::Result<bool> {
    let command = std::env::var("EDITOR").unwrap_or_default();
    let command = if command.trim().is_empty() { "vi".to_string() } else { command };
    // `$EDITOR` conventionally may carry flags (e.g. `code -w`).
    let mut parts = command.split_whitespace();
    let program = parts.next().unwrap_or("vi").to_string();
    let args: Vec<&str> = parts.collect();

    disable_terminal_modes();
    drain_pending_input();
    ratatui::restore();

    let status = std::process::Command::new(&program).args(&args).arg(path).status();

    // A terminal that can't be entered again panics, as at start-up; the
    // panic names the file, which is left in place.
    if let Err(e) = enter_terminal() {
        panic!(
            "could not get the terminal back from {program}: {e}; the file is at {}",
            path.display()
        );
    }
    terminal.clear()?;

    match status {
        Ok(s) if s.success() => Ok(true),
        Ok(s) => {
            app.update(Action::ShowToast(format!("{program} exited with {s}"), ToastKind::Error));
            Ok(false)
        }
        Err(e) => {
            app.update(Action::ShowToast(
                format!("could not run {program}: {e}"),
                ToastKind::Error,
            ));
            Ok(false)
        }
    }
}

/// Hands a config file to `$EDITOR` as a temp *copy*, then applies it
/// only if it validates. Editing a copy rather than the live file is the
/// point: a broken save can never leave the app's real config unusable,
/// and `Config::write_validated`'s parse-refusal can never fire
/// spuriously.
///
/// A resume ("keep editing") reuses the temp file already on disk, so
/// the user's work is still there; it can loop indefinitely, and only
/// Discard or a valid save ends it.
fn edit_config_externally(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
    file: postui::action::ConfigFile,
) -> anyhow::Result<()> {
    use postui::action::ConfigFile;

    let resumed = app.take_resumed_config_edit(file);
    let resuming = resumed.is_some();
    let path = match resumed {
        Some(existing) => existing,
        None => {
            // Seed an absent file so the editor never opens empty.
            let current = match app.read_config_file(file.name()) {
                Ok(Some(text)) => text,
                Ok(None) => match file {
                    ConfigFile::Config => postui::config::config_seed(),
                    ConfigFile::Keys => postui::keys::keys_seed(&app.keymap),
                },
                Err(e) => {
                    app.update(Action::ShowToast(e, ToastKind::Error));
                    return Ok(());
                }
            };
            postui::hostfs::editor_tempfile("postui-config-", ".toml", &current)?
        }
    };

    let Some(text) = run_editor(terminal, app, &path)? else {
        // The editor could not be run, exited non-zero (`:cq`), or its
        // text could not be read back. Whether the temp copy may be
        // dropped is `App`'s decision (testable without a terminal), for
        // the same reason the validate-then-write one below is.
        if app.abandon_config_edit(file, path.clone(), resuming) {
            postui::hostfs::remove_tempfile(&path);
        }
        return Ok(());
    };

    // The validate-then-write decision lives on `App` (testable without a
    // terminal); a message back means the text didn't parse, or it
    // parsed but the write failed -- either way `Action::ConfigEditInvalid`
    // keeps `path` alive so Keep editing still reaches that work instead
    // of stranding it in a temp file with no way back.
    if let Some(error) = app.validate_and_write_config_edit(file, &text) {
        app.update(Action::ConfigEditInvalid { file, path, error });
        return Ok(());
    }
    postui::hostfs::remove_tempfile(&path);
    // Apply through the same path alt+shift+r uses, so a tab edit and a
    // hand-edit converge on one code path. `Action::ReloadFromDisk`
    // already surfaces `keymap.caret_warnings` itself (it compares the
    // freshly-read keymap against the live one), so a keys.toml apply's
    // caret warnings show up without any extra code here.
    app.update(Action::ReloadFromDisk);
    Ok(())
}

#[cfg(test)]
mod tests {
    /// #308 spec B7: the runtime the TUI and the CLI commands run on is
    /// left without waiting for a job still on its blocking pool.
    #[test]
    fn work_returns_without_waiting_for_the_blocking_pool() {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let started = std::time::Instant::now();
        let out = super::without_waiting(async move {
            hold_a_blocking_job(held).await;
            7
        })
        .unwrap();
        assert_eq!(out, 7);
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_secs(5), "{took:?}");
        drop(release);
    }

    /// A panic in the work leaves the runtime the same way, then goes on.
    #[test]
    fn a_panic_in_the_work_does_not_wait_for_the_blocking_pool() {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let started = std::time::Instant::now();
        let unwound = std::panic::catch_unwind(|| {
            super::without_waiting(async move {
                hold_a_blocking_job(held).await;
                panic!("the work panics");
            })
        });
        assert!(unwound.is_err());
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_secs(5), "{took:?}");
        drop(release);
    }

    /// Starts a blocking job that runs until `held`'s sender is dropped, or
    /// 10 s pass, and returns once it is running.
    async fn hold_a_blocking_job(held: std::sync::mpsc::Receiver<()>) {
        let (up, is_up) = tokio::sync::oneshot::channel();
        drop(tokio::task::spawn_blocking(move || {
            let _ = up.send(());
            let _ = held.recv_timeout(std::time::Duration::from_secs(10));
        }));
        is_up.await.unwrap();
    }
}
