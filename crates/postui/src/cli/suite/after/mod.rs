//! What can be done with a run's failures once it is over (triage spec
//! 2026-12-30 §5): copied as text, and sent again. [`Triage`] does it,
//! whatever shows it; [`follow`] is the line of keys under the totals.

mod copy;
mod failures;

use super::live::{FileNote, Live, put, wipe};
use super::paint::{Seg, Tone, fit, paint, plain, toned};
use super::picker::RawGuard;
use super::{
    Chosen, Failed, Finished, Keep, Rerun, SuiteReport, SuiteResult, Watch, Which, chosen_to_send,
    printable, send_chosen,
};
use crate::cli::mask::Mask;
use crate::cli::out::rel;
use crate::cli::run::{FAILED, RunOpts, Session, Settings, session};
use crate::cli::{CliError, Global, Host, ctrl_c_cancels, terminal_size};
use crate::clipboard::{Clipboard, CopyResult};
use crate::config::Config;
use crate::http::Failure;
use crate::theme::osc::{RawStdin, discard_waiting};
use crossterm::event::{self, Event, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use failures::Failures;
use futures::future::{FutureExt, LocalBoxFuture};
use futures::stream::{Stream, StreamExt};
use std::ffi::OsString;
use std::future::Future;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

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
    /// Whether its live view is colored.
    pub color: bool,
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
            error_lines: self.error_lines,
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

/// What a live run keeps: its failures, when stdin is a terminal to read
/// the keys from.
pub(in crate::cli) fn keeps(stdin_tty: bool) -> Keep {
    if stdin_tty { Keep::Failures } else { Keep::Nothing }
}

/// Whether the keys show after a live run (triage spec K1): it finished,
/// something in it failed, and it kept that ([`keeps`]).
pub(in crate::cli) fn follows(stdin_tty: bool, report: &SuiteReport) -> bool {
    keeps(stdin_tty) == Keep::Failures && !report.cancelled && report.totals.failed > 0
}

/// A run's failures, and what copying them and sending them again takes.
struct Triage {
    failures: Failures,
    again: Again,
    /// Hides what the run hid and what each resend since did: a secret's
    /// value may have changed in between, and an earlier result can hold the
    /// value it had then.
    mask: Mask,
    /// `-o` couldn't be written, so the status is 1 whatever the resends do
    /// (triage spec K5).
    write_failed: bool,
}

/// A resend that can start.
struct Ready {
    s: Session,
    chosen: Chosen,
}

impl Triage {
    fn new(done: Finished, again: Again) -> Triage {
        let Finished { report, mask, failed, .. } = done;
        Triage { failures: Failures::new(failed), again, mask, write_failed: report.write_failed }
    }

    /// The slugs of what still fails.
    fn failing(&self) -> Vec<String> {
        self.failures.still_failing().iter().map(|f| f.result.request.clone()).collect()
    }

    /// 1 while anything fails, else 0 (triage spec K5).
    fn status(&self) -> ExitCode {
        if self.write_failed || !self.failing().is_empty() {
            ExitCode::from(FAILED)
        } else {
            ExitCode::SUCCESS
        }
    }

    /// Copies the failures `slugs` names, and notes how it went.
    fn copy(&mut self, slugs: &[String], clipboard: &mut Clipboard) {
        let items = self.failures.items().iter();
        let failed: Vec<&Failed> = items.filter(|f| slugs.contains(&f.result.request)).collect();
        let text = copy::text(&failed, &self.mask, &self.again);
        let why = match clipboard.copy_and_leave(&text) {
            CopyResult::Copied { .. } => {
                self.failures.note = Some("copied".to_string());
                return;
            }
            CopyResult::OscTooLarge => {
                "too large for the terminal; set clipboard_cmd in config.toml".to_string()
            }
            CopyResult::Failed(why) => why,
        };
        self.could_not("copy", &why);
    }

    /// Reads the project's files again to send `slugs` again with the run's
    /// settings (triage spec K4, K6). A request the project no longer has
    /// gets that as its result, and the others are still sent. `None` when
    /// nothing can be sent. The note says what went wrong.
    fn start(&mut self, slugs: &[String]) -> Option<Ready> {
        match self.opened(slugs) {
            Ok(ready) => ready,
            Err(e) => {
                let at = e.file.map(|file| format!("{}: ", rel(&self.again.settings.root, &file)));
                self.could_not("resend", &format!("{}{}", at.unwrap_or_default(), e.message));
                None
            }
        }
    }

    /// [`Self::start`], its error one that leaves every result as it was.
    fn opened(&mut self, slugs: &[String]) -> Result<Option<Ready>, CliError> {
        let mut s = session(&self.again.global(), &self.again.opts())?;
        // The resend hides both too: its `--var`s are still the run's.
        self.mask = Mask::both(&self.mask, &s.mask);
        s.mask = self.mask.clone();
        let (names, gone) = still_there(&s, slugs);
        // No name at all would be the whole project.
        let chosen = if names.is_empty() {
            None
        } else {
            Some(chosen_to_send(&mut s, &Which { space: None, names })?)
        };
        if !gone.is_empty() {
            let quoted: Vec<String> = gone.iter().map(|slug| format!("\"{slug}\"")).collect();
            let results = gone.into_iter().map(|slug| {
                let error = format!("no request \"{slug}\"");
                let mut result = SuiteResult::blank(slug);
                result.fail(Failure::NotSent, error);
                self.without_exchange(result)
            });
            let results = results.collect();
            self.failures.update(results);
            self.could_not("resend", &format!("no request {}", quoted.join(", ")));
        }
        Ok(chosen.map(|chosen| Ready { s, chosen }))
    }

    /// Sends what is `ready` as the run did, telling `watch`, until `cancel`
    /// completes. Each request that finished takes its new result, one that
    /// passed included.
    async fn send(
        &mut self,
        ready: Ready,
        watch: &mut dyn Watch,
        cancel: impl Future<Output = ()>,
    ) -> SuiteReport {
        let Ready { s, chosen } = ready;
        let (show_secrets, jobs) = (self.again.opts.show_secrets, self.again.jobs);
        let done = send_chosen(s, chosen, show_secrets, jobs, Keep::Failures, watch, cancel).await;
        let Finished { mut report, failed: mut sent, .. } = done;
        report.set_error_lines(self.again.error_lines);
        let passed = report.results.iter().filter(|r| r.passed());
        sent.extend(passed.map(|result| self.without_exchange(result.clone())));
        self.failures.update(sent);
        report
    }

    /// `result`, without an exchange, under the name its request has here.
    fn without_exchange(&self, result: SuiteResult) -> Failed {
        let same = |f: &&Failed| f.result.request == result.request;
        let name = self.failures.items().iter().find(same).map(|f| f.name.clone());
        Failed { name: name.unwrap_or_default(), result, exchange: None }
    }

    /// Notes that something, `what`, failed, and the first line of `why`.
    fn could_not(&mut self, what: &str, why: &str) {
        let why = self.mask.apply(why);
        let why = why.lines().next().unwrap_or_default();
        self.failures.note = Some(format!("could not {what}: {why}"));
    }
}

/// The terminal the keys are on, which a test stands in for.
trait Terminal {
    type Out: Write;
    /// Raw mode, for as long as it lives.
    type Raw;
    type Events: Stream<Item = io::Result<Event>> + Unpin;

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
}

/// The user's own terminal.
struct Tty {
    out: io::Stdout,
}

impl Terminal for Tty {
    type Out = io::Stdout;
    type Raw = RawGuard;
    type Events = EventStream;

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
        KeyCode::Char('c') => Key::Copy,
        KeyCode::Char('r') => Key::Resend,
        KeyCode::Char('q') | KeyCode::Esc => Key::Quit,
        _ => Key::Other,
    }
}

