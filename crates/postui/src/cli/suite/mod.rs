//! `postui suite`: every request of a project, of one space, or of what
//! the command line names ([`Which`]), sent in sidebar order, one at a time
//! unless `--jobs` asks for more at once, with its status and timing (spec
//! 2026-10-28 §4 "Piece 2 — run"; spec 2026-11-13 §6). A request that can't
//! be read or prepared is that request's result, and the suite goes on. The
//! run tells a [`Watch`] what happens as it happens; the report keeps the
//! rows in sidebar order whatever order they finished in.

mod after;
mod board;
mod columns;
pub(super) mod compare;
mod excerpt;
mod last;
mod live;
mod outline;
mod paint;
mod picker;
mod rerun;
#[cfg(test)]
mod screen;
mod side;

use super::checks::{self, ShownCheck, failure_lines};
use super::mask::Mask;
use super::names::{self, Target, Unnamed};
use super::out::{count, table_under};
use super::read::{displayed, spaces_of, warnings_text};
use super::run::{FAILED, RunOpts, Session, Settings, session};
use super::{CliError, Global};
use crate::http::{ChecksRun, Failure, run_checks};
use outline::{SpaceRequests, outline};
use postui_core::checks::{Outcome, Timing, millis};
use postui_core::jq::JqDocument;
use postui_core::model::{Checks, Method};
use postui_core::project::Project;
use serde::{Serialize, Serializer};
use side::{Exchange, Landed, SideRun, Step};
use std::future::Future;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::time::MissedTickBehavior;

pub(super) use after::{Again, follow, follows, keeps};
pub use columns::Columns;
pub(super) use compare::{CompareLive, QuietCompare, compare_suite};
pub(super) use last::Typed;
pub(super) use live::{FileNote, Live};
pub(super) use outline::{Line, Listed};
pub(super) use paint::printable;
pub(super) use picker::{Picked, pick};
pub(super) use rerun::Rerun;
pub(super) use side::Keep;

/// The status a run cancelled by Ctrl+C ends with: 128 + SIGINT, as a shell
/// gives a command it interrupted (spec 2026-11-13 §5.4).
pub(super) const INTERRUPTED: u8 = 130;

/// Which of the project's requests a run sends, as typed on the command line
/// (task #366; triage spec 2026-12-30 §3). [`chosen`] finds them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Which {
    /// `--space`: one space's, by its slug or display name; every space's
    /// without it. The names are looked up in it.
    pub space: Option<String>,
    /// The requests, folders and spaces named; with none, all there are.
    /// Each request is sent once and in sidebar order, whatever order and
    /// however often it was named.
    pub names: Vec<String>,
}

/// Which output a run gets (spec 2026-11-13 §4).
pub(super) enum Mode {
    /// JSON at the end, even at a terminal.
    Json,
    /// Today's plain text, printed once at the end.
    Plain,
    /// The live view; `color` is false under `NO_COLOR`.
    Live { color: bool },
}

/// The output for `--json` (`json`), `--plain` (`plain`), whether stdout is
/// a terminal, `TERM` and `NO_COLOR`: JSON whenever asked for; plain when
/// asked for, without a terminal, or on a `dumb` one; else the live view,
/// colored unless `NO_COLOR` is set and not empty.
pub(super) fn mode(
    json: bool,
    plain: bool,
    stdout_tty: bool,
    term: Option<&str>,
    no_color: Option<&str>,
) -> Mode {
    if json {
        Mode::Json
    } else if plain || !stdout_tty || term == Some("dumb") {
        Mode::Plain
    } else {
        Mode::Live { color: no_color.is_none_or(str::is_empty) }
    }
}

/// Whether `-i` can pick: stdin and stdout both on a terminal that isn't
/// `dumb` (spec 2026-11-13 §4).
pub(super) fn can_pick(stdin_tty: bool, stdout_tty: bool, term: Option<&str>) -> bool {
    stdin_tty && stdout_tty && term != Some("dumb")
}

/// `postui suite`. Every string in it has been through the session's mask.
#[derive(Clone, Serialize)]
pub struct SuiteReport {
    environment: Option<String>,
    space: Option<String>,
    /// Only the requests named on the command line were sent, so a `null`
    /// `space` isn't the whole project.
    named: bool,
    /// How many requests were sent at once at most (`--jobs`).
    jobs: usize,
    #[serde(serialize_with = "results_json")]
    results: Vec<SuiteResult>,
    totals: Totals,
    warnings: Vec<String>,
    /// The absolute path `-o` writes the report to; `null` without `-o`, or
    /// when it could not be written.
    output_file: Option<PathBuf>,
    /// `-o` could not be written (a warning says so): the run failed.
    #[serde(skip)]
    write_failed: bool,
    /// The run was cancelled before every request finished: `results` holds
    /// only those that did.
    #[serde(skip)]
    cancelled: bool,
    /// `--error-lines`, for the text.
    #[serde(skip)]
    error_lines: Option<usize>,
    /// `--columns`, for the text.
    #[serde(skip)]
    columns: Columns,
}

/// One request's outcome. `status`, `ttfb_ms`, `elapsed_ms` and `size` are
/// `null` when nothing came back; `method` and `url` too when its file is
/// broken. The JSON adds `error_body` and `passed` ([`results_json`]).
#[derive(Clone, Serialize)]
pub(super) struct SuiteResult {
    pub(super) request: String,
    pub(super) method: Option<Method>,
    pub(super) url: Option<String>,
    pub(super) status: Option<u16>,
    /// To the response head, as `max_ttfb_ms` judges it (spec §2.7, T1);
    /// only the JSON gives it.
    pub(super) ttfb_ms: Option<u64>,
    pub(super) elapsed_ms: Option<u64>,
    pub(super) size: Option<usize>,
    pub(super) error: Option<String>,
    /// What kind of failure `error` is, for a compare run's cell (#365).
    /// Not in the JSON.
    #[serde(skip)]
    pub(super) failure: Option<Failure>,
    /// Each of its `[checks]`, in file order; empty for a request without
    /// any, or one never sent (suite checks spec §2.3).
    pub(super) checks: Vec<ShownCheck>,
    /// The response's body as lines to show, whole and masked, when its
    /// status is what failed ([`checks::status_failed`]); never in a compare
    /// run. The JSON gives it cut, as `error_body`.
    #[serde(skip)]
    pub(super) error_text: Option<Vec<String>>,
    /// What its prepare warned of, masked. The JSON has it among the
    /// report's `warnings`.
    #[serde(skip)]
    pub(super) warnings: Vec<String>,
}

