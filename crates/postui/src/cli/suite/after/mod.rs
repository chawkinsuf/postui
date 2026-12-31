//! What can be done with a run's failures, or with `--inspect` every request
//! of it, once it is over (triage spec 2026-12-30 §5): looked through, copied
//! as text, sent again, and opened in the app. [`Triage`] does the copying
//! and the sending, whatever shows it; [`follow`] is the line of keys under
//! the totals, and [`look`] the results view. A resend prints a new table of
//! the whole run below the earlier ones, which are never written over, and
//! `-o`'s file is written again.

mod copy;
mod failures;
mod triage;
mod view;

use super::live::{Live, put, wipe};
use super::paint::{Seg, Tone, fit, paint, plain, toned};
use super::picker::RawGuard;
use super::{
    Columns, Finished, Keep, Plan, Quiet, Rerun, SuiteReport, SuiteResult, Watch, Which, printable,
};
use crate::app::start_at::StartAt;
use crate::cli::mask::Mask;
use crate::cli::run::{RunOpts, Session, Settings, session};
use crate::cli::{CliError, Global, Host, OpenApp, ctrl_c_cancels, terminal_size};
use crate::clipboard::Clipboard;
use crate::config::Config;
use crate::theme::osc::{QUERY_DEADLINE, RawStdin, discard_waiting, drain_until_da1_fence};
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, EventStream, KeyCode, KeyEvent,
    KeyEventKind, KeyModifiers,
};
use crossterm::execute;
use crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode};
use futures::future::{FutureExt, LocalBoxFuture, OptionFuture};
use futures::stream::{Stream, StreamExt};
use ratatui::backend::{Backend, CrosstermBackend};
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::time::MissedTickBehavior;
use triage::{Ready, Triage};
use view::{Did, View};

/// What it takes to send some of a run's requests again, as the run sent
/// them.
pub(in crate::cli) struct Again {
    pub settings: Settings,
    /// As typed: `--env` and the `--select`s may name less than the run
    /// stood on, which `settings` has whole.
    pub opts: RunOpts,
    pub jobs: usize,
    /// `--error-lines`, when given.
    pub error_lines: Option<usize>,
    /// `--columns`: a new table has the same.
    pub columns: Columns,
    /// `-o`'s file, when given.
    pub output: Option<PathBuf>,
    /// Whether its live view is colored.
    pub color: bool,
    /// What the run kept, and a resend keeps ([`keeps`]).
    pub keep: Keep,
}

impl Again {
    /// The run's options, with the environment and the picks it started
    /// with (triage spec K6).
    pub(super) fn opts(&self) -> RunOpts {
        let Settings { env, selects, .. } = self.settings.clone();
        RunOpts { env, selects, ..self.opts.clone() }
    }

    /// The run's project, by its absolute path.
    pub(super) fn global(&self) -> Global {
        Global { project: Some(self.settings.root.to_string_lossy().into_owned()), json: false }
    }

    /// The command that runs `slugs` again from anywhere, for an agent
    /// (triage spec C2): `--plain`, so it never waits for a key; no `-o` and
    /// no `--show-secrets`, so it neither writes over the user's report nor
    /// prints a secret. One that the project has now, or that `mask`, the
    /// run's, hides, is left to the shell. It names those the project still
    /// has, as a resend sends them. `None` when there are none, or when that
    /// run couldn't start.
    pub(super) fn command(&self, slugs: &[String], mask: &Mask) -> Option<String> {
        let (g, opts) = (self.global(), RunOpts { show_secrets: false, ..self.opts() });
        let (names, _) = still_there(&session(&g, &opts).ok()?, slugs);
        // No name at all would be the whole project.
        if names.is_empty() {
            return None;
        }
        let rerun = Rerun {
            g: &g,
            which: &Which { space: None, names },
            opts: &opts,
            compare: None,
            jobs: self.jobs,
            output: None,
            plain: true,
            inspect: false,
            error_lines: self.error_lines,
            columns: self.columns,
        };
        let program = program(std::env::args_os().next(), std::env::current_exe());
        rerun.command_hiding(&program, mask)
    }
}

/// `slugs` as those `s`'s project still has, and those it doesn't.
fn still_there(s: &Session, slugs: &[String]) -> (Vec<String>, Vec<String>) {
    slugs.iter().cloned().partition(|slug| s.listed(slug).is_some())
}

/// What starts postui from any directory, given what it was `called` as and
/// its own file, `exe`: `postui` for a bare name, which the shell found on
/// `PATH`, else the file, since a relative path means nothing elsewhere.
fn program(called: Option<OsString>, exe: io::Result<PathBuf>) -> String {
    let by_path = |name: OsString| Path::new(&name).components().count() > 1;
    let exe = exe.ok().filter(|_| called.is_some_and(by_path));
    exe.and_then(|exe| exe.into_os_string().into_string().ok())
        .unwrap_or_else(|| "postui".to_string())
}

/// What a live run keeps, when stdin is a terminal to read the keys from: its
/// failures, or with `--inspect` everything (triage spec I1).
pub(in crate::cli) fn keeps(stdin_tty: bool, inspect: bool) -> Keep {
    match (stdin_tty, inspect) {
        (false, _) => Keep::Nothing,
        (true, false) => Keep::Failures,
        (true, true) => Keep::All,
    }
}

/// Whether the keys show after a live run that kept `keep` (triage spec K1,
/// I2, I3): it finished, and there is something it kept to look at.
pub(in crate::cli) fn follows(keep: Keep, report: &SuiteReport) -> bool {
    let kept = match keep {
        Keep::Nothing | Keep::Responses => 0,
        Keep::Failures => report.totals.failed,
        Keep::All => report.totals.requests,
    };
    !report.cancelled && kept > 0
}

/// The terminal the keys are on, which a test stands in for.
trait Terminal {
    type Out: Write;
    /// Raw mode, for as long as it lives.
    type Raw;
    type Events: Stream<Item = io::Result<Event>> + Unpin;
    /// The other screen, with the mouse reported, for as long as it lives.
    type Full;
    type Backend: Backend;

    fn out(&mut self) -> &mut Self::Out;
    /// Its (columns, rows), each time it is asked.
    fn size(&self) -> Box<dyn Fn() -> (u16, u16)>;
    fn raw(&mut self) -> Result<Self::Raw, CliError>;
    /// Drops every key typed so far. In raw mode only: before it, keys that
    /// no Enter followed can't be read.
    fn discard_typed(&mut self);
    fn events(&mut self) -> Self::Events;
    /// What stops a resend, listening once this returns.
    async fn cancel(&mut self) -> LocalBoxFuture<'static, ()>;
    /// In raw mode only, which must outlast what this gives.
    fn full_screen(&mut self) -> Result<(Self::Full, ratatui::Terminal<Self::Backend>), CliError>;
}

/// The user's own terminal.
struct Tty {
    out: io::Stdout,
}

impl Terminal for Tty {
    type Out = io::Stdout;
    type Raw = RawGuard;
    type Events = EventStream;
    type Full = FullScreen;
    type Backend = CrosstermBackend<io::Stdout>;

    fn out(&mut self) -> &mut io::Stdout {
        &mut self.out
    }

    fn size(&self) -> Box<dyn Fn() -> (u16, u16)> {
        terminal_size()
    }

    fn raw(&mut self) -> Result<RawGuard, CliError> {
        RawGuard::new()
    }

    /// First what crossterm has read and not given out, then what it hasn't
    /// read: an `EventStream` that was dropped leaves it a wake-up, on which
    /// it says there is nothing, whatever is waiting.
    fn discard_typed(&mut self) {
        while matches!(event::poll(Duration::ZERO), Ok(true)) && event::read().is_ok() {}
        discard_waiting(&mut RawStdin);
    }

    fn events(&mut self) -> EventStream {
        EventStream::new()
    }

    async fn cancel(&mut self) -> LocalBoxFuture<'static, ()> {
        ctrl_c_cancels().await.boxed_local()
    }

    fn full_screen(&mut self) -> Result<(FullScreen, ratatui::Terminal<Self::Backend>), CliError> {
        let open = || {
            let full = FullScreen::new()?;
            Ok((full, ratatui::Terminal::new(CrosstermBackend::new(io::stdout()))?))
        };
        open()
            .map_err(|e: io::Error| CliError::new(format!("could not open the results view: {e}")))
    }
}

/// Whether the terminal is on its other screen, for the results view.
static FULL_SCREEN: AtomicBool = AtomicBool::new(false);

/// The terminal's other screen with the mouse reported, for as long as it
/// lives: leaving puts back what was on the first one. A panic leaves too,
/// before it is reported, or its report would go with the screen.
struct FullScreen;

impl FullScreen {
    fn new() -> io::Result<FullScreen> {
        static ON_PANIC: Once = Once::new();
        ON_PANIC.call_once(|| {
            let report = std::panic::take_hook();
            let drawing = std::thread::current().id();
            std::panic::set_hook(Box::new(move |info| {
                // One in a job on another thread may be caught, and the view
                // goes on.
                if std::thread::current().id() == drawing && FullScreen::leave() {
                    let _ = disable_raw_mode();
                }
                report(info);
            }));
        });
        FULL_SCREEN.store(true, Ordering::SeqCst);
        // What it did before an error is undone as it drops.
        let full = FullScreen;
        execute!(io::stdout(), EnterAlternateScreen, EnableMouseCapture)?;
        Ok(full)
    }

    /// Goes back to the first screen, unless it is there already.
    fn leave() -> bool {
        let on = FULL_SCREEN.swap(false, Ordering::SeqCst);
        if on {
            let _ = execute!(io::stdout(), DisableMouseCapture, LeaveAlternateScreen);
        }
        on
    }
}

impl Drop for FullScreen {
    /// Raw mode is still on, and the events are no longer read: what the
    /// mouse did until the terminal stopped reporting it is dropped here, or
    /// the shell would get it as typed text.
    fn drop(&mut self) {
        if FullScreen::leave() {
            let deadline = Instant::now() + QUERY_DEADLINE;
            drain_until_da1_fence(&mut io::stdout(), &mut RawStdin, deadline);
        }
    }
}

/// Raw mode on `term`, and what is typed from now on: a key typed while the
/// suite ran was not meant for what shows now.
fn listen<T: Terminal>(term: &mut T) -> Result<(T::Raw, T::Events), CliError> {
    let raw = term.raw()?;
    term.discard_typed();
    Ok((raw, term.events()))
}

/// What a terminal event asks of the line of keys.
#[derive(Debug, PartialEq, Eq)]
enum Key {
    Look,
    Copy,
    Resend,
    Quit,
    /// A key that does nothing.
    Other,
    /// The terminal has a new size.
    Resized,
}

/// The next of `events` that is a key or a new size. A terminal that is gone
/// quits.
async fn next_key(events: &mut (impl Stream<Item = io::Result<Event>> + Unpin)) -> Key {
    loop {
        match events.next().await {
            Some(Ok(Event::Key(key))) if key.kind != KeyEventKind::Release => return key_of(key),
            Some(Ok(Event::Resize(..))) => return Key::Resized,
            Some(Ok(_)) => {}
            Some(Err(_)) | None => return Key::Quit,
        }
    }
}

fn key_of(key: KeyEvent) -> Key {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return if key.code == KeyCode::Char('c') { Key::Quit } else { Key::Other };
    }
    match key.code {
        KeyCode::Enter => Key::Look,
        KeyCode::Char('c') => Key::Copy,
        KeyCode::Char('r') => Key::Resend,
        KeyCode::Char('q') | KeyCode::Esc => Key::Quit,
        _ => Key::Other,
    }
}

/// The keys on the line, and what each does.
const KEYS: [(&str, &str); 4] =
    [("enter", "look"), ("c", "copy failures"), ("r", "resend failures"), ("q", "quit")];
/// Those on it while nothing fails (triage spec I2, I7).
const NONE_FAIL: [(&str, &str); 2] = [KEYS[0], KEYS[3]];

/// A line of `keys`, or `note` in its place, at most `cols` wide.
fn key_line(note: Option<&str>, keys: &[(&str, &str)], cols: usize) -> Vec<Seg> {
    let mut line = match note {
        Some(note) => vec![Seg::new(printable(note), None, 1)],
        None => {
            let key = |(at, (key, what)): (usize, &(&str, &str))| {
                let gap = plain(if at == 0 { "" } else { " · " });
                [gap, toned(*key, Tone::Bold), toned(format!(" {what}"), Tone::Dim)]
            };
            keys.iter().enumerate().flat_map(key).collect()
        }
    };
    fit(&mut line, cols);
    line
}

/// Shows the keys until the user quits or, without `--inspect`, nothing
/// fails; the status to exit with. `host` opens the app when a key asks for
/// it.
pub(in crate::cli) async fn follow(done: Finished, again: Again, host: &Host) -> ExitCode {
    let (_, config, warnings) = Config::load(cfg!(target_os = "macos"));
    let clipboard = Clipboard::new(&config.ui);
    let mut triage = Triage::new(done, again);
    triage.warn(&config, &warnings);
    at_keys(triage, &mut Tty { out: io::stdout() }, clipboard, host.open_app).await
}

/// The live view of a resend: it is told of the requests that are sent, and
/// its rows are all of the run's.
struct Resend<W: Write> {
    live: Live<W>,
    /// The row of each request that is sent.
    rows: Vec<usize>,
}

