//! What the line of keys and the results view do with a run's failures:
//! copy them, send them again, and say what the app starts on to show one
//! (triage spec 2026-12-30 §5). It has the whole run as it stands after
//! that, for the table and `-o`'s file. No terminal in it.

use super::failures::Failures;
use super::{Again, copy, still_there};
use crate::app::start_at::{BEING_EDITED, IN_USE, StartAt};
use crate::cli::check::reason;
use crate::cli::checks::status_failed;
use crate::cli::mask::Mask;
use crate::cli::out::rel;
use crate::cli::read::{open, pick_env};
use crate::cli::run::{FAILED, Session, Settings, rewrite_output, session};
use crate::cli::suite::excerpt::error_text;
use crate::cli::suite::{
    Chosen, Failed, FileNote, Finished, Keep, SuiteReport, SuiteResult, Totals, Watch, Which,
    chosen_to_send, send_chosen, slugs_of,
};
use crate::cli::{AppError, CliError, live_output};
use crate::clipboard::{Clipboard, CopyResult};
use crate::config::Loaded;
use crate::http::{Failure, ResponseData};
use postui_core::project::Project;
use postui_core::storage;
use std::future::Future;
use std::path::PathBuf;
use std::process::ExitCode;

/// What the notes call opening the app.
const OPEN: &str = "open postui";

/// A run's failures, and what copying them and sending them again takes.
pub(super) struct Triage {
    pub failures: Failures,
    pub again: Again,
    /// Hides what the run hid and what each resend since did: a secret's
    /// value may have changed in between, and an earlier result can hold the
    /// value it had then.
    pub mask: Mask,
    /// The whole run, a result for each request in sidebar order: the latest
    /// one, without its error body, which `failures` has. Its warnings are
    /// those of opening the project, as the last send that landed found it.
    report: SuiteReport,
    /// Where `-o`'s file was last written, if it was given, or the warning
    /// that says why it couldn't be: then the status is 1 (triage spec F3).
    file: Result<Option<PathBuf>, String>,
    /// The rows of `report` with another result than the table on the screen
    /// has, or that `mask` may hide more of.
    changed: Vec<usize>,
    /// Whether that is reason enough to print the table again: a resend had a
    /// result, or `mask` hides more. That a request is gone isn't.
    due: bool,
}

/// A resend that can start.
pub(super) struct Ready {
    s: Session,
    chosen: Chosen,
    show_secrets: bool,
    jobs: usize,
}

impl Ready {
    /// The requests it sends, in the order it does.
    pub(super) fn slugs(&self) -> Vec<String> {
        slugs_of(&self.chosen.spaces)
    }

    /// Sends it as the run did, telling `watch`, until `cancel` completes.
    /// It holds nothing of the [`Triage`], which can be shown meanwhile and
    /// then takes what this gives ([`Triage::landed`]).
    pub(super) async fn send(
        self,
        watch: &mut dyn Watch,
        cancel: impl Future<Output = ()>,
    ) -> Finished {
        let Ready { s, chosen, show_secrets, jobs } = self;
        send_chosen(s, chosen, show_secrets, jobs, Keep::Failures, watch, cancel).await
    }
}

impl Triage {
    pub(super) fn new(done: Finished, again: Again) -> Triage {
        let Finished { mut report, opened, mask, failed, .. } = done;
        let file = report.written();
        report.warnings = opened;
        for result in &mut report.results {
            result.error_text = None;
        }
        let failures = Failures::new(failed);
        Triage { failures, again, mask, report, file, changed: Vec::new(), due: false }
    }

    /// The slugs of what still fails.
    pub(super) fn failing(&self) -> Vec<String> {
        self.failures.still_failing().iter().map(|f| f.result.request.clone()).collect()
    }

    /// 1 while anything fails, or `-o`'s file couldn't be written, else 0
    /// (triage spec K5).
    pub(super) fn status(&self) -> ExitCode {
        if self.file.is_err() || !self.failing().is_empty() {
            ExitCode::from(FAILED)
        } else {
            ExitCode::SUCCESS
        }
    }