/// `results` as the JSON gives them: each one's fields, `error_body` and
/// `passed`. `error_body` is the text's own cut, whatever `--error-lines`
/// says (triage spec E6, E7).
fn results_json<S: Serializer>(results: &[SuiteResult], s: S) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct Shown<'a> {
        #[serde(flatten)]
        result: &'a SuiteResult,
        error_body: Option<String>,
        passed: bool,
    }
    s.collect_seq(results.iter().map(|result| Shown {
        result,
        error_body: result.error_text.as_ref().map(|text| excerpt::plain(text, None).join("\n")),
        passed: result.passed(),
    }))
}

#[derive(Clone, Serialize)]
struct Totals {
    requests: usize,
    passed: usize,
    failed: usize,
    /// The wall-clock time of the run's sends: with several at once, the
    /// sum of the results' own would be longer than the run took.
    elapsed_ms: u64,
    /// The `elapsed_ms` of the results that passed, summed (#369).
    passed_ms: u64,
}

impl Totals {
    /// The totals of `results`, from a run that took `elapsed_ms`.
    fn of(results: &[SuiteResult], elapsed_ms: u64) -> Totals {
        let passed: Vec<&SuiteResult> = results.iter().filter(|r| r.passed()).collect();
        Totals {
            requests: results.len(),
            passed: passed.len(),
            failed: results.len() - passed.len(),
            elapsed_ms,
            passed_ms: passed.iter().filter_map(|r| r.elapsed_ms).sum(),
        }
    }
}

impl SuiteResult {
    /// Request `slug`'s before anything is known of it.
    fn blank(slug: String) -> SuiteResult {
        SuiteResult {
            request: slug,
            method: None,
            url: None,
            status: None,
            ttfb_ms: None,
            elapsed_ms: None,
            size: None,
            error: None,
            failure: None,
            checks: Vec::new(),
            error_text: None,
            warnings: Vec::new(),
        }
    }

    /// Sent, and its status and every check passed ([`checks::passed`]).
    pub(super) fn passed(&self) -> bool {
        self.status.is_some_and(|status| checks::passed(status, &self.checks))
    }

    /// Records that nothing came back, and why.
    fn fail(&mut self, failure: Failure, error: String) {
        (self.failure, self.error) = (Some(failure), Some(error));
    }

    /// The result with `mask` on all it says, its `error_text` left out. It
    /// finds only what is still whole: not a secret that a check's line was
    /// cut in, nor one that had another in it hidden already.
    fn masked(&self, mask: &Mask) -> SuiteResult {
        SuiteResult {
            request: self.request.clone(),
            url: self.url.as_ref().map(|url| mask.apply(url)),
            error: self.error.as_ref().map(|error| mask.apply(error)),
            checks: self.checks.iter().map(|check| check.masked(mask)).collect(),
            error_text: None,
            warnings: self.warnings.iter().map(|warning| mask.apply(warning)).collect(),
            ..*self
        }
    }

    /// What goes under the row: why nothing came back, else a
    /// `check failed:` line for each check that failed. An ordinary run has
    /// the start of `error_text` after it.
    pub(super) fn under(&self) -> Vec<String> {
        let error = self.error.iter().flat_map(|e| e.lines().map(str::to_string));
        error.chain(failure_lines(&self.checks)).collect()
    }
}

/// Runs `checks` over a response, each jq filter stopped at `limit`. Its
/// jq filters run off the async loop: over a large body they would
/// otherwise stall the live view's ticks and the other sends. Without a
/// filter the body is never read. The body is shared, so a side that keeps
/// it for comparing keeps it without a copy.
async fn evaluate(
    checks: Checks,
    status: u16,
    timing: Timing,
    limit: Duration,
    body: Arc<Vec<u8>>,
) -> Vec<Outcome> {
    let doc = move || JqDocument::parse(&String::from_utf8_lossy(&body));
    let run =
        move |checks: &Checks| postui_core::checks::evaluate(checks, status, timing, limit, doc);
    // A panic in the checks is a bug: it surfaces as it would inline.
    run_checks(ChecksRun::new(checks, run))
        .await
        .unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic()))
}

/// What a run is about to do, for a [`Watch`]: the environment and space
/// (display names; `space: None` is every space, or with `named` the
/// requests named on the command line), the `--select`s that
/// differ from the saved selections, how many go at once, the list as the
/// sidebar nests it, and how many requests there are.
pub(super) struct Plan {
    pub env: Option<String>,
    pub space: Option<String>,
    pub named: bool,
    pub changed: Vec<(String, String)>,
    pub jobs: usize,
    pub lines: Vec<outline::Line>,
    pub total: usize,
}

/// What follows a run as it goes: the live view, or [`Quiet`] for the plain
/// and JSON reports. Requests are numbered by their place in sidebar order.
pub(super) trait Watch {
    /// Before the first request starts.
    fn begin(&mut self, plan: &Plan);
    /// Whether request `index` may start now; asked only while another is
    /// in flight, so one always runs.
    fn may_start(&self, index: usize) -> bool {
        let _ = index;
        true
    }
    /// Request `index` was prepared and is going out; `url` is its masked
    /// URL. A request that is refused or broken has no start: it is
    /// [`Watch::finished`] at once.
    fn started(&mut self, index: usize, url: Option<&str>) {
        let _ = (index, url);
    }
    /// Request `index` has its result.
    fn finished(&mut self, index: usize, result: &SuiteResult) {
        let _ = (index, result);
    }
    /// Whether [`Watch::tick`] wants calling about ten times a second.
    fn ticks(&self) -> bool {
        false
    }
    fn tick(&mut self) {}
}

/// A [`Watch`] that shows nothing: the plain and JSON reports print once,
/// at the end.
pub struct Quiet;

impl Watch for Quiet {
    fn begin(&mut self, _plan: &Plan) {}
}

