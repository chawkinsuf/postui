//! A compare run (suite compare spec 2026-12-20): the same requests sent to
//! two sides at once, each side its own run down the list with its own
//! `--jobs` limit, neither waiting on the other (§6), and each request's two
//! responses compared once its second side lands. The report gives each
//! side's result, whether the two match and what differs (§7, §10, §12).
//! Every string in it has been through both sides' masks (§5).

mod board;
mod details;
mod live;
mod paint;
mod speed;

pub use details::{DETAILS_LIMIT, Details};
pub(in crate::cli) use live::CompareLive;
pub use speed::Speed;
use speed::{Faster, FasterCounts, Times};

use super::outline::{Line, SpaceRequests};
use super::paint::{pad_right, total_label};
use super::side::{Kept, Landed, SideRun, Step};
use super::{NOT_LOCAL, Reported, SuiteResult, Which, chosen, nested, sent_words, slugs_of};
use crate::cli::checks::ShownCheck;
use crate::cli::mask::Mask;
use crate::cli::out::{count, table_under};
use crate::cli::read::warnings_text;
use crate::cli::run::{FAILED, RunOpts, Session, session};
use crate::cli::{CliError, Global};
use crate::ui::cells;
use postui_core::checks::{brief, millis};
use postui_core::compare::{
    Comparison, Detail, DetailLine, Difference, LineKind, Response, Side, Skips, Strictness, View,
    summary, under_lines,
};
use postui_core::jq::diff::SecretPart;
use postui_core::model::{Compare, Method};
use serde::{Serialize, Serializer};
use std::future::Future;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::MissedTickBehavior;

/// A compare run's second side and strictness, beside side A's [`RunOpts`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareOpts {
    pub strictness: Strictness,
    /// Side B: its environment, picks and variables.
    pub b: RunOpts,
    /// The names given by `--var-a`/`--var-b`.
    pub one_side_vars: Vec<String>,
    /// `--against` as given, if it was; `b.env` is it, else side A's
    /// `--env`. The `-i` picker starts side B on it when Compare is turned
    /// on.
    pub against: Option<String>,
    /// The `--select-b`s as given; `b.selects` holds them after the
    /// `--select`s. The `-i` picker applies them when Compare is turned on.
    pub selects_b: Vec<(String, String)>,
    /// `--speed`: what the rows and the finish show of the two times
    /// (#355). The JSON has its own and ignores it.
    pub speed: Speed,
    /// `--details`: what goes under the rows (#370). The JSON ignores it.
    pub details: Details,
    /// `--details-limit`: how many differences of a request go there, 0 for
    /// all of them. Kept when `details` has no use for it: the `-i` form
    /// can step to one that does.
    pub details_limit: usize,
}

/// What a compare run is about to do, for a [`CompareWatch`]. Every string
/// has been through both masks.
pub(in crate::cli) struct ComparePlan {
    /// How output names the sides (§5).
    pub labels: [String; 2],
    /// Each side's environment, by display name.
    pub envs: [Option<String>; 2],
    /// Both sides use one environment, or neither has one. Two
    /// environments can show one name, so `envs` doesn't say.
    pub one_env: bool,
    pub space: Option<String>,
    /// Only the requests named on the command line.
    pub named: bool,
    pub strictness: Strictness,
    /// What the rows and the finish show of the two times (#355).
    pub speed: Speed,
    pub jobs: usize,
    /// Selectors whose pick differs between the sides: (selector, A's
    /// option, B's option).
    pub differing: Vec<(String, Option<String>, Option<String>)>,
    /// The variables a one-side flag gave, by name, and which sides were
    /// given one (A, B).
    pub one_side_vars: Vec<(String, [bool; 2])>,
    /// Picks both sides share that differ from the saved one, as
    /// `Plan::changed`.
    pub changed: Vec<(String, String)>,
    pub lines: Vec<Line>,
    pub total: usize,
    /// What goes under a row (#370).
    pub details: Details,
}

/// One request of a compare run: each side's result, as an ordinary run
/// gives it, and the comparison.
#[derive(Clone)]
pub(in crate::cli) struct CompareResult {
    pub request: String,
    pub method: Option<Method>,
    pub sides: [SuiteResult; 2],
    /// `None` when a side had no response.
    pub comparison: Option<Shown>,
}

/// A comparison as printed: masked.
#[derive(Clone, Default)]
pub(in crate::cli) struct Shown {
    /// At most `MAX_DIFFERENCES`, for the JSON.
    pub differences: Vec<ShownDifference>,
    /// How many more there were.
    pub more: usize,
    /// What goes under the row at `--details summary` (`under_lines`).
    pub lines: Vec<String>,
    /// What goes there in their place at `--details list`.
    pub detail: Option<Vec<DetailLine>>,
    /// How much differs, for the row (`summary`); empty for a match.
    pub summary: String,
}

/// One difference as the JSON gives it (§12): its kind, where it is and the
/// two values as short text, masked and clipped as a failed check's text
/// is; `None` for what a side lacks or a difference doesn't have. `line` is
/// its §10 line, masked, so a difference without two values (a skip entry's
/// message, text that parts at a line) still says what it is.
#[derive(Clone, Serialize)]
pub(in crate::cli) struct ShownDifference {
    pub kind: &'static str,
    pub at: Option<String>,
    pub a: Option<String>,
    pub b: Option<String>,
    pub line: String,
}

impl CompareResult {
    /// Whether the two responses match; `None` when there was no comparison.
    pub fn matched(&self) -> Option<bool> {
        self.comparison.as_ref().map(|c| c.differences.is_empty() && c.more == 0)
    }

    /// Both sides passed their checks and the responses match (§7).
    pub fn passed(&self) -> bool {
        self.checks_passed() && self.matched() == Some(true)
    }

    /// Both sides passed their checks, whether or not they match: a request
    /// the per-side totals count (§7).
    fn checks_passed(&self) -> bool {
        self.sides.iter().all(SuiteResult::passed)
    }

    /// The two sides' times, when the request is compared on them: both
    /// sides passed their checks, the requests the per-side totals count
    /// (#355, R8).
    pub fn times(&self) -> Option<Times> {
        let [a, b] = &self.sides;
        match (a.elapsed_ms, b.elapsed_ms) {
            (Some(a), Some(b)) if self.checks_passed() => Some(Times { a, b }),
            _ => None,
        }
    }

    /// The file couldn't be read: one result for both sides (§6). Only such
    /// a request has no method.
    fn unreadable(&self) -> bool {
        self.method.is_none()
    }

    /// [`under_lines`](Self::under_lines) as text.
    pub fn under(&self, labels: &[String; 2]) -> Vec<String> {
        self.under_lines(labels).into_iter().map(|line| line.lead + &line.text).collect()
    }

    /// Each side's send error or failed checks, `<label>: ` first, then the
    /// difference lines. A file that couldn't be read says so once.
    pub fn under_lines(&self, labels: &[String; 2]) -> Vec<Under> {
        let failed = |text: String| Under { kind: None, lead: String::new(), text };
        if self.unreadable() {
            return self.sides[0].under().into_iter().map(failed).collect();
        }
        let sides = self.sides.iter().zip(labels).flat_map(|(side, label)| {
            side.under().into_iter().map(move |line| failed(format!("{label}: {line}")))
        });
        let Some(c) = &self.comparison else { return sides.collect() };
        match &c.detail {
            None => sides.chain(c.lines.iter().cloned().map(failed)).collect(),
            Some(lines) => sides.chain(lines.iter().map(|line| detailed(line, labels))).collect(),
        }
    }
}

/// One line under a row.
pub(in crate::cli) struct Under {
    /// What it is, with `--details list` or `diff`; `None` for a failure or a
    /// difference of the summary.
    pub kind: Option<LineKind>,
    /// The indented label of the side a value is on, and its gap; empty for
    /// any other line.
    pub lead: String,
    pub text: String,
}

/// A list's `line`, the sides' values starting in one column.
fn detailed(line: &DetailLine, labels: &[String; 2]) -> Under {
    let lead = match line.kind {
        LineKind::Side(side) => {
            let width = labels.iter().map(|label| cells(label)).max().unwrap_or(0);
            format!("  {}  ", pad_right(&labels[at(side)], width))
        }
        _ => String::new(),
    };
    Under { kind: Some(line.kind), lead, text: line.text.clone() }
}

/// What follows a compare run as it goes: the live view, or [`QuietCompare`]
/// for the plain and JSON reports. Requests are numbered by their place in
/// sidebar order.
pub(in crate::cli) trait CompareWatch {
    /// Before the first request starts.
    fn begin(&mut self, plan: &ComparePlan);
    /// One side's request `index` was prepared and is going out.
    fn started(&mut self, side: Side, index: usize) {
        let _ = (side, index);
    }
    /// One side of request `index` has its result.
    fn landed(&mut self, side: Side, index: usize, result: &SuiteResult) {
        let _ = (side, index, result);
    }
    /// Both sides have landed and the comparison, if there is one, is in.
    fn finished(&mut self, index: usize, result: &CompareResult) {
        let _ = (index, result);
    }
    /// Whether [`CompareWatch::tick`] wants calling about ten times a
    /// second.
    fn ticks(&self) -> bool {
        false
    }
    fn tick(&mut self) {}
}

/// A [`CompareWatch`] that shows nothing: the plain and JSON reports print
/// once, at the end.
pub struct QuietCompare;

impl CompareWatch for QuietCompare {
    fn begin(&mut self, _plan: &ComparePlan) {}
}

/// `e`, from setting up side `label`, saying which side (§4).
pub(super) fn on_side(label: &str, e: CliError) -> CliError {
    CliError { message: format!("side {label}: {}", e.message), ..e }
}

/// Each selector's pick on the side `s` (its `--select`s applied), in
/// `variables.toml` order; `None` where it has none.
fn picks(s: &Session) -> Vec<(String, Option<String>)> {
    let env = s.env.as_deref().unwrap_or_default();
    let project = &s.project;
    let pick = |name: &str, shared: bool| {
        if shared {
            project.local().shared_selections.get(name).cloned()
        } else {
            project.selections_for(env).get(name).cloned()
        }
    };
    let selectors = &project.variables().selectors;
    selectors.iter().map(|(name, decl)| (name.clone(), pick(name, decl.shared))).collect()
}

/// `line` with its name through `mask`.
fn masked(line: Line, mask: &Mask) -> Line {
    match line {
        Line::Space { name } => Line::Space { name: mask.apply(&name) },
        Line::Folder { depth, name } => Line::Folder { depth, name: mask.apply(&name) },
        Line::Request { depth, index, method, name } => {
            Line::Request { depth, index, method, name: mask.apply(&name) }
        }
    }
}

/// The index of `side` in a pair.
fn at(side: Side) -> usize {
    match side {
        Side::A => 0,
        Side::B => 1,
    }
}

/// A kept response as a comparison reads it.
fn response(kept: &Kept) -> Response<'_> {
    Response { status: kept.status, headers: &kept.headers, body: &kept.body }
}