/// The keys on the line, and what each does.
const KEYS: [(&str, &str); 3] = [("c", "copy failures"), ("r", "resend failures"), ("q", "quit")];

/// The line of keys, or `note` in its place, at most `cols` wide.
fn key_line(note: Option<&str>, cols: usize) -> Vec<Seg> {
    let mut line = match note {
        Some(note) => vec![Seg::new(printable(note), None, 1)],
        None => {
            let key = |(at, (key, what)): (usize, &(&str, &str))| {
                let gap = plain(if at == 0 { "" } else { " · " });
                [gap, toned(*key, Tone::Bold), toned(format!(" {what}"), Tone::Dim)]
            };
            KEYS.iter().enumerate().flat_map(key).collect()
        }
    };
    fit(&mut line, cols);
    line
}

/// Shows the keys until the user quits or nothing fails; the status to exit
/// with. `_host` opens the app once a key asks for it.
pub(in crate::cli) async fn follow(done: Finished, again: Again, _host: &Host) -> ExitCode {
    let (_, config, _) = Config::load(cfg!(target_os = "macos"));
    let clipboard = Clipboard::new(&config.ui);
    at_keys(Triage::new(done, again), &mut Tty { out: io::stdout() }, clipboard).await
}

/// [`follow`] on `term`. Raw mode is on only while the keys show, so a
/// resend is a run like any other: Ctrl+C is a signal that stops it.
async fn at_keys<T: Terminal>(
    mut triage: Triage,
    term: &mut T,
    mut clipboard: Clipboard,
) -> ExitCode {
    let color = triage.again.color;
    while !triage.failing().is_empty() {
        let (raw, mut events) = match listen(term) {
            Ok(listening) => listening,
            Err(e) => {
                crate::cli_out::print_err(&format!("postui: {}\n", e.message));
                break;
            }
        };
        // Lines to wipe: none at first, then the one line.
        let mut drawn = 0;
        let ready = loop {
            let cols = usize::from((term.size())().0);
            let line = key_line(triage.failures.note.as_deref(), cols);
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
                Key::Copy => triage.copy(&triage.failing(), &mut clipboard),
                Key::Resend => {
                    if let Some(ready) = triage.start(&triage.failing()) {
                        break Some(ready);
                    }
                }
                Key::Quit => break None,
                Key::Other | Key::Resized => {}
            }
        };
        let mut buf = Vec::new();
        wipe(&mut buf, drawn);
        let Some(ready) = ready else {
            write(term.out(), &buf);
            break;
        };
        // A blank line between the runs.
        put(&mut buf, "");
        write(term.out(), &buf);
        // Before raw mode goes, from when a Ctrl+C is a signal.
        let cancel = term.cancel().await;
        drop(events);
        drop(raw);
        let size = term.size();
        let mut live = Live::new(term.out(), color, size, triage.again.error_lines);
        let report = triage.send(ready, &mut live, cancel).await;
        live.finish(&report, FileNote::None);
        triage.failures.drop_passed();
    }
    triage.status()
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
    use crate::cli::suite::{Quiet, Totals, suite};
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const LINE: &str = "c copy failures · r resend failures · q quit";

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
    async fn ran(root: &Path) -> Triage {
        ran_with(root, vec![], None).await
    }

    async fn ran_with(
        root: &Path,
        vars: Vec<(String, String)>,
        error_lines: Option<usize>,
    ) -> Triage {
        let g = Global { project: Some(root.to_str().unwrap().into()), json: false };
        let timeout = Some(Duration::from_secs(60));
        let opts = RunOpts { env: None, selects: vec![], vars, show_secrets: false, timeout };
        let (which, cancel) = (Which::default(), std::future::pending());
        let done = suite(&g, &which, &opts, 2, keeps(true), &mut Quiet, cancel).await.unwrap();
        let settings = done.settings.clone();
        Triage::new(done, Again { settings, opts, jobs: 2, error_lines, color: false })
    }

    /// The keys pressed while the line of keys shows once.
    struct Showing {
        /// Typed before it showed.
        early: Vec<Event>,
        keys: Vec<Event>,
    }

    fn keys(text: &str) -> Showing {
        Showing { early: vec![], keys: text.chars().map(press).collect() }
    }

    fn press(c: char) -> Event {
        Event::Key(KeyEvent::from(KeyCode::Char(c)))
    }

    /// A terminal whose user presses what `showings` says. One that shows the
    /// keys more often, or waits for a key more, fails the test.
    struct Fake {
        out: Vec<u8>,
        showings: VecDeque<Showing>,
        /// Whether a Ctrl+C stops each resend; one past the end isn't.
        cancels: VecDeque<bool>,
        raw: Rc<Cell<bool>>,
    }

    impl Fake {
        fn new(showings: impl IntoIterator<Item = Showing>) -> Fake {
            Fake {
                out: Vec::new(),
                showings: showings.into_iter().collect(),
                cancels: VecDeque::new(),
                raw: Rc::default(),
            }
        }

        fn shown(&self) -> String {
            String::from_utf8(self.out.clone()).unwrap()
        }
    }

    /// Raw mode of a [`Fake`].
    struct FakeRaw(Rc<Cell<bool>>);

    impl Drop for FakeRaw {
        fn drop(&mut self) {
            self.0.set(false);
        }
    }

    impl Terminal for Fake {
        type Out = Vec<u8>;
        type Raw = FakeRaw;
        type Events = futures::stream::LocalBoxStream<'static, io::Result<Event>>;

        fn out(&mut self) -> &mut Vec<u8> {
            &mut self.out
        }

        fn size(&self) -> Box<dyn Fn() -> (u16, u16)> {
            Box::new(|| (80, 24))
        }

        fn raw(&mut self) -> Result<FakeRaw, CliError> {
            assert!(!self.raw.replace(true), "raw mode was still on");
            assert!(!self.showings.is_empty(), "the keys showed again:\n{}", self.shown());
            Ok(FakeRaw(self.raw.clone()))
        }

        fn discard_typed(&mut self) {
            assert!(self.raw.get());
            self.showings[0].early.clear();
        }

        fn events(&mut self) -> Self::Events {
            let Showing { early, keys } = self.showings.pop_front().unwrap();
            let typed = futures::stream::iter(early.into_iter().chain(keys).map(Ok));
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

    /// Runs the keys, with a clipboard that writes to the file it gives back.
    async fn at(triage: Triage, term: &mut Fake) -> (ExitCode, tempfile::NamedTempFile) {
        let copied = tempfile::NamedTempFile::new().unwrap();
        let cmd = format!("cat > '{}'", copied.path().display());
        let code = at_keys(triage, term, Clipboard::new_for_test(Some(cmd), 65536)).await;
        assert!(!term.raw.get(), "raw mode is off however it ends");
        assert!(term.showings.is_empty(), "the keys didn't show again:\n{}", term.shown());
        (code, copied)
    }

    /// What wipes the line of keys.
    fn wiped() -> String {
        let mut buf = Vec::new();
        wipe(&mut buf, 1);
        String::from_utf8(buf).unwrap()
    }

    /// Triage spec K1. `--plain`, `--json`, a pipe and a compare run never
    /// get here: only the ordinary live run asks. The failures are kept
    /// whenever the keys may show, or there would be nothing to show.
    #[test]
    fn the_keys_follow_a_finished_run_with_a_failure_at_a_terminal() {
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
            }
        };
        #[rustfmt::skip]
        let table = [
            // stdin a terminal, statuses, cancelled, whether they show
            (true,  &[200, 500][..], false, true),
            (true,  &[200, 200][..], false, false),
            (true,  &[][..],         false, false),
            (true,  &[200, 500][..], true,  false),
            (false, &[200, 500][..], false, false),
            (false, &[200, 200][..], false, false),
            (false, &[200, 500][..], true,  false),
        ];
        for (stdin_tty, statuses, cancelled, shows) in table {
            let case = format!("{stdin_tty} {statuses:?} {cancelled}");
            assert_eq!(follows(stdin_tty, &report(statuses, cancelled)), shows, "{case}");
            assert!(keeps(stdin_tty) == if stdin_tty { Keep::Failures } else { Keep::Nothing });
        }
        // `-o` failed and nothing else: there is nothing to copy or resend.
        let mut unwritten = report(&[200], false);
        unwritten.note_write_failure("no".into());
        assert!(!follows(true, &unwritten));
    }

    #[test]
    fn the_line_fits_the_terminal() {
        let line = |note: Option<&str>, cols: usize| paint(&key_line(note, cols), false);
        assert_eq!(line(None, 80), LINE);
        assert_eq!(line(None, 44), LINE);
        assert_eq!(line(None, 20), "c copy failures · r ");
        assert_eq!(line(Some("copied"), 80), "copied");
        assert_eq!(line(Some("could not copy: no luck"), 16), "could not copy:…");
        assert_eq!(line(Some("a\x1b[2J\tb"), 80), "a?[2J?b");
    }

    /// Triage spec K2.
    #[test]
    fn keys_are_read_as_the_line_says() {
        let plain = |code: KeyCode| key_of(KeyEvent::from(code));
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
    /// resend is a run of its own of what failed, after which the keys stand
    /// for what still fails, and the exit status goes by that.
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

        // a passes now, so this run is of b alone.
        let mut term = Fake::new([keys("r")]);
        let (code, _) = at(ran(dir.path()).await, &mut term).await;
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(sent(&server).await, 5);
        let shown = term.shown();
        assert!(shown.contains(&format!("{LINE}\r\n{}\r\npostui suite  env dev", wiped())));
        assert!(shown.contains("1 requests · 1 passed · 0 failed"), "{shown:?}");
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

    /// Triage spec K4: a request the stopped resend didn't finish keeps its
    /// earlier result, and the keys come back.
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
        assert!(term.shown().contains(" CANCELLED "), "{:?}", term.shown());
        let copied = std::fs::read_to_string(copied.path()).unwrap();
        assert!(copied.contains("\n\nfirst a\n") && copied.contains("\n\nfirst b\n"), "{copied}");
    }

    /// Triage spec K5: `-o` holds the first run, so a resend doesn't mend it.
    #[tokio::test]
    async fn an_unwritten_file_fails_the_run_whatever_the_resends_do() {
        let server = MockServer::start().await;
        answer(&server, "a", &[status(500), status(500), status(200)]).await;
        answer(&server, "b", &[status(200)]).await;
        let dir = project(&server.uri());
        let mut triage = ran(dir.path()).await;
        triage.write_failed = true;
        let mut term = Fake::new([keys("r"), keys("r")]);
        assert_eq!(at(triage, &mut term).await.0, ExitCode::from(FAILED));
        assert_eq!(sent(&server).await, 4);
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
        let shown = term.shown();
        assert!(shown.contains("1 requests · 1 passed · 0 failed"), "{shown:?}");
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
    /// neither value is shown or copied, whether the result is the resend's
    /// or, as when it was stopped, still the run's.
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
            let triage = ran_with(dir.path(), vars, None).await;
            put_file(dir.path(), ".postui/secrets.toml", "[dev]\ntoken = \"newsecret\"\n");
            let mut term = Fake::new([keys("r"), keys("cq")]);
            term.cancels.push_back(stopped);
            let (_, copied) = at(triage, &mut term).await;
            let copied = std::fs::read_to_string(copied.path()).unwrap();
            assert!(copied.contains(if stopped { "first: ●" } else { "second: ●" }), "{copied}");
            for text in [copied, term.shown()] {
                assert!(!text.contains("oldsecret") && !text.contains("newsecret"), "{text}");
            }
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
            at_keys(ran(dir.path()).await, &mut term, clipboard).await;
            let shown = term.shown();
            assert!(shown.contains(&format!("\x1b[1Fcould not copy: {why}\r\n")), "{shown:?}");
        }
    }
}