/// `slug` as the listing gives it: its method and display name. The slug
/// comes from the listing, so it is always there.
fn listed(project: &Project, slug: String) -> Listed {
    let listing = project.requests().iter().find(|l| l.slug == slug);
    let name = listing.map_or_else(
        || slug.rsplit('/').next().unwrap_or(&slug).to_string(),
        |l| l.display_name().to_string(),
    );
    Listed { method: listing.and_then(|l| l.method), name, slug }
}

/// The requests of `space` (every space when `None`), space by space, in
/// the order `postui requests` lists them.
pub(super) fn listing(
    project: &Project,
    space: Option<&str>,
) -> Result<Vec<SpaceRequests>, CliError> {
    Ok(spaces_of(project, space)?
        .into_iter()
        .map(|space| SpaceRequests {
            name: project.space_name(&space),
            requests: displayed(project, &space)
                .into_iter()
                .map(|slug| listed(project, slug))
                .collect(),
            slug: space,
        })
        .collect())
}

/// Every request slug of `spaces`, in order.
fn slugs_of(spaces: &[SpaceRequests]) -> Vec<String> {
    spaces.iter().flat_map(|space| space.requests.iter().map(|r| r.slug.clone())).collect()
}

/// `spaces` as the sidebar nests them, each folder by its display name.
pub(super) fn nested(project: &Project, spaces: &[SpaceRequests]) -> Vec<Line> {
    let folder_name = |path: &str| match project.folders().iter().find(|f| f.path == path) {
        Some(folder) => folder.display_name().to_string(),
        None => path.rsplit('/').next().unwrap_or(path).to_string(),
    };
    outline(spaces, &folder_name)
}

/// What `check_vars` says of a `--var` no request of the run has.
const NOT_LOCAL: &str = "no request's [variables] has it";

/// What a [`Which`] picks of a project.
pub(super) struct Chosen {
    /// The requests to send, by space.
    pub spaces: Vec<SpaceRequests>,
    /// The slugs whose `[variables]` a `--var` may be for: every request's
    /// of the space, or of the project. With names too: a full run's command
    /// with names added still runs when a `--var` is for a request left out.
    pub scope: Vec<String>,
    /// `--space`, by its slug.
    pub space: Option<String>,
    /// What the names name, one each, in the order typed.
    pub targets: Vec<Target>,
}

/// What `which` picks. A name that matches nothing, or several things, is
/// the error (triage spec N4, N5).
pub(super) fn chosen(s: &Session, which: &Which) -> Result<Chosen, CliError> {
    let project = &s.project;
    let space = space_named(s, which.space.as_deref())?;
    let mut spaces = listing(project, space.as_deref())?;
    let scope = slugs_of(&spaces);
    let targets = named(s, space.as_deref(), which)?;
    if !targets.is_empty() {
        for space in &mut spaces {
            space.requests.retain(|r| targets.iter().any(|target| target.holds(&r.slug)));
        }
        spaces.retain(|space| !space.requests.is_empty());
    }
    Ok(Chosen { spaces, scope, space, targets })
}

/// The slug of the space `--space` names, when it is given. Its error is
/// masked as everything the run prints is.
fn space_named(s: &Session, typed: Option<&str>) -> Result<Option<String>, CliError> {
    let space = typed.map(|space| names::space(&s.project, space)).transpose();
    space.map_err(|e| CliError { message: s.mask.apply(&e.message), ..e })
}

/// What each of `which`'s names names in `space`, the slug of its own (in
/// every space when `None`). The error lists every name that matches
/// nothing, and the space when only that one was searched, else the first
/// that matches several.
fn named(s: &Session, space: Option<&str>, which: &Which) -> Result<Vec<Target>, CliError> {
    let within = spaces_of(&s.project, space)?;
    let (mut targets, mut missing, mut several) = (Vec::new(), Vec::new(), None);
    for name in &which.names {
        match names::resolve(&s.project, &within, name) {
            Ok(target) => targets.push(target),
            Err(Unnamed::Nothing) => missing.push(format!("\"{name}\"")),
            Err(Unnamed::Several(slugs)) => several = several.or(Some((name, slugs))),
        }
    }
    if !missing.is_empty() {
        let missing = missing.join(", ");
        let space = which.space.as_ref().map(|typed| format!(" in space \"{typed}\""));
        let space = space.unwrap_or_default();
        let message = format!("no request or folder {missing}{space}; postui requests lists them");
        return Err(CliError::new(s.mask.apply(&message)));
    }
    if let Some((name, slugs)) = several {
        // `--space` tells them apart only when they are in different spaces.
        let mut own = slugs.iter().map(|slug| slug.split('/').next());
        let first = own.next();
        let or = if own.any(|space| Some(space) != first) { ", or --space" } else { "" };
        return Err(names::names_several(&s.mask, name, &slugs, or));
    }
    Ok(targets)
}

/// What a run needs before its first request: its session, and what `which`
/// picks. An error here is one the run can't start for.
fn set_up(g: &Global, which: &Which, opts: &RunOpts) -> Result<(Session, Chosen), CliError> {
    let mut s = session(g, opts)?;
    let chosen = chosen_to_send(&mut s, which)?;
    Ok((s, chosen))
}

/// What `which` picks, with the `--var`s checked before anything is sent: a
/// misspelt one would change no request.
fn chosen_to_send(s: &mut Session, which: &Which) -> Result<Chosen, CliError> {
    let chosen = chosen(s, which)?;
    s.check_vars(&chosen.scope, NOT_LOCAL)?;
    Ok(chosen)
}

/// What [`suite`] gives back.
pub struct Finished {
    /// What the run was about to do, as its [`Watch`] was told.
    pub(super) plan: Plan,
    pub report: SuiteReport,
    /// What opening the project warned of, unmasked. The report's other
    /// warnings are of a request.
    pub(super) opened: Vec<String>,
    /// The session's, for what is shown or added to the report after the
    /// run.
    pub mask: Mask,
    /// What the run stood on when it started (triage spec K6).
    pub(super) settings: Settings,
    /// The requests there are to look at, in sidebar order: those that
    /// failed, or with [`Keep::All`] every one.
    pub(super) items: Vec<Item>,
    /// The report's results, each as [`Landed::unmasked`] has it.
    pub(super) unmasked: Vec<SuiteResult>,
}