/// `d` as the JSON gives it, every value through `mask` and clipped; its
/// line names the sides by `labels`.
fn shown_difference(
    d: &Difference,
    labels: [&str; 2],
    mask: &dyn Fn(&str) -> String,
) -> ShownDifference {
    let v = |text: &str| brief(&mask(text));
    // An empty path is a stream's count of values, or a limit that names
    // no skip entry: nowhere in particular.
    let path = |p: &str| (!p.is_empty()).then(|| v(p));
    let both = |a: String, b: String| (Some(a), Some(b));
    let (at, (a, b)) = match d {
        Difference::Status { a, b } => (None, both(a.to_string(), b.to_string())),
        Difference::Header { name, a, b } => {
            (Some(v(name)), (a.as_deref().map(v), b.as_deref().map(v)))
        }
        Difference::Value { at, a, b } => (path(at), both(v(a), v(b))),
        // The value on the side that has the key; the other lacks it.
        Difference::OnlyOn { at, side: Side::A, value, .. } => (path(at), (Some(v(value)), None)),
        Difference::OnlyOn { at, side: Side::B, value, .. } => (path(at), (None, Some(v(value)))),
        Difference::Length { at, a, b, .. } => (path(at), both(a.to_string(), b.to_string())),
        Difference::Kinds { at, a, b } => (path(at), both(a.clone(), b.clone())),
        Difference::Text { line } => (Some(format!("line {line}")), (None, None)),
        Difference::Bytes { a, b } => (None, both(count(*a, "byte"), count(*b, "byte"))),
        Difference::JsonOnOne { json: side } => {
            let (json, not) = ("JSON".to_string(), "not JSON".to_string());
            (None, if *side == Side::A { both(json, not) } else { both(not, json) })
        }
        Difference::Skip { entry, .. } => (path(entry), (None, None)),
    };
    ShownDifference { kind: d.kind(), at, a, b, line: d.line(labels, mask) }
}

/// A request's sides as they land, until both have.
#[derive(Default)]
struct Pending {
    sides: [Option<SuiteResult>; 2],
    kept: [Option<Kept>; 2],
    /// Both sides are in: the request is being compared, or has finished.
    done: bool,
}

/// A comparison and what was written of it.
type Compared = (Comparison, Vec<DetailLine>);

/// Where each request of a compare run stands, and the comparisons running.
struct Pairs {
    pending: Vec<Pending>,
    results: Vec<Option<CompareResult>>,
    /// Each comparison runs off the async loop, as checks do (§6), and
    /// gives back the request's index and sides beside it.
    comparing: JoinSet<(usize, [SuiteResult; 2], Compared)>,
    /// As many run at once as each side sends (`--jobs`); the rest wait with
    /// their bodies unread. One can hold many times its bodies' size, and a
    /// diff has seconds to finish in. The sends don't wait for them: C4 of
    /// the compare spec.
    turns: Arc<Semaphore>,
    strictness: Strictness,
    /// What to write of each comparison while its bodies are held.
    detail: Detail,
    labels: [String; 2],
    mask: Mask,
    /// The mask's secrets that are JSON.
    json_secrets: Arc<[SecretPart]>,
    /// `project.toml`'s `[compare]`, which every request's adds to.
    project: Compare,
    limit: Duration,
}

impl Pairs {
    /// A request whose file can't be read, read before the other side
    /// started it: its result is both sides' at once (§6), and the other
    /// side passes over it.
    fn unreadable(&mut self, landed: Landed, watch: &mut dyn CompareWatch) {
        let Landed { index, result, .. } = landed;
        self.pending[index].done = true;
        watch.landed(Side::A, index, &result);
        watch.landed(Side::B, index, &result);
        self.finish(index, [result.clone(), result], None, watch);
    }

    /// Whether request `index` has both sides' results: it is being
    /// compared or has finished.
    fn done(&self, index: usize) -> bool {
        self.pending[index].done
    }

    /// `side`'s result for a request. The second side to land starts the
    /// comparison when both have a response, else finishes the request.
    fn land(&mut self, side: Side, landed: Landed, watch: &mut dyn CompareWatch) {
        let Landed { index, mut result, kept, compare } = landed;
        let pending = &mut self.pending[index];
        result.url = result.url.map(|url| self.mask.apply(&url));
        watch.landed(side, index, &result);
        pending.sides[at(side)] = Some(result);
        pending.kept[at(side)] = kept;
        let sides = match std::mem::take(&mut pending.sides) {
            [Some(a), Some(b)] => [a, b],
            waiting => {
                pending.sides = waiting;
                return;
            }
        };
        pending.done = true;
        match std::mem::take(&mut pending.kept) {
            [Some(a), Some(b)] => {
                let skips = Skips::of(&self.project, &compare);
                let (strictness, limit, detail) = (self.strictness, self.limit, self.detail);
                let (labels, mask) = (self.labels.clone(), self.mask.clone());
                let json_secrets = Arc::clone(&self.json_secrets);
                let compare = move || {
                    let (ra, rb) = (response(&a), response(&b));
                    let labels = [labels[0].as_str(), labels[1].as_str()];
                    let mask = |text: &str| mask.apply(text);
                    let view = View { detail, labels, mask: &mask, json_secrets: &json_secrets };
                    postui_core::compare::compare(strictness, &ra, &rb, &skips, limit, &view)
                };
                let turns = Arc::clone(&self.turns);
                self.comparing.spawn(async move {
                    let _turn = turns.acquire_owned().await.expect("never closed");
                    match tokio::task::spawn_blocking(compare).await {
                        Ok(c) => (index, sides, c),
                        // Nothing aborts it: it panicked.
                        Err(e) => std::panic::resume_unwind(e.into_panic()),
                    }
                });
            }
            // A side with no response: nothing to compare.
            _ => self.finish(index, sides, None, watch),
        }
    }

    /// Request `index` is done: both `sides` and the comparison, if any.
    fn finish(
        &mut self,
        index: usize,
        sides: [SuiteResult; 2],
        comparison: Option<Compared>,
        watch: &mut dyn CompareWatch,
    ) {
        let comparison = comparison.map(|(c, lines)| {
            let detail = (self.detail != Detail::Summary).then_some(lines);
            Shown { detail, ..self.shown(&c) }
        });
        let method = sides[0].method.or(sides[1].method);
        let result = CompareResult { request: sides[0].request.clone(), method, sides, comparison };
        watch.finished(index, &result);
        self.results[index] = Some(result);
    }

    /// `c` masked: the JSON's differences and the summary's lines.
    fn shown(&self, c: &Comparison) -> Shown {
        let mask = |text: &str| self.mask.apply(text);
        let labels = [self.labels[0].as_str(), self.labels[1].as_str()];
        Shown {
            differences: c.differences.iter().map(|d| shown_difference(d, labels, &mask)).collect(),
            more: c.more,
            lines: under_lines(c, labels, &mask),
            detail: None,
            summary: summary(c),
        }
    }
}

/// What a compare run needs before its first request: the two sides'
/// sessions, each masking with both sides' secrets, and the requests
/// `which` picks by space, listed from side A's project. An error here is
/// one the run can't start for.
pub(super) fn set_up(
    g: &Global,
    which: &Which,
    a: &RunOpts,
    compare: &CompareOpts,
) -> Result<([Session; 2], Vec<SpaceRequests>), CliError> {
    let mut sa = session(g, a).map_err(|e| on_side("A", e))?;
    let mut sb = session(g, &compare.b).map_err(|e| on_side("B", e))?;
    // A difference line, or one side's checks, can hold a value from the
    // other side's secrets: each side masks with both.
    let mask = Mask::both(&sa.mask, &sb.mask);
    (sa.mask, sb.mask) = (mask.clone(), mask);
    let (spaces, slugs) = chosen(&sa, which)?;
    // Before anything is sent on either side.
    sa.check_vars(&slugs, NOT_LOCAL).map_err(|e| on_side("A", e))?;
    sb.check_vars(&slugs, NOT_LOCAL).map_err(|e| on_side("B", e))?;
    Ok(([sa, sb], spaces))
}

/// Runs the requests `which` picks on two sides at once: side A from `a`,
/// side B from `compare.b`, each up to `jobs` at once and neither waiting on
/// the other (C3, C4). The list is read once, from side A's project. When
/// `cancel` completes nothing more starts on either side, what is in flight
/// is dropped, and the report holds only the requests both sides finished.
/// Both sides' masks, as one, come back beside the report.
pub async fn compare_suite(
    g: &Global,
    which: &Which,
    a: &RunOpts,
    compare: &CompareOpts,
    jobs: usize,
    watch: &mut dyn CompareWatch,
    cancel: impl Future<Output = ()>,
) -> Result<(CompareReport, Mask), CliError> {
    let ([sa, sb], spaces) = set_up(g, which, a, compare)?;
    let mask = sa.mask.clone();
    let slugs = slugs_of(&spaces);
    let n = slugs.len();

    let envs = [&sa, &sb].map(|s| s.env.as_deref().map(|env| mask.apply(&s.project.env_name(env))));
    let one_env = sa.env == sb.env;
    let labels = match &envs {
        [Some(a), Some(b)] if !one_env => [a.clone(), b.clone()],
        _ => ["A".to_string(), "B".to_string()],
    };
    let (picks_a, picks_b) = (picks(&sa), picks(&sb));
    let pick = |picks: &[(String, Option<String>)], selector: &str| {
        picks.iter().find(|(name, _)| name == selector).and_then(|(_, pick)| pick.clone())
    };
    let shown = |option: Option<String>| option.map(|o| mask.apply(&o));
    let differing = picks_a
        .iter()
        .filter_map(|(selector, a)| {
            let b = pick(&picks_b, selector);
            (*a != b).then(|| (mask.apply(selector), shown(a.clone()), shown(b)))
        })
        .collect();
    let mut changed: Vec<(String, String)> = Vec::new();
    for (selector, option) in sa.changed.iter().chain(&sb.changed) {
        let shared = pick(&picks_a, selector) == pick(&picks_b, selector);
        if shared && !changed.iter().any(|(named, _)| *named == mask.apply(selector)) {
            changed.push((mask.apply(selector), mask.apply(option)));
        }
    }
    // A side was given a one-side variable when its `--var`s hold the name:
    // one given to both sides by `--var` is not in `one_side_vars`.
    let given = |side: &RunOpts, name: &str| side.vars.iter().any(|(var, _)| var == name);
    let one_side_vars = compare
        .one_side_vars
        .iter()
        .map(|name| (mask.apply(name), [given(a, name), given(&compare.b, name)]))
        .collect();
    let plan = ComparePlan {
        labels: labels.clone(),
        envs,
        one_env,
        space: which.space().map(|space| mask.apply(&sa.project.space_name(space))),
        named: which.named(),
        strictness: compare.strictness,
        speed: compare.speed,
        jobs,
        differing,
        one_side_vars,
        changed,
        lines: nested(&sa.project, &spaces).into_iter().map(|line| masked(line, &mask)).collect(),
        total: n,
        details: compare.details,
    };
    watch.begin(&plan);

    let meta = sa.project.meta();
    let mut pairs = Pairs {
        pending: (0..n).map(|_| Pending::default()).collect(),
        results: vec![None; n],
        comparing: JoinSet::new(),
        turns: Arc::new(Semaphore::new(jobs.min(Semaphore::MAX_PERMITS))),
        strictness: compare.strictness,
        // The JSON has none of it (#370, D7).
        detail: if g.json {
            Detail::Summary
        } else {
            compare.details.detail(compare.details_limit)
        },
        labels: labels.clone(),
        json_secrets: mask.json_secrets().into(),
        mask: mask.clone(),
        project: meta.compare.clone(),
        limit: meta.jq_limit(),
    };
    let slugs: Arc<[String]> = slugs.into();
    let mut ra = SideRun::new(sa, Arc::clone(&slugs), a.show_secrets, true);
    let mut rb = SideRun::new(sb, slugs, compare.b.show_secrets, true);
    let began = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    // Prepares run inline between ticks: a late tick is one tick, not a
    // burst of them.
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    tokio::pin!(cancel);
    let mut cancelled = false;
    loop {
        // Each side starts what it has room for, whatever the other side is
        // doing (C3, C4).
        for side in [Side::A, Side::B] {
            let (run, other) = match side {
                Side::A => (&mut ra, &rb),
                Side::B => (&mut rb, &ra),
            };
            while run.in_flight() < jobs
                && let Some(index) = run.next()
            {
                // The other side read the file first and it couldn't be
                // read: that was this side's result too.
                if pairs.done(index) {
                    run.skip();
                    continue;
                }
                match run.start_next() {
                    Step::Started { index, .. } => watch.started(side, index),
                    // The file can be edited between the two sides' reads,
                    // so one side's read stands for both only while the
                    // other hasn't read it.
                    Step::Landed(landed)
                        if landed.result.method.is_none() && !other.reached(index) =>
                    {
                        pairs.unreadable(*landed, watch)
                    }
                    Step::Landed(landed) => pairs.land(side, *landed, watch),
                }
            }
        }
        if ra.done() && rb.done() && pairs.comparing.is_empty() {
            break;
        }
        tokio::select! {
            Some(joined) = ra.join_next() => match joined {
                Ok(landed) => pairs.land(Side::A, landed, watch),
                // A send that was aborted ends the run as a cancel does.
                Err(()) => {
                    cancelled = true;
                    break;
                }
            },
            Some(joined) = rb.join_next() => match joined {
                Ok(landed) => pairs.land(Side::B, landed, watch),
                Err(()) => {
                    cancelled = true;
                    break;
                }
            },
            Some(joined) = pairs.comparing.join_next() => match joined {
                Ok((index, sides, c)) => pairs.finish(index, sides, Some(c), watch),
                // A panic in a comparison is a bug: it surfaces as it would
                // inline.
                Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
                Err(_) => {
                    cancelled = true;
                    break;
                }
            },
            _ = tick.tick(), if watch.ticks() => watch.tick(),
            () = &mut cancel => {
                cancelled = true;
                break;
            }
        }
    }
    let wall = millis(began.elapsed());
    let results: Vec<CompareResult> = pairs.results.into_iter().flatten().collect();
    let totals = totals_of(&results, wall);
    // The two sides opened one project, and mostly prepare alike: a warning
    // both give is listed once.
    let opened = ra.s.warnings.iter().chain(&rb.s.warnings).map(|w| mask.apply(w));
    let prepared = ra.request_warnings().iter().chain(rb.request_warnings()).cloned();
    let mut warnings: Vec<String> = Vec::new();
    for warning in opened.chain(prepared) {
        if !warnings.contains(&warning) {
            warnings.push(warning);
        }
    }
    let side = |run: &SideRun, label: &str| SideOf {
        label: label.to_string(),
        environment: run.s.env.as_deref().map(|env| mask.apply(env)),
    };
    let report = CompareReport {
        compare: compare.strictness,
        speed: compare.speed,
        sides: [side(&ra, &labels[0]), side(&rb, &labels[1])],
        space: which.space().map(|space| mask.apply(space)),
        named: which.named(),
        jobs,
        results,
        totals,
        warnings,
        output_file: None,
        labels,
        details: compare.details,
        write_failed: false,
        cancelled,
    };
    Ok((report, mask))
}