impl<W: Write> Watch for Resend<W> {
    /// `live` has begun, with the whole run's plan.
    fn begin(&mut self, _plan: &Plan) {}
    fn may_start(&self, index: usize) -> bool {
        self.live.may_start(self.rows[index])
    }
    fn started(&mut self, index: usize, url: Option<&str>) {
        self.live.started(self.rows[index], url);
    }
    fn finished(&mut self, index: usize, result: &SuiteResult) {
        self.live.finished(self.rows[index], result);
    }
    fn ticks(&self) -> bool {
        self.live.ticks()
    }
    fn tick(&mut self) {
        self.live.tick();
    }
}

/// Sends what is `ready` until `cancel` completes, in a new table that shows
/// how it goes and then what the whole run came to (triage spec T1, T3, T5).
async fn resend<T: Terminal>(
    triage: &mut Triage,
    term: &mut T,
    ready: Ready,
    cancel: LocalBoxFuture<'static, ()>,
) {
    let rows = triage.rows(&ready);
    let mut live = new_table(triage, term);
    live.already(triage.others(&rows));
    let mut watch = Resend { live, rows };
    let done = ready.send(&mut watch, cancel).await;
    triage.landed(done);
    let (report, file) = triage.whole();
    watch.live.finish(&report, file);
}

/// Prints a new table of what the whole run has come to (triage spec T4, T9).
fn print_table<T: Terminal>(triage: &mut Triage, term: &mut T) {
    let (report, file) = triage.whole();
    new_table(triage, term).finish(&report, file);
}

/// The live view of a new table of the whole run, begun after a blank line.
/// Not in raw mode, which its finish doesn't print for.
fn new_table<'a, T: Terminal>(triage: &Triage, term: &'a mut T) -> Live<&'a mut T::Out> {
    write(term.out(), b"\r\n");
    let (size, again) = (term.size(), &triage.again);
    let mut live = Live::new(term.out(), again.color, size, again.error_lines, again.columns);
    live.begin(&triage.plan);
    live
}

/// What the line of keys gives way to.
enum Next {
    Quit,
    Look,
    /// A resend; boxed for clippy's `large_enum_variant`.
    Send(Box<Ready>),
    /// A new table, though there is nothing to send.
    Print,
}

/// [`follow`] on `term`. Raw mode is on only while the keys or the results
/// view show, so a resend is a run like any other: Ctrl+C is a signal that
/// stops it.
async fn at_keys<T: Terminal>(
    mut triage: Triage,
    term: &mut T,
    mut clipboard: Clipboard,
    open_app: OpenApp,
) -> ExitCode {
    let color = triage.again.color;
    // What passed is dropped after each turn, so without `--inspect` nothing
    // is left once nothing fails.
    while !triage.failures.items().is_empty() {
        let none_fail = triage.failing().is_empty();
        let keys: &[_] = if none_fail { &NONE_FAIL } else { &KEYS };
        let (raw, mut events) = match listen(term) {
            Ok(listening) => listening,
            Err(e) => {
                crate::cli_out::print_err(&format!("postui: {}\n", e.message));
                break;
            }
        };
        // Lines to wipe: none at first, then the one line.
        let mut drawn = 0;
        let next = loop {
            let cols = usize::from((term.size())().0);
            let line = key_line(triage.failures.note.as_deref(), keys, cols);
            let mut buf = Vec::new();
            wipe(&mut buf, drawn);
            put(&mut buf, &paint(&line, color));
            drawn = 1;
            write(term.out(), &buf);
            let key = next_key(&mut events).await;
            if key != Key::Resized {
                triage.failures.note = None;
            }
            match key {
                // They are for the failures.
                Key::Copy | Key::Resend if none_fail => {}
                Key::Copy => triage.copy(&triage.failing(), &mut clipboard),
                Key::Resend => {
                    if let Some(ready) = triage.start(&triage.failing()) {
                        break Next::Send(Box::new(ready));
                    }
                    // It may have found a new secret all the same.
                    if triage.due {
                        break Next::Print;
                    }
                }
                Key::Look => break Next::Look,
                Key::Quit => break Next::Quit,
                Key::Other | Key::Resized => {}
            }
        };
        // The line is gone before anything else comes, so none is left behind
        // when the terminal is another size after the view.
        let mut buf = Vec::new();
        wipe(&mut buf, drawn);
        write(term.out(), &buf);
        match next {
            Next::Quit => break,
            Next::Send(ready) => {
                // Before raw mode goes, from when a Ctrl+C is a signal.
                let cancel = term.cancel().await;
                drop(events);
                drop(raw);
                resend(&mut triage, term, *ready, cancel).await;
                triage.failures.drop_passed();
            }
            Next::Print => {
                drop(events);
                drop(raw);
                print_table(&mut triage, term);
            }
            Next::Look => {
                drop(events);
                drop(raw);
                let mut row = triage.failures.first();
                let back = loop {
                    match look(&mut triage, term, &mut clipboard, row).await {
                        // The app has the terminal to itself, and the view
                        // is there again after it (triage spec O4).
                        Ok(Left::Open(at, start)) => {
                            row = at;
                            if let Err(e) = open_app(*start).await {
                                triage.app_failed(&e);
                            }
                        }
                        Ok(Left::Back) => break true,
                        Ok(Left::Quit) => break false,
                        Err(e) => {
                            crate::cli_out::print_err(&format!("postui: {}\n", e.message));
                            break false;
                        }
                    }
                };
                if triage.due {
                    print_table(&mut triage, term);
                }
                triage.failures.drop_passed();
                if !back {
                    break;
                }
            }
        }
    }
    triage.status()
}

/// How the results view was left.
enum Left {
    Back,
    Quit,
    /// For the app, to start on this; the item it is of. Boxed as `Send` is.
    Open(usize, Box<StartAt>),
}