    /// Copies the failures `slugs` names, and notes how it went.
    pub(super) fn copy(&mut self, slugs: &[String], clipboard: &mut Clipboard) {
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
    pub(super) fn start(&mut self, slugs: &[String]) -> Option<Ready> {
        match self.opened(slugs) {
            Ok(ready) => ready,
            Err(e) => {
                self.could_not("resend", &self.with_file(e));
                None
            }
        }
    }

    /// What the app starts on to show item `at`, with the run's settings
    /// (triage spec O1 to O3). `None` when it can't be opened, and the note
    /// says why (O5).
    pub(super) fn open_at(&mut self, at: usize) -> Option<StartAt> {
        match self.openable(at) {
            Ok(start) => Some(start),
            Err(why) => {
                self.failures.note = Some(self.first_line(&why));
                None
            }
        }
    }

    fn openable(&self, at: usize) -> Result<StartAt, String> {
        let Failed { result, exchange, .. } = &self.failures.items()[at];
        if result.passed() {
            return Err("this request passed: it has no failed response to open".into());
        }
        let Settings { root, env, selects } = &self.again.settings;
        let could_not = |why: String| format!("could not {OPEN}: {why}");
        let refused = |e: CliError| could_not(self.with_file(e));
        if Project::tui_open(root).map_err(|e| could_not(e.to_string()))? {
            return Err(IN_USE.into());
        }
        if Project::edit_flag_up(root) {
            return Err(BEING_EDITED.into());
        }
        let (mut project, _) = open(root).map_err(refused)?;
        // With either of these unreadable the app would stay on what it has
        // saved, and a send there would go somewhere the run never did.
        let env = pick_env(&mut project, env.as_deref()).map_err(refused)?;
        if !project.lists_request(&result.request) {
            return Err(format!("no request \"{}\"", result.request));
        }
        if let Err(e) = project.read_request(&result.request) {
            let file = storage::request_path(root, &result.request);
            return Err(refused(CliError::at(reason(e), file)));
        }
        // The response as it came, and the app shows it so, secrets in it
        // included, as it does a send's. The reason there is none is masked
        // here: the app never had the run's `--var`s to mask by.
        let response = exchange.as_ref().and_then(|exchange| exchange.response.clone());
        let why = || self.mask.apply(result.error.as_deref().unwrap_or_default());
        Ok(StartAt {
            root: root.clone(),
            request: result.request.clone(),
            env,
            selects: selects.clone(),
            outcome: response.map(ResponseData::from).ok_or_else(why),
            vars: self.again.opts.vars.iter().map(|(name, _)| name.clone()).collect(),
        })
    }

    /// Notes that the app didn't start, or that an error ended it, and the
    /// whole of why: what went wrong first is at the end of it.
    pub(super) fn app_failed(&mut self, error: &AppError) {
        let (what, why) = match error {
            AppError::NotOpened(e) => (format!("could not {OPEN}"), e),
            AppError::Stopped(e) => ("postui stopped on an error".to_string(), e),
        };
        let why = self.mask.apply(&format!("{why:#}"));
        let lines: Vec<&str> = why.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
        self.failures.note = Some(format!("{what}: {}", lines.join(" ")));
    }

    /// `e`'s message after the file it is about, when it is about one.
    fn with_file(&self, e: CliError) -> String {
        let at = e.file.map(|file| format!("{}: ", rel(&self.again.settings.root, &file)));
        format!("{}{}", at.unwrap_or_default(), e.message)
    }

    /// [`Self::start`], its error one that leaves every result as it was.
    fn opened(&mut self, slugs: &[String]) -> Result<Option<Ready>, CliError> {
        let mut s = session(&self.again.global(), &self.again.opts())?;
        // The resend hides both too: its `--var`s are still the run's.
        let mask = Mask::both(&self.mask, &s.mask);
        if mask != self.mask {
            // Any row may show what is a secret only now.
            self.changed.extend(0..self.report.results.len());
            self.due = true;
            self.mask = mask;
        }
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
            self.take_in(results);
            self.could_not("resend", &format!("no request {}", quoted.join(", ")));
        }
        let (show_secrets, jobs) = (self.again.opts.show_secrets, self.again.jobs);
        Ok(chosen.map(|chosen| Ready { s, chosen, show_secrets, jobs }))
    }

    /// Takes in what a resend gave: each request that finished has its new
    /// result, one that passed included, with what it warns of now.
    pub(super) fn landed(&mut self, done: Finished) {
        let Finished { report, opened, failed: mut sent, .. } = done;
        if !report.results.is_empty() {
            self.due = true;
            self.report.warnings = opened;
        }
        let passed = report.results.into_iter().filter(|r| r.passed());
        sent.extend(passed.map(|result| self.without_exchange(result)));
        self.take_in(sent);
    }

    /// Has the results of `sent` as their requests' latest.
    fn take_in(&mut self, sent: Vec<Failed>) {
        for new in &sent {
            if let Some(row) = self.row(&new.result.request) {
                self.report.results[row] = new.result.clone();
                self.changed.push(row);
            }
        }
        self.failures.update(sent);
    }