/// A request to look at once the run is over. Its result says whether it
/// failed.
pub(super) struct Item {
    /// Its display name, as the listing has it.
    pub name: String,
    /// As [`Landed::unmasked`] has it, so without its `error_text`: `exchange`
    /// has the body, and an item is kept for as long as it is looked at.
    pub result: SuiteResult,
    /// `None` when the run didn't keep it ([`Keep`]), or the request
    /// couldn't be read or prepared.
    pub exchange: Option<Exchange>,
}

impl Item {
    /// Its result as it is shown: with `mask` on all of it, which may hide
    /// more than when it came. Its checks are made again from the exchange:
    /// what one gave may have been cut in a secret, which the mask only finds
    /// whole.
    fn shown(&self, mask: &Mask) -> SuiteResult {
        let mut result = self.result.masked(mask);
        if let Some(exchange) = &self.exchange {
            result.checks = checks::shown(&exchange.outcomes, mask);
        }
        result
    }
}

/// Runs the requests `which` picks of the project `g` names, in the order
/// `postui requests` lists them, up to `jobs` at once,
/// telling `watch` as each starts and finishes. When `cancel` completes, no
/// more start, those in flight are dropped, and the report holds only the
/// results that came in. With [`Keep::Failures`] or [`Keep::All`] each of its
/// items has the request and response.
pub async fn suite(
    g: &Global,
    which: &Which,
    opts: &RunOpts,
    jobs: usize,
    keep: Keep,
    watch: &mut dyn Watch,
    cancel: impl Future<Output = ()>,
) -> Result<Finished, CliError> {
    let (s, chosen) = set_up(g, which, opts)?;
    Ok(send_chosen(s, chosen, opts.show_secrets, jobs, keep, watch, cancel).await)
}

/// [`suite`] once it is set up: sends what is `chosen`, hiding what `s`'s
/// mask does.
async fn send_chosen(
    s: Session,
    Chosen { spaces, space, targets, .. }: Chosen,
    show_secrets: bool,
    jobs: usize,
    keep: Keep,
    watch: &mut dyn Watch,
    cancel: impl Future<Output = ()>,
) -> Finished {
    let settings = s.settings();
    let named = !targets.is_empty();
    let slugs = slugs_of(&spaces);
    let n = slugs.len();
    let plan = Plan {
        env: s.env.as_deref().map(|env| s.project.env_name(env)),
        space: space.as_deref().map(|space| s.project.space_name(space)),
        named,
        changed: s.changed.clone(),
        jobs,
        lines: nested(&s.project, &spaces),
        total: n,
    };
    watch.begin(&plan);

    let mut side = SideRun::new(s, slugs.into(), show_secrets, keep);
    let began = Instant::now();
    let mut done: Vec<Option<Landed>> = (0..n).map(|_| None).collect();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    // Prepares run inline between ticks: a late tick is one tick, not a
    // burst of them.
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    tokio::pin!(cancel);
    let mut cancelled = false;
    loop {
        while side.in_flight() < jobs
            && side.next().is_some_and(|i| side.in_flight() == 0 || watch.may_start(i))
        {
            match side.start_next() {
                Step::Started { index, url } => watch.started(index, url.as_deref()),
                Step::Landed(landed) => {
                    let index = landed.index;
                    watch.finished(index, &landed.result);
                    done[index] = Some(*landed);
                }
            }
        }
        if side.done() {
            break;
        }
        tokio::select! {
            Some(joined) = side.join_next() => {
                // A send that was aborted ends the run as a cancel does.
                let Ok(landed) = joined else {
                    cancelled = true;
                    break;
                };
                let index = landed.index;
                watch.finished(index, &landed.result);
                done[index] = Some(landed);
            }
            _ = tick.tick(), if watch.ticks() => watch.tick(),
            () = &mut cancel => {
                cancelled = true;
                break;
            }
        }
    }
    let wall = millis(began.elapsed());
    let listed = spaces.into_iter().flat_map(|space| space.requests);
    let (mut results, mut unmasked, mut items) = (Vec::new(), Vec::new(), Vec::new());
    for (request, landed) in listed.zip(done) {
        let Some(landed) = landed else { continue };
        if keep == Keep::All || !landed.result.passed() {
            let (result, exchange) = (landed.unmasked.clone(), landed.exchange);
            items.push(Item { name: request.name, result, exchange });
        }
        results.push(landed.result);
        unmasked.push(landed.unmasked);
    }
    let totals = Totals::of(&results, wall);
    let s = &side.s;
    let opened = s.warnings.iter().map(|w| s.mask.apply(w));
    let report = SuiteReport {
        environment: s.env.clone(),
        space,
        named,
        jobs,
        results,
        totals,
        warnings: opened.chain(side.request_warnings().iter().cloned()).collect(),
        output_file: None,
        write_failed: false,
        cancelled,
        error_lines: None,
        columns: Columns::default(),
    };
    let Session { warnings: opened, mask, .. } = side.s;
    Finished { plan, report, opened, mask, settings, items, unmasked }
}

impl SuiteReport {
    /// Sets how many lines of an error body the text shows (`--error-lines`;
    /// 0: all of them, `None`: the usual cut).
    pub fn set_error_lines(&mut self, lines: Option<usize>) {
        self.error_lines = lines;
    }

    /// Sets which columns the text shows (`--columns`).
    pub fn set_columns(&mut self, columns: Columns) {
        self.columns = columns;
    }

    /// 1 when any request failed to prepare or send, or its status or a
    /// check failed it, or `-o` could not be written.
    pub fn status(&self) -> ExitCode {
        if self.totals.failed > 0 || self.write_failed {
            ExitCode::from(FAILED)
        } else {
            ExitCode::SUCCESS
        }
    }

    /// Whether the run was cancelled before every request finished.
    pub fn cancelled(&self) -> bool {
        self.cancelled
    }

    /// Names the file `-o` will write the report to, before it is rendered.
    pub fn set_output_file(&mut self, file: PathBuf) {
        self.output_file = Some(file);
    }

    /// Records that `-o` could not be written: the requests were sent, so the
    /// report still prints, with `message` (already masked) as a warning.
    pub fn note_write_failure(&mut self, message: String) {
        self.output_file = None;
        self.warnings.push(message);
        self.write_failed = true;
    }