/// A side of the run as the JSON names it.
#[derive(Serialize)]
struct SideOf {
    label: String,
    environment: Option<String>,
}

#[derive(Serialize)]
struct CompareTotals {
    requests: usize,
    passed: usize,
    failed: usize,
    /// The run's wall-clock time.
    elapsed_ms: u64,
    /// The requests whose checks passed on both sides (§7).
    compared_requests: usize,
    /// Each side's `elapsed_ms` summed over those, side A first.
    compared_ms: [u64; 2],
    /// Over those, how many each side was faster on, and on how many the
    /// two were equal (#355).
    faster: FasterCounts,
}

/// The totals of `results`, from a run that took `elapsed_ms`.
fn totals_of(results: &[CompareResult], elapsed_ms: u64) -> CompareTotals {
    let passed = results.iter().filter(|r| r.passed()).count();
    let compared: Vec<&CompareResult> = results.iter().filter(|r| r.checks_passed()).collect();
    let ms = |side: usize| compared.iter().map(|r| r.sides[side].elapsed_ms.unwrap_or(0)).sum();
    let mut faster = FasterCounts::default();
    for times in results.iter().filter_map(CompareResult::times) {
        faster.add(times.faster());
    }
    CompareTotals {
        requests: results.len(),
        passed,
        failed: results.len() - passed,
        elapsed_ms,
        compared_requests: compared.len(),
        compared_ms: [ms(0), ms(1)],
        faster,
    }
}

/// `postui suite` comparing two sides (§12). Every string in it has been
/// through both sides' masks.
#[derive(Serialize)]
pub struct CompareReport {
    compare: Strictness,
    /// What the text shows of the two times; the JSON has `faster` with
    /// every option (#355, R15).
    #[serde(skip)]
    speed: Speed,
    sides: [SideOf; 2],
    space: Option<String>,
    /// Only the requests named on the command line were sent, so a `null`
    /// `space` isn't the whole project.
    named: bool,
    /// How many requests each side sent at once at most (`--jobs`).
    jobs: usize,
    #[serde(serialize_with = "results_json")]
    results: Vec<CompareResult>,
    totals: CompareTotals,
    warnings: Vec<String>,
    /// The absolute path `-o` writes the report to; `null` without `-o`, or
    /// when it could not be written.
    output_file: Option<PathBuf>,
    #[serde(skip)]
    labels: [String; 2],
    /// What the text has under its rows. The JSON is the same with every
    /// value (#370, D7).
    #[serde(skip)]
    details: Details,
    /// `-o` could not be written (a warning says so): the run failed.
    #[serde(skip)]
    write_failed: bool,
    /// The run was cancelled: `results` holds only the requests both sides
    /// finished.
    #[serde(skip)]
    cancelled: bool,
}

/// `results` as the JSON gives them: each side what an ordinary result
/// holds but the request and method, with `passed`, then `match`, the
/// differences and whether the request passed.
fn results_json<S: Serializer>(results: &[CompareResult], s: S) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct SideJson<'a> {
        url: &'a Option<String>,
        status: Option<u16>,
        ttfb_ms: Option<u64>,
        elapsed_ms: Option<u64>,
        size: Option<usize>,
        error: &'a Option<String>,
        checks: &'a [ShownCheck],
        passed: bool,
    }
    #[derive(Serialize)]
    struct Json<'a> {
        request: &'a str,
        method: Option<Method>,
        sides: [SideJson<'a>; 2],
        #[serde(rename = "match")]
        matched: Option<bool>,
        differences: &'a [ShownDifference],
        more_differences: usize,
        passed: bool,
        /// The faster side, `null` when not compared (#355).
        faster: Option<Faster>,
    }
    fn side(r: &SuiteResult) -> SideJson<'_> {
        SideJson {
            url: &r.url,
            status: r.status,
            ttfb_ms: r.ttfb_ms,
            elapsed_ms: r.elapsed_ms,
            size: r.size,
            error: &r.error,
            checks: &r.checks,
            passed: r.passed(),
        }
    }
    s.collect_seq(results.iter().map(|r| Json {
        request: &r.request,
        method: r.method,
        sides: [side(&r.sides[0]), side(&r.sides[1])],
        matched: r.matched(),
        differences: r.comparison.as_ref().map_or(&[], |c| c.differences.as_slice()),
        more_differences: r.comparison.as_ref().map_or(0, |c| c.more),
        passed: r.passed(),
        faster: r.times().map(Times::faster),
    }))
}

impl CompareReport {
    /// How many requests passed their checks on both sides, and each
    /// side's time over them (§7).
    pub(in crate::cli) fn compared(&self) -> (usize, Times) {
        let [a, b] = self.totals.compared_ms;
        (self.totals.compared_requests, Times { a, b })
    }

    /// The run's wall-clock time.
    pub(in crate::cli) fn elapsed_ms(&self) -> u64 {
        self.totals.elapsed_ms
    }
}

impl Reported for CompareReport {
    /// 1 when any request failed (§7) or `-o` could not be written.
    fn status(&self) -> ExitCode {
        if self.totals.failed > 0 || self.write_failed {
            ExitCode::from(FAILED)
        } else {
            ExitCode::SUCCESS
        }
    }

    fn cancelled(&self) -> bool {
        self.cancelled
    }

    fn set_output_file(&mut self, file: PathBuf) {
        self.output_file = Some(file);
    }

    fn note_write_failure(&mut self, message: String) {
        self.output_file = None;
        self.warnings.push(message);
        self.write_failed = true;
    }

