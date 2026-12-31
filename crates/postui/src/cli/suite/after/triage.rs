//! What the line of keys and the results view do with a run's failures:
//! copy them and send them again (triage spec 2026-12-30 §5). No terminal in
//! it.

use super::failures::Failures;
use super::{Again, copy, still_there};
use crate::cli::CliError;
use crate::cli::mask::Mask;
use crate::cli::out::rel;
use crate::cli::run::{FAILED, Session, session};
use crate::cli::suite::{
    Chosen, Failed, Finished, Keep, SuiteReport, SuiteResult, Watch, Which, chosen_to_send,
    send_chosen,
};
use crate::clipboard::{Clipboard, CopyResult};
use crate::config::Loaded;
use crate::http::Failure;
use std::future::Future;
use std::process::ExitCode;

/// A run's failures, and what copying them and sending them again takes.
pub(super) struct Triage {
    pub failures: Failures,
    pub again: Again,
    /// Hides what the run hid and what each resend since did: a secret's
    /// value may have changed in between, and an earlier result can hold the
    /// value it had then.
    pub mask: Mask,
    /// `-o` couldn't be written, so the status is 1 whatever the resends do
    /// (triage spec K5).
    pub write_failed: bool,
}

/// A resend that can start.
pub(super) struct Ready {
    s: Session,
    chosen: Chosen,
    show_secrets: bool,
    jobs: usize,
}

impl Ready {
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
        let Finished { report, mask, failed, .. } = done;
        Triage { failures: Failures::new(failed), again, mask, write_failed: report.write_failed }
    }

    /// The slugs of what still fails.
    pub(super) fn failing(&self) -> Vec<String> {
        self.failures.still_failing().iter().map(|f| f.result.request.clone()).collect()
    }

    /// 1 while anything fails, else 0 (triage spec K5).
    pub(super) fn status(&self) -> ExitCode {
        if self.write_failed || !self.failing().is_empty() {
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
        let (show_secrets, jobs) = (self.again.opts.show_secrets, self.again.jobs);
        Ok(chosen.map(|chosen| Ready { s, chosen, show_secrets, jobs }))
    }

    /// Takes in what a resend gave: each request that finished has its new
    /// result, one that passed included.
    pub(super) fn landed(&mut self, done: Finished) -> SuiteReport {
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