    /// A heading (naming the jobs when more than one went at once), a row a
    /// request (status, time, method, slug, URL, size, those `--columns`
    /// leaves out aside) with why nothing came back or which checks failed
    /// under it, then the start of a failed status's body, the total row
    /// (#369) if there are times, the totals, and where `-o` wrote it.
    pub fn text(&self) -> String {
        let mut out = format!(
            "suite  environment {}  {}",
            self.environment.as_deref().unwrap_or("(none)"),
            sent_words(self.space.as_deref(), self.named)
        );
        if self.jobs > 1 {
            out.push_str(&format!("  jobs {}", self.jobs));
        }
        out.push('\n');
        let under = |r: &SuiteResult| {
            let said = r.error_text.as_deref().unwrap_or_default();
            [r.under(), excerpt::plain(said, self.error_lines)].concat().join("\n")
        };
        let unders: Vec<String> = self.results.iter().map(under).collect();
        let shows = self.columns;
        // `[status, time, method, slug, URL, size]`, less what isn't shown.
        let row = |cells: [String; 6]| -> Vec<String> {
            let shown = [true, shows.time, shows.method, true, shows.url, shows.size];
            cells.into_iter().zip(shown).filter(|(_, shown)| *shown).map(|(cell, _)| cell).collect()
        };
        let mut rows: Vec<(Vec<String>, &str)> = self
            .results
            .iter()
            .zip(&unders)
            .map(|(r, under)| {
                let cells = row([
                    r.status.map_or_else(|| "error".to_string(), |s| s.to_string()),
                    r.elapsed_ms.map_or_else(String::new, paint::ms),
                    r.method.map_or("", Method::as_str).to_string(),
                    r.request.clone(),
                    r.url.clone().unwrap_or_default(),
                    r.size.map_or_else(String::new, |n| count(n, "byte")),
                ]);
                (cells, under.as_str())
            })
            .collect();
        let t = &self.totals;
        // The total row, after a blank line: the sum under the times, its
        // label where the rows have the slug, as in a compare run.
        if t.passed > 0 && shows.time {
            let blank = String::new;
            let label = paint::total_label(t.passed, t.requests);
            let total = row([blank(), paint::ms(t.passed_ms), blank(), label, blank(), blank()]);
            rows.extend([(Vec::new(), ""), (total, "")]);
        }
        out.push_str(&table_under(&rows));
        out.push_str(&format!(
            "\n{} requests, {} passed, {} failed, {} ms\n",
            t.requests, t.passed, t.failed, t.elapsed_ms
        ));
        // Absolute: the file is the user's, named from their working
        // directory, not the project's (R20).
        if let Some(file) = &self.output_file {
            out.push_str(&format!("written to {}\n", file.display()));
        }
        out.push_str(&warnings_text(&self.warnings));
        out
    }
}

/// Which requests a run sent, as its plain heading says.
fn sent_words(space: Option<&str>, named: bool) -> String {
    match space {
        _ if named => "requests (named)".to_string(),
        space => format!("space {}", space.unwrap_or("(all)")),
    }
}

/// What the `-o` and print flow needs of a report: an ordinary run's
/// ([`SuiteReport`]) or a compare run's ([`CompareReport`]).
pub trait Reported: Serialize {
    /// The status the run ends with when it wasn't cancelled.
    fn status(&self) -> ExitCode;
    /// Whether the run was cancelled before every request finished.
    fn cancelled(&self) -> bool;
    /// Names the file `-o` will write the report to, before it is rendered.
    fn set_output_file(&mut self, file: PathBuf);
    /// Records that `-o` could not be written, with `message` (already
    /// masked) as a warning.
    fn note_write_failure(&mut self, message: String);
    /// The plain text.
    fn text(&self) -> String;
}

impl Reported for SuiteReport {
    fn status(&self) -> ExitCode {
        SuiteReport::status(self)
    }
    fn cancelled(&self) -> bool {
        SuiteReport::cancelled(self)
    }
    fn set_output_file(&mut self, file: PathBuf) {
        SuiteReport::set_output_file(self, file);
    }
    fn note_write_failure(&mut self, message: String) {
        SuiteReport::note_write_failure(self, message);
    }
    fn text(&self) -> String {
        SuiteReport::text(self)
    }
}

#[cfg(test)]
mod tests {
    use super::outline::Line;
    use super::*;
    use std::path::Path;

    /// main: list (broken), users/get "Get user" (refused: `{{nope}}`), in
    /// the folder "Users"; admin ("Admin"): hang, sent to `base`. Selector
    /// `region` (dev's: east saved) and shared `locale` (en saved).
    fn project(root: &Path, base: &str) {
        let put = |rel: &str, text: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        put(
            "project.toml",
            "name = \"T\"\nspaces = [\"main\", \"admin\"]\n\n[space.admin]\nname = \"Admin\"\n\n\
             [environment.dev]\nname = \"Dev\"\n",
        );
        put(
            "variables.toml",
            "[base]\n\n[selectors.region]\nfields = [\"host\"]\n\n[selectors.locale]\n\
             fields = [\"lang\"]\nshared = true\n\n[options.locale.en]\nlang = \"en\"\n\n\
             [options.locale.fr]\nlang = \"fr\"\n",
        );
        put(
            "environments/dev.toml",
            &format!(
                "base = \"{base}\"\n\n[options.region.east]\nhost = \"e\"\n\n\
                 [options.region.west]\nhost = \"w\"\n"
            ),
        );
        put(
            ".postui/state.toml",
            "environment = \"dev\"\n\n[selections.dev]\nregion = \"east\"\n\n\
             [shared_selections]\nlocale = \"en\"\n",
        );
        put("requests/main/list.toml", "nope = [");
        put("requests/main/users/.folder.toml", "name = \"Users\"\n");
        put(
            "requests/main/users/get.toml",
            "name = \"Get user\"\nmethod = \"GET\"\nurl = \"{{nope}}/users\"\n",
        );
        put(
            "requests/admin/hang.toml",
            "name = \"Hang\"\nmethod = \"GET\"\nurl = \"{{base}}/h\"\n",
        );
    }