    /// `result`, without an exchange, under the name its request has here.
    fn without_exchange(&self, result: SuiteResult) -> Failed {
        let name = self.failures.of(&result.request).map(|f| f.name.clone());
        Failed { name: name.unwrap_or_default(), result, exchange: None }
    }

    /// The row of request `slug` in the run's table.
    fn row(&self, slug: &str) -> Option<usize> {
        self.report.results.iter().position(|r| r.request == slug)
    }

    /// The row of each request `ready` sends. They are failures of the run,
    /// so each has one.
    pub(super) fn rows(&self, ready: &Ready) -> Vec<usize> {
        ready.slugs().iter().filter_map(|slug| self.row(slug)).collect()
    }

    /// The first row of the table to print again, `sending` being on their
    /// way. `None` when nothing is, nothing landed since it was printed and no
    /// new secret was found (triage spec T7, T10).
    pub(super) fn first_changed(&self, sending: &[usize]) -> Option<usize> {
        let due = self.due || !sending.is_empty();
        self.changed.iter().chain(sending).copied().min().filter(|_| due)
    }

    /// What each row shows, but for those of `sending`.
    pub(super) fn others(&self, sending: &[usize]) -> Vec<Option<SuiteResult>> {
        let rows = 0..self.report.results.len();
        rows.map(|row| (!sending.contains(&row)).then(|| self.shown(row))).collect()
    }

    /// The result of `row` as it is shown: with the mask on all of it, which
    /// may hide more than when it came, and its error body, read again from
    /// the response.
    fn shown(&self, row: usize) -> SuiteResult {
        let mut result = self.report.results[row].masked(&self.mask);
        let exchange = self.failures.of(&result.request).and_then(|f| f.exchange.as_ref());
        if let Some(response) = exchange.and_then(|exchange| exchange.response.as_ref())
            && result.status.is_some_and(|status| status_failed(status, &result.checks))
        {
            result.error_text = Some(error_text(&response.bytes, &self.mask));
        }
        result
    }

    /// Whether `-o` names a pipe or a device, which has the run's report and
    /// no later one (triage spec F5).
    pub(super) fn writes_once(&self) -> bool {
        self.again.output.as_deref().is_some_and(crate::hostfs::is_pipe_or_device)
    }

    /// The whole run as it stands, for the table, and what became of `-o`'s
    /// file, which is written again if the table has another result than the
    /// last time, or hides more (triage spec F1, F2). The caller prints it: no
    /// row counts as changed after this.
    pub(super) fn whole(&mut self) -> (SuiteReport, FileNote) {
        let changed = !std::mem::take(&mut self.changed).is_empty();
        self.due = false;
        let results: Vec<SuiteResult> =
            (0..self.report.results.len()).map(|row| self.shown(row)).collect();
        let opened = self.report.warnings.iter().map(|w| self.mask.apply(w));
        let warned = results.iter().flat_map(|result| result.warnings.iter().cloned());
        let mut report = SuiteReport {
            totals: Totals::of(&results, self.report.totals.elapsed_ms),
            warnings: opened.chain(warned).collect(),
            results,
            output_file: None,
            write_failed: false,
            ..self.report.clone()
        };
        let once = self.writes_once();
        if changed && !once && self.again.output.is_some() {
            let output = self.again.output.as_deref();
            let note = live_output(&mut report, &self.mask, output, rewrite_output);
            self.file = report.written();
            return (report, note);
        }
        let note = match &self.file {
            Ok(Some(file)) if !once => FileNote::Written(file.clone()),
            Ok(_) => FileNote::None,
            Err(why) => {
                report.note_write_failure(self.mask.apply(why));
                FileNote::None
            }
        };
        (report, note)
    }

    /// Has what is wrong with the user's `config` as the first note, if a
    /// copy goes somewhere else for it: the file wasn't read, or one of
    /// `warnings`, from loading it, names a clipboard setting. Any other
    /// warning would cover the line of keys for nothing.
    pub(super) fn warn(&mut self, config: &Loaded, warnings: &[String]) {
        let clipboard = |warning: &&String| {
            ["clipboard_cmd", "osc52_limit"].iter().any(|setting| warning.contains(setting))
        };
        let warning = config.config_error.as_ref().or_else(|| warnings.iter().find(clipboard));
        self.failures.note = warning.map(|warning| self.first_line(warning));
    }

    /// Notes that something, `what`, failed, and the first line of `why`.
    fn could_not(&mut self, what: &str, why: &str) {
        self.failures.note = Some(format!("could not {what}: {}", self.first_line(why)));
    }

    /// `text` masked, as much of it as a note has room for.
    fn first_line(&self, text: &str) -> String {
        self.mask.apply(text).lines().next().unwrap_or_default().to_string()
    }
}