    /// A heading, each side's label over its columns, a row a request (each
    /// side's status and time, whether the two match, method, slug, and how
    /// much differs) with what `--details` puts under it, the total row
    /// (#363), the totals, and where `-o` wrote it (§12).
    fn text(&self) -> String {
        let environment =
            |side: &SideOf| side.environment.as_deref().unwrap_or("(none)").to_string();
        let [a, b] = &self.sides;
        // One name when both sides use one environment.
        let environment = if a.environment == b.environment {
            environment(a)
        } else {
            format!("{} / {}", environment(a), environment(b))
        };
        let mut out = format!(
            "suite  environment {environment}  {}  compare {}",
            sent_words(self.space.as_deref(), self.named),
            self.compare.as_str()
        );
        if self.jobs > 1 {
            out.push_str(&format!("  jobs {}", self.jobs));
        }
        out.push('\n');
        let under = |r: &CompareResult| match self.details {
            Details::None => String::new(),
            _ => r.under(&self.labels).join("\n"),
        };
        let unders: Vec<String> = self.results.iter().map(under).collect();
        let status =
            |side: &SuiteResult| side.status.map_or_else(|| "error".to_string(), |s| s.to_string());
        // A side's status and time are one cell of the table, the statuses
        // padded alike, so the side's label heads the two (#354).
        let status_col = [0, 1]
            .map(|at| self.results.iter().map(|r| cells(&status(&r.sides[at]))).max().unwrap_or(0));
        let side = |r: &CompareResult, at: usize| {
            let side = &r.sides[at];
            let time = side.elapsed_ms.map_or_else(String::new, |ms| format!("{ms} ms"));
            format!("{}  {time}", pad_right(&status(side), status_col[at]))
        };
        let mut rows: Vec<(Vec<String>, &str)> = Vec::new();
        // The label line heads rows: a run with no result has none.
        if !self.results.is_empty() {
            rows.push((self.labels.to_vec(), ""));
        }
        rows.extend(self.results.iter().zip(&unders).map(|(r, under)| {
            let compared = match r.matched() {
                Some(true) => "match",
                Some(false) => "differs",
                None => "-",
            };
            let mut row = vec![side(r, 0), side(r, 1)];
            // The time columns, before `match` as in the live view (#355).
            row.extend(speed::plain_columns(r.times(), self.speed));
            // How much differs comes last, after the slug, so no column
            // moves; empty on every other row (task #353).
            let summary = r.comparison.as_ref().map_or("", |c| c.summary.as_str());
            row.extend([
                compared.to_string(),
                r.method.map_or("", Method::as_str).to_string(),
                r.request.clone(),
                summary.to_string(),
            ]);
            (row, under.as_str())
        }));
        let t = &self.totals;
        let (counted, sums) = self.compared();
        // The total row, after a blank line: each sum under its side's
        // times, its label where the rows have the slug (#363).
        if counted > 0 {
            let sum =
                |at: usize| format!("{}  {} ms", " ".repeat(status_col[at]), [sums.a, sums.b][at]);
            let mut row = vec![sum(0), sum(1)];
            row.extend(speed::plain_columns(Some(sums), self.speed));
            row.extend([String::new(), String::new(), total_label(counted, t.requests)]);
            rows.extend([(Vec::new(), ""), (row, "")]);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::Failure;
    use postui_core::prepare::SECRET_MASK;
    use std::path::Path;
    use std::sync::Mutex;
    use wiremock::matchers::{any, path};
    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

    fn put(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A project of one space, `main`, with environments `v1` and `v2`
    /// whose `base` is `a_base` and `b_base`; each of `requests` (slug,
    /// TOML after the URL line) is sent to `{{base}}/<slug>`.
    fn two_sided(root: &Path, a_base: &str, b_base: &str, requests: &[(&str, &str)]) {
        put(
            root,
            "project.toml",
            "name = \"T\"\nspaces = [\"main\"]\n\n[environment.v1]\nname = \"v1\"\n\n\
             [environment.v2]\nname = \"v2\"\n",
        );
        put(root, "variables.toml", "[base]\n");
        put(root, "environments/v1.toml", &format!("base = \"{a_base}\"\n"));
        put(root, "environments/v2.toml", &format!("base = \"{b_base}\"\n"));
        for (slug, rest) in requests {
            put(
                root,
                &format!("requests/main/{slug}.toml"),
                &format!("method = \"GET\"\nurl = \"{{{{base}}}}/{slug}\"\n{rest}"),
            );
        }
    }

    fn opts(env: &str) -> RunOpts {
        RunOpts {
            env: Some(env.into()),
            selects: vec![],
            vars: vec![],
            show_secrets: false,
            timeout: Some(Duration::from_secs(30)),
        }
    }

    fn against(env: &str) -> CompareOpts {
        CompareOpts {
            strictness: Strictness::Exact,
            b: opts(env),
            one_side_vars: vec![],
            against: Some(env.to_string()),
            selects_b: vec![],
            speed: Speed::Off,
            details: Details::Summary,
            details_limit: DETAILS_LIMIT,
        }
    }

    fn global(root: &Path) -> Global {
        Global { project: Some(root.to_str().unwrap().into()), json: false }
    }

    /// The run's report, or the test fails with its error.
    async fn run(
        root: &Path,
        a: &RunOpts,
        b: &CompareOpts,
        jobs: usize,
        watch: &mut dyn CompareWatch,
    ) -> CompareReport {
        match compare_suite(&global(root), &Which::All, a, b, jobs, watch, std::future::pending())
            .await
        {
            Ok((report, _)) => report,
            Err(e) => panic!("{}", e.message),
        }
    }

    /// A [`CompareWatch`] that writes down what it is told, in order.
    #[derive(Default)]
    struct Recorder {
        labels: Vec<String>,
        differing: Vec<(String, Option<String>, Option<String>)>,
        one_side_vars: Vec<(String, [bool; 2])>,
        /// The live view's header line, then its column header's lines.
        head: Vec<String>,
        events: Vec<String>,
    }

    impl CompareWatch for Recorder {
        fn begin(&mut self, plan: &ComparePlan) {
            self.labels = plan.labels.to_vec();
            self.differing = plan.differing.clone();
            self.one_side_vars = plan.one_side_vars.clone();
            let layout = paint::Layout::whole(paint::lead(&plan.lines), plan.speed);
            let columns = paint::columns(plan, layout, 200);
            let head = std::iter::once(paint::header(plan)).chain(columns);
            self.head = head.map(|line| super::super::paint::paint(&line, false)).collect();
            self.events.push("begin".into());
        }
        fn started(&mut self, side: Side, index: usize) {
            self.events.push(format!("started {side:?} {index}"));
        }
        fn landed(&mut self, side: Side, index: usize, _result: &SuiteResult) {
            self.events.push(format!("landed {side:?} {index}"));
        }
        fn finished(&mut self, index: usize, result: &CompareResult) {
            self.events.push(format!("finished {index} {}", result.request));
        }
    }

    impl Recorder {
        fn at(&self, event: &str) -> usize {
            self.events.iter().position(|e| e == event).unwrap_or_else(|| panic!("{event}"))
        }
    }

    async fn serve(server: &MockServer, at: &str, template: ResponseTemplate) {
        Mock::given(path(at)).respond_with(template).mount(server).await;
    }

    /// Answers every request after `delay`, noting when each came in.
    struct Arrivals {
        delay: Duration,
        at: Arc<Mutex<Vec<Instant>>>,
    }

    impl Respond for Arrivals {
        fn respond(&self, _request: &Request) -> ResponseTemplate {
            self.at.lock().unwrap().push(Instant::now());
            ResponseTemplate::new(200).set_delay(self.delay)
        }
    }

    /// A server answering every request after `delay`, and the times they
    /// came in.
    async fn arrivals(delay: Duration) -> (MockServer, Arc<Mutex<Vec<Instant>>>) {
        let server = MockServer::start().await;
        let at = Arc::new(Mutex::new(Vec::new()));
        Mock::given(any())
            .respond_with(Arrivals { delay, at: Arc::clone(&at) })
            .mount(&server)
            .await;
        (server, at)
    }

    /// The most of `times` within any span shorter than `window`. A request
    /// answered `window` after it came in is in flight until then, so N
    /// arrivals that close together were N sends in flight at once.
    fn most_within(times: &[Instant], window: Duration) -> usize {
        let mut times = times.to_vec();
        times.sort();
        (0..times.len())
            .map(|i| times[i..].iter().take_while(|t| **t - times[i] < window).count())
            .max()
            .unwrap_or(0)
    }

    /// C3: `--jobs 3` is three in flight per side, never more on one, and
    /// the two sides together have more than three.
    #[tokio::test]
    async fn each_side_keeps_to_its_jobs() {
        let delay = Duration::from_millis(100);
        let (a, at_a) = arrivals(delay).await;
        let (b, at_b) = arrivals(delay).await;
        let dir = tempfile::tempdir().unwrap();
        let slugs: Vec<String> = (0..8).map(|n| format!("r{n}")).collect();
        let requests: Vec<(&str, &str)> = slugs.iter().map(|s| (s.as_str(), "")).collect();
        two_sided(dir.path(), &a.uri(), &b.uri(), &requests);
        let report = run(dir.path(), &opts("v1"), &against("v2"), 3, &mut QuietCompare).await;
        assert_eq!(report.results.len(), 8);
        let (at_a, at_b) = (at_a.lock().unwrap().clone(), at_b.lock().unwrap().clone());
        assert_eq!((at_a.len(), at_b.len()), (8, 8));
        assert!(most_within(&at_a, delay) <= 3, "side A: {}", most_within(&at_a, delay));
        assert!(most_within(&at_b, delay) <= 3, "side B: {}", most_within(&at_b, delay));
        let together: Vec<Instant> = at_a.iter().chain(&at_b).copied().collect();
        assert!(most_within(&together, delay) > 3, "{}", most_within(&together, delay));
    }

    /// C4: a slow side doesn't hold the other back: side A is through its
    /// list before side B has its second response.
    #[tokio::test]
    async fn a_slow_side_does_not_hold_the_other() {
        let (a, _) = arrivals(Duration::ZERO).await;
        let (b, _) = arrivals(Duration::from_millis(300)).await;
        let dir = tempfile::tempdir().unwrap();
        let requests: Vec<(String, &str)> = (0..6).map(|n| (format!("r{n}"), "")).collect();
        let requests: Vec<(&str, &str)> = requests.iter().map(|(s, r)| (s.as_str(), *r)).collect();
        two_sided(dir.path(), &a.uri(), &b.uri(), &requests);
        let mut watch = Recorder::default();
        run(dir.path(), &opts("v1"), &against("v2"), 1, &mut watch).await;
        assert!(watch.at("landed A 5") < watch.at("landed B 1"), "{:?}", watch.events);
    }

    /// Compare details spec, "Size and memory": with `--jobs 1` one
    /// comparison runs at a time, and the sends don't wait for it (C4).
    /// Each here takes the jq limit.
    #[tokio::test]
    async fn comparisons_keep_to_the_jobs() {
        const LIMIT: Duration = Duration::from_secs(1);
        let (a, b) = (MockServer::start().await, MockServer::start().await);
        for server in [&a, &b] {
            let body = ResponseTemplate::new(200).set_body_string("[1]");
            Mock::given(any()).respond_with(body).mount(server).await;
        }
        let dir = tempfile::tempdir().unwrap();
        let slow = "\n[compare]\nskip = [\".[last(range(1e12))]\"]\n";
        two_sided(dir.path(), &a.uri(), &b.uri(), &[("r0", slow), ("r1", slow), ("r2", slow)]);
        let toml = dir.path().join("project.toml");
        let text = std::fs::read_to_string(&toml).unwrap();
        std::fs::write(&toml, format!("jq_limit_ms = {}\n{text}", LIMIT.as_millis())).unwrap();
        let mut watch = Recorder::default();
        let report = run(dir.path(), &opts("v1"), &against("v2"), 1, &mut watch).await;
        for r in &report.results {
            let under = r.under(&report.labels);
            assert_eq!(under, ["compare: skip stopped at the 1000 ms limit"], "{}", r.request);
        }
        let took = Duration::from_millis(report.elapsed_ms());
        assert!(took >= LIMIT * 3, "{took:?}");
        for side in ["A", "B"] {
            let last = watch.at(&format!("landed {side} 2"));
            assert!(last < watch.at("finished 0 main/r0"), "{:?}", watch.events);
        }
    }

    /// #370 (D13): a secret that is JSON, echoed as an object, is masked at
    /// every `--details` and in the JSON.
    #[tokio::test]
    async fn a_secret_that_is_json_is_masked_in_every_report() {
        let (a, b) = (MockServer::start().await, MockServer::start().await);
        for (server, key) in [(&a, "abcd-one"), (&b, "abcd-two")] {
            let body = format!(r#"{{"creds":{{"id":"svc","key":"{key}"}},"n":"{key:.4}"}}"#);
            serve(server, "/r", ResponseTemplate::new(200).set_body_string(body)).await;
        }
        let dir = tempfile::tempdir().unwrap();
        two_sided(dir.path(), &a.uri(), &b.uri(), &[("r", "")]);
        put(dir.path(), "variables.toml", "[base]\n\n[creds]\nsecret = true\n");
        put(
            dir.path(),
            ".postui/secrets.toml",
            "[v1]\ncreds = '{\"id\": \"svc\", \"key\": \"abcd-one\"}'\n\n\
             [v2]\ncreds = '{\"id\": \"svc\", \"key\": \"abcd-two\"}'\n",
        );
        for details in Details::ALL {
            let c = CompareOpts { details, ..against("v2") };
            let report = run(dir.path(), &opts("v1"), &c, 1, &mut QuietCompare).await;
            assert_eq!(report.results[0].matched(), Some(false));
            for shown in [report.text(), serde_json::to_string(&report).unwrap()] {
                assert!(!shown.contains("abcd-"), "{details:?} {shown}");
            }
            if details == Details::Diff {
                let line = format!("    -   \"creds\": {SECRET_MASK}\n");
                assert!(report.text().contains(&line), "{}", report.text());
            }
        }
    }

    /// #370 (D13, D13a): what is left of a JSON secret is masked too, on
    /// each side by itself: with a key added by the server or removed by a
    /// skip path, or only a part of it. So is a secret with a `"` in it that
    /// is a key, in the paths.
    #[tokio::test]
    async fn a_changed_json_secret_and_a_secret_key_are_masked_in_every_report() {
        let (a, b) = (MockServer::start().await, MockServer::start().await);
        for (at, body_a, body_b) in [
            (
                "/added",
                r#"{"c":{"id":"svc-one","key":"abcd-one"}}"#,
                r#"{"c":{"id":"svc-one","key":"abcd-one","region":"eu"}}"#,
            ),
            (
                "/skipped",
                r#"{"c":{"id":"svc-one","key":"abcd-one"}}"#,
                r#"{"c":{"id":"svc-one","key":"other"}}"#,
            ),
            ("/part", r#"{"l":[{"key":"abcd-one"}]}"#, r#"{"l":[]}"#),
            ("/keyed", r#"{"p\"w-one":{"n":1}}"#, r#"{"p\"w-one":{"n":2}}"#),
        ] {
            serve(&a, at, ResponseTemplate::new(200).set_body_string(body_a)).await;
            serve(&b, at, ResponseTemplate::new(200).set_body_string(body_b)).await;
        }
        let dir = tempfile::tempdir().unwrap();
        let skip = "\n[compare]\nskip = [\"..|.id?\"]\n";
        let requests = [("added", ""), ("skipped", skip), ("part", ""), ("keyed", "")];
        two_sided(dir.path(), &a.uri(), &b.uri(), &requests);
        put(
            dir.path(),
            "variables.toml",
            "[base]\n\n[creds]\nsecret = true\n\n[tok]\nsecret = true\n",
        );
        let secrets = r#"creds = '{"id": "svc-one", "key": "abcd-one"}'"#;
        put(
            dir.path(),
            ".postui/secrets.toml",
            &format!("[v1]\n{secrets}\ntok = 'p\"w-one'\n\n[v2]\n"),
        );
        for details in Details::ALL {
            let c = CompareOpts { details, ..against("v2") };
            let report = run(dir.path(), &opts("v1"), &c, 1, &mut QuietCompare).await;
            for r in &report.results {
                assert_eq!(r.matched(), Some(false), "{}", r.request);
            }
            for shown in [report.text(), serde_json::to_string(&report).unwrap()] {
                assert!(!shown.contains("-one"), "{details:?} {shown}");
            }
        }
    }

    /// `--jobs` takes any number of 1 or more.
    #[tokio::test]
    async fn any_number_of_jobs_runs() {
        let server = MockServer::start().await;
        serve(&server, "/r", ResponseTemplate::new(200)).await;
        let dir = tempfile::tempdir().unwrap();
        two_sided(dir.path(), &server.uri(), &server.uri(), &[("r", "")]);
        let report =
            run(dir.path(), &opts("v1"), &against("v2"), usize::MAX, &mut QuietCompare).await;
        assert!(report.results[0].passed());
    }

    /// The pass table's project (§7): equal bodies, differing bodies, both
    /// 404 alike (with a status check), and side B 500. The servers are
    /// returned so they stay up.
    async fn pass_table(root: &Path) -> (MockServer, MockServer) {
        let (a, b) = (MockServer::start().await, MockServer::start().await);
        for (at, (status_a, body_a), (status_b, body_b)) in [
            ("/a_equal", (200, r#"{"v":1}"#), (200, r#"{"v":1}"#)),
            ("/b_differ", (200, r#"{"v":1}"#), (200, r#"{"v":2}"#)),
            ("/c_missing", (404, r#"{"e":1}"#), (404, r#"{"e":1}"#)),
            // Two classes of status: the bodies aren't compared (#364).
            ("/d_error", (200, r#"{"v":1}"#), (500, r#"{"e":1}"#)),
        ] {
            serve(&a, at, ResponseTemplate::new(status_a).set_body_string(body_a)).await;
            serve(&b, at, ResponseTemplate::new(status_b).set_body_string(body_b)).await;
        }
        two_sided(
            root,
            &a.uri(),
            &b.uri(),
            &[
                ("a_equal", ""),
                ("b_differ", ""),
                ("c_missing", "\n[checks]\nstatus = 200\n"),
                ("d_error", ""),
            ],
        );
        (a, b)
    }

    /// §7: a request passes only when both sides pass their checks and the
    /// responses match; two sides that fail alike still match, and fail.
    #[tokio::test]
    async fn the_pass_table() {
        let dir = tempfile::tempdir().unwrap();
        let _servers = pass_table(dir.path()).await;
        let report = run(dir.path(), &opts("v1"), &against("v2"), 1, &mut QuietCompare).await;
        let rows: Vec<(&str, bool, Option<bool>)> =
            report.results.iter().map(|r| (r.request.as_str(), r.passed(), r.matched())).collect();
        assert_eq!(
            rows,
            [
                ("main/a_equal", true, Some(true)),
                ("main/b_differ", false, Some(false)),
                ("main/c_missing", false, Some(true)),
                ("main/d_error", false, Some(false)),
            ]
        );
        let t = &report.totals;
        assert_eq!((t.requests, t.passed, t.failed), (4, 1, 3));
        assert_eq!(report.status(), ExitCode::from(FAILED));
    }

    /// Review Focus 3: side B can't send anything; side A runs to the end,
    /// and every row fails with side B's reason and no comparison.
    #[tokio::test]
    async fn a_side_that_cannot_send_leaves_the_other_running() {
        let (a, _) = arrivals(Duration::ZERO).await;
        let dir = tempfile::tempdir().unwrap();
        two_sided(
            dir.path(),
            &a.uri(),
            "http://127.0.0.1:9",
            &[("r0", ""), ("r1", ""), ("r2", "")],
        );
        let report = run(dir.path(), &opts("v1"), &against("v2"), 2, &mut QuietCompare).await;
        assert_eq!(report.results.len(), 3);
        for r in &report.results {
            assert!(r.comparison.is_none(), "{}", r.request);
            assert_eq!(r.sides[0].status, Some(200), "{}", r.request);
            assert!(!r.passed());
            let under = r.under(&report.labels);
            assert!(under.iter().any(|l| l.starts_with("v2: ")), "{under:?}");
            assert_eq!(r.sides[1].failure, Some(Failure::NoResponse), "{under:?}");
        }
        assert_eq!(report.status(), ExitCode::from(FAILED));
        let text = report.text();
        let row = text.lines().find(|l| l.ends_with("main/r0")).expect(&text);
        assert!(row.contains("  error  ") && row.contains("  -  "), "{row}");
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["results"][0]["match"], serde_json::Value::Null);
    }

    /// §6: a request one side can't prepare is that side's result; the
    /// other side still sends it.
    #[tokio::test]
    async fn a_request_one_side_cannot_prepare() {
        let (a, _) = arrivals(Duration::ZERO).await;
        let dir = tempfile::tempdir().unwrap();
        two_sided(dir.path(), &a.uri(), &a.uri(), &[]);
        put(dir.path(), "variables.toml", "[base]\n\n[only_v1]\n");
        put(
            dir.path(),
            "environments/v1.toml",
            &format!("base = \"{}\"\nonly_v1 = \"1\"\n", a.uri()),
        );
        put(
            dir.path(),
            "requests/main/p.toml",
            "method = \"GET\"\nurl = \"{{base}}/p?x={{only_v1}}\"\n",
        );
        let report = run(dir.path(), &opts("v1"), &against("v2"), 1, &mut QuietCompare).await;
        let [r] = report.results.as_slice() else { panic!("{}", report.results.len()) };
        assert_eq!(r.sides[0].status, Some(200));
        assert_eq!(r.sides[1].status, None);
        let error = r.sides[1].error.as_deref().unwrap_or_default();
        assert!(error.contains("only_v1"), "{error}");
        assert_eq!(r.sides[1].failure, Some(Failure::NotSent));
        assert!(r.comparison.is_none());
    }

    /// #365: a side that times out carries that to its cell, not only the
    /// error's text; the JSON has the keys it had.
    #[tokio::test]
    async fn a_side_that_times_out() {
        // Takes connections and never answers.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", silent.local_addr().unwrap());
        let (a, _) = arrivals(Duration::ZERO).await;
        let dir = tempfile::tempdir().unwrap();
        two_sided(dir.path(), &a.uri(), &base, &[("r", "")]);
        let mut b = against("v2");
        b.b.timeout = Some(Duration::from_millis(300));
        let report = run(dir.path(), &opts("v1"), &b, 1, &mut QuietCompare).await;
        let [r] = report.results.as_slice() else { panic!("{}", report.results.len()) };
        assert_eq!((r.sides[0].status, r.sides[0].failure), (Some(200), None));
        assert_eq!((r.sides[1].status, r.sides[1].failure), (None, Some(Failure::Timeout)));
        let json = serde_json::to_value(&report).unwrap();
        let side = json["results"][0]["sides"][1].as_object().unwrap();
        let mut keys: Vec<&str> = side.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            ["checks", "elapsed_ms", "error", "passed", "size", "status", "ttfb_ms", "url"]
        );
    }

    /// C9: the per-side totals count only the requests whose checks passed
    /// on both sides, here two of three, whether or not they matched.
    #[tokio::test]
    async fn per_side_totals_count_requests_whose_checks_passed_on_both_sides() {
        let (a, b) = (MockServer::start().await, MockServer::start().await);
        let ok = |ms: u64, body: &str| {
            ResponseTemplate::new(200).set_body_string(body).set_delay(Duration::from_millis(ms))
        };
        serve(&a, "/p1", ok(20, r#"{"ok":true}"#)).await;
        serve(&b, "/p1", ok(30, r#"{"ok":true}"#)).await;
        serve(&a, "/p2", ok(40, r#"{"ok":true}"#)).await;
        serve(&b, "/p2", ok(50, r#"{"ok":true,"n":1}"#)).await;
        serve(&a, "/p3", ok(200, r#"{"ok":true}"#)).await;
        serve(&b, "/p3", ok(200, r#"{"ok":false}"#)).await;
        let dir = tempfile::tempdir().unwrap();
        let checked = "\n[checks]\njq = ['.ok']\n";
        two_sided(
            dir.path(),
            &a.uri(),
            &b.uri(),
            &[("p1", checked), ("p2", checked), ("p3", checked)],
        );
        let report = run(dir.path(), &opts("v1"), &against("v2"), 1, &mut QuietCompare).await;
        let passed: Vec<[bool; 2]> =
            report.results.iter().map(|r| [r.sides[0].passed(), r.sides[1].passed()]).collect();
        assert_eq!(passed, [[true, true], [true, true], [true, false]]);
        let ms = |side: usize| -> u64 {
            report.results[..2].iter().map(|r| r.sides[side].elapsed_ms.unwrap()).sum()
        };
        let (n, totals) = report.compared();
        assert_eq!((n, totals), (2, Times { a: ms(0), b: ms(1) }));
        assert!(totals.a >= 60 && totals.b >= 80, "{totals:?}");
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["totals"]["compared_requests"], 2);
        assert_eq!(json["totals"]["compared_ms"], serde_json::json!([totals.a, totals.b]));
    }

    /// Review Focus 4: a secret from side B's environment in side A's body
    /// is masked in the lines, the JSON and the text.
    #[tokio::test]
    async fn both_masks_apply() {
        let (a, b) = (MockServer::start().await, MockServer::start().await);
        let echo = |text: &str| ResponseTemplate::new(200).set_body_string(text);
        serve(&a, "/echo", echo(r#"{"echo":"s3cr3t-b"}"#)).await;
        serve(&b, "/echo", echo(r#"{"echo":"x"}"#)).await;
        let dir = tempfile::tempdir().unwrap();
        two_sided(dir.path(), &a.uri(), &b.uri(), &[("echo", "")]);
        put(dir.path(), "variables.toml", "[base]\n\n[tok]\nsecret = true\n");
        put(dir.path(), ".postui/secrets.toml", "[v2]\ntok = \"s3cr3t-b\"\n");
        let report = run(dir.path(), &opts("v1"), &against("v2"), 1, &mut QuietCompare).await;
        let c = report.results[0].comparison.as_ref().expect("a comparison");
        assert_eq!(c.lines, ["body differs at .echo"]);
        assert_eq!(c.differences[0].a, Some(format!("\"{SECRET_MASK}\"")));
        let json = serde_json::to_string(&report).unwrap();
        let text = report.text();
        for shown in [c.lines.join("\n"), json, text] {
            assert!(!shown.contains("s3cr3t-b"), "{shown}");
        }
    }

    /// §8: skips from `project.toml` and from the request add together:
    /// the project's header and the request's path leave nothing that
    /// differs; without the request's, the path still differs.
    #[tokio::test]
    async fn skips_come_from_the_project_and_the_request() {
        let (a, b) = (MockServer::start().await, MockServer::start().await);
        for (server, n) in [(&a, 1), (&b, 2)] {
            let body = format!(r#"{{"t":{n},"v":"x"}}"#);
            for at in ["/with", "/without"] {
                let template = ResponseTemplate::new(200)
                    .insert_header("x-request-id", n.to_string().as_str())
                    .set_body_string(body.clone());
                serve(server, at, template).await;
            }
        }
        let dir = tempfile::tempdir().unwrap();
        two_sided(
            dir.path(),
            &a.uri(),
            &b.uri(),
            &[("with", "\n[compare]\nskip = ['.t']\n"), ("without", "")],
        );
        put(
            dir.path(),
            "project.toml",
            "name = \"T\"\nspaces = [\"main\"]\n\n[compare]\nskip_headers = [\"x-request-id\"]\n\n\
             [environment.v1]\nname = \"v1\"\n\n[environment.v2]\nname = \"v2\"\n",
        );
        let report = run(dir.path(), &opts("v1"), &against("v2"), 1, &mut QuietCompare).await;
        let [with, without] = report.results.as_slice() else { panic!() };
        assert!(with.passed(), "{:?}", with.under(&report.labels));
        assert_eq!(without.matched(), Some(false));
        let c = without.comparison.as_ref().unwrap();
        let at: Vec<Option<&str>> = c.differences.iter().map(|d| d.at.as_deref()).collect();
        assert_eq!(at, [Some(".t")]);
    }

    /// §6: once `cancel` completes nothing more starts and what is in
    /// flight is dropped; the report holds only the requests both sides
    /// finished. A broken file is both sides' result at once, landed once a
    /// side and finished once.
    #[tokio::test]
    async fn a_cancelled_run_reports_what_finished() {
        // Takes the connection and never answers.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", silent.local_addr().unwrap());
        let dir = tempfile::tempdir().unwrap();
        two_sided(dir.path(), &base, &base, &[("c_hang", "")]);
        put(dir.path(), "requests/main/a_broken.toml", "nope = [");
        put(dir.path(), "requests/main/b_refused.toml", "method = \"GET\"\nurl = \"{{nope}}/x\"\n");
        let mut watch = Recorder::default();
        let (report, _) = match compare_suite(
            &global(dir.path()),
            &Which::All,
            &opts("v1"),
            &against("v2"),
            1,
            &mut watch,
            std::future::ready(()),
        )
        .await
        {
            Ok(done) => done,
            Err(e) => panic!("{}", e.message),
        };
        assert!(report.cancelled());
        let slugs: Vec<&str> = report.results.iter().map(|r| r.request.as_str()).collect();
        assert_eq!(slugs, ["main/a_broken", "main/b_refused"]);
        assert_eq!(report.totals.requests, 2);
        for event in ["landed A 0", "landed B 0", "finished 0 main/a_broken"] {
            assert_eq!(
                watch.events.iter().filter(|e| *e == event).count(),
                1,
                "{:?}",
                watch.events
            );
        }
        // The broken file's error once, not once a side.
        let broken = &report.results[0];
        let under = broken.under(&report.labels);
        assert!(under[0].contains("a_broken.toml: TOML parse error"), "{under:?}");
        assert_eq!(under, broken.sides[0].under());
        assert!(!under.iter().any(|l| l.starts_with("v1: ") || l.starts_with("v2: ")), "{under:?}");
        let under = report.results[1].under(&report.labels);
        assert!(under[0].starts_with("v1: ") && under[1].starts_with("v2: "), "{under:?}");
    }

    /// A [`Recorder`] that writes `file` as someone editing it during the
    /// run would: each of `edits` (event, text) when it is told that event.
    struct Rewrite {
        recorder: Recorder,
        file: PathBuf,
        edits: Vec<(&'static str, &'static str)>,
    }

    impl Rewrite {
        fn heard(&self) {
            let last = self.recorder.events.last().map(String::as_str);
            for (on, text) in &self.edits {
                if last == Some(*on) {
                    std::fs::write(&self.file, text).unwrap();
                }
            }
        }
    }

    impl CompareWatch for Rewrite {
        fn begin(&mut self, plan: &ComparePlan) {
            self.recorder.begin(plan);
            self.heard();
        }
        fn started(&mut self, side: Side, index: usize) {
            self.recorder.started(side, index);
            self.heard();
        }
        fn landed(&mut self, side: Side, index: usize, result: &SuiteResult) {
            self.recorder.landed(side, index, result);
            self.heard();
        }
        fn finished(&mut self, index: usize, result: &CompareResult) {
            self.recorder.finished(index, result);
        }
    }

    /// §6: a file that breaks after side A has sent it is side B's result
    /// only; side A's response still lands.
    #[tokio::test]
    async fn a_file_that_breaks_after_one_side_sent_it() {
        let (a, at_a) = arrivals(Duration::from_millis(100)).await;
        let (b, at_b) = arrivals(Duration::ZERO).await;
        let dir = tempfile::tempdir().unwrap();
        two_sided(dir.path(), &a.uri(), &b.uri(), &[("x", "")]);
        let file = dir.path().join("requests/main/x.toml");
        let edits = vec![("started A 0", "nope = [")];
        let mut watch = Rewrite { recorder: Recorder::default(), file, edits };
        let report = run(dir.path(), &opts("v1"), &against("v2"), 1, &mut watch).await;
        let [r] = report.results.as_slice() else { panic!("{}", report.results.len()) };
        assert_eq!(r.sides[0].status, Some(200));
        assert_eq!(r.sides[0].error, None);
        assert_eq!(r.sides[1].status, None);
        let error = r.sides[1].error.as_deref().unwrap_or_default();
        assert!(error.contains("TOML parse error"), "{error}");
        assert!(r.comparison.is_none());
        assert_eq!((at_a.lock().unwrap().len(), at_b.lock().unwrap().len()), (1, 0));
        for event in ["landed A 0", "landed B 0", "finished 0 main/x"] {
            let events = &watch.recorder.events;
            assert_eq!(events.iter().filter(|e| *e == event).count(), 1, "{events:?}");
        }
    }

    /// §6: a file that breaks once the run has begun, read by side A first,
    /// is side B's result too: side B doesn't read it, even once it has been
    /// mended.
    #[tokio::test]
    async fn a_file_mended_after_one_side_found_it_broken() {
        let (a, _) = arrivals(Duration::ZERO).await;
        let (b, at_b) = arrivals(Duration::ZERO).await;
        let dir = tempfile::tempdir().unwrap();
        two_sided(dir.path(), &a.uri(), &b.uri(), &[("x", "")]);
        let file = dir.path().join("requests/main/x.toml");
        let mended = "method = \"GET\"\nurl = \"{{base}}/x\"\n";
        let edits = vec![("begin", "nope = ["), ("landed A 0", mended)];
        let mut watch = Rewrite { recorder: Recorder::default(), file, edits };
        let report = run(dir.path(), &opts("v1"), &against("v2"), 1, &mut watch).await;
        let [r] = report.results.as_slice() else { panic!("{}", report.results.len()) };
        assert!(r.unreadable());
        assert_eq!(at_b.lock().unwrap().len(), 0);
        let events = &watch.recorder.events;
        assert!(!events.iter().any(|e| e.starts_with("started")), "{events:?}");
    }

    /// §4: a `--select` whose option is missing on one side is the error it
    /// is in an ordinary run, saying which side.
    #[tokio::test]
    async fn a_select_missing_on_one_side_names_the_side() {
        let dir = tempfile::tempdir().unwrap();
        two_sided(dir.path(), "http://127.0.0.1:9", "http://127.0.0.1:9", &[]);
        put(dir.path(), "variables.toml", "[base]\n\n[selectors.region]\nfields = [\"host\"]\n");
        put(
            dir.path(),
            "environments/v1.toml",
            "base = \"http://127.0.0.1:9\"\n\n[options.region.east]\nhost = \"e\"\n",
        );
        put(
            dir.path(),
            "environments/v2.toml",
            "base = \"http://127.0.0.1:9\"\n\n[options.region.west]\nhost = \"w\"\n",
        );
        let east =
            |env: &str| RunOpts { selects: vec![("region".into(), "east".into())], ..opts(env) };
        let b = CompareOpts { b: east("v2"), ..against("v2") };
        let result = compare_suite(
            &global(dir.path()),
            &Which::All,
            &east("v1"),
            &b,
            1,
            &mut QuietCompare,
            std::future::pending(),
        )
        .await;
        let Err(e) = result else { panic!("the run went ahead") };
        assert!(e.message.starts_with("side B: no such option \"east\""), "{}", e.message);
    }

    /// §11: the plan names the selectors whose picks differ, with both, and
    /// the variables a one-side flag gave, with the sides given one; the
    /// labels are the environments' names when they differ, else A and B
    /// (C22).
    #[tokio::test]
    async fn the_plan_names_what_differs() {
        let dir = tempfile::tempdir().unwrap();
        two_sided(dir.path(), "http://127.0.0.1:9", "http://127.0.0.1:9", &[]);
        put(
            dir.path(),
            "variables.toml",
            "[base]\n\n[model]\n\n[token]\n\n[shared]\n\n[selectors.region]\nfields = [\"host\"]\n",
        );
        let options =
            "\n[options.region.east]\nhost = \"e\"\n\n[options.region.west]\nhost = \"w\"\n";
        for env in ["v1", "v2"] {
            put(
                dir.path(),
                &format!("environments/{env}.toml"),
                &format!("base = \"http://127.0.0.1:9\"\n{options}"),
            );
        }
        put(
            dir.path(),
            ".postui/state.toml",
            "environment = \"v1\"\n\n[selections.v1]\nregion = \"east\"\n\n\
             [selections.v2]\nregion = \"west\"\n",
        );
        let mut watch = Recorder::default();
        // `--var shared=s --var-a token=1 --var-b model=m --var-b token=2`.
        let var = |name: &str, value: &str| (name.to_string(), value.to_string());
        let a = RunOpts { vars: vec![var("shared", "s"), var("token", "1")], ..opts("v1") };
        let b = CompareOpts {
            b: RunOpts {
                vars: vec![var("shared", "s"), var("model", "m"), var("token", "2")],
                ..opts("v2")
            },
            one_side_vars: vec!["token".into(), "model".into()],
            ..against("v2")
        };
        run(dir.path(), &a, &b, 1, &mut watch).await;
        assert_eq!(watch.labels, ["v1", "v2"]);
        assert_eq!(watch.differing, [("region".into(), Some("east".into()), Some("west".into()))]);
        assert_eq!(
            watch.one_side_vars,
            [("token".to_string(), [true, true]), ("model".to_string(), [false, true])]
        );

        let mut watch = Recorder::default();
        run(dir.path(), &opts("v1"), &against("v1"), 1, &mut watch).await;
        assert_eq!(watch.labels, ["A", "B"]);
        assert!(watch.differing.is_empty(), "{:?}", watch.differing);
    }

    /// `report` with every time set, so its text and JSON are fixed.
    fn timed(mut report: CompareReport) -> CompareReport {
        for r in &mut report.results {
            for (side, ms) in r.sides.iter_mut().zip([10, 20]) {
                side.elapsed_ms = side.elapsed_ms.map(|_| ms);
                side.ttfb_ms = side.ttfb_ms.map(|_| ms / 2);
            }
        }
        report.totals = totals_of(&report.results, 100);
        report
    }

    /// #354: two environments that show one name are two sides, told apart
    /// by their slugs: the header line has both and the column header has
    /// one under each side. One environment on both sides is one name on
    /// the header line, the sides `A` and `B`.
    #[tokio::test]
    async fn two_environments_with_one_name_are_not_one() {
        let dir = tempfile::tempdir().unwrap();
        two_sided(dir.path(), "http://127.0.0.1:9", "http://127.0.0.1:9", &[("r0", "")]);
        put(
            dir.path(),
            "project.toml",
            "name = \"T\"\nspaces = [\"main\"]\n\n[environment.v1]\nname = \"Prod\"\n\n\
             [environment.v2]\nname = \"Prod\"\n",
        );
        let mut watch = Recorder::default();
        run(dir.path(), &opts("v1"), &against("v2"), 1, &mut watch).await;
        assert_eq!(
            watch.head,
            [
                "postui suite  env Prod ↔ Prod  space all  compare exact · 1 requests · one at a \
                 time each side",
                "  env                    Prod │ Prod",
            ]
        );
        let mut watch = Recorder::default();
        run(dir.path(), &opts("v1"), &against("v1"), 1, &mut watch).await;
        assert_eq!(
            watch.head,
            [
                "postui suite  env Prod  space all  compare exact · 1 requests · one at a time \
                 each side",
                "  side                      A │ B",
            ]
        );
    }

    /// §12: the plain text and the JSON of the pass table's run, its times
    /// set so the text is fixed. Task #353 (T5, T8): a row that differs has
    /// a last column saying how much.
    #[tokio::test]
    async fn text_and_json_read_as_the_spec_says() {
        let dir = tempfile::tempdir().unwrap();
        let _servers = pass_table(dir.path()).await;
        let report = run(dir.path(), &opts("v1"), &against("v2"), 2, &mut QuietCompare).await;
        let report = timed(report);
        assert_eq!(
            report.text(),
            "suite  environment v1 / v2  space (all)  compare exact  jobs 2\n\
             \x20 v1          v2\n\
             \x20 200  10 ms  200  20 ms  match    GET  main/a_equal\n\
             \x20 200  10 ms  200  20 ms  differs  GET  main/b_differ   1 field\n\
             \x20   body differs at .v\n\
             \x20 404  10 ms  404  20 ms  match    GET  main/c_missing\n\
             \x20   v1: check failed: status 404, expected 200\n\
             \x20   v2: check failed: status 404, expected 200\n\
             \x20 200  10 ms  500  20 ms  differs  GET  main/d_error    status\n\
             \x20   status differs: 200 vs 500, headers and body not compared\n\
             \n\
             \x20      20 ms       40 ms                total of 2\n\
             \n\
             4 requests, 1 passed, 3 failed, 100 ms\n"
        );

        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["compare"], "exact");
        assert_eq!(json["sides"][0], serde_json::json!({"label": "v1", "environment": "v1"}));
        assert_eq!((&json["space"], &json["named"]), (&serde_json::Value::Null, &false.into()));
        assert_eq!(json["jobs"], 2);
        let differ = &json["results"][1];
        assert_eq!(differ["request"], "main/b_differ");
        assert_eq!(differ["method"], "GET");
        assert_eq!(differ["match"], false);
        assert_eq!(
            differ["differences"],
            serde_json::json!([
                {"kind": "body", "at": ".v", "a": "1", "b": "2", "line": "body differs at .v"}
            ])
        );
        assert_eq!(differ["more_differences"], 0);
        assert_eq!(differ["passed"], false);
        // #364: the status entry alone, though the bodies differ too.
        let error = &json["results"][3];
        assert_eq!((&error["match"], &error["passed"]), (&false.into(), &false.into()));
        assert_eq!(
            error["differences"],
            serde_json::json!([
                {"kind": "status", "at": null, "a": "200", "b": "500",
                 "line": "status differs: 200 vs 500, headers and body not compared"}
            ])
        );
        assert_eq!(error["more_differences"], 0);
        let side = &differ["sides"][0];
        assert_eq!(side["passed"], true);
        assert_eq!(side["status"], 200);
        assert!(side.get("request").is_none() && side.get("method").is_none(), "{side}");
        assert_eq!(
            json["totals"],
            serde_json::json!({
                "requests": 4, "passed": 1, "failed": 3, "elapsed_ms": 100,
                "compared_requests": 2, "compared_ms": [20, 40],
                "faster": {"a": 2, "b": 0, "same": 0}
            })
        );
        assert_eq!(json["warnings"], serde_json::json!([]));
        assert_eq!(json["output_file"], serde_json::Value::Null);
        // #355, R15: `faster` on each result, `null` where a side failed its
        // checks.
        let faster: Vec<serde_json::Value> =
            json["results"].as_array().unwrap().iter().map(|r| r["faster"].clone()).collect();
        assert_eq!(faster, serde_json::json!(["a", "a", null, null]).as_array().unwrap().clone());
    }

    /// #355: the plain text's time columns before `match`, ASCII, `-` where a
    /// request is not compared, and the total row (#363), for each option;
    /// the JSON is the same whatever the option (R14, R15).
    #[tokio::test]
    async fn text_and_json_with_each_speed() {
        let dir = tempfile::tempdir().unwrap();
        let _servers = pass_table(dir.path()).await;
        let mut report = run(dir.path(), &opts("v1"), &against("v2"), 1, &mut QuietCompare).await;
        let times = [(10, 20), (1442, 2641), (35, 40), (50, 50)];
        for (r, (a, b)) in report.results.iter_mut().zip(times) {
            r.sides[0].elapsed_ms = Some(a);
            r.sides[1].elapsed_ms = Some(b);
        }
        report.totals = totals_of(&report.results, 100);
        report.speed = Speed::Both;
        assert_eq!(
            report.text(),
            "suite  environment v1 / v2  space (all)  compare exact\n\
             \x20 v1            v2\n\
             \x20 200  10 ms    200  20 ms    2.00x slower  +10 ms    match    GET  main/a_equal\n\
             \x20 200  1442 ms  200  2641 ms  1.83x slower  +1199 ms  differs  GET  main/b_differ   1 field\n\
             \x20   body differs at .v\n\
             \x20 404  35 ms    404  40 ms    -             -         match    GET  main/c_missing\n\
             \x20   v1: check failed: status 404, expected 200\n\
             \x20   v2: check failed: status 404, expected 200\n\
             \x20 200  50 ms    500  50 ms    -             -         differs  GET  main/d_error    status\n\
             \x20   status differs: 200 vs 500, headers and body not compared\n\
             \n\
             \x20      1452 ms       2661 ms  1.83x slower  +1209 ms                total of 2\n\
             \n\
             4 requests, 1 passed, 3 failed, 100 ms\n"
        );
        report.speed = Speed::Factor;
        let text = report.text();
        assert!(text.contains("  2.00x slower  match    GET  main/a_equal\n"), "{text}");
        assert!(
            text.contains(
                "\n\n       1452 ms       2661 ms  1.83x slower                total of 2\n\n"
            ),
            "{text}"
        );
        report.speed = Speed::Diff;
        let text = report.text();
        assert!(text.contains("200  20 ms    +10 ms    match    GET  main/a_equal\n"), "{text}");
        assert!(
            text.contains(
                "\n\n       1452 ms       2661 ms  +1209 ms                total of 2\n\n"
            ),
            "{text}"
        );
        // `none`: the text as it was before #355.
        report.speed = Speed::Off;
        let text = report.text();
        assert!(text.contains("200  20 ms    match    GET  main/a_equal\n"), "{text}");
        assert!(
            text.contains("\n\n       1452 ms       2661 ms                total of 2\n\n"),
            "{text}"
        );
        // #363: `total` when every request counts, and no row when none does.
        report.results.truncate(2);
        report.totals = totals_of(&report.results, 100);
        assert!(
            report.text().contains("                total\n\n2 requests, "),
            "{}",
            report.text()
        );
        report.results[0].sides[0].status = Some(500);
        report.results.truncate(1);
        report.totals = totals_of(&report.results, 100);
        assert!(!report.text().contains("total"), "{}", report.text());
        let json = serde_json::to_value(&report).unwrap();
        for speed in Speed::ALL {
            report.speed = speed;
            assert_eq!(serde_json::to_value(&report).unwrap(), json, "{speed:?}");
        }
    }

    /// #355, R8: a request is compared on its times only when both sides
    /// passed their checks; equal times are `same`.
    #[test]
    fn times_need_both_sides_passed() {
        let side = |status: u16, ms: u64| SuiteResult {
            request: "main/x".into(),
            method: Some(Method::Get),
            url: None,
            status: Some(status),
            ttfb_ms: Some(1),
            elapsed_ms: Some(ms),
            size: Some(0),
            error: None,
            failure: None,
            checks: Vec::new(),
        };
        let result = |a, b| CompareResult {
            request: "main/x".into(),
            method: Some(Method::Get),
            sides: [a, b],
            comparison: None,
        };
        assert_eq!(result(side(200, 5), side(200, 9)).times(), Some(Times { a: 5, b: 9 }));
        assert_eq!(result(side(200, 5), side(500, 9)).times(), None);
        let unsent = SuiteResult { status: None, elapsed_ms: None, ..side(200, 0) };
        assert_eq!(result(side(200, 5), unsent).times(), None);
        let totals = totals_of(
            &[
                result(side(200, 5), side(200, 9)),
                result(side(200, 9), side(200, 5)),
                result(side(200, 7), side(200, 7)),
                result(side(200, 7), side(404, 7)),
            ],
            0,
        );
        assert_eq!(totals.faster, FasterCounts { a: 1, b: 1, same: 1 });
    }

    /// Task #353 (T1, T3, T8), #370 (D2): with `--details none` the plain
    /// text is the rows alone, a line a request: no difference, failed
    /// check, send error or broken file's message under them. The JSON is
    /// the one without it.
    #[tokio::test]
    async fn details_none_is_the_rows_alone_and_the_json_is_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let _servers = pass_table(dir.path()).await;
        let none = CompareOpts { details: Details::None, ..against("v2") };
        let report = timed(run(dir.path(), &opts("v1"), &none, 2, &mut QuietCompare).await);
        assert_eq!(
            report.text(),
            "suite  environment v1 / v2  space (all)  compare exact  jobs 2\n\
             \x20 v1          v2\n\
             \x20 200  10 ms  200  20 ms  match    GET  main/a_equal\n\
             \x20 200  10 ms  200  20 ms  differs  GET  main/b_differ   1 field\n\
             \x20 404  10 ms  404  20 ms  match    GET  main/c_missing\n\
             \x20 200  10 ms  500  20 ms  differs  GET  main/d_error    status\n\
             \n\
             \x20      20 ms       40 ms                total of 2\n\
             \n\
             4 requests, 1 passed, 3 failed, 100 ms\n"
        );
        let full = timed(run(dir.path(), &opts("v1"), &against("v2"), 2, &mut QuietCompare).await);
        assert_eq!(serde_json::to_value(&report).unwrap(), serde_json::to_value(&full).unwrap());

        // A file that can't be read and a request one side can't send.
        put(dir.path(), "requests/main/e_broken.toml", "nope = [");
        put(dir.path(), "requests/main/f_unsent.toml", "method = \"GET\"\nurl = \"{{nope}}/x\"\n");
        let report = run(dir.path(), &opts("v1"), &none, 1, &mut QuietCompare).await;
        let text = report.text();
        // Past the heading and the side labels' line (#354).
        let rows: Vec<&str> = text.lines().skip(2).take_while(|line| !line.is_empty()).collect();
        assert_eq!(rows.len(), 6, "{text}");
        for (row, slug) in rows.iter().zip(["a_equal", "b_differ", "c_missing", "d_error"]) {
            assert!(row.contains(&format!("main/{slug}")), "{text}");
        }
        for (row, slug) in rows[4..].iter().zip(["main/e_broken", "main/f_unsent"]) {
            assert!(row.starts_with("  error  ") && row.ends_with(slug), "{text}");
        }
        // Without it, both say why under their rows.
        let text = run(dir.path(), &opts("v1"), &against("v2"), 1, &mut QuietCompare).await.text();
        assert!(text.contains("e_broken.toml: TOML parse error"), "{text}");
        assert!(text.contains("main/f_unsent\n    v1: "), "{text}");
    }

    /// A side's response to `/orders`, the compare details spec's example,
    /// shortened.
    async fn orders(root: &Path) -> (MockServer, MockServer) {
        let (a, b) = (MockServer::start().await, MockServer::start().await);
        for (server, by, body) in [
            (&a, "a", r#"{"total":120,"items":[1,40],"tok":"p\"w-one","legacy":true}"#),
            (&b, "b", r#"{"items":[1,38.5,3],"tok":"x","total":118.5}"#),
        ] {
            let same = ResponseTemplate::new(200).set_body_string("{}");
            serve(server, "/same", same).await;
            let orders = ResponseTemplate::new(200).insert_header("x-served-by", by);
            serve(server, "/orders", orders.set_body_string(body)).await;
        }
        two_sided(root, &a.uri(), &b.uri(), &[("orders", ""), ("same", "")]);
        put(root, "variables.toml", "[base]\n\n[tok]\nsecret = true\n");
        put(root, ".postui/secrets.toml", "[v1]\ntok = \"p\\\"w-one\"\n");
        (a, b)
    }

    /// #370 (D3, D4, D9, D13): `--details list` puts every difference under
    /// its row in place of the summary's lines, masked before it is JSON,
    /// and nothing under a request that matches.
    #[tokio::test]
    async fn details_list_is_every_difference_with_both_values() {
        let dir = tempfile::tempdir().unwrap();
        let _servers = orders(dir.path()).await;
        let list = CompareOpts { details: Details::List, ..against("v2") };
        let report = timed(run(dir.path(), &opts("v1"), &list, 1, &mut QuietCompare).await);
        assert_eq!(
            report.text(),
            format!(
                "suite  environment v1 / v2  space (all)  compare exact\n\
                 \x20 v1          v2\n\
                 \x20 200  10 ms  200  20 ms  differs  GET  main/orders  1 header, 5 fields\n\
                 \x20   header x-served-by\n\
                 \x20     v1  a\n\
                 \x20     v2  b\n\
                 \x20   .total\n\
                 \x20     v1  120\n\
                 \x20     v2  118.5\n\
                 \x20   .items: 2 items vs 3\n\
                 \x20     v2  [2] 3\n\
                 \x20   .items[1]\n\
                 \x20     v1  40\n\
                 \x20     v2  38.5\n\
                 \x20   .tok\n\
                 \x20     v1  \"{SECRET_MASK}\"\n\
                 \x20     v2  \"x\"\n\
                 \x20   .legacy: only on v1\n\
                 \x20     v1  true\n\
                 \x20 200  10 ms  200  20 ms  match    GET  main/same\n\
                 \n\
                 \x20      20 ms       40 ms                total\n\
                 \n\
                 2 requests, 1 passed, 1 failed, 100 ms\n"
            )
        );
        // Past a limit, what is left is counted, the header not among it.
        let one = CompareOpts { details_limit: 1, ..list };
        let text = run(dir.path(), &opts("v1"), &one, 1, &mut QuietCompare).await.text();
        let end = "      v2  118.5\n    … 4 more differences (--details-limit 0 for all)\n";
        assert!(text.contains(end), "{text}");
    }

    /// #370 (D3, D4): `--details diff` puts the headers as a list has them
    /// and a diff of the bodies under its row, and nothing under a request
    /// that matches.
    #[tokio::test]
    async fn details_diff_is_a_line_diff_of_the_bodies() {
        let dir = tempfile::tempdir().unwrap();
        let _servers = orders(dir.path()).await;
        let diff = CompareOpts { details: Details::Diff, details_limit: 12, ..against("v2") };
        let report = timed(run(dir.path(), &opts("v1"), &diff, 1, &mut QuietCompare).await);
        let text = report.text();
        let under: Vec<&str> =
            text.lines().skip(3).take_while(|line| !line.contains("main/same")).collect();
        assert_eq!(
            under,
            [
                "    header x-served-by",
                "      v1  a",
                "      v2  b",
                "    --- v1",
                "    +++ v2",
                "    @@ .items @@",
                "      {",
                "        \"items\": [",
                "          1",
                "    -     40",
                "    +     38.5",
                "    +     3",
                "        ]",
                "    -   \"legacy\": true",
                &format!("    -   \"tok\": \"{SECRET_MASK}\""),
                "    -   \"total\": 120",
                "    +   \"tok\": \"x\"",
                "    … 2 more lines (--details-limit 0 for all)",
            ]
        );
    }

    /// #370 (D7, D13): the JSON is the same at every `--details` and limit,
    /// and a secret with a `"` is masked in its values.
    #[tokio::test]
    async fn the_json_is_the_same_with_every_details() {
        let dir = tempfile::tempdir().unwrap();
        let _servers = orders(dir.path()).await;
        let json = async |details, details_limit| {
            let c = CompareOpts { details, details_limit, ..against("v2") };
            let report = run(dir.path(), &opts("v1"), &c, 1, &mut QuietCompare).await;
            serde_json::to_value(timed(report)).unwrap()
        };
        let summary = json(Details::Summary, DETAILS_LIMIT).await;
        for details in Details::ALL {
            for limit in [0, 1, 1000] {
                assert_eq!(json(details, limit).await, summary, "{details:?} {limit}");
            }
        }
        let text = summary.to_string();
        assert!(!text.contains("w-one"), "{text}");
        let of = |at: &str| {
            let all = summary["results"][0]["differences"].as_array().unwrap();
            all.iter().find(|d| d["at"] == at).unwrap().clone()
        };
        assert_eq!(of(".tok")["a"], format!("\"{SECRET_MASK}\""));
        assert_eq!((&of(".items")["a"], &of(".items")["b"]), (&"2".into(), &"3".into()));
    }

    /// The JSON's difference for each kind of line (§10, §12).
    #[test]
    fn each_difference_has_its_json() {
        let plain = |text: &str| text.to_string();
        let labels = ["v1", "v2"];
        let json =
            |d: Difference| serde_json::to_value(shown_difference(&d, labels, &plain)).unwrap();
        let at = |s: &str| s.to_string();
        let shown = |kind: &str, at: Option<&str>, a: Option<&str>, b: Option<&str>, line: &str| serde_json::json!({"kind": kind, "at": at, "a": a, "b": b, "line": line});
        assert_eq!(
            json(Difference::Status { a: 404, b: 204 }),
            shown(
                "status",
                None,
                Some("404"),
                Some("204"),
                "status differs: 404 vs 204, headers and body not compared"
            )
        );
        assert_eq!(
            json(Difference::Header { name: at("etag"), a: Some(at("\"1\"")), b: None }),
            shown("header", Some("etag"), Some("\"1\""), None, "header etag only on v1")
        );
        assert_eq!(
            json(Difference::OnlyOn {
                at: at(".total"),
                side: Side::A,
                shape: false,
                value: at("{\"n\":2}")
            }),
            shown(
                "body",
                Some(".total"),
                Some("{\"n\":2}"),
                None,
                "body differs at .total: only on v1"
            )
        );
        assert_eq!(
            json(Difference::OnlyOn {
                at: at(".items[].email"),
                side: Side::B,
                shape: true,
                value: at("string")
            }),
            shown(
                "shape",
                Some(".items[].email"),
                None,
                Some("string"),
                "shape differs at .items[].email: only on v2"
            )
        );
        assert_eq!(
            json(Difference::Length { at: at(".items"), a: 5, b: 7, extra: vec![at("6")] }),
            shown(
                "body",
                Some(".items"),
                Some("5"),
                Some("7"),
                "body differs at .items: 5 items vs 7"
            )
        );
        assert_eq!(
            json(Difference::Length { at: String::new(), a: 1, b: 2, extra: vec![] }),
            shown("body", None, Some("1"), Some("2"), "body differs: 1 values vs 2")
        );
        assert_eq!(
            json(Difference::Kinds { at: at(".id"), a: at("string"), b: at("number") }),
            shown(
                "shape",
                Some(".id"),
                Some("string"),
                Some("number"),
                "shape differs at .id: string vs number"
            )
        );
        assert_eq!(
            json(Difference::Bytes { a: 1, b: 1229 }),
            shown("body", None, Some("1 byte"), Some("1229 bytes"), "body differs (1 B vs 1.2 KB)")
        );
        assert_eq!(
            json(Difference::JsonOnOne { json: Side::B }),
            shown(
                "body",
                None,
                Some("not JSON"),
                Some("JSON"),
                "body differs: JSON on v2, not on v1"
            )
        );
        assert_eq!(
            json(Difference::Text { line: 12 }),
            shown("body", Some("line 12"), None, None, "body differs from line 12")
        );
        // A skip's jq message has no side: the line carries it.
        let skip =
            Difference::Skip { entry: at(".x["), message: at("unexpected end"), stopped_ms: None };
        assert_eq!(
            json(skip),
            shown(
                "skip",
                Some(".x["),
                None,
                None,
                "compare: skip '.x[' doesn't compile: unexpected end"
            )
        );
        let stopped =
            Difference::Skip { entry: String::new(), message: at("stopped"), stopped_ms: Some(50) };
        assert_eq!(
            json(stopped),
            shown("skip", None, None, None, "compare: skip stopped at the 50 ms limit")
        );
        let long = "x".repeat(300);
        let clipped = json(Difference::Value { at: at(".v"), a: long.clone(), b: at("1") });
        assert_eq!(clipped["a"], brief(&long));
        // A key's value is masked as any value is.
        let mask = |text: &str| text.replace("s3cr3t", SECRET_MASK);
        let secret = Difference::OnlyOn {
            at: at(".k"),
            side: Side::B,
            shape: false,
            value: at("\"s3cr3t\""),
        };
        let masked = serde_json::to_value(shown_difference(&secret, labels, &mask)).unwrap();
        assert_eq!(masked["b"], format!("\"{SECRET_MASK}\""));
    }
}