    /// What a [`Plan`] said.
    #[derive(Debug, PartialEq)]
    struct Seen {
        env: Option<String>,
        space: Option<String>,
        changed: Vec<(String, String)>,
        jobs: usize,
        lines: Vec<Line>,
        total: usize,
    }

    /// A [`Watch`] that writes down what it is told, in order.
    #[derive(Default)]
    struct Recorder {
        plan: Option<Seen>,
        events: Vec<String>,
    }

    impl Watch for Recorder {
        fn begin(&mut self, plan: &Plan) {
            self.plan = Some(Seen {
                env: plan.env.clone(),
                space: plan.space.clone(),
                changed: plan.changed.clone(),
                jobs: plan.jobs,
                lines: plan.lines.clone(),
                total: plan.total,
            });
            self.events.push("begin".into());
        }
        fn started(&mut self, index: usize, url: Option<&str>) {
            self.events.push(format!("started {index} {}", url.unwrap_or("-")));
        }
        fn finished(&mut self, index: usize, result: &SuiteResult) {
            self.events.push(format!("finished {index} {}", result.request));
        }
    }

    fn opts(selects: &[(&str, &str)]) -> RunOpts {
        RunOpts {
            env: None,
            selects: selects.iter().map(|(s, o)| (s.to_string(), o.to_string())).collect(),
            vars: vec![],
            show_secrets: false,
            timeout: Some(Duration::from_secs(30)),
        }
    }

    fn global(root: &Path) -> Global {
        Global { project: Some(root.to_str().unwrap().into()), json: false }
    }

    /// The watch hears the plan (display names, the `--select`s that differ
    /// from the saved picks, the list as the sidebar nests it) before
    /// anything starts, then each request in sidebar order: a refused or
    /// broken one is only finished (R11), a sent one is started with its
    /// URL.
    #[tokio::test]
    async fn a_watch_hears_the_plan_then_each_request_in_order() {
        let dir = tempfile::tempdir().unwrap();
        project(dir.path(), "http://127.0.0.1:9");
        let mut watch = Recorder::default();
        // `locale=en` is the saved pick: not a change.
        let opts = opts(&[("region", "west"), ("locale", "en")]);
        let Finished { report, .. } = suite(
            &global(dir.path()),
            &Which { space: Some("main".into()), names: vec![] },
            &opts,
            2,
            Keep::Nothing,
            &mut watch,
            std::future::pending(),
        )
        .await
        .unwrap();
        assert_eq!(
            watch.plan,
            Some(Seen {
                env: Some("Dev".into()),
                space: Some("main".into()),
                changed: vec![("region".into(), "west".into())],
                jobs: 2,
                lines: vec![
                    Line::Space { slug: "main".into(), name: "main".into() },
                    Line::Request { depth: 1, index: 0, method: None, name: "list".into() },
                    Line::Folder { depth: 1, path: "main/users".into(), name: "Users".into() },
                    Line::Request {
                        depth: 2,
                        index: 1,
                        method: Some(Method::Get),
                        name: "Get user".into()
                    },
                ],
                total: 2,
            })
        );
        assert_eq!(watch.events, ["begin", "finished 0 main/list", "finished 1 main/users/get"]);
        assert!(!report.cancelled());
        assert_eq!(report.results.len(), 2);
    }

    /// A selector given twice is named in the plan by the option applied,
    /// the last; back to the saved one, it is no change.
    #[tokio::test]
    async fn a_selector_given_twice_is_named_by_the_last() {
        let dir = tempfile::tempdir().unwrap();
        project(dir.path(), "http://127.0.0.1:9");
        let plan = |selects: &[(&str, &str)]| {
            let mut watch = Recorder::default();
            let g = global(dir.path());
            let opts = opts(selects);
            async move {
                suite(
                    &g,
                    &Which { space: Some("main".into()), names: vec![] },
                    &opts,
                    1,
                    Keep::Nothing,
                    &mut watch,
                    std::future::pending(),
                )
                .await
                .unwrap();
                watch.plan.unwrap().changed
            }
        };
        assert!(plan(&[("region", "west"), ("region", "east")]).await.is_empty());
        assert_eq!(
            plan(&[("region", "east"), ("locale", "fr"), ("region", "west")]).await,
            [("locale".to_string(), "fr".to_string()), ("region".to_string(), "west".to_string())]
        );
    }

    /// A project whose one space holds `requests` (slug, TOML after the
    /// URL line), each sent to `base` + `/` + its slug.
    fn checked_project(root: &Path, base: &str, requests: &[(&str, &str)]) {
        let put = |rel: &str, text: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        put("project.toml", "name = \"T\"\nspaces = [\"main\"]\n");
        for (slug, rest) in requests {
            put(
                &format!("requests/main/{slug}.toml"),
                &format!("method = \"GET\"\nurl = \"{base}/{slug}\"\n{rest}"),
            );
        }
    }