/// Shows the results view on `term`, item `row` selected, until the user
/// leaves it. What passes on a resend stays in it, for the caller to drop.
async fn look<T: Terminal>(
    triage: &mut Triage,
    term: &mut T,
    clipboard: &mut Clipboard,
    row: usize,
) -> Result<Left, CliError> {
    let color = triage.again.color;
    let (raw, mut events) = listen(term)?;
    let (full, mut screen) = term.full_screen()?;
    let mut view = View::new(row, triage.again.opts.show_secrets);
    // The resend on its way, and the item it is of.
    let mut sending: Option<(usize, LocalBoxFuture<'static, Finished>)> = None;
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut did = Did::Redraw;
    let left = loop {
        // A mouse that moves is many events, none of which change a thing.
        if did != Did::Nothing {
            let (failures, mask) = (&triage.failures, &triage.mask);
            if screen.draw(|frame| view.draw(frame, failures, mask, color)).is_err() {
                break Left::Quit;
            }
        }
        let resending = sending.is_some();
        let landed = OptionFuture::from(sending.as_mut().map(|(_, resend)| resend));
        did = tokio::select! {
            event = events.next() => {
                // As at the line of keys, a terminal that is gone quits.
                let Some(Ok(event)) = event else { break Left::Quit };
                let did = view.event(&event, &triage.failures);
                if did != Did::Nothing && !matches!(event, Event::Resize(..)) {
                    triage.failures.note = None;
                }
                did
            }
            Some(done) = landed => {
                triage.landed(done);
                if let Some((at, _)) = sending.take() {
                    view.landed(at);
                }
                Did::Redraw
            }
            _ = tick.tick(), if resending => {
                view.tick();
                Did::Redraw
            }
        };
        let at = view.selected();
        let slug = || vec![triage.failures.items()[at].result.request.clone()];
        match did {
            Did::Nothing | Did::Redraw => {}
            // They stop a resend first, and what it was of keeps its result
            // (triage spec K4).
            Did::Back | Did::Quit if sending.is_some() => {
                sending = None;
                view.resending(None);
            }
            Did::Back => break Left::Back,
            Did::Quit => break Left::Quit,
            Did::Copy => triage.copy(&slug(), clipboard),
            // One at a time.
            Did::Resend if sending.is_some() => {}
            Did::Resend => {
                let ready = triage.start(&slug());
                // The mask may hide more now, or the request be gone.
                view.forget();
                if let Some(ready) = ready {
                    let resend = async { ready.send(&mut Quiet, std::future::pending()).await };
                    sending = Some((at, resend.boxed_local()));
                    view.resending(Some(at));
                }
            }
            Did::Open if sending.is_some() => {
                triage.failures.note = Some("stop the resend first: esc".to_string());
            }
            Did::Open => {
                if let Some(start) = triage.open_at(at) {
                    break Left::Open(at, Box::new(start));
                }
            }
        }
    };
    // In this order: the events aren't read any more while the last of the
    // mouse is dropped, which takes raw mode.
    drop(events);
    drop(screen);
    drop(full);
    // What was typed after the `o` was for the view.
    if matches!(left, Left::Open(..)) {
        term.discard_typed();
    }
    drop(raw);
    Ok(left)
}

/// Writes `buf` out in one go. As in the live view, there is nowhere to say
/// that the terminal can't be written.
fn write(out: &mut impl Write, buf: &[u8]) {
    let _ = out.write_all(buf);
    let _ = out.flush();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::run::FAILED;
    use crate::cli::suite::{Item, Totals, screen, suite};
    use crate::cli::{AppError, live_output};
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    use postui_core::prepare::SECRET_MASK;
    use postui_core::project::{EditFlag, Project, ProjectLock};
    use ratatui::backend::{ClearType, TestBackend, WindowSize};
    use ratatui::layout::{Position, Size};
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::convert::Infallible;
    use std::ops::{Deref, DerefMut};
    use std::pin::Pin;
    use std::rc::Rc;
    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const LINE: &str = "enter look · c copy failures · r resend failures · q quit";

    #[test]
    fn the_program_starts_from_anywhere() {
        let exe = || Ok(PathBuf::from("/opt/postui/bin/postui"));
        let called = |name: &str| program(Some(name.into()), exe());
        assert_eq!(called("postui"), "postui");
        assert_eq!(called("./postui"), "/opt/postui/bin/postui");
        assert_eq!(called("target/debug/postui"), "/opt/postui/bin/postui");
        assert_eq!(called("/opt/postui/bin/postui"), "/opt/postui/bin/postui");
        assert_eq!(program(None, exe()), "postui");
        let unknown = Err(io::Error::other("gone"));
        assert_eq!(program(Some("./postui".into()), unknown), "postui");
    }

    fn put_file(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// Requests main/a and main/b, sent to `base` in the environment `dev`,
    /// the one the app has picked, and to nobody in `other`. The secret
    /// `token` is `oldsecret`.
    fn project(base: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        put_file(
            root,
            "project.toml",
            "spaces = [\"main\"]\n\n[environment.dev]\n\n[environment.other]\n",
        );
        put_file(root, "variables.toml", "[base]\n\n[auth]\n\n[token]\nsecret = true\n");
        put_file(root, "environments/dev.toml", &format!("base = \"{base}\"\n"));
        put_file(root, "environments/other.toml", "base = \"http://127.0.0.1:9\"\n");
        put_file(root, ".postui/state.toml", "environment = \"dev\"\n");
        put_file(root, ".postui/secrets.toml", "[dev]\ntoken = \"oldsecret\"\n");
        for name in ["a", "b"] {
            let request = format!("method = \"GET\"\nurl = \"{{{{base}}}}/{name}\"\n");
            put_file(root, &format!("requests/main/{name}.toml"), &request);
        }
        dir
    }

    /// Has `server` answer `/<name>` with each of `answers` in turn, the last
    /// of them from then on.
    async fn answer(server: &MockServer, name: &str, answers: &[ResponseTemplate]) {
        let (last, first) = answers.split_last().unwrap();
        let at = || Mock::given(path(format!("/{name}")));
        for once in first {
            at().respond_with(once.clone()).up_to_n_times(1).mount(server).await;
        }
        at().respond_with(last.clone()).mount(server).await;
    }

    fn status(status: u16) -> ResponseTemplate {
        ResponseTemplate::new(status)
    }

    /// How many requests `server` has had.
    async fn sent(server: &MockServer) -> usize {
        server.received_requests().await.unwrap().len()
    }

    /// The project at `root`, run without any option typed.
    async fn ran(root: &Path) -> Ran {
        ran_with(root, vec![], None).await
    }

    async fn ran_with(root: &Path, vars: Vec<(String, String)>, error_lines: Option<usize>) -> Ran {
        ran_on((80, 24), root, vars, error_lines, None).await
    }

    /// A run on a terminal of `size`. It has the URL column, which could show
    /// a secret.
    async fn ran_on(
        size: (u16, u16),
        root: &Path,
        vars: Vec<(String, String)>,
        error_lines: Option<usize>,
        output: Option<PathBuf>,
    ) -> Ran {
        ran_keeping(keeps(true, false), size, root, vars, error_lines, output).await
    }

    /// The project at `root`, run with `--inspect` and `output` for `-o`.
    async fn inspected(root: &Path, output: Option<PathBuf>) -> Ran {
        ran_keeping(keeps(true, true), (80, 24), root, vec![], None, output).await
    }

    async fn ran_keeping(
        keep: Keep,
        size: (u16, u16),
        root: &Path,
        vars: Vec<(String, String)>,
        error_lines: Option<usize>,
        output: Option<PathBuf>,
    ) -> Ran {
        ran_showing(Columns::ALL, keep, size, root, vars, error_lines, output).await
    }

    /// A run, as `live_suite` does one.
    async fn ran_showing(
        columns: Columns,
        keep: Keep,
        size: (u16, u16),
        root: &Path,
        vars: Vec<(String, String)>,
        error_lines: Option<usize>,
        output: Option<PathBuf>,
    ) -> Ran {
        let g = Global { project: Some(root.to_str().unwrap().into()), json: false };
        let timeout = Some(Duration::from_secs(60));
        let opts = RunOpts { env: None, selects: vec![], vars, show_secrets: false, timeout };
        let (which, cancel) = (Which::default(), std::future::pending());
        let mut printed = Vec::new();
        let term_size = Box::new(move || size);
        let mut live = Live::new(&mut printed, false, term_size, error_lines, columns);
        let mut done = suite(&g, &which, &opts, 2, keep, &mut live, cancel).await.unwrap();
        done.report.set_error_lines(error_lines);
        done.report.set_columns(columns);
        let note = live_output(&mut done.report, &done.mask, output.as_deref());
        live.finish(&done.report, note);
        drop(live);
        let settings = done.settings.clone();
        let (jobs, color) = (2, false);
        let again = Again { settings, opts, jobs, error_lines, columns, output, color, keep };
        Ran { triage: Triage::new(done, again), printed, size }
    }

    /// A run that is over: its failures, and all that it printed.
    struct Ran {
        triage: Triage,
        printed: Vec<u8>,
        size: (u16, u16),
    }

    impl Deref for Ran {
        type Target = Triage;
        fn deref(&self) -> &Triage {
            &self.triage
        }
    }

    impl DerefMut for Ran {
        fn deref_mut(&mut self) -> &mut Triage {
            &mut self.triage
        }
    }

    /// What the user does next.
    #[derive(Clone)]
    enum Step {
        Press(Event),
        /// Waits until the results view shows this.
        Until(&'static str),
        /// Waits until the server has had this many requests: the view shows
        /// a resend before it gets there.
        Sent(Rc<MockServer>, usize),
    }

    /// What the user does while the line of keys, or the results view, shows
    /// once.
    struct Showing {
        /// Typed before it showed.
        early: Vec<Step>,
        keys: Vec<Step>,
    }

    fn keys(text: &str) -> Showing {
        steps(vec![], text)
    }

    /// `first`, then the keys of `text`.
    fn steps(first: Vec<Step>, text: &str) -> Showing {
        Showing { early: vec![], keys: first.into_iter().chain(text.chars().map(press)).collect() }
    }

    /// `c` pressed: Enter for a line break, Esc for `^`, Ctrl+C for `!`.
    fn press(c: char) -> Step {
        Step::Press(Event::Key(match c {
            '\n' => KeyEvent::from(KeyCode::Enter),
            '^' => KeyEvent::from(KeyCode::Esc),
            '!' => KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            c => KeyEvent::from(KeyCode::Char(c)),
        }))
    }

    /// ratatui's test screen, what it shows shared with the [`Fake`] it is
    /// on.
    struct Screen {
        inner: TestBackend,
        shown: Rc<RefCell<String>>,
    }

    impl Backend for Screen {
        type Error = Infallible;

        fn draw<'a, I>(&mut self, content: I) -> Result<(), Infallible>
        where
            I: Iterator<Item = (u16, u16, &'a ratatui::buffer::Cell)>,
        {
            self.inner.draw(content)
        }
        fn hide_cursor(&mut self) -> Result<(), Infallible> {
            self.inner.hide_cursor()
        }
        fn show_cursor(&mut self) -> Result<(), Infallible> {
            self.inner.show_cursor()
        }
        fn get_cursor_position(&mut self) -> Result<Position, Infallible> {
            self.inner.get_cursor_position()
        }
        fn set_cursor_position<P: Into<Position>>(&mut self, at: P) -> Result<(), Infallible> {
            self.inner.set_cursor_position(at)
        }
        fn clear(&mut self) -> Result<(), Infallible> {
            self.inner.clear()
        }
        fn clear_region(&mut self, clear_type: ClearType) -> Result<(), Infallible> {
            self.inner.clear_region(clear_type)
        }
        fn size(&self) -> Result<Size, Infallible> {
            self.inner.size()
        }
        fn window_size(&mut self) -> Result<WindowSize, Infallible> {
            self.inner.window_size()
        }
        fn flush(&mut self) -> Result<(), Infallible> {
            *self.shown.borrow_mut() = self.inner.to_string();
            self.inner.flush()
        }
    }

    /// Which of the two ways the app fails.
    type Fails = fn(anyhow::Error) -> AppError;

    /// A terminal whose user presses what `showings` says. One that shows the
    /// keys more often, or waits for a key more, fails the test.
    struct Fake {
        /// What the run printed, and all that was written since.
        printed: Vec<u8>,
        out: Vec<u8>,
        size: (u16, u16),
        showings: VecDeque<Showing>,
        /// Whether a Ctrl+C stops each resend; one past the end isn't.
        cancels: VecDeque<bool>,
        /// How opening the app goes wrong.
        app_fails: Option<Fails>,
        /// Whether keys may be waiting to be read.
        typed: Rc<Cell<bool>>,
        raw: Rc<Cell<bool>>,
        /// Whether the results view is on, and what it shows, or last did.
        full: Rc<Cell<bool>>,
        view: Rc<RefCell<String>>,
    }

    impl Fake {
        fn new(showings: impl IntoIterator<Item = Showing>) -> Fake {
            Fake {
                printed: Vec::new(),
                out: Vec::new(),
                size: (80, 24),
                showings: showings.into_iter().collect(),
                cancels: VecDeque::new(),
                app_fails: None,
                typed: Rc::default(),
                raw: Rc::default(),
                full: Rc::default(),
                view: Rc::default(),
            }
        }

        fn shown(&self) -> String {
            String::from_utf8(self.out.clone()).unwrap()
        }

        /// What is on the terminal below the run's own table, which is still
        /// as it was, and nothing it scrolled back to is missing.
        fn below(&self, server: &MockServer) -> Vec<String> {
            let before = self.terminal(server, b"");
            let mut now = self.terminal(server, &self.out);
            let below = now.split_off(before.len().min(now.len()));
            assert_eq!(now, before);
            below
        }

        /// All that is on the terminal, the run's own table and what was
        /// `written` since: each line's words, a number of milliseconds as
        /// `_` and `server`'s address as `http://x`.
        fn terminal(&self, server: &MockServer, written: &[u8]) -> Vec<String> {
            let (cols, rows) = self.size;
            let all = [&self.printed[..], written].concat();
            let words = |line: &String| {
                let line = line.replace(&server.uri(), "http://x");
                let mut words: Vec<&str> = line.split_whitespace().collect();
                for at in 1..words.len() {
                    if matches!(words[at], "ms" | "s") {
                        words[at - 1] = "_";
                    }
                }
                words.join(" ")
            };
            screen::Screen::after(cols, rows, &all).text().iter().map(words).collect()
        }
    }

    /// Raw mode of a [`Fake`].
    struct FakeRaw(Rc<Cell<bool>>);

    impl Drop for FakeRaw {
        fn drop(&mut self) {
            self.0.set(false);
        }
    }

    /// The other screen of a [`Fake`], which must go before raw mode does.
    struct FakeFull {
        full: Rc<Cell<bool>>,
        raw: Rc<Cell<bool>>,
    }

    impl Drop for FakeFull {
        fn drop(&mut self) {
            self.full.set(false);
            assert!(self.raw.get() || std::thread::panicking());
        }
    }

    impl Terminal for Fake {
        type Out = Vec<u8>;
        type Raw = FakeRaw;
        type Events = futures::stream::LocalBoxStream<'static, io::Result<Event>>;
        type Full = FakeFull;
        type Backend = Screen;

        fn out(&mut self) -> &mut Vec<u8> {
            assert!(!self.full.get(), "the line of keys was written over the view");
            &mut self.out
        }

        fn full_screen(&mut self) -> Result<(FakeFull, ratatui::Terminal<Screen>), CliError> {
            assert!(self.raw.get() && !self.full.replace(true));
            let screen = Screen { inner: TestBackend::new(100, 20), shown: self.view.clone() };
            let full = FakeFull { full: self.full.clone(), raw: self.raw.clone() };
            Ok((full, ratatui::Terminal::new(screen).unwrap()))
        }

        fn size(&self) -> Box<dyn Fn() -> (u16, u16)> {
            let size = self.size;
            Box::new(move || size)
        }

        fn raw(&mut self) -> Result<FakeRaw, CliError> {
            assert!(!self.raw.replace(true), "raw mode was still on");
            assert!(!self.showings.is_empty(), "the keys showed again:\n{}", self.shown());
            Ok(FakeRaw(self.raw.clone()))
        }

        fn discard_typed(&mut self) {
            assert!(self.raw.get());
            self.typed.set(false);
            if let Some(next) = self.showings.front_mut() {
                next.early.clear();
            }
        }

        fn events(&mut self) -> Self::Events {
            self.typed.set(true);
            let Showing { early, keys } = self.showings.pop_front().unwrap();
            let view = self.view.clone();
            let typed = futures::stream::iter(early.into_iter().chain(keys));
            let typed = typed.filter_map(move |step| {
                let view = view.clone();
                async move {
                    let began = Instant::now();
                    let wait = async |what: &str| {
                        let shown = view.borrow().clone();
                        assert!(began.elapsed() < Duration::from_secs(20), "{what}:\n{shown}");
                        tokio::time::sleep(Duration::from_millis(2)).await;
                    };
                    match step {
                        Step::Press(event) => return Some(Ok(event)),
                        Step::Until(until) => {
                            while !view.borrow().contains(until) {
                                wait(until).await;
                            }
                        }
                        Step::Sent(server, count) => {
                            while sent(&server).await < count {
                                wait(&format!("{count} requests")).await;
                            }
                        }
                    }
                    None
                }
            });
            typed
                .chain(futures::stream::once(async { panic!("one more key wanted") }))
                .boxed_local()
        }

        async fn cancel(&mut self) -> LocalBoxFuture<'static, ()> {
            match self.cancels.pop_front() {
                Some(true) => std::future::ready(()).boxed_local(),
                _ => std::future::pending().boxed_local(),
            }
        }
    }

    /// The app that `o` opens: it takes note of what it was started on.
    #[derive(Default)]
    struct FakeApp {
        started: Vec<StartAt>,
        /// With what error, one with a cause of two lines.
        fails: Option<Fails>,
        /// The [`Fake`]'s, all of which must be off when it starts.
        raw: Rc<Cell<bool>>,
        full: Rc<Cell<bool>>,
        typed: Rc<Cell<bool>>,
    }

    thread_local! {
        /// The one of the test on this thread: [`OpenApp`] can hold nothing.
        static APP: RefCell<FakeApp> = RefCell::default();
    }

    fn open_app(start: StartAt) -> Pin<Box<dyn Future<Output = Result<(), AppError>>>> {
        Box::pin(async {
            APP.with_borrow_mut(|app| {
                assert!(!app.raw.get() && !app.full.get(), "the terminal was still the view's");
                assert!(!app.typed.get(), "the app would read what was typed for the view");
                app.started.push(start);
                let why = anyhow::anyhow!("no oldsecret\nat all").context("it broke");
                app.fails.map_or(Ok(()), |error| Err(error(why)))
            })
        })
    }

    /// What the app was started on since the last [`at`] began.
    fn started() -> Vec<StartAt> {
        APP.with_borrow_mut(|app| std::mem::take(&mut app.started))
    }

    /// Runs the keys, with a clipboard that writes to the file it gives back.
    async fn at(ran: Ran, term: &mut Fake) -> (ExitCode, tempfile::NamedTempFile) {
        let Ran { triage, printed, size } = ran;
        (term.printed, term.size) = (printed, size);
        let copied = tempfile::NamedTempFile::new().unwrap();
        let cmd = format!("cat > '{}'", copied.path().display());
        APP.set(FakeApp {
            started: Vec::new(),
            fails: term.app_fails,
            raw: term.raw.clone(),
            full: term.full.clone(),
            typed: term.typed.clone(),
        });
        let clipboard = Clipboard::new_for_test(Some(cmd), 65536);
        let code = at_keys(triage, term, clipboard, open_app).await;
        assert!(!term.raw.get(), "raw mode is off however it ends");
        assert!(!term.full.get(), "the view is gone however it ends");
        assert!(term.showings.is_empty(), "the keys didn't show again:\n{}", term.shown());
        (code, copied)
    }

    /// What wipes the line of keys.
    fn wiped() -> String {
        let mut buf = Vec::new();
        wipe(&mut buf, 1);
        String::from_utf8(buf).unwrap()
    }

    /// Triage spec K1, I2, I3. `--plain`, `--json`, a pipe and a compare run
    /// never get here: only the ordinary live run asks. What the keys are for
    /// is kept whenever they may show, or there would be nothing to show.
    #[test]
    fn the_keys_follow_a_finished_run_with_something_to_look_at() {
        let report = |statuses: &[u16], cancelled: bool| {
            let results: Vec<SuiteResult> = statuses
                .iter()
                .map(|s| SuiteResult { status: Some(*s), ..SuiteResult::blank("main/a".into()) })
                .collect();
            SuiteReport {
                environment: None,
                space: None,
                named: false,
                jobs: 1,
                totals: Totals::of(&results, 0),
                results,
                warnings: Vec::new(),
                output_file: None,
                write_failed: false,
                cancelled,
                error_lines: None,
                columns: Columns::default(),
            }
        };
        #[rustfmt::skip]
        let table = [
            // stdin a terminal, statuses, cancelled, whether they show, and with `--inspect`
            (true,  &[200, 500][..], false, true,  true),
            (true,  &[200, 200][..], false, false, true),
            (true,  &[][..],         false, false, false),
            (true,  &[200, 500][..], true,  false, false),
            (false, &[200, 500][..], false, false, false),
            (false, &[200, 200][..], false, false, false),
            (false, &[200, 500][..], true,  false, false),
        ];
        for (stdin_tty, statuses, cancelled, shows, inspected) in table {
            let case = format!("{stdin_tty} {statuses:?} {cancelled}");
            let report = report(statuses, cancelled);
            assert_eq!(follows(keeps(stdin_tty, false), &report), shows, "{case}");
            assert_eq!(follows(keeps(stdin_tty, true), &report), inspected, "{case}");
        }
        assert!(keeps(true, false) == Keep::Failures && keeps(true, true) == Keep::All);
        assert!(keeps(false, false) == Keep::Nothing && keeps(false, true) == Keep::Nothing);
        // `-o` failed and nothing else: there is nothing to copy or resend.
        let mut unwritten = report(&[200], false);
        unwritten.note_write_failure("no".into());
        assert!(!follows(Keep::Failures, &unwritten));
    }

    #[test]
    fn the_line_fits_the_terminal() {
        let line = |note: Option<&str>, cols: usize| paint(&key_line(note, &KEYS, cols), false);
        assert_eq!(line(None, 80), LINE);
        assert_eq!(line(None, 57), LINE);
        assert_eq!(line(None, 20), "enter look · c copy ");
        assert_eq!(line(Some("copied"), 80), "copied");
        assert_eq!(line(Some("could not copy: no luck"), 16), "could not copy:…");
        assert_eq!(line(Some("a\x1b[2J\tb"), 80), "a?[2J?b");
    }

    /// Triage spec K2.
    #[test]
    fn keys_are_read_as_the_line_says() {
        let plain = |code: KeyCode| key_of(KeyEvent::from(code));
        assert_eq!(plain(KeyCode::Enter), Key::Look);
        assert_eq!(plain(KeyCode::Char('c')), Key::Copy);
        assert_eq!(plain(KeyCode::Char('r')), Key::Resend);
        assert_eq!(plain(KeyCode::Char('q')), Key::Quit);
        assert_eq!(plain(KeyCode::Esc), Key::Quit);
        assert_eq!(plain(KeyCode::Char('x')), Key::Other);
        let ctrl = |c: char| key_of(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
        assert_eq!(ctrl('c'), Key::Quit);
        assert_eq!(ctrl('r'), Key::Other);
    }

    /// Triage spec K3, K4, K5: quitting leaves nothing of the line behind; a
    /// resend sends only what failed, after which the keys stand for what
    /// still fails, and the exit status goes by that.
    #[tokio::test]
    async fn resending_goes_on_until_nothing_fails() {
        let server = MockServer::start().await;
        answer(&server, "a", &[status(500), status(200)]).await;
        answer(&server, "b", &[status(500), status(404), status(200)]).await;
        let dir = project(&server.uri());

        let mut term = Fake::new([keys("q")]);
        let (code, _) = at(ran(dir.path()).await, &mut term).await;
        assert_eq!(code, ExitCode::from(FAILED));
        assert_eq!(term.shown(), format!("\r\x1b[2K{LINE}\r\n{}", wiped()));
        assert_eq!(sent(&server).await, 2);

        // a passes now, so this resend is of b alone.
        let mut term = Fake::new([keys("r")]);
        let (code, _) = at(ran(dir.path()).await, &mut term).await;
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(sent(&server).await, 5);
        let shown = term.shown();
        assert!(shown.starts_with(&format!("\r\x1b[2K{LINE}\r\n{}", wiped())), "{shown:?}");
        assert!(shown.contains("2 requests · 2 passed · 0 failed"), "{shown:?}");
    }

    const HEAD: &str = "postui suite env dev space all · 2 requests · 2 at a time";
    const PASS_A: &str = "✓ GET a 200 _ ms 0 B http://x/a";
    const PASS_B: &str = "✓ GET b 200 _ ms 0 B http://x/b";
    /// A new table in which both passed, after its blank line.
    const ALL_PASS: [&str; 10] = [
        "",
        HEAD,
        "",
        "main",
        PASS_A,
        PASS_B,
        "",
        "total _ ms",
        "",
        "OK 2 requests · 2 passed · 0 failed · _ ms",
    ];

    /// One in which a answered 500 with `said`, and b passed.
    fn a_fails(said: &'static str) -> [&'static str; 11] {
        let fail = "✗ GET a 500 _ ms 4 B http://x/a";
        let (total, end) = ("total of 1 _ ms", "FAIL 2 requests · 1 passed · 1 failed · _ ms");
        ["", HEAD, "", "main", fail, said, PASS_B, "", total, "", end]
    }

    /// Triage spec T1, T2, T4, by each way out of the view, and `r` at the
    /// line of keys: one whole table with the new result, below the run's own,
    /// on a screen that has room for it and on one that hasn't.
    #[tokio::test]
    async fn a_resend_prints_a_new_table() {
        for leave in ["^", "q", "!", "r"] {
            for (passes, rows) in [(true, 24), (false, 24), (true, 8), (false, 8)] {
                let server = MockServer::start().await;
                let then = if passes { status(200) } else { status(500).set_body_string("two!") };
                answer(&server, "a", &[status(500).set_body_string("one!"), then]).await;
                answer(&server, "b", &[status(200)]).await;
                let dir = project(&server.uri());
                let landed = if passes { "✓ 200  a" } else { "│ two!" };
                let view = steps(vec![press('r'), Step::Until(landed)], leave);
                let showings = if leave == "r" { vec![keys("r")] } else { vec![keys("\n"), view] };
                // Ctrl+C is out of postui, and so is the last that passed.
                let quits = passes || leave == "!";
                let after = (!quits).then(|| keys("q"));
                let mut term = Fake::new(showings.into_iter().chain(after));
                at(ran_on((80, rows), dir.path(), vec![], None, None).await, &mut term).await;
                assert_eq!(term.terminal(&server, b""), a_fails("one!")[1..]);
                let fails = a_fails("two!");
                let want = if passes { &ALL_PASS[..] } else { &fails };
                assert_eq!(term.below(&server), want, "{leave:?} {passes} {rows}");
            }
        }
    }

    /// The line of keys while nothing fails.
    const NONE_FAIL_LINE: &str = "enter look · q quit";

    /// Triage spec I2, I6, I7, I8: after a run that all passed the keys show
    /// until the user quits, without those for failures, which do nothing. A
    /// request that passed can be opened in the app and copied, and nothing
    /// is sent for it.
    #[tokio::test]
    async fn a_run_that_passed_can_be_looked_through() {
        let server = MockServer::start().await;
        answer(&server, "a", &[status(200).set_body_string("fine a")]).await;
        answer(&server, "b", &[status(200).set_body_string("fine b oldsecret")]).await;
        let dir = project(&server.uri());

        let mut term = Fake::new([keys("crq")]);
        let (code, copied) = at(inspected(dir.path(), None).await, &mut term).await;
        assert_eq!(code, ExitCode::SUCCESS);
        let line = format!("{NONE_FAIL_LINE}\r\n{}", wiped());
        assert_eq!(term.shown(), format!("\r\x1b[2K{}", line.repeat(3)));
        assert_eq!(std::fs::read_to_string(copied.path()).unwrap(), "");

        let seen = vec![
            Step::Until(" 0 of 2 failed "),
            Step::Until("▌✓ 200  a"),
            Step::Until("│ fine a"),
            press('j'),
            Step::Until("│ fine b ●●●●●●"),
            press('c'),
            Step::Until(" copied"),
        ];
        let back = vec![Step::Until("▌✓ 200  b")];
        let mut term = Fake::new([keys("\n"), steps(seen, "o"), steps(back, "^"), keys("q")]);
        let (code, copied) = at(inspected(dir.path(), None).await, &mut term).await;
        assert_eq!(code, ExitCode::SUCCESS);
        let copied = std::fs::read_to_string(copied.path()).unwrap();
        assert!(copied.contains("\n200 OK\nrequest: main/b\n"), "{copied}");
        assert!(copied.contains(&format!("\n\nfine b {SECRET_MASK}\n\nRun it again:\n")));
        assert!(!copied.contains("fine a") && !copied.contains("--inspect"), "{copied}");
        let started = started();
        let [start] = &started[..] else { panic!("{}", started.len()) };
        assert_eq!(start.request, "main/b");
        let response = start.outcome.as_ref().unwrap();
        assert_eq!((response.status, response.body.as_str()), (200, "fine b oldsecret"));
        // The two runs' own, and no table without a resend.
        assert_eq!(sent(&server).await, 4);
        assert!(term.below(&server).is_empty(), "{:#?}", term.below(&server));
    }

    /// Triage spec I4, I7: the view lists every request and starts on the
    /// first failure. `r` on the line of keys sends the failures only, after
    /// which the keys are there still.
    #[tokio::test]
    async fn the_view_starts_on_the_first_failure() {
        let server = MockServer::start().await;
        answer(&server, "a", &[status(200)]).await;
        answer(&server, "b", &[status(500), status(200)]).await;
        let dir = project(&server.uri());
        let listed = vec![
            Step::Until(" 1 of 2 failed "),
            Step::Until(" ✓ 200  a"),
            Step::Until("▌  500  b"),
        ];
        let after = vec![Step::Until(" 0 of 2 failed "), Step::Until("▌✓ 200  a")];
        let mut term = Fake::new([
            keys("\n"),
            steps(listed, "^"),
            keys("r"),
            keys("\n"),
            steps(after, "^"),
            keys("q"),
        ]);
        let (code, _) = at(inspected(dir.path(), None).await, &mut term).await;
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(sent(&server).await, 3);
        assert_eq!(term.below(&server), ALL_PASS);
        let shown = term.shown();
        assert_eq!(shown.matches(LINE).count(), 2, "{shown:?}");
        assert_eq!(shown.matches(NONE_FAIL_LINE).count(), 2, "{shown:?}");
    }

    /// Triage spec I6, I8: a request that passed is sent again. One that
    /// passes again keeps its new response; one that now fails is a failure in
    /// the table, the file, the keys, their copy and the status.
    #[tokio::test]
    async fn a_request_that_passed_can_fail_on_a_resend() {
        let server = MockServer::start().await;
        let fine = status(200).set_body_string("fine");
        let failed = status(500).set_body_string("two!");
        answer(&server, "a", &[status(200), fine, failed]).await;
        answer(&server, "b", &[status(200)]).await;
        let dir = project(&server.uri());
        let file = dir.path().join("report.txt");
        let passes = vec![press('r'), Step::Until("│ fine")];
        let fails = vec![press('r'), Step::Until("▌  500  a"), Step::Until("│ two!")];
        let mut term = Fake::new([keys("\n"), steps([passes, fails].concat(), "^"), keys("cq")]);
        let ran = inspected(dir.path(), Some(file.clone())).await;
        let (code, copied) = at(ran, &mut term).await;
        assert_eq!(code, ExitCode::from(FAILED));
        assert_eq!(sent(&server).await, 4);
        let below = term.below(&server);
        assert_eq!(below[..11], a_fails("two!"));
        assert!(below[11].starts_with("written to "), "{below:#?}");
        assert!(file_text(&file).contains("2 requests, 1 passed, 1 failed"));
        assert!(term.shown().contains(LINE), "{:?}", term.shown());
        let copied = std::fs::read_to_string(copied.path()).unwrap();
        assert!(copied.contains("\n\ntwo!\n") && !copied.contains("main/b"), "{copied}");
    }

    /// Triage spec I1, T9: a request that passed, not sent again, hides a
    /// secret a resend brought: in the view, in a check's value that was cut
    /// in it, in the new table and in the file.
    #[tokio::test]
    async fn a_passed_request_hides_a_new_secret() {
        let server = MockServer::start().await;
        answer(&server, "a", &[status(200).set_body_string("is newsecret now")]).await;
        answer(&server, "b", &[status(200)]).await;
        let dir = project(&server.uri());
        let url = "method = \"GET\"\nurl = \"{{base}}/a?key=newsecret\"\n";
        put_file(dir.path(), "requests/main/a.toml", url);
        let file = dir.path().join("report.txt");
        let ran = inspected(dir.path(), Some(file.clone())).await;
        put_file(dir.path(), ".postui/secrets.toml", "[dev]\ntoken = \"newsecret\"\n");
        let seen = vec![
            Step::Until("│ is newsecret now"),
            press('j'),
            press('r'),
            Step::Until("esc stop"),
            Step::Until("esc back"),
            press('k'),
            Step::Until("│ is ●●●●●● now"),
            press('c'),
            Step::Until(" copied"),
        ];
        let mut term = Fake::new([keys("\n"), steps(seen, "!")]);
        let (_, copied) = at(ran, &mut term).await;
        let table = term.below(&server).join("\n");
        let copied = std::fs::read_to_string(copied.path()).unwrap();
        for text in [table, copied, file_text(&file)] {
            assert!(text.contains(&format!("?key={SECRET_MASK}")), "{text}");
            assert!(!text.contains("newsecret"), "{text}");
        }
    }

    /// Triage spec T1, T4: a second resend has a table of its own below the
    /// first's, and a look without a resend, or one in the app, has none.
    #[tokio::test]
    async fn only_a_resend_prints_a_table() {
        let server = MockServer::start().await;
        let failed = |said| status(500).set_body_string(said);
        answer(&server, "a", &[failed("one!"), failed("two!"), status(200)]).await;
        answer(&server, "b", &[status(200)]).await;
        let dir = project(&server.uri());
        let look = || [keys("\n"), keys("o"), keys("^")];
        let showings = look().into_iter().chain([keys("r")]).chain(look()).chain([keys("r")]);
        let mut term = Fake::new(showings);
        at(ran(dir.path()).await, &mut term).await;
        assert_eq!(term.below(&server), [&a_fails("two!")[..], &ALL_PASS].concat());
    }

    /// `-o`'s file: everything it says, its times as `_`.
    fn file_text(file: &Path) -> String {
        let text = std::fs::read_to_string(file).unwrap();
        let words = |line: &str| {
            let words: Vec<&str> = line.split_whitespace().collect();
            let timed = |at: usize| words.get(at + 1).is_some_and(|w| w.starts_with("ms"));
            let word = |at: usize| if timed(at) { "_" } else { words[at] };
            (0..words.len()).map(word).collect::<Vec<_>>().join(" ")
        };
        text.lines().map(words).collect::<Vec<_>>().join("\n")
    }

    /// Triage spec F1, T5: after a resend the file has the whole run as it
    /// stands, and the table says where it is; without one it isn't touched.
    #[tokio::test]
    async fn a_resend_writes_the_file_again() {
        let slow = || status(200).set_delay(Duration::from_secs(50));
        let failed = |said| status(500).set_body_string(said);
        let view = || vec![press('r'), Step::Until("✓ 200  a")];
        #[rustfmt::skip]
        let table = [
            // what a and b answer second, the keys, stopped, what the file has then
            (status(200),    status(200),    vec![keys("r")],                       false, Some(["200", "200", "2 requests, 2 passed, 0 failed"])),
            (status(200),    failed("two!"), vec![keys("r"), keys("q")],            false, Some(["200", "two!", "2 requests, 1 passed, 1 failed"])),
            (slow(),         slow(),         vec![keys("r"), keys("q")],            true,  Some(["500", "one!", "2 requests, 0 passed, 2 failed"])),
            (status(200),    slow(),         vec![keys("\n"), steps(view(), "q"), keys("q")], false, Some(["200", "one!", "2 requests, 1 passed, 1 failed"])),
            (slow(),         slow(),         vec![keys("\n"), keys("^"), keys("q")], false, None),
        ];
        for (a, b, showings, stopped, want) in table {
            let server = MockServer::start().await;
            answer(&server, "a", &[failed("one!"), a]).await;
            answer(&server, "b", &[failed("one!"), b]).await;
            let dir = project(&server.uri());
            let file = dir.path().join("report.txt");
            // Wide enough for the file's path to stay on one line.
            let ran = ran_on((250, 24), dir.path(), vec![], None, Some(file.clone())).await;
            let first = file_text(&file);
            assert!(first.contains("2 requests, 0 passed, 2 failed"), "{first}");
            std::fs::write(&file, format!("{first}\nuntouched")).unwrap();
            let mut term = Fake::new(showings);
            term.cancels.push_back(stopped);
            at(ran, &mut term).await;
            let now = file_text(&file);
            let Some([of_a, of_b, totals]) = want else {
                assert!(now.ends_with("untouched"), "{now}");
                continue;
            };
            assert!(!now.contains("untouched") && now.contains(totals), "{now}");
            let rows: Vec<&str> = now.lines().skip(1).collect();
            assert!(rows[0].starts_with(&format!("{of_a} _ ms GET main/a ")), "{now}");
            assert!(now.contains(of_b), "{now}");
            let shown = term.below(&server);
            assert_eq!(*shown.last().unwrap(), format!("written to {}", file.display()));
        }
    }

    /// Triage spec F1, T6: a request that is gone is in the file as it is in
    /// the table, even if the resend that found it gone was stopped before it
    /// had another result.
    #[tokio::test]
    async fn the_file_agrees_with_the_table_on_a_deleted_request() {
        let server = MockServer::start().await;
        let slow = status(200).set_delay(Duration::from_secs(50));
        answer(&server, "a", &[status(500)]).await;
        answer(&server, "b", &[status(500), slow]).await;
        let dir = project(&server.uri());
        let file = dir.path().join("report.txt");
        let ran = ran_on((80, 24), dir.path(), vec![], None, Some(file.clone())).await;
        std::fs::remove_file(dir.path().join("requests/main/a.toml")).unwrap();
        let mut term = Fake::new([keys("r"), keys("q")]);
        term.cancels.push_back(true);
        at(ran, &mut term).await;
        let gone = "no request \"main/a\"";
        for text in [term.below(&server).join("\n"), file_text(&file)] {
            assert_eq!(text.matches(gone).count(), 1, "{text}");
        }
    }

    /// Triage spec F2, K5: the last write is the one that counts.
    #[tokio::test]
    async fn the_status_goes_by_the_last_write() {
        let server = MockServer::start().await;
        answer(&server, "a", &[status(500), status(500), status(500), status(200)]).await;
        answer(&server, "b", &[status(200)]).await;
        let dir = project(&server.uri());
        let folder = dir.path().join("reports");
        let file = folder.join("report.txt");

        // There is no such folder; then there is.
        let ran = ran_on((80, 24), dir.path(), vec![], None, Some(file.clone())).await;
        let mut term = Fake::new([keys("r"), keys("q")]);
        at(ran, &mut term).await;
        let shown = term.below(&server);
        let why = shown.iter().filter(|l| l.starts_with("could not write")).count();
        assert_eq!((why, shown.iter().filter(|l| *l == "warnings").count()), (1, 1), "{shown:#?}");

        let mut ran = ran_on((80, 24), dir.path(), vec![], None, Some(file.clone())).await;
        std::fs::create_dir(&folder).unwrap();
        async fn send_a(triage: &mut Triage) {
            let ready = triage.start(&["main/a".into()]).unwrap();
            let done = ready.send(&mut Quiet, std::future::pending()).await;
            assert!(done.report.results[0].passed());
            triage.landed(done);
        }
        send_a(&mut ran.triage).await;
        assert_eq!(ran.triage.status(), ExitCode::from(FAILED));
        let (report, _) = ran.triage.whole();
        assert!(report.warnings.is_empty());
        assert_eq!(ran.triage.status(), ExitCode::SUCCESS);
        assert!(file_text(&file).contains("2 requests, 2 passed, 0 failed"));

        // A good one, then a failed one.
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        send_a(&mut ran.triage).await;
        let (report, _) = ran.triage.whole();
        assert_eq!(report.warnings.len(), 1);
        assert_eq!(report.status(), ExitCode::from(FAILED));
        assert_eq!(ran.triage.status(), ExitCode::from(FAILED));
    }

    /// Triage spec T8: a warning is in the new table and the file once, and
    /// gone once what it is about was dealt with: one of a request, whose
    /// param overrides the URL's, and one of the project, which has a request
    /// outside every space.
    #[tokio::test]
    async fn a_resend_replaces_the_warnings() {
        let twice = "method = \"GET\"\nurl = \"{{base}}/a?q=1\"\n\n[params]\nq = \"2\"\n";
        let once = "method = \"GET\"\nurl = \"{{base}}/a\"\n";
        let (of_a, loose) = ("requests/main/a.toml", "requests/loose.toml");
        #[rustfmt::skip]
        let table = [
            // the file, what it has when a is sent again, what its warning says, how many there are then
            (of_a,  Some(twice), "main/a: ", 1),
            (of_a,  Some(once),  "main/a: ", 0),
            (loose, Some(twice), loose,      1),
            (loose, None,        loose,      0),
        ];
        for (file, now, says, left) in table {
            for viewed in [true, false] {
                let server = MockServer::start().await;
                answer(&server, "a", &[status(500), status(200)]).await;
                answer(&server, "b", &[status(200)]).await;
                let dir = project(&server.uri());
                put_file(dir.path(), file, twice);
                let report = dir.path().join("report.txt");
                let ran = ran_on((80, 24), dir.path(), vec![], None, Some(report.clone())).await;
                let warned = file_text(&report);
                let (_, warnings) = warned.split_once("\nwarnings\n").expect(&warned);
                assert!(warnings.contains(says), "{warned}");

                match now {
                    Some(now) => put_file(dir.path(), file, now),
                    None => std::fs::remove_file(dir.path().join(file)).unwrap(),
                }
                let view = steps(vec![press('r'), Step::Until("✓ 200")], "^");
                let shown = if viewed { vec![keys("\n"), view] } else { vec![keys("r")] };
                let mut term = Fake::new(shown);
                at(ran, &mut term).await;
                for text in [term.below(&server).join("\n"), file_text(&report)] {
                    assert!(text.contains("2 passed"), "{text}");
                    assert_eq!(text.matches("\nwarnings\n").count(), left, "{text}");
                    assert_eq!(text.matches(says).count(), left, "{text}");
                }
            }
        }
    }

    /// Triage spec F4: a pipe or a device has the first report and no other:
    /// nobody may be reading the pipe any more.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_pipe_is_written_once() {
        for device in [true, false] {
            let server = MockServer::start().await;
            answer(&server, "a", &[status(500).set_body_string("one!"), status(200)]).await;
            answer(&server, "b", &[status(200)]).await;
            let dir = project(&server.uri());
            let pipe = dir.path().join("pipe");
            let (send, reports) = std::sync::mpsc::channel();
            let file = if device {
                PathBuf::from("/dev/null")
            } else {
                let made = std::process::Command::new("mkfifo").arg(&pipe).status().unwrap();
                assert!(made.success());
                let from = pipe.clone();
                // It reads on, so a second write shows up here and doesn't
                // hang the test.
                std::thread::spawn(move || {
                    while send.send(std::fs::read_to_string(&from).unwrap()).is_ok() {}
                });
                pipe
            };
            let ran = ran_on((80, 24), dir.path(), vec![], None, Some(file)).await;
            if !device {
                let first = reports.recv_timeout(Duration::from_secs(20)).unwrap();
                assert!(first.contains("2 requests, 1 passed, 1 failed"), "{first}");
            }
            let mut term = Fake::new([keys("r")]);
            assert_eq!(at(ran, &mut term).await.0, ExitCode::SUCCESS);
            assert!(reports.try_recv().is_err());
            // The new results went nowhere, so it doesn't say they did.
            assert_eq!(term.below(&server), ALL_PASS);
        }
    }

    #[tokio::test]
    async fn a_request_that_fails_again_can_be_quit_on() {
        let server = MockServer::start().await;
        answer(&server, "a", &[status(500), status(200)]).await;
        answer(&server, "b", &[status(500)]).await;
        let dir = project(&server.uri());
        let mut term = Fake::new([keys("r"), keys("r"), keys("q")]);
        let (code, _) = at(ran(dir.path()).await, &mut term).await;
        assert_eq!(code, ExitCode::from(FAILED));
        // Both, both, then only the one that still failed.
        assert_eq!(sent(&server).await, 5);
    }

    /// Triage spec K4, T5: a request the stopped resend didn't finish keeps
    /// its earlier result, in the new table too, and the keys come back.
    #[tokio::test]
    async fn ctrl_c_stops_a_resend_and_keeps_the_earlier_results() {
        let server = MockServer::start().await;
        let slow = status(200).set_delay(Duration::from_secs(50));
        for name in ["a", "b"] {
            let first = status(500).set_body_string(format!("first {name}"));
            answer(&server, name, &[first, slow.clone()]).await;
        }
        let dir = project(&server.uri());
        let mut term = Fake::new([keys("r"), keys("cq")]);
        term.cancels.push_back(true);
        let (code, copied) = at(ran(dir.path()).await, &mut term).await;
        assert_eq!(code, ExitCode::from(FAILED));
        assert_eq!(term.below(&server)[1..], term.terminal(&server, b""));
        let copied = std::fs::read_to_string(copied.path()).unwrap();
        assert!(copied.contains("\n\nfirst a\n") && copied.contains("\n\nfirst b\n"), "{copied}");
    }

    /// Triage spec K5: a file that still can't be written fails the run,
    /// whatever the resends do.
    #[tokio::test]
    async fn an_unwritten_file_fails_the_run_whatever_the_resends_do() {
        let server = MockServer::start().await;
        answer(&server, "a", &[status(500), status(500), status(200)]).await;
        answer(&server, "b", &[status(200)]).await;
        let dir = project(&server.uri());
        let file = Some(dir.path().join("no/such/report.txt"));
        let ran = ran_on((80, 24), dir.path(), vec![], None, file).await;
        let mut term = Fake::new([keys("r"), keys("r")]);
        assert_eq!(at(ran, &mut term).await.0, ExitCode::from(FAILED));
        assert_eq!(sent(&server).await, 4);
        let shown = term.below(&server);
        let end = "FAIL 2 requests · 2 passed · 0 failed · _ ms".to_string();
        assert!(shown.contains(&end), "{shown:#?}");
    }

    /// Review focus 2 of the plan: a request that is gone stays, with that as
    /// its error, and the others are sent.
    #[tokio::test]
    async fn a_deleted_request_stays_and_the_others_are_sent() {
        let server = MockServer::start().await;
        answer(&server, "a", &[status(500)]).await;
        answer(&server, "b", &[status(500), status(200)]).await;
        let dir = project(&server.uri());
        let triage = ran(dir.path()).await;
        std::fs::remove_file(dir.path().join("requests/main/a.toml")).unwrap();
        let mut term = Fake::new([keys("r"), keys("cq")]);
        let (code, copied) = at(triage, &mut term).await;
        assert_eq!(code, ExitCode::from(FAILED));
        assert_eq!(sent(&server).await, 3);
        // It keeps its row (T6).
        let gone = "! GET a no request \"main/a\"";
        let end = "FAIL 2 requests · 1 passed · 1 failed · _ ms";
        let want = ["", HEAD, "", "main", gone, PASS_B, "", "total of 1 _ ms", "", end];
        assert_eq!(term.below(&server), want);
        let shown = term.shown();
        // Why the keys are still there.
        assert!(
            shown.contains("\r\x1b[2Kcould not resend: no request \"main/a\"\r\n"),
            "{shown:?}"
        );
        let copied = std::fs::read_to_string(copied.path()).unwrap();
        assert!(copied.starts_with("no request \"main/a\"\nrequest: main/a\nfile: "), "{copied}");
        assert!(!copied.contains("main/b") && !copied.contains("Run it again"), "{copied}");
    }

    /// With all of them gone nothing is sent: no name at all would be the
    /// whole project.
    #[tokio::test]
    async fn nothing_is_sent_when_every_failure_is_deleted() {
        let server = MockServer::start().await;
        answer(&server, "a", &[status(500)]).await;
        answer(&server, "b", &[status(200)]).await;
        let dir = project(&server.uri());
        let triage = ran(dir.path()).await;
        std::fs::remove_file(dir.path().join("requests/main/a.toml")).unwrap();
        assert_eq!(triage.again.command(&["main/a".into()], &triage.mask), None);
        let mut term = Fake::new([keys("rq")]);
        assert_eq!(at(triage, &mut term).await.0, ExitCode::from(FAILED));
        assert_eq!(sent(&server).await, 2);
        assert!(term.shown().contains("could not resend: no request \"main/a\"\r\n"));
        assert!(term.below(&server).is_empty(), "{:#?}", term.below(&server));
    }

    /// The copied command names the requests that are left, as a resend
    /// sends them.
    #[tokio::test]
    async fn the_copied_command_leaves_out_a_deleted_request() {
        let server = MockServer::start().await;
        for name in ["a", "b"] {
            answer(&server, name, &[status(500)]).await;
        }
        let dir = project(&server.uri());
        let triage = ran(dir.path()).await;
        std::fs::remove_file(dir.path().join("requests/main/a.toml")).unwrap();
        let (_, copied) = at(triage, &mut Fake::new([keys("cq")])).await;
        let copied = std::fs::read_to_string(copied.path()).unwrap();
        assert!(copied.contains("\nrequest: main/a\n"), "{copied}");
        assert!(copied.contains(" suite main/b -p "), "{copied}");
    }

    /// Review focus 3 of the plan: a resend that can't start says why and
    /// changes nothing. The next key puts the line of keys back.
    #[tokio::test]
    async fn a_resend_that_cannot_start_says_why() {
        let server = MockServer::start().await;
        for name in ["a", "b"] {
            answer(&server, name, &[status(500).set_body_string("no luck")]).await;
        }
        let dir = project(&server.uri());
        let triage = ran(dir.path()).await;
        put_file(dir.path(), "environments/dev.toml", "nope = [");
        let mut term = Fake::new([keys("rxcq")]);
        let (code, copied) = at(triage, &mut term).await;
        assert_eq!(code, ExitCode::from(FAILED));
        assert_eq!(sent(&server).await, 2);
        let shown = term.shown();
        let lines: Vec<&str> = shown.split(&wiped()).collect();
        assert_eq!(lines.len(), 5, "{shown:?}");
        assert!(lines[1].starts_with("could not resend: environments/dev.toml: "), "{shown:?}");
        assert_eq!(lines[2], format!("{LINE}\r\n"));
        assert_eq!(lines[3], "copied\r\n");
        let copied = std::fs::read_to_string(copied.path()).unwrap();
        assert_eq!(copied.matches("\n\nno luck").count(), 2, "{copied}");
    }

    /// Review focus 1 of the plan: what was typed while the suite ran, the
    /// first run or a resend, does nothing.
    #[tokio::test]
    async fn keys_typed_before_the_line_shows_do_nothing() {
        let server = MockServer::start().await;
        for name in ["a", "b"] {
            answer(&server, name, &[status(500)]).await;
        }
        let dir = project(&server.uri());
        let early = |early: &str, then: &str| Showing {
            early: early.chars().map(press).collect(),
            ..keys(then)
        };
        // Acted on, the first would quit at once, the second resend again.
        let mut term = Fake::new([early("q", "r"), early("r", "q")]);
        at(ran(dir.path()).await, &mut term).await;
        assert_eq!(sent(&server).await, 4);
    }

    /// Triage spec K6: another environment picked in the app since changes
    /// nothing.
    #[tokio::test]
    async fn a_resend_goes_where_the_run_went() {
        let server = MockServer::start().await;
        for name in ["a", "b"] {
            answer(&server, name, &[status(500), status(200)]).await;
        }
        let dir = project(&server.uri());
        let triage = ran(dir.path()).await;
        put_file(dir.path(), ".postui/state.toml", "environment = \"other\"\n");
        let (code, _) = at(triage, &mut Fake::new([keys("r")])).await;
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(sent(&server).await, 4);
    }

    /// The anti-goal: with a secret changed between the run and a resend,
    /// neither value is shown, copied or in the file, whether the result is
    /// the resend's or, as when it was stopped, still the run's. The body
    /// held the new value before anything knew it for a secret.
    #[tokio::test]
    async fn a_secret_changed_before_a_resend_stays_hidden() {
        for stopped in [false, true] {
            let server = MockServer::start().await;
            let first = status(500).set_body_string("first: oldsecret");
            let second = status(500).set_body_string("second: oldsecret newsecret");
            let second = if stopped { second.set_delay(Duration::from_secs(50)) } else { second };
            for name in ["a", "b"] {
                answer(&server, name, &[first.clone(), second.clone()]).await;
            }
            let dir = project(&server.uri());
            let vars = vec![("auth".to_string(), "Bearer oldsecret".to_string())];
            let file = dir.path().join("report.txt");
            let ran = ran_on((80, 24), dir.path(), vars, None, Some(file.clone())).await;
            put_file(dir.path(), ".postui/secrets.toml", "[dev]\ntoken = \"newsecret\"\n");
            let mut term = Fake::new([keys("r"), keys("cq")]);
            term.cancels.push_back(stopped);
            let (_, copied) = at(ran, &mut term).await;
            let copied = std::fs::read_to_string(copied.path()).unwrap();
            assert!(copied.contains(if stopped { "first: ●" } else { "second: ●" }), "{copied}");
            for text in [copied, term.shown(), std::fs::read_to_string(&file).unwrap()] {
                assert!(!text.contains("oldsecret") && !text.contains("newsecret"), "{text}");
            }
        }
    }

    /// Triage spec T9: a row that wasn't sent again hides a secret the resend
    /// brought, in the new table and in the file.
    #[tokio::test]
    async fn a_row_not_sent_again_hides_the_new_secret() {
        let server = MockServer::start().await;
        answer(&server, "a", &[status(500), status(200)]).await;
        answer(&server, "b", &[status(500).set_body_string("is newsecret now")]).await;
        let dir = project(&server.uri());
        let file = dir.path().join("report.txt");
        let ran = ran_on((80, 24), dir.path(), vec![], None, Some(file.clone())).await;
        assert!(std::fs::read_to_string(&file).unwrap().contains("newsecret"));
        put_file(dir.path(), ".postui/secrets.toml", "[dev]\ntoken = \"newsecret\"\n");
        let view = steps(vec![press('r'), Step::Until("✓ 200  a")], "!");
        let mut term = Fake::new([keys("\n"), view]);
        at(ran, &mut term).await;
        for text in [term.below(&server).join("\n"), std::fs::read_to_string(&file).unwrap()] {
            assert!(text.contains(&format!("is {SECRET_MASK} now")), "{text}");
            assert!(!text.contains("newsecret"), "{text}");
        }
    }

    /// Triage spec T9: so does a failed check there, though what it gave was
    /// cut in the middle of the secret when it came, or had an older secret in
    /// it hidden.
    #[tokio::test]
    async fn a_check_not_sent_again_hides_the_whole_new_secret() {
        let new = "newsecretvalue";
        let (value, error) = ("x".repeat(50), "x".repeat(35));
        #[rustfmt::skip]
        let table = [
            // the check, the new secret, what the server says, what the run shows of it, what the new table does
            (".msg",            new,              format!("{value}{new}"),         "newsecre…",   format!("gave \"{value}{SECRET_MASK}\"")),
            (".msg | fromjson", new,              format!("{error}{new}"),         "newsecre…",   format!("{error}{SECRET_MASK}")),
            (".msg",            "oldsecret-prod", "is oldsecret-prod now".into(),  "●●●●●●-prod", format!("gave \"is {SECRET_MASK} now\"")),
        ];
        for (filter, secret, says, part, line) in table {
            let server = MockServer::start().await;
            answer(&server, "a", &[status(500), status(200)]).await;
            let body = format!("{{\"msg\": \"{says}\"}}");
            answer(&server, "b", &[status(200).set_body_string(body)]).await;
            let dir = project(&server.uri());
            let url = format!("{{{{base}}}}/b?key={secret}");
            let b = format!("method = \"GET\"\nurl = \"{url}\"\n\n[checks]\njq = [\"{filter}\"]\n");
            put_file(dir.path(), "requests/main/b.toml", &b);
            let file = dir.path().join("report.txt");
            let ran = ran_on((250, 24), dir.path(), vec![], None, Some(file.clone())).await;
            let first = std::fs::read_to_string(&file).unwrap();
            assert!(first.contains(part), "{part}: {first}");
            let secrets = format!("[dev]\ntoken = \"{secret}\"\n");
            put_file(dir.path(), ".postui/secrets.toml", &secrets);
            let view = steps(vec![press('r'), Step::Until("✓ 200  a")], "!");
            let mut term = Fake::new([keys("\n"), view]);
            at(ran, &mut term).await;
            for text in [term.below(&server).join("\n"), std::fs::read_to_string(&file).unwrap()] {
                assert!(text.contains(&line), "{line}: {text}");
                assert!(!text.contains(part) && !text.contains(secret), "{part}: {text}");
            }
        }
    }

    /// #374: a new secret that has the old one in it is hidden whole in the
    /// URL and the error of a request that wasn't sent again, however it
    /// ended: in the table, the file, the view and the copy.
    #[tokio::test]
    async fn a_request_not_sent_again_hides_the_whole_new_secret() {
        let server = MockServer::start().await;
        answer(&server, "a", &[status(500), status(200)]).await;
        answer(&server, "b", &[status(500)]).await;
        answer(&server, "c", &[status(200)]).await;
        let dir = project(&server.uri());
        for (name, url) in [
            ("b", "{{base}}/b?key=oldsecret-prod\""),
            ("c", "{{base}}/c?key=oldsecret-prod\""),
            ("broken", "?key=oldsecret-prod\" nope"),
            ("refused", "{{base}}/d?key=oldsecret-prod&x={{nope}}\""),
            // Its error ends with the URL.
            ("unanswered", "http://127.0.0.1:1/e?key=oldsecret-prod\""),
        ] {
            let request = format!("method = \"GET\"\nurl = \"{url}\n");
            put_file(dir.path(), &format!("requests/main/{name}.toml"), &request);
        }
        let file = dir.path().join("report.txt");
        let ran = ran_on((250, 24), dir.path(), vec![], None, Some(file.clone())).await;
        let first = std::fs::read_to_string(&file).unwrap();
        assert_eq!(first.matches(&format!("?key={SECRET_MASK}-prod")).count(), 6, "{first}");
        put_file(dir.path(), ".postui/secrets.toml", "[dev]\ntoken = \"oldsecret-prod\"\n");
        let looked = vec![
            press('r'),
            Step::Until("✓ 200  a"),
            press('j'),
            Step::Until("b?key=●●●●●●"),
            press('j'),
            press('j'),
            press('j'),
            Step::Until("e?key=●●●●●●"),
        ];
        let mut term = Fake::new([keys("\n"), steps(looked, "^"), keys("cq")]);
        let (_, copied) = at(ran, &mut term).await;

        let copied = std::fs::read_to_string(copied.path()).unwrap();
        let file = std::fs::read_to_string(&file).unwrap();
        let view = term.view.borrow().clone();
        // The table has why nothing came back in place of the URL.
        for (text, times) in
            [(copied, 5), (file, 6), (term.below(&server).join("\n"), 4), (view, 2)]
        {
            assert_eq!(text.matches(&format!("?key={SECRET_MASK}")).count(), times, "{text}");
            assert!(!text.contains("-prod"), "{text}");
        }
    }

    /// Triage spec T9: a new secret is nowhere in the new table, as in the
    /// file: not in the URL of the row that was sent, while it is and after,
    /// and not in one above it that wasn't.
    #[tokio::test]
    async fn no_row_of_the_table_shows_a_new_secret() {
        for (viewed, a) in [(false, 500), (true, 500), (false, 200), (true, 200)] {
            let server = MockServer::start().await;
            answer(&server, "a", &[status(a).set_body_string("is newsecret now")]).await;
            // Slow enough for its row to show that it is sent.
            let slow = status(200).set_delay(Duration::from_millis(200));
            answer(&server, "b", &[status(500), slow]).await;
            let dir = project(&server.uri());
            for name in ["a", "b"] {
                let url = format!("{{{{base}}}}/{name}?key=newsecret");
                let request = format!("method = \"GET\"\nurl = \"{url}\"\n");
                put_file(dir.path(), &format!("requests/main/{name}.toml"), &request);
            }
            let file = dir.path().join("report.txt");
            let ran = ran_on((80, 24), dir.path(), vec![], None, Some(file.clone())).await;
            put_file(dir.path(), ".postui/secrets.toml", "[dev]\ntoken = \"newsecret\"\n");
            let to_b = if a == 500 { vec![press('j')] } else { vec![] };
            let view = [to_b, vec![press('r'), Step::Until("✓ 200  b")]].concat();
            let first = if viewed { vec![keys("\n"), steps(view, "^")] } else { vec![keys("r")] };
            let mut term = Fake::new(first.into_iter().chain((a == 500).then(|| keys("q"))));
            at(ran, &mut term).await;

            let case = format!("viewed {viewed}, a gave {a}");
            assert!(!term.shown().contains("newsecret"), "{case}: {}", term.shown());
            for text in [term.below(&server).join("\n"), std::fs::read_to_string(&file).unwrap()] {
                assert!(!text.contains("newsecret"), "{case}: {text}");
                assert_eq!(text.matches(&format!("?key={SECRET_MASK}")).count(), 2, "{case}");
            }
        }
    }

    /// Triage spec T9, F1: a new secret alone has the table printed and the
    /// file written: when the resend that found it was stopped, and when
    /// there was only a deleted request to send, in the view or at the line of
    /// keys, which still says why nothing was sent.
    #[tokio::test]
    async fn a_new_secret_is_hidden_though_nothing_landed() {
        let gone = "could not resend: no request \"main/a\"";
        let stopped =
            vec![press('r'), Step::Until("esc stop"), press('^'), Step::Until("esc back")];
        let refused = vec![press('r'), Step::Until("could not resend: no request \"main/a\"")];
        #[rustfmt::skip]
        let table = [
            // whether a is deleted, the keys
            (false, vec![keys("\n"), steps(stopped, "^"), keys("q")]),
            (true,  vec![keys("\n"), steps(refused, "^"), keys("q")]),
            (true,  vec![keys("r"), keys("q")]),
        ];
        for (at_case, (deleted, showings)) in table.into_iter().enumerate() {
            let server = MockServer::start().await;
            let slow = status(200).set_delay(Duration::from_secs(50));
            let failed = status(500).set_body_string("is newsecret now");
            answer(&server, "a", &[failed, slow]).await;
            answer(&server, "b", &[status(200)]).await;
            let dir = project(&server.uri());
            let url = "method = \"GET\"\nurl = \"{{base}}/b?key=newsecret\"\n";
            put_file(dir.path(), "requests/main/b.toml", url);
            let file = dir.path().join("report.txt");
            let ran = ran_on((80, 24), dir.path(), vec![], None, Some(file.clone())).await;
            assert!(std::fs::read_to_string(&file).unwrap().contains("newsecret"));
            put_file(dir.path(), ".postui/secrets.toml", "[dev]\ntoken = \"newsecret\"\n");
            if deleted {
                std::fs::remove_file(dir.path().join("requests/main/a.toml")).unwrap();
            }
            let mut term = Fake::new(showings);
            at(ran, &mut term).await;

            let row = if deleted { "no request \"main/a\"" } else { "is ●●●●●● now" };
            for text in [term.below(&server).join("\n"), std::fs::read_to_string(&file).unwrap()] {
                assert!(!text.contains("newsecret"), "case {at_case}: {text}");
                assert!(text.contains(&format!("?key={SECRET_MASK}")), "case {at_case}: {text}");
                assert_eq!(text.matches(row).count(), 1, "case {at_case}: {text}");
            }
            let says = term.shown().contains(&format!("{gone}\r\n"));
            assert_eq!(says, at_case == 2, "{:?}", term.shown());
        }
    }

    /// Triage spec E7: a resend's live view shows as many lines of an error
    /// as the run's.
    #[tokio::test]
    async fn a_resend_shows_the_error_lines_asked_for() {
        let server = MockServer::start().await;
        answer(&server, "a", &[status(500).set_body_string("1\n2\n3\n4\n5")]).await;
        answer(&server, "b", &[status(200)]).await;
        let dir = project(&server.uri());
        for (error_lines, last) in [(None, "3…"), (Some(1), "1…"), (Some(0), "5")] {
            let triage = ran_with(dir.path(), vec![], error_lines).await;
            let mut term = Fake::new([keys("r"), keys("q")]);
            at(triage, &mut term).await;
            let shown = term.shown();
            let body = shown.lines().rfind(|l| l.starts_with("      ")).unwrap();
            assert_eq!(body.trim(), last, "{shown:?}");
        }
    }

    /// #379: a resend's new table, and `-o`'s file written again, have the
    /// run's columns, with `--inspect` (`q` ends that one) or without.
    #[tokio::test]
    async fn a_resend_keeps_the_columns() {
        let usual = (Columns::default(), "✓ GET a 200 _ ms 0 B", "GET main/a 0 bytes");
        let url = (Columns::parse("url").unwrap(), "✓ a 200 http://x/a", "200 main/a http://x/a");
        for (inspect, (columns, row, written)) in
            [(false, usual), (false, url), (true, usual), (true, url)]
        {
            let server = MockServer::start().await;
            answer(&server, "a", &[status(500), status(200)]).await;
            answer(&server, "b", &[status(200)]).await;
            let dir = project(&server.uri());
            let file = dir.path().join("report.txt");
            let (keep, output) = (keeps(true, inspect), Some(file.clone()));
            let ran = ran_showing(columns, keep, (80, 24), dir.path(), vec![], None, output).await;
            let quit = inspect.then(|| keys("q"));
            let mut term = Fake::new([keys("r")].into_iter().chain(quit));
            at(ran, &mut term).await;
            let below = term.below(&server);
            assert!(below.iter().any(|line| line == row), "{below:#?}");
            assert_eq!(below.iter().any(|line| line.contains("total")), columns.time);
            let text = std::fs::read_to_string(&file).unwrap().replace(&server.uri(), "http://x");
            let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(words.contains(written), "{text}");
            assert_eq!(text.contains("http://x"), columns.url, "{text}");
        }
    }

    /// Triage spec V4, V5, K5: `enter` opens the view. A request that passes
    /// on its resend stays there, marked, and is gone from the line of keys;
    /// with nothing left failing the command is over, and a success.
    #[tokio::test]
    async fn the_view_resends_the_selected_one() {
        let server = MockServer::start().await;
        answer(&server, "a", &[status(500), status(404), status(200)]).await;
        answer(&server, "b", &[status(500), status(200)]).await;
        let dir = project(&server.uri());
        let again = |until, text| {
            let resend = vec![press('r'), Step::Until(until)];
            steps(resend, text)
        };
        let mut term = Fake::new([
            keys("\n"),
            // b passes; a is left for the line of keys.
            Showing {
                keys: [vec![press('j')], again("✓ 200  b", "^").keys].concat(),
                early: vec![],
            },
            keys("\n"),
            again("  404  a", "q"),
            keys("\n"),
            again("✓ 200  a", "^"),
        ]);
        let (code, _) = at(ran(dir.path()).await, &mut term).await;
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(sent(&server).await, 5);
        // A table each time it was left, and nothing of the lines of keys.
        let below = term.below(&server);
        assert_eq!(below.iter().filter(|line| *line == HEAD).count(), 3, "{below:#?}");
        assert_eq!(below[below.len() - ALL_PASS.len()..], ALL_PASS);
        // The last view had only what still failed.
        assert!(!term.view.borrow().contains("  b "), "{}", term.view.borrow());
    }

    /// `esc`, `q` and Ctrl+C stop a resend, whose request keeps its result,
    /// and leave the view only then. Until it is over `r` sends nothing more,
    /// `c` copies what there is, and the selection moves.
    #[tokio::test]
    async fn a_resend_in_the_view_can_be_stopped() {
        for (stop, leave) in [('^', "^"), ('q', "q"), ('!', "!")] {
            let server = Rc::new(MockServer::start().await);
            let slow = status(200).set_delay(Duration::from_secs(50));
            answer(&server, "a", &[status(500).set_body_string("first a"), slow]).await;
            answer(&server, "b", &[status(500).set_body_string("first b")]).await;
            let dir = project(&server.uri());
            // The spinner in a's row, while b is the selected one.
            let sending = [press('r'), Step::Until("⠙   a"), press('j'), press('r')];
            let copied = [press('c'), Step::Until(" copied")];
            // Both, then a alone.
            let stopped = [Step::Sent(server.clone(), 3), press(stop), Step::Until("esc back")];
            let kept = [press('k'), Step::Until("│ first a")];
            let view = [&sending[..], &copied, &stopped, &kept].concat();
            let view = steps(view, leave);
            let quits = leave == "!";
            let after = (!quits).then(|| keys("q"));
            let mut term = Fake::new([keys("\n"), view].into_iter().chain(after));
            let (code, copied) = at(ran(dir.path()).await, &mut term).await;
            assert_eq!(code, ExitCode::from(FAILED));
            // The second `r` sent nothing.
            assert_eq!(sent(&server).await, 3);
            let copied = std::fs::read_to_string(copied.path()).unwrap();
            assert!(copied.contains("first b") && !copied.contains("first a"), "{copied}");
            let line = format!("\r\x1b[2K{LINE}\r\n{}", wiped());
            assert_eq!(term.shown(), line.repeat(if quits { 1 } else { 2 }));
        }
    }

    /// The view has the line of keys' notes, and what can't be sent again
    /// says why there.
    #[tokio::test]
    async fn the_view_says_how_a_key_went() {
        let server = MockServer::start().await;
        for name in ["a", "b"] {
            answer(&server, name, &[status(500)]).await;
        }
        let dir = project(&server.uri());
        let triage = ran(dir.path()).await;
        std::fs::remove_file(dir.path().join("requests/main/a.toml")).unwrap();
        let gone = vec![
            press('c'),
            Step::Until(" copied"),
            press('x'),
            Step::Until("esc back"),
            press('r'),
            Step::Until(" could not resend: no request \"main/a\""),
            Step::Until("!   a"),
            Step::Until("│ no request \"main/a\""),
        ];
        let mut term = Fake::new([keys("\n"), steps(gone, "^"), keys("q")]);
        assert_eq!(at(triage, &mut term).await.0, ExitCode::from(FAILED));
        assert_eq!(sent(&server).await, 2);
        // The note was of the view.
        assert!(!term.shown().contains("could not"), "{:?}", term.shown());
    }

    /// With the mouse alone: the note a click on a key leaves goes at the
    /// next click, wherever it is, and the keys are there to click again.
    #[tokio::test]
    async fn a_click_takes_a_note_away() {
        let server = MockServer::start().await;
        for name in ["a", "b"] {
            answer(&server, name, &[status(500)]).await;
        }
        let dir = project(&server.uri());
        let click = |column, row| {
            let kind = MouseEventKind::Down(MouseButton::Left);
            let modifiers = KeyModifiers::NONE;
            Step::Press(Event::Mouse(MouseEvent { kind, column, row, modifiers }))
        };
        // On ` ↑↓ select · c copy · …`, and on the detail.
        let copy = || [Step::Until("c copy ·"), click(14, 19), Step::Until(" copied")];
        let clicks = [copy().to_vec(), vec![click(50, 10)], copy().to_vec(), vec![click(14, 19)]];
        let clicks = [clicks.concat(), vec![Step::Until("esc back")]].concat();
        let mut term = Fake::new([keys("\n"), steps(clicks, "!")]);
        let (_, copied) = at(ran(dir.path()).await, &mut term).await;
        let copied = std::fs::read_to_string(copied.path()).unwrap();
        assert!(copied.contains("\nrequest: main/a\n"), "{copied}");
    }

    /// A secret that changed since the run: a result already looked at, that
    /// holds the new value, hides it once a resend knows of it.
    #[tokio::test]
    async fn the_view_hides_a_secret_a_resend_brings() {
        let server = MockServer::start().await;
        for name in ["a", "b"] {
            answer(&server, name, &[status(500).set_body_string("is newsecret now")]).await;
        }
        let dir = project(&server.uri());
        let triage = ran(dir.path()).await;
        put_file(dir.path(), ".postui/secrets.toml", "[dev]\ntoken = \"newsecret\"\n");
        let looked = vec![
            Step::Until("│ is newsecret now"),
            press('j'),
            press('r'),
            Step::Until("esc stop"),
            Step::Until("esc back"),
            press('k'),
            Step::Until("▌  500  a"),
            Step::Until("│ is ●●●●●● now"),
        ];
        let mut term = Fake::new([keys("\n"), steps(looked, "!")]);
        at(triage, &mut term).await;
        assert!(!term.view.borrow().contains("newsecret"), "{}", term.view.borrow());
    }

    /// The anti-goal, #378: so does the line of a check that failed there,
    /// and in a copy, though what it gave was cut in the middle of the secret
    /// when it came, or had an older secret in it hidden.
    #[tokio::test]
    async fn the_view_and_a_copy_hide_a_secret_a_check_was_cut_in() {
        let new = "newsecretvalue";
        let value = "x".repeat(50);
        #[rustfmt::skip]
        let table = [
            // the new secret, what the server says, what the run shows of it, what there is to see after
            (new,              format!("{value}{new}"),         "newsecr", format!("{value}{SECRET_MASK}")),
            ("oldsecret-prod", "is oldsecret-prod now".into(),  "-prod",   format!("is {SECRET_MASK} now")),
        ];
        for (secret, says, part, seen) in table {
            let server = MockServer::start().await;
            answer(&server, "a", &[status(500), status(200)]).await;
            let body = format!("{{\"msg\": \"{says}\"}}");
            answer(&server, "b", &[status(200).set_body_string(body)]).await;
            let dir = project(&server.uri());
            let b = "method = \"GET\"\nurl = \"{{base}}/b\"\n\n[checks]\njq = [\".msg\"]\n";
            put_file(dir.path(), "requests/main/b.toml", b);
            let triage = ran(dir.path()).await;
            let ran_shows = String::from_utf8(triage.printed.clone()).unwrap();
            assert!(ran_shows.contains(part), "{part}: {ran_shows}");
            let secrets = format!("[dev]\ntoken = \"{secret}\"\n");
            put_file(dir.path(), ".postui/secrets.toml", &secrets);
            let looked = vec![
                press('r'),
                Step::Until("✓ 200  a"),
                press('j'),
                Step::Until("▌  200  b"),
                press('c'),
                Step::Until(" copied"),
            ];
            let mut term = Fake::new([keys("\n"), steps(looked, "!")]);
            let (_, copied) = at(triage, &mut term).await;
            // The detail, a line too long for it in one piece again.
            let view = term.view.borrow().clone();
            let detail = view.lines().filter_map(|line| line.split_once("│ "));
            let detail: String =
                detail.map(|(_, line)| line.strip_suffix('"').unwrap_or(line).trim_end()).collect();
            let copied = std::fs::read_to_string(copied.path()).unwrap();
            for text in [detail, copied] {
                let line = format!("check failed: .msg gave \"{seen}\"");
                assert!(text.contains(&line), "{line}: {text}");
                assert!(!text.contains(part), "{part}: {text}");
            }
        }
    }

    /// Triage spec O1, O2, O4, K6: `o` hands the app the selected request,
    /// what came back for it as it came, and the run's settings. The view is
    /// there again after it, on the same row, and a resend still goes where
    /// the run went.
    #[tokio::test]
    async fn the_view_opens_the_selected_one_in_the_app() {
        let server = MockServer::start().await;
        answer(&server, "a", &[status(500)]).await;
        let body = r#"{"echo": "oldsecret"}"#;
        answer(&server, "b", &[status(502).set_body_string(body), status(200)]).await;
        let dir = project(&server.uri());
        let vars = vec![("auth".to_string(), "Bearer oldsecret".to_string())];
        let triage = ran_with(dir.path(), vars, None).await;
        // As the app would, had the user picked the other one there.
        put_file(dir.path(), ".postui/state.toml", "environment = \"other\"\n");
        let mut term = Fake::new([
            keys("\n"),
            keys("jo"),
            steps(vec![Step::Until("▌  502  b"), press('r'), Step::Until("▌✓ 200  b")], "q"),
            keys("q"),
        ]);
        at(triage, &mut term).await;
        let started = started();
        let [start] = &started[..] else { panic!("{}", started.len()) };
        assert_eq!(start.root, dir.path().canonicalize().unwrap());
        assert_eq!(start.request, "main/b");
        assert_eq!(start.env.as_deref(), Some("dev"));
        assert_eq!(start.vars, ["auth"]);
        let response = start.outcome.as_ref().unwrap();
        assert_eq!((response.status, response.body.as_str()), (502, body));
        assert_eq!(sent(&server).await, 3);
        let below = term.below(&server);
        assert!(below.len() == 11 && below.contains(&PASS_B.to_string()), "{below:#?}");
    }

    /// One nothing came back for has the reason, masked like all of the
    /// run's own text.
    #[tokio::test]
    async fn the_app_gets_the_reason_when_nothing_came_back() {
        let dir = project("http://127.0.0.1:9");
        let mut triage = ran(dir.path()).await;
        let mut result = triage.failures.items()[0].result.clone();
        assert!(result.error.is_some());
        result.error = Some("oldsecret refused\nthe connection".into());
        triage.failures.update(vec![Item { name: "a".into(), result, exchange: None }]);
        at(triage, &mut Fake::new([keys("\n"), keys("o"), keys("!")])).await;
        let started = started();
        assert_eq!(started[0].request, "main/a");
        let why = started[0].outcome.as_ref().unwrap_err();
        assert_eq!(*why, format!("{SECRET_MASK} refused\nthe connection"));
    }

    /// Triage spec O5: the view says why it doesn't open the app.
    #[tokio::test]
    async fn the_view_says_why_the_app_does_not_open() {
        let server = MockServer::start().await;
        answer(&server, "a", &[status(500), status(200)]).await;
        answer(&server, "b", &[status(500)]).await;
        let dir = project(&server.uri());
        let refused = |first: Vec<Step>, why| {
            let asked = [press('o'), Step::Until(why), press('x'), Step::Until("esc back")];
            Fake::new([keys("\n"), steps([first, asked.to_vec()].concat(), "!")])
        };

        let held = ProjectLock::take(dir.path()).unwrap().unwrap();
        let mut term = refused(vec![], " the project is open in another postui window ");
        at(ran(dir.path()).await, &mut term).await;
        drop(held);

        let triage = ran(dir.path()).await;
        Project::raise_edit_flag(dir.path(), &EditFlag::new(None)).unwrap();
        at(triage, &mut refused(vec![], " an agent is editing this project ")).await;
        Project::lower_edit_flag(dir.path()).unwrap();
        assert!(started().is_empty());

        // a passed when the second run sent it.
        let server = MockServer::start().await;
        answer(&server, "a", &[status(500), status(200)]).await;
        answer(&server, "b", &[status(500)]).await;
        put_file(dir.path(), "environments/dev.toml", &format!("base = \"{}\"\n", server.uri()));
        let passed = vec![press('r'), Step::Until("▌✓ 200  a")];
        let why = " this request passed: it has no failed response to open ";
        at(ran(dir.path()).await, &mut refused(passed, why)).await;
        assert!(started().is_empty());

        let triage = ran(dir.path()).await;
        std::fs::remove_file(dir.path().join("requests/main/b.toml")).unwrap();
        at(triage, &mut refused(vec![], " no request \"main/b\" ")).await;
        assert!(started().is_empty());

        put_file(dir.path(), "requests/main/b.toml", "method = \"GET\"\nurl = \"{{base}}/b\"\n");
        let triage = ran(dir.path()).await;
        put_file(dir.path(), "project.toml", "nope = [");
        at(triage, &mut refused(vec![], " could not open postui: project.toml: ")).await;
        assert!(started().is_empty());
    }

    /// `o` on main/a, which ran in `dev`, after `file` became `text`, or was
    /// deleted, and the app was left in `other`: the view says `why`, the
    /// app doesn't open, and what it has saved stays.
    async fn not_opened(file: &str, text: Option<&str>, why: &'static str) {
        let server = MockServer::start().await;
        for name in ["a", "b"] {
            answer(&server, name, &[status(500)]).await;
        }
        let dir = project(&server.uri());
        let triage = ran(dir.path()).await;
        let saved = "environment = \"other\"\n";
        put_file(dir.path(), ".postui/state.toml", saved);
        match text {
            Some(text) => put_file(dir.path(), file, text),
            None => std::fs::remove_file(dir.path().join(file)).unwrap(),
        }
        let asked = vec![press('o'), Step::Until(why), press('x'), Step::Until("esc back")];
        at(triage, &mut Fake::new([keys("\n"), steps(asked, "!")])).await;
        assert!(started().is_empty());
        let state = std::fs::read_to_string(dir.path().join(".postui/state.toml")).unwrap();
        assert_eq!(state, saved);
    }

    /// The app would show the failed response in the environment it has
    /// saved, and the next send would go there.
    #[tokio::test]
    async fn the_app_does_not_open_when_the_environment_is_broken() {
        let why =
            " could not open postui: environments/dev.toml: environment \"dev\": could not parse";
        not_opened("environments/dev.toml", Some("nope = ["), why).await;
    }

    #[tokio::test]
    async fn the_app_does_not_open_when_the_environment_is_gone() {
        let why =
            " could not open postui: no such environment \"dev\"; the environments are other ";
        not_opened("environments/dev.toml", None, why).await;
    }

    /// The app would open on another request.
    #[tokio::test]
    async fn the_app_does_not_open_when_the_request_is_broken() {
        let why = " could not open postui: requests/main/a.toml: TOML parse error";
        not_opened("requests/main/a.toml", Some("nope = ["), why).await;
    }

    #[tokio::test]
    async fn a_run_without_an_environment_opens_in_the_app() {
        let server = MockServer::start().await;
        answer(&server, "a", &[status(500)]).await;
        let dir = project("");
        std::fs::remove_dir_all(dir.path().join("environments")).unwrap();
        put_file(dir.path(), "project.toml", "spaces = [\"main\"]\n");
        let request = format!("method = \"GET\"\nurl = \"{}/a\"\n", server.uri());
        put_file(dir.path(), "requests/main/a.toml", &request);
        let triage = ran(dir.path()).await;
        assert_eq!(triage.again.settings.env, None);
        at(triage, &mut Fake::new([keys("\n"), keys("o"), keys("!")])).await;
        let started = started();
        assert_eq!((started.len(), &started[0].env), (1, &None));
    }

    /// The app can't be opened over a resend, whose result would land in a
    /// view that isn't there.
    #[tokio::test]
    async fn the_app_waits_for_a_resend() {
        let server = MockServer::start().await;
        let slow = status(200).set_delay(Duration::from_secs(50));
        answer(&server, "a", &[status(500), slow]).await;
        answer(&server, "b", &[status(500)]).await;
        let dir = project(&server.uri());
        let asked = vec![
            press('r'),
            Step::Until("esc stop"),
            press('o'),
            Step::Until(" stop the resend first: esc "),
            press('^'),
            Step::Until("esc back"),
        ];
        let mut term = Fake::new([keys("\n"), steps(asked, "o"), keys("!")]);
        at(ran(dir.path()).await, &mut term).await;
        assert_eq!(started().len(), 1);
    }

    /// An app that couldn't start, or that an error ended, is a note, in the
    /// view that is there again: which of the two, and the whole cause on
    /// the one line.
    #[tokio::test]
    async fn the_view_says_why_the_app_did_not_start_or_stopped() {
        let server = MockServer::start().await;
        for name in ["a", "b"] {
            answer(&server, name, &[status(500)]).await;
        }
        let dir = project(&server.uri());
        #[rustfmt::skip]
        let table: [(Fails, &str); 2] = [
            (AppError::NotOpened, " could not open postui: it broke: no ●●●●●● at all "),
            (AppError::Stopped,   " postui stopped on an error: it broke: no ●●●●●● at all "),
        ];
        for (error, note) in table {
            let said = vec![Step::Until(note), Step::Until("▌  500  b")];
            let mut term = Fake::new([keys("\n"), keys("jo"), steps(said, "^"), keys("q")]);
            term.app_fails = Some(error);
            assert_eq!(at(ran(dir.path()).await, &mut term).await.0, ExitCode::from(FAILED));
            assert_eq!(started().len(), 1);
            assert!(!term.view.borrow().contains("oldsecret"), "{}", term.view.borrow());
            // The note was of the view.
            assert!(!term.shown().contains("it broke"), "{:?}", term.shown());
        }
    }

    /// A config warning is the first note when a copy goes somewhere else for
    /// it, whatever other warnings come before; any other leaves the line of
    /// keys showing, on which nothing it is about matters.
    #[tokio::test]
    async fn a_config_warning_about_the_clipboard_is_the_first_note() {
        let server = MockServer::start().await;
        for name in ["a", "b"] {
            answer(&server, name, &[status(500)]).await;
        }
        let dir = project(&server.uri());
        let (keys_file, theme) = (("keys.toml", "nope = ["), ("themes/t.toml", "nope = ["));
        let config = |text| ("config.toml", text);
        #[rustfmt::skip]
        let table = [
            (vec![keys_file],                                    LINE),
            (vec![theme],                                        LINE),
            (vec![config("theme = 5")],                          LINE),
            (vec![config("clipboard_cmd = [oldsecret")],         "could not parse config.toml: "),
            (vec![theme, config("clipboard_cmd = [oldsecret")],  "could not parse config.toml: "),
            (vec![theme, config("clipboard_cmd = 5")],           "invalid value for \"clipboard_cmd\""),
            (vec![config("theme = 5\nosc52_limit = \"x\"")],     "invalid value for \"osc52_limit\""),
        ];
        for (files, first) in table {
            let at_config = tempfile::tempdir().unwrap();
            for (file, text) in &files {
                put_file(at_config.path(), file, text);
            }
            let (_, loaded, warnings) =
                Config::load_from(Config::at(at_config.path().to_path_buf()), false);
            assert!(!warnings.is_empty(), "{files:?}");
            let mut triage = ran(dir.path()).await;
            triage.warn(&loaded, &warnings);
            let mut term = Fake::new([keys("xq")]);
            at(triage, &mut term).await;
            let shown = term.shown();
            let lines: Vec<&str> = shown.split(&wiped()).collect();
            assert!(lines[0].starts_with(&format!("\r\x1b[2K{first}")), "{files:?}: {shown:?}");
            assert_eq!(lines[1], format!("{LINE}\r\n"));
            assert!(!shown.contains("oldsecret"), "{shown:?}");
        }
    }

    /// Triage spec C4: the line says how a copy went.
    #[tokio::test]
    async fn a_copy_that_fails_says_why() {
        let server = MockServer::start().await;
        for name in ["a", "b"] {
            answer(&server, name, &[status(500)]).await;
        }
        let dir = project(&server.uri());
        let failing = "cat > /dev/null; echo 'no display oldsecret' >&2; echo more >&2; exit 1";
        let too_large = "too large for the terminal; set clipboard_cmd in config.toml";
        for (clipboard, why) in [
            (Clipboard::new_for_test(Some(failing.into()), 65536), "no display ●●●●●●"),
            (Clipboard::new_for_test(None, 8), too_large),
        ] {
            let mut term = Fake::new([keys("cq")]);
            at_keys(ran(dir.path()).await.triage, &mut term, clipboard, open_app).await;
            let shown = term.shown();
            assert!(shown.contains(&format!("\x1b[1Fcould not copy: {why}\r\n")), "{shown:?}");
        }
    }
}