    /// Suite checks spec §2.2, §2.3: a `status` check passes a 404 it
    /// expects; a jq check fails a 200; each failure is a line under its
    /// row, and in the JSON a `checks` array beside `passed`.
    #[tokio::test]
    async fn checks_pass_and_fail_requests_and_say_why() {
        use wiremock::matchers::path;
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        for (at, status, body) in [
            ("/gone", 404, r#"{"error":"gone"}"#),
            ("/chat", 200, r#"{"finish":"length","text":"I can't see it"}"#),
            ("/plain", 200, r#"{"ok":true}"#),
        ] {
            Mock::given(path(at))
                .respond_with(ResponseTemplate::new(status).set_body_string(body))
                .mount(&server)
                .await;
        }
        let dir = tempfile::tempdir().unwrap();
        checked_project(
            dir.path(),
            &server.uri(),
            &[
                ("gone", "\n[checks]\nstatus = 404\njq = ['.error == \"gone\"']\n"),
                ("chat", "\n[checks]\njq = ['.finish == \"stop\"', '.text']\n"),
                ("plain", ""),
            ],
        );
        let Finished { report, .. } = suite(
            &global(dir.path()),
            &Which::default(),
            &opts(&[]),
            1,
            Keep::Nothing,
            &mut Quiet,
            std::future::pending(),
        )
        .await
        .unwrap();
        let passed: Vec<(&str, bool)> =
            report.results.iter().map(|r| (r.request.as_str(), r.passed())).collect();
        assert_eq!(passed, [("main/chat", false), ("main/gone", true), ("main/plain", true)]);
        assert_eq!((report.totals.passed, report.totals.failed), (2, 1));
        assert_eq!(report.status(), ExitCode::from(FAILED));

        let text = report.text();
        let chat = text.find("main/chat").expect(&text);
        let under = &text[chat..];
        assert!(
            under.contains(
                "\n    check failed: .finish == \"stop\" gave false\n    \
                 check failed: .text gave \"I can't see it\"\n"
            ),
            "{text}"
        );
        assert!(!text.contains("check failed: status"), "{text}");

        let json = serde_json::to_value(&report).unwrap();
        let results = json["results"].as_array().unwrap();
        assert_eq!(results[0]["passed"], false);
        assert_eq!(results[0]["checks"][1]["failure"], ".text gave \"I can't see it\"");
        assert_eq!(results[1]["passed"], true);
        assert_eq!(
            results[1]["checks"],
            serde_json::json!([
                {"check": "status", "expected": [404], "got": 404, "passed": true, "failure": null},
                {"check": ".error == \"gone\"", "passed": true, "failure": null},
            ])
        );
        assert_eq!(results[2]["checks"], serde_json::json!([]));
        assert_eq!(results[2]["passed"], true);
    }

    /// #369: the total row stands under the times and the slugs, sums what
    /// passed, and goes when nothing did.
    #[test]
    fn the_text_has_a_total_row() {
        let result = |request: &str, status: Option<u16>, ms: Option<u64>| SuiteResult {
            request: request.into(),
            method: Some(Method::Get),
            url: Some("http://x".into()),
            status,
            ttfb_ms: ms,
            elapsed_ms: ms,
            size: status.map(|_| 1),
            error: status.is_none().then(|| "refused".into()),
            failure: None,
            checks: Vec::new(),
            error_text: None,
            warnings: Vec::new(),
        };
        let report = |results: Vec<SuiteResult>| SuiteReport {
            environment: None,
            space: None,
            named: false,
            jobs: 1,
            totals: Totals::of(&results, 2000),
            results,
            warnings: Vec::new(),
            output_file: None,
            write_failed: false,
            cancelled: false,
            error_lines: None,
            columns: Columns::default(),
        };
        let mut results = vec![
            result("main/a", Some(200), Some(1400)),
            result("main/b", Some(500), Some(300)),
            result("main/c", None, None),
            result("main/d", Some(200), Some(52)),
        ];
        assert_eq!(
            report(results.clone()).text(),
            "suite  environment (none)  space (all)\n\
             \x20 200    1400 ms  GET  main/a      1 byte\n\
             \x20 500    300 ms   GET  main/b      1 byte\n\
             \x20 error           GET  main/c\n\
             \x20   refused\n\
             \x20 200    52 ms    GET  main/d      1 byte\n\
             \n\
             \x20        1452 ms       total of 2\n\
             \n\
             4 requests, 2 passed, 2 failed, 2000 ms\n"
        );
        // #379: with the URL; and without the times, no total row.
        let table = |columns: &str| {
            let mut report = report(results.clone());
            report.set_columns(Columns::parse(columns).unwrap());
            let text = report.text();
            let (_, table) = text.split_once('\n').unwrap();
            table.split_once("\n\n4 requests").unwrap().0.to_string()
        };
        assert_eq!(
            table("time,url"),
            "  200    1400 ms  main/a      http://x\n\
             \x20 500    300 ms   main/b      http://x\n\
             \x20 error           main/c      http://x\n\
             \x20   refused\n\
             \x20 200    52 ms    main/d      http://x\n\
             \n\
             \x20        1452 ms  total of 2"
        );
        assert_eq!(
            table("none"),
            "  200    main/a\n  500    main/b\n  error  main/c\n    refused\n  200    main/d"
        );
        results.retain(SuiteResult::passed);
        let text = report(results).text();
        assert!(text.contains("\n\n       1452 ms       total\n\n2 requests, "), "{text}");
        let text = report(vec![result("main/b", Some(500), Some(300))]).text();
        assert!(!text.contains("total"), "{text}");
    }

    /// A [`Watch`] that holds up the loop for `stall` when `slug` finishes,
    /// as a slow repaint would.
    struct Stall {
        slug: &'static str,
        stall: Duration,
    }

    impl Watch for Stall {
        fn begin(&mut self, _plan: &Plan) {}
        fn finished(&mut self, _index: usize, result: &SuiteResult) {
            if result.request == self.slug {
                std::thread::sleep(self.stall);
            }
        }
    }

    /// Suite checks spec §2.7 (T4): while the loop is held up, a send in
    /// flight keeps its own time, so a time limit doesn't judge the loop.
    /// One worker, as `Runtime::new()` starts on a one-CPU host: the loop
    /// runs on the thread blocked on it, the sends on the worker.
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_held_up_loop_adds_nothing_to_a_send_time() {
        use wiremock::matchers::path;
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(path("/fast")).respond_with(ResponseTemplate::new(200)).mount(&server).await;
        Mock::given(path("/slow"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_millis(100)))
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        checked_project(dir.path(), &server.uri(), &[("fast", ""), ("slow", "")]);
        let mut watch = Stall { slug: "main/fast", stall: Duration::from_millis(1500) };
        let Finished { report, .. } = suite(
            &global(dir.path()),
            &Which::default(),
            &opts(&[]),
            2,
            Keep::Nothing,
            &mut watch,
            std::future::pending(),
        )
        .await
        .unwrap();
        let slow = report.results.iter().find(|r| r.request == "main/slow").unwrap();
        let ms = slow.elapsed_ms.unwrap();
        assert!((100..1200).contains(&ms), "{ms} ms");
    }

    /// Spec 2026-11-13 §4: which output a run gets.
    #[test]
    fn output_mode_table() {
        assert!(matches!(mode(true, false, true, None, None), Mode::Json));
        assert!(matches!(mode(true, true, false, Some("dumb"), Some("1")), Mode::Json));
        assert!(matches!(mode(false, false, false, None, None), Mode::Plain));
        assert!(matches!(mode(false, true, true, None, None), Mode::Plain));
        assert!(matches!(mode(false, false, true, Some("dumb"), None), Mode::Plain));
        assert!(matches!(
            mode(false, false, true, Some("xterm-256color"), None),
            Mode::Live { color: true }
        ));
        assert!(matches!(mode(false, false, true, None, Some("1")), Mode::Live { color: false }));
        assert!(matches!(mode(false, false, true, None, Some("")), Mode::Live { color: true }));
    }

    /// Spec 2026-11-13 §4: `-i` needs stdin and stdout on a terminal that
    /// isn't `dumb`.
    #[test]
    fn picking_needs_both_ends_on_a_terminal() {
        assert!(can_pick(true, true, None));
        assert!(can_pick(true, true, Some("xterm-256color")));
        assert!(!can_pick(false, true, None));
        assert!(!can_pick(true, false, None));
        assert!(!can_pick(false, false, None));
        assert!(!can_pick(true, true, Some("dumb")));
    }

    /// Spec 2026-11-13 §5.4: once `cancel` completes nothing more starts,
    /// what is in flight is dropped, and the report holds only what
    /// finished. A shared selector's change is named against its one pick.
    #[tokio::test]
    async fn a_cancelled_run_reports_only_what_finished() {
        // Takes the connection and never answers.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", silent.local_addr().unwrap());
        let dir = tempfile::tempdir().unwrap();
        project(dir.path(), &base);
        let mut watch = Recorder::default();
        let opts = opts(&[("locale", "fr")]);
        let Finished { report, items, .. } = suite(
            &global(dir.path()),
            &Which::default(),
            &opts,
            1,
            Keep::Failures,
            &mut watch,
            std::future::ready(()),
        )
        .await
        .unwrap();
        let plan = watch.plan.unwrap();
        assert_eq!((plan.space, plan.total), (None, 3));
        assert_eq!(plan.changed, [("locale".to_string(), "fr".to_string())]);
        assert_eq!(
            watch.events,
            [
                "begin",
                "finished 0 main/list",
                "finished 1 main/users/get",
                format!("started 2 {base}/h").as_str()
            ]
        );
        assert!(report.cancelled());
        let slugs: Vec<&str> = report.results.iter().map(|r| r.request.as_str()).collect();
        assert_eq!(slugs, ["main/list", "main/users/get"]);
        assert_eq!(report.totals.requests, 2);
        assert_eq!(items.len(), 2);
    }

    /// Triage spec V1, I4: the failures, or with `--inspect` every request,
    /// come back in sidebar order whatever order they finished in, each by
    /// the name the listing shows, with what was sent and what came back.
    /// That has the body, so the report's text of it isn't held a second
    /// time.
    #[tokio::test]
    async fn the_failures_come_back_in_sidebar_order() {
        use wiremock::matchers::path;
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let slow = ResponseTemplate::new(500).set_delay(Duration::from_millis(200));
        Mock::given(path("/a")).respond_with(slow).mount(&server).await;
        Mock::given(path("/b")).respond_with(ResponseTemplate::new(200)).mount(&server).await;
        Mock::given(path("/c")).respond_with(ResponseTemplate::new(404)).mount(&server).await;
        let dir = tempfile::tempdir().unwrap();
        let requests = [("a", ""), ("b", ""), ("c", "name = \"The third\"\n")];
        checked_project(dir.path(), &server.uri(), &requests);
        std::fs::write(dir.path().join("requests/main/d.toml"), "nope = [").unwrap();
        for keep in [Keep::Failures, Keep::All] {
            let done = suite(
                &global(dir.path()),
                &Which::default(),
                &opts(&[]),
                4,
                keep,
                &mut Quiet,
                std::future::pending(),
            )
            .await
            .unwrap();
            let items: Vec<(&str, &str, Option<u16>)> = done
                .items
                .iter()
                .map(|item| {
                    let response = item.exchange.as_ref().and_then(|e| e.response.as_ref());
                    (item.name.as_str(), item.result.request.as_str(), response.map(|r| r.status))
                })
                .collect();
            // The sidebar goes by the names shown, not by the slugs.
            let mut want = vec![
                ("a", "main/a", Some(500)),
                ("b", "main/b", Some(200)),
                ("d", "main/d", None),
                ("The third", "main/c", Some(404)),
            ];
            if keep == Keep::Failures {
                want.remove(1);
            }
            assert_eq!(items, want);
            let broken = done.items.iter().find(|item| item.result.request == "main/d");
            assert!(broken.unwrap().exchange.is_none());
            assert_eq!(done.report.results.len(), 4);
            let said = |status| {
                let result = done.report.results.iter().find(|r| r.status == Some(status));
                result.unwrap().error_text.is_some()
            };
            assert!(said(500) && said(404));
            assert!(done.items.iter().all(|item| item.result.error_text.is_none()));
        }
    }

    /// A [`Watch`] that has the app pick another environment and options as
    /// the run starts.
    struct Switch<'a>(&'a Path);

    impl Watch for Switch<'_> {
        fn begin(&mut self, _plan: &Plan) {
            let state = "environment = \"other\"\n\n[selections.dev]\nregion = \"west\"\n\n\
                         [shared_selections]\nlocale = \"fr\"\n";
            std::fs::write(self.0.join(".postui/state.toml"), state).unwrap();
        }
    }

    /// Triage spec K6: the settings name the environment and every
    /// selector's pick, those the app had saved included, as they were when
    /// the run started.
    #[tokio::test]
    async fn the_settings_are_those_the_run_started_with() {
        for (selects, region) in [(&[][..], "east"), (&[("region", "west")][..], "west")] {
            let dir = tempfile::tempdir().unwrap();
            project(dir.path(), "http://127.0.0.1:9");
            let done = suite(
                &global(dir.path()),
                &Which { space: Some("main".into()), names: vec![] },
                &opts(selects),
                1,
                Keep::Nothing,
                &mut Switch(dir.path()),
                std::future::pending(),
            )
            .await
            .unwrap();
            let picks = [("region", region), ("locale", "en")];
            assert_eq!(
                done.settings,
                Settings {
                    root: dir.path().canonicalize().unwrap(),
                    env: Some("dev".into()),
                    selects: picks.map(|(s, o)| (s.to_string(), o.to_string())).to_vec(),
                }
            );
        }
    }
}
