//! The live view's rows, header and totals as styled segments (spec
//! 2026-11-13 §5.1, §5.3). A row is a list of [`Seg`]s; [`fit`] clips it to
//! the terminal's width by display width, and [`paint`] turns it into a
//! string, with the 16 ANSI colors or without any escape code. Nothing here
//! touches a terminal, so the rows are tested as text.

use super::super::checks::{ShownCheck, failure_lines, status_check, total_failed};
use super::super::out::count;
use super::excerpt::wrapped;
use super::outline::Line;
use super::{Plan, SuiteResult};
use crate::ui::{cells, ellipsize_start, graphemes, take_cells};
use postui_core::compare::short_size;
use postui_core::model::Method;
use std::time::{Duration, Instant};

/// How a segment is styled. Each maps to one SGR code ([`sgr`]).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Tone {
    Dim,
    Bold,
    Space,
    Folder,
    Ok,
    Redirect,
    Bad,
    /// A compare row's time numbers, side B the faster or the slower.
    Faster,
    Slower,
    NotSent,
    Spin,
    Method(Method),
    BadgeOk,
    BadgeFail,
    BadgeCancel,
}

/// A run of text in one tone. `shrink` is 0 for a segment [`fit`] never
/// shortens; otherwise the order it is shortened in, 1 first. Its text is
/// made by [`Seg::new`], which shows control characters as `?`.
#[derive(Clone, PartialEq, Debug)]
pub(super) struct Seg {
    text: String,
    pub tone: Option<Tone>,
    pub shrink: u8,
}

impl Seg {
    /// `text` with each control character shown as `?` ([`printable`]), so
    /// what reaches the terminal is what [`width`] measured.
    pub(super) fn new(text: impl Into<String>, tone: Option<Tone>, shrink: u8) -> Seg {
        Seg { text: printable(&text.into()), tone, shrink }
    }

    pub(super) fn text(&self) -> &str {
        &self.text
    }
}

/// Where a request is in the run, as its row shows it.
pub(super) enum RowState {
    Waiting,
    /// Sent and not back; `url` is the masked URL, once it is known.
    Running {
        since: Instant,
        url: Option<String>,
    },
    Done(SuiteResult),
    Skipped,
}

/// The in-flight icon's frames, about ten a second.
pub(super) const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// The widest a request name's column gets; a longer name is clipped with `…`.
pub(super) const NAME_CAP: usize = 32;
/// Method column width: `OPTIONS` is the longest and is seven, but the
/// sidebar's rows pad to six (spec §5.1).
pub(super) const METHOD_COL: usize = 6;
/// Width of the time and size columns: every [`time`] under a second and
/// every [`size`] under 1000 MB fits it (spec §5.1's forms).
const NUM_COL: usize = 6;
/// How far after a row's status its time's space is ([`to_space`]): the two
/// columns of gap, then three digits.
pub(super) const TIME_SPACE: usize = 5;
/// How far after a row's status its size ends: the gap and the time, then
/// the gap and the size.
const SIZE_END: usize = 2 * (2 + NUM_COL);
/// Width of the status column.
pub(super) const STATUS_COL: usize = 3;

/// The SGR parameter for `tone`.
pub(super) fn sgr(tone: Tone) -> &'static str {
    match tone {
        Tone::Dim => "90",
        Tone::Bold => "1",
        Tone::Space => "1;34",
        Tone::Folder => "34",
        Tone::Ok => "32",
        Tone::Redirect => "33",
        Tone::Bad => "31",
        Tone::Faster => "1;32",
        Tone::Slower => "1;31",
        Tone::NotSent => "35",
        Tone::Spin => "34",
        Tone::Method(Method::Get) => "32",
        Tone::Method(Method::Post) => "36",
        Tone::Method(Method::Put | Method::Patch) => "33",
        Tone::Method(Method::Delete) => "31",
        Tone::Method(Method::Head | Method::Options) => "90",
        Tone::BadgeOk => "1;30;42",
        Tone::BadgeFail => "1;97;41",
        Tone::BadgeCancel => "1;30;43",
    }
}

/// `segs` as one string: each toned segment wrapped in its SGR code when
/// `color`, plain text otherwise.
pub(super) fn paint(segs: &[Seg], color: bool) -> String {
    let mut out = String::new();
    for seg in segs {
        match seg.tone {
            Some(tone) if color && !seg.text.is_empty() => {
                out.push_str("\x1b[");
                out.push_str(sgr(tone));
                out.push('m');
                out.push_str(&seg.text);
                out.push_str("\x1b[0m");
            }
            _ => out.push_str(&seg.text),
        }
    }
    out
}

/// The display width of `segs`.
pub(super) fn width(segs: &[Seg]) -> usize {
    segs.iter().map(|s| cells(&s.text)).sum()
}

/// How many lines of a terminal `cols` wide `text` takes, printed whole.
/// `None` when that can't be told: it has a control character, or characters
/// that some terminals join into one and others don't, and the count hangs
/// on which.
pub(super) fn screen_lines(text: &str, cols: usize) -> Option<usize> {
    if text.contains(char::is_control) {
        return None;
    }
    if text.is_ascii() {
        return Some(text.len().div_ceil(cols.max(1)).max(1));
    }
    let joined = laid(graphemes(text).map(|(_, _, width)| width), cols);
    let apart = laid(text.chars().map(|c| cells(c.encode_utf8(&mut [0; 4]))), cols);
    (joined == apart).then_some(joined)
}

/// How many lines of `cols` columns characters of these `widths` take, one
/// that doesn't fit the rest of a line going to the next.
fn laid(widths: impl Iterator<Item = usize>, cols: usize) -> usize {
    let (mut lines, mut at) = (1, 0);
    for width in widths {
        if at > 0 && at + width > cols {
            (lines, at) = (lines + 1, 0);
        }
        at += width;
    }
    lines
}

/// `text` cut to at most `cols` columns: whole graphemes, the last column an
/// `…` when something was cut. Empty when nothing but spaces would come
/// before the `…`.
pub(super) fn clip(text: &str, cols: usize) -> String {
    if cells(text) <= cols {
        return text.to_string();
    }
    let kept = take_cells(text, cols.saturating_sub(1)).trim_end();
    if kept.is_empty() { String::new() } else { format!("{kept}…") }
}

/// [`clip`] from the middle: `text` cut to at most `cols` columns with its
/// start and its end kept around one `…`, whole graphemes each side. The
/// start gets the odd column. Empty when neither would keep anything.
pub(super) fn clip_middle(text: &str, cols: usize) -> String {
    if cells(text) <= cols {
        return text.to_string();
    }
    let room = cols.saturating_sub(1);
    let start = take_cells(text, room.div_ceil(2)).trim_end();
    // What a wide character left of the start's half goes to the end.
    let cut = format!("{start}{}", ellipsize_start(text, cols.saturating_sub(cells(start))));
    if cut == "…" { String::new() } else { cut }
}

/// Shortens `segs` until they are at most `cols` wide. The segment with the
/// lowest non-zero `shrink` goes first, losing graphemes from its end and
/// ending in `…`; one that can't keep a grapheme and the `…` is emptied and
/// the next goes. If that is not enough, the end of the row is cut.
pub(super) fn fit(segs: &mut Vec<Seg>, cols: usize) {
    while width(segs) > cols {
        let next = segs
            .iter()
            .enumerate()
            .filter(|(_, s)| s.shrink > 0 && !s.text.is_empty())
            .min_by_key(|(_, s)| s.shrink)
            .map(|(at, _)| at);
        let Some(at) = next else { break };
        let excess = width(segs) - cols;
        let have = cells(&segs[at].text);
        segs[at].text = clip(&segs[at].text, have.saturating_sub(excess));
    }
    // Still too wide: cut from the end, whole graphemes.
    while width(segs) > cols {
        let Some(last) = segs.iter_mut().rev().find(|s| !s.text.is_empty()) else { break };
        let cut = graphemes(&last.text).next_back().map_or(0, |(_, g, _)| g.len());
        let keep = last.text.len() - cut;
        last.text.truncate(keep);
    }
    segs.retain(|s| !s.text.is_empty());
}

/// The widest request name in `lines`, at most 32 columns.
pub(super) fn name_column(lines: &[Line]) -> usize {
    lines
        .iter()
        .filter_map(|l| match l {
            Line::Request { name, .. } => Some(cells(&printable(name))),
            _ => None,
        })
        .max()
        .unwrap_or(0)
        .min(NAME_CAP)
}

pub(super) fn seg(text: impl Into<String>, tone: Option<Tone>, shrink: u8) -> Seg {
    Seg::new(text, tone, shrink)
}

pub(super) fn plain(text: impl Into<String>) -> Seg {
    seg(text, None, 0)
}

pub(super) fn toned(text: impl Into<String>, tone: Tone) -> Seg {
    seg(text, Some(tone), 0)
}

/// `text` padded with spaces on the right to `cols` display columns.
pub(super) fn pad_right(text: &str, cols: usize) -> String {
    format!("{text}{}", " ".repeat(cols.saturating_sub(cells(text))))
}

/// `text` padded with spaces on the left to `cols` display columns.
pub(super) fn pad_left(text: &str, cols: usize) -> String {
    format!("{}{text}", " ".repeat(cols.saturating_sub(cells(text))))
}

/// `text`, a time, after the blanks that put the space before its unit
/// `cols` columns on, so times in `s` and in `ms` line up on it (#368). A
/// number too long for that still gets one blank, and its space is further
/// on. An `s` ends a column before an `ms`: the caller pads what comes next.
pub(super) fn to_space(text: &str, cols: usize, tone: Option<Tone>) -> [Seg; 2] {
    let number = text.split(' ').next().unwrap_or_default();
    let blank = cols.saturating_sub(cells(number)).max(1);
    [plain(" ".repeat(blank)), seg(text, tone, 0)]
}

/// `ms` as the rows show a time: `120 ms`, `2.3 s`, `12.0 s`, `123.4 s`.
/// Seconds always have a decimal point and milliseconds never do, so the
/// eye can tell them apart (#367).
pub(super) fn time(ms: u64) -> String {
    if ms < 1000 {
        return format!("{ms} ms");
    }
    format!("{:.1} s", ms as f64 / 1000.0)
}

/// Whole milliseconds, as the plain text gives every time.
pub(super) fn ms(ms: u64) -> String {
    format!("{ms} ms")
}

/// Seconds to two decimals.
fn secs(ms: u64) -> String {
    format!("{:.2} s", ms as f64 / 1000.0)
}

/// The form a total row gives its sums, `most` the longest of them: seconds
/// to two decimals, or whole milliseconds when it is under a second (#363).
pub(super) fn sum_form(most: u64) -> fn(u64) -> String {
    if most < 1000 { ms } else { secs }
}

/// `bytes` as the rows show a size (R18), the rule core's comparison lines
/// use too ([`short_size`]).
pub(super) fn size(bytes: usize) -> String {
    short_size(bytes)
}

/// `text` with each control character (a newline, a tab, ESC) shown as `?`.
/// Display names come from a project's files: shown raw, a newline or tab
/// would break the one-row-one-line count the redraw relies on, and an
/// escape sequence would reach the terminal.
pub(in crate::cli) fn printable(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { '?' } else { c }).collect()
}

/// The colour of a sent row's status: by its status check's verdict when
/// it has one (a 404 it expects is good), else by the code.
pub(super) fn status_tone(status: u16, checks: &[ShownCheck]) -> Tone {
    match (status_check(checks), status) {
        (Some(true), _) | (None, ..300) => Tone::Ok,
        (Some(false), _) => Tone::Bad,
        (None, 300..400) => Tone::Redirect,
        (None, _) => Tone::Bad,
    }
}

/// One line of the list as segments, as it is printed for good. `state` is
/// `None` for a space or folder line; `now` and `frame` drive a running
/// row's time and spinner. A row that failed a check shows its URL, with
/// every failure [`under`] it (suite checks spec §2.3).
pub(super) fn line_row(
    line: &Line,
    state: Option<&RowState>,
    name_col: usize,
    now: Instant,
    frame: usize,
) -> Vec<Seg> {
    row_of(line, state, name_col, now, frame, false)
}

/// One line of the list as the band shows it: as [`line_row`], but a row
/// that failed a check shows its first failure in place of the URL.
pub(super) fn band_row(
    line: &Line,
    state: Option<&RowState>,
    name_col: usize,
    now: Instant,
    frame: usize,
) -> Vec<Seg> {
    row_of(line, state, name_col, now, frame, true)
}

fn row_of(
    line: &Line,
    state: Option<&RowState>,
    name_col: usize,
    now: Instant,
    frame: usize,
    band: bool,
) -> Vec<Seg> {
    let (depth, method, name) = match line {
        Line::Space { name, .. } => return vec![toned(printable(name), Tone::Space)],
        Line::Folder { depth, name, .. } => {
            let name = printable(name);
            return vec![plain("  ".repeat(*depth)), toned(format!("{name}/"), Tone::Folder)];
        }
        Line::Request { depth, method, name, .. } => (*depth, *method, printable(name)),
    };
    let state = state.unwrap_or(&RowState::Waiting);
    let dim = matches!(state, RowState::Waiting | RowState::Skipped);
    // A waiting or skipped row is dim from end to end.
    let tone = |t: Tone| if dim { Some(Tone::Dim) } else { Some(t) };
    let icon = match state {
        RowState::Waiting => ("·", Tone::Dim),
        RowState::Skipped => ("–", Tone::Dim),
        RowState::Running { .. } => (SPINNER[frame % SPINNER.len()], Tone::Spin),
        RowState::Done(r) if r.status.is_none() => ("!", Tone::NotSent),
        RowState::Done(r) if r.passed() => ("✓", Tone::Ok),
        RowState::Done(_) => ("✗", Tone::Bad),
    };
    let mut row = vec![
        seg("  ".repeat(depth), dim.then_some(Tone::Dim), 0),
        seg(icon.0, Some(icon.1), 0),
        seg(" ", dim.then_some(Tone::Dim), 0),
    ];
    let method_text = pad_right(method.map_or("", Method::as_str), METHOD_COL);
    row.push(seg(
        method_text,
        method.and_then(|m| tone(Tone::Method(m))).or(dim.then_some(Tone::Dim)),
        0,
    ));
    row.push(seg(" ", dim.then_some(Tone::Dim), 0));
    row.push(seg(pad_right(&clip(&name, name_col), name_col), dim.then_some(Tone::Dim), 2));
    match state {
        RowState::Waiting => {}
        RowState::Skipped => {
            row.push(toned("  ", Tone::Dim));
            row.push(toned("skipped", Tone::Dim));
        }
        RowState::Running { since, url } => {
            let ms = now.saturating_duration_since(*since).as_millis() as u64;
            row.push(plain("  "));
            row.push(plain(" ".repeat(STATUS_COL)));
            let time = to_space(&time(ms), TIME_SPACE, Some(Tone::Spin));
            let gap = (SIZE_END + 2).saturating_sub(width(&time));
            row.extend(time);
            if let Some(url) = url {
                // The gap belongs to the URL, so a clipped-away URL leaves
                // no trailing spaces. It lines the URL up with a final
                // row's.
                row.push(seg(format!("{}{url}", " ".repeat(gap)), Some(Tone::Dim), 1));
            }
        }
        RowState::Done(r) => {
            row.push(plain("  "));
            let Some(status) = r.status else {
                let first = r.error.as_deref().and_then(|e| e.lines().next()).unwrap_or("");
                row.push(seg(first, Some(Tone::NotSent), 1));
                return row;
            };
            row.push(toned(format!("{status:>STATUS_COL$}"), status_tone(status, &r.checks)));
            // The short form rounds a time over 1 s, failed or not; the
            // check's line gives its exact milliseconds.
            let ms = r.elapsed_ms.map(time).unwrap_or_default();
            let time_tone = if total_failed(&r.checks) { Tone::Bad } else { Tone::Dim };
            let time = to_space(&ms, TIME_SPACE, Some(time_tone));
            let room = SIZE_END.saturating_sub(width(&time));
            row.extend(time);
            let bytes = r.size.map(size).unwrap_or_default();
            row.push(toned(pad_left(&bytes, room), Tone::Dim));
            match (band, failure_lines(&r.checks).next()) {
                (true, Some(failure)) => row.push(seg(format!("  {failure}"), Some(Tone::Bad), 1)),
                _ => {
                    if let Some(url) = &r.url {
                        row.push(seg(format!("  {url}"), Some(Tone::Dim), 1));
                    }
                }
            }
        }
    }
    row
}

/// The lines under a final row, each indented 4 more than the row (`depth`
/// levels in): a `!` row's message after its first line, or a sent row's
/// `check failed:` lines and then what the server said, on `error_lines`
/// rows at most (0: all) of a terminal `cols` wide.
pub(super) fn under(state: &RowState, depth: usize, error_lines: usize, cols: usize) -> Vec<Seg> {
    let RowState::Done(r) = state else { return Vec::new() };
    let (skip, tone) = match r.status {
        None => (1, Tone::NotSent),
        Some(_) => (0, Tone::Bad),
    };
    let indent = " ".repeat(depth * 2 + 4);
    let why = r.under();
    let why = why.iter().skip(skip).map(|l| seg(format!("{indent}{l}"), Some(tone), 0));
    let said = r.error_text.as_deref().unwrap_or_default();
    let said = wrapped(said, error_lines, cols.saturating_sub(indent.len()));
    why.chain(said.iter().map(|l| plain(format!("{indent}{l}")))).collect()
}

/// The total row at the foot of the list (#369), bold: the times of the
/// `counted` requests that passed, summed to `sum`, its space where it is
/// in the time of a row `depth` levels in. Its label says how many it
/// counts when that is not all `of` the run's. `None` with none to count.
pub(super) fn total_row(
    sum: u64,
    counted: usize,
    of: usize,
    depth: usize,
    name_col: usize,
) -> Option<Vec<Seg>> {
    if counted == 0 {
        return None;
    }
    let mut row = vec![plain("  "), toned(total_label(counted, of), Tone::Bold)];
    // As `row_of` lays a row out: the icon and its space, the method and
    // its space, the name, the gap, the status.
    let status_end = depth * 2 + 2 + METHOD_COL + 1 + name_col + 2 + STATUS_COL;
    let space = (status_end + TIME_SPACE).saturating_sub(width(&row));
    row.extend(to_space(&sum_form(sum)(sum), space, Some(Tone::Bold)));
    Some(row)
}

/// What a total row is called: `total` when it counts every request `of`
/// the run, else `total of` how many it does.
pub(super) fn total_label(counted: usize, of: usize) -> String {
    if counted == of { "total".to_string() } else { format!("total of {counted}") }
}

/// The line above the list: what the run is, and how many go at once.
pub(super) fn header(plan: &Plan) -> Vec<Seg> {
    let mut row = vec![
        toned("postui suite", Tone::Bold),
        toned("  env ", Tone::Dim),
        plain(printable(plan.env.as_deref().unwrap_or("(none)"))),
    ];
    row.extend(space_words(plan.space.as_deref(), plan.named));
    for (selector, option) in &plan.changed {
        row.push(toned(format!("  {} ", printable(selector)), Tone::Dim));
        row.push(plain(printable(option)));
    }
    let at_once = if plan.jobs > 1 {
        format!("{} at a time", plan.jobs)
    } else {
        "one at a time".to_string()
    };
    let sent = requests_words(plan.total, plan.named);
    row.push(toned(format!(" · {sent} · {at_once}"), Tone::Dim));
    row
}

/// The header's space, or `all`; nothing for a run of `named` requests,
/// which [`requests_words`] says.
pub(super) fn space_words(space: Option<&str>, named: bool) -> Vec<Seg> {
    if named {
        return Vec::new();
    }
    vec![toned("  space ", Tone::Dim), plain(printable(space.unwrap_or("all")))]
}

/// How many requests the header says go out.
pub(super) fn requests_words(total: usize, named: bool) -> String {
    if named { count(total, "named request") } else { format!("{total} requests") }
}

/// The line under the list while the run goes.
pub(super) fn progress(
    done: usize,
    total: usize,
    passed: usize,
    failed: usize,
    elapsed: Duration,
) -> Vec<Seg> {
    vec![
        toned(format!(" {done} of {total} · "), Tone::Dim),
        toned(format!("{passed} passed"), Tone::Ok),
        toned(" · ", Tone::Dim),
        failed_count(failed),
        toned(format!(" · {}", time(elapsed.as_millis() as u64)), Tone::Dim),
    ]
}

/// `N failed`: red, or dim when nothing failed (#363).
fn failed_count(failed: usize) -> Seg {
    toned(format!("{failed} failed"), if failed == 0 { Tone::Dim } else { Tone::Bad })
}

/// How the run ended.
pub(super) enum Badge {
    Ok,
    Fail,
    Cancelled,
}

/// The line that ends the run: a badge and the totals.
pub(super) fn totals(
    badge: Badge,
    total: usize,
    passed: usize,
    failed: usize,
    skipped: usize,
    elapsed: Duration,
) -> Vec<Seg> {
    let (label, tone) = match badge {
        Badge::Ok => (" OK ", Tone::BadgeOk),
        Badge::Fail => (" FAIL ", Tone::BadgeFail),
        Badge::Cancelled => (" CANCELLED ", Tone::BadgeCancel),
    };
    let mut row = vec![
        plain(" "),
        toned(label, tone),
        plain(format!("  {total} requests · ")),
        toned(format!("{passed} passed"), Tone::Ok),
        toned(" · ", Tone::Dim),
        failed_count(failed),
    ];
    if skipped > 0 {
        row.push(toned(format!(" · {skipped} skipped"), Tone::Dim));
    }
    row.push(toned(format!(" · {}", time(elapsed.as_millis() as u64)), Tone::Dim));
    row
}

#[cfg(test)]
mod tests {
    use super::super::super::checks::{checked, over};
    use super::super::super::mask::Mask;
    use super::*;
    use postui_core::checks::Timing;
    use postui_core::model::Checks;

    fn result(status: Option<u16>, error: Option<&str>) -> SuiteResult {
        SuiteResult {
            request: "main/get-user".into(),
            method: Some(Method::Get),
            url: Some("https://dev/users/42".into()),
            status,
            ttfb_ms: status.map(|_| 40),
            elapsed_ms: status.map(|_| 120),
            size: status.map(|_| 512),
            error: error.map(Into::into),
            failure: None,
            checks: Vec::new(),
            error_text: None,
            warnings: Vec::new(),
        }
    }

    /// A 200 whose two jq checks failed.
    fn checks_failed() -> SuiteResult {
        let mut r = result(Some(200), None);
        r.checks = checked(&[], &[".a == 1", ".b"], 200, r#"{"a":2,"b":"x"}"#);
        r
    }

    /// A status check colours the status by its verdict: a 404 it expects
    /// is good, a 200 it doesn't is bad. Without one, the code does.
    #[test]
    fn a_status_check_colours_the_status() {
        let line = request(1, Some(Method::Get), "Gone");
        let tone_of = |status: u16, expected: &[u16]| {
            let mut r = result(Some(status), None);
            r.checks = checked(expected, &[], status, "");
            let state = RowState::Done(r);
            let row = band_row(&line, Some(&state), 4, Instant::now(), 0);
            let icon = row[1].text.clone();
            (icon, row.iter().find(|s| s.text == status.to_string()).unwrap().tone)
        };
        assert_eq!(tone_of(404, &[404]), ("✓".into(), Some(Tone::Ok)));
        assert_eq!(tone_of(200, &[201]), ("✗".into(), Some(Tone::Bad)));
        assert_eq!(tone_of(404, &[]), ("✗".into(), Some(Tone::Bad)));
        assert_eq!(tone_of(301, &[]), ("✓".into(), Some(Tone::Redirect)));
    }

    /// Spec §2.7 (T3): a failed `max_elapsed_ms` paints the time, the
    /// total, red, a `✗` with its line in the band; within its limit the
    /// time stays dim. A failed `max_ttfb_ms` shows by the `✗` and its line
    /// only.
    #[test]
    fn a_failed_total_limit_paints_the_time_red() {
        let line = request(1, Some(Method::Get), "Slow");
        let time_tone = |max_ttfb_ms: Option<u32>, max_elapsed_ms: Option<u32>| {
            let mut r = result(Some(200), None);
            let checks = Checks { max_ttfb_ms, max_elapsed_ms, ..Checks::default() };
            let timing = Timing { ttfb_ms: 40, elapsed_ms: 120 };
            r.checks = over(&checks, 200, timing, "", &Mask::none());
            let state = RowState::Done(r);
            let band = band_row(&line, Some(&state), 4, Instant::now(), 0);
            let tone = band.iter().find(|s| s.text.trim() == "120 ms").unwrap().tone;
            (paint(&band, false), tone)
        };
        assert_eq!(
            time_tone(None, Some(100)),
            (
                "  ✗ GET    Slow  200  120 ms   512 B  check failed: total 120 ms, limit 100 ms"
                    .into(),
                Some(Tone::Bad)
            )
        );
        let (painted, tone) = time_tone(None, Some(120));
        assert!(painted.starts_with("  ✓ "), "{painted}");
        assert_eq!(tone, Some(Tone::Dim));
        assert_eq!(
            time_tone(Some(30), Some(2000)),
            (
                "  ✗ GET    Slow  200  120 ms   512 B  check failed: first byte 40 ms, limit 30 ms"
                    .into(),
                Some(Tone::Dim)
            )
        );
    }

    fn request(depth: usize, method: Option<Method>, name: &str) -> Line {
        Line::Request { depth, index: 0, method, name: name.into() }
    }

    fn row(line: &Line, state: &RowState, name_col: usize) -> Vec<Seg> {
        line_row(line, Some(state), name_col, Instant::now(), 0)
    }

    /// Suite checks spec §2.3: a row that failed a check is a `✗` with its
    /// status in its usual colour, the first failure in red in place of the
    /// URL while in the band; printed for good, the URL, and every failure
    /// under it.
    #[test]
    fn a_failed_check_shows_in_the_band_and_under_the_final_row() {
        let line = request(1, Some(Method::Get), "Chat");
        let state = RowState::Done(checks_failed());
        let band = band_row(&line, Some(&state), 4, Instant::now(), 0);
        assert_eq!(
            paint(&band, false),
            "  ✗ GET    Chat  200  120 ms   512 B  check failed: .a == 1 gave false"
        );
        assert_eq!(band.last().unwrap().tone, Some(Tone::Bad));
        assert_eq!(band.iter().find(|s| s.text == "200").unwrap().tone, Some(Tone::Ok));
        let done = row(&line, &state, 4);
        assert!(paint(&done, false).ends_with("  https://dev/users/42"), "{}", paint(&done, false));
        let segs = under(&state, 1, 3, 80);
        let lines: Vec<String> =
            segs.iter().map(|s| paint(std::slice::from_ref(s), false)).collect();
        assert_eq!(
            lines,
            ["      check failed: .a == 1 gave false", "      check failed: .b gave \"x\""]
        );
        assert!(segs.iter().all(|s| s.tone == Some(Tone::Bad)));
        // A row that passed keeps its URL in the band.
        let ok = RowState::Done(result(Some(200), None));
        let band = band_row(&line, Some(&ok), 4, Instant::now(), 0);
        assert!(paint(&band, false).ends_with("https://dev/users/42"));
    }

    /// #368: times line up on the space before their unit. From 100 s the
    /// space is further right, and at every length what comes after the
    /// time stays in its column.
    #[test]
    fn times_line_up_on_their_space() {
        let line = request(1, Some(Method::Get), "Chat");
        let shown = |ms: u64| {
            let mut r = result(Some(200), None);
            r.elapsed_ms = Some(ms);
            paint(&row(&line, &RowState::Done(r), 4), false)
        };
        for (ms, time) in [
            (7, "    7 ms "),
            (120, "  120 ms "),
            (4100, "  4.1 s  "),
            (12_000, " 12.0 s  "),
            (123_400, " 123.4 s "),
            (1_200_000, " 1200.0 s"),
        ] {
            assert_eq!(
                shown(ms),
                format!("  ✓ GET    Chat  200{time}  512 B  https://dev/users/42")
            );
        }
        let now = Instant::now();
        let running = |ms, url: Option<&str>| {
            let since = now - Duration::from_millis(ms);
            let state = RowState::Running { since, url: url.map(Into::into) };
            paint(&line_row(&line, Some(&state), 4, now, 0), false)
        };
        // With no URL after it a time has no trailing space.
        assert_eq!(running(120, None), "  ⠋ GET    Chat       120 ms");
        assert_eq!(running(4100, None), "  ⠋ GET    Chat       4.1 s");
        assert_eq!(running(12_000, None), "  ⠋ GET    Chat      12.0 s");
        assert_eq!(running(123_400, None), "  ⠋ GET    Chat      123.4 s");
        let url_at = |ms| cells(running(ms, Some("http://x")).split_once("http").unwrap().0);
        for ms in [7, 4100, 12_000, 123_400, 1_200_000] {
            assert_eq!(url_at(ms), url_at(120), "{ms}");
        }
    }

    /// #369: the total's space is where the rows' is, at any depth and in
    /// both units; two decimals make its number longer than a row's. Bold.
    #[test]
    fn the_total_row_lines_up_with_the_rows() {
        let shown = |sum, counted, depth, name_col| {
            paint(&total_row(sum, counted, 40, depth, name_col).unwrap(), false)
        };
        for depth in [1, 3] {
            let line = request(depth, Some(Method::Get), "Chat");
            let row = paint(&row(&line, &RowState::Done(result(Some(200), None)), 4), false);
            let space = cells(row.split_once(" ms").unwrap().0);
            for (sum, unit) in [(240, " ms"), (1540, " s"), (36_150, " s"), (123_450, " s")] {
                let total = shown(sum, 40, depth, 4);
                assert_eq!(cells(total.strip_suffix(unit).unwrap()), space, "{total}");
            }
        }
        assert_eq!(shown(1540, 40, 1, 4), "  total              1.54 s");
        assert_eq!(shown(999, 36, 1, 4), "  total of 36         999 ms");
        // A sum too long for a short name's row still has its blank.
        assert_eq!(shown(123_456_780, 36, 1, 1), "  total of 36 123456.78 s");
        assert_eq!(total_row(0, 0, 40, 1, 4), None);
        assert_eq!(
            paint(&total_row(240, 2, 2, 1, 4).unwrap(), true),
            format!("  \x1b[1mtotal\x1b[0m{}\x1b[1m240 ms\x1b[0m", " ".repeat(15))
        );
    }

    fn long_row() -> Vec<Seg> {
        let mut r = result(Some(200), None);
        r.url = Some("https://example.com/a/very/long/path/that/goes/on/and/on".into());
        row(
            &request(2, Some(Method::Post), "A rather long request name here"),
            &RowState::Done(r),
            31,
        )
    }

    fn plan(changed: Vec<(String, String)>, jobs: usize) -> Plan {
        Plan {
            env: Some("Dev".into()),
            space: None,
            named: false,
            changed,
            jobs,
            lines: Vec::new(),
            total: 9,
        }
    }

    /// Spec 2026-11-13 §5.1's forms: a time in seconds always has a decimal
    /// (#367), a size only under 10 of its unit. Every size under 1000 MB
    /// and every time under 100 s fits 6 columns; a time under 1000 s takes
    /// one more.
    #[test]
    fn time_and_size_forms() {
        assert_eq!(time(120), "120 ms");
        assert_eq!(time(999), "999 ms");
        assert_eq!(time(2300), "2.3 s");
        assert_eq!(time(1000), "1.0 s");
        assert_eq!(time(9960), "10.0 s");
        assert_eq!(time(12_300), "12.3 s");
        assert_eq!(time(15_000), "15.0 s");
        assert_eq!(time(123_400), "123.4 s");
        assert_eq!(time(1_200_000), "1200.0 s");
        assert_eq!(size(512), "512 B");
        assert_eq!(size(999), "999 B");
        assert_eq!(size(1000), "1.0 KB");
        assert_eq!(size(1229), "1.2 KB");
        assert_eq!(size(12_600), "12 KB");
        assert_eq!(size(126_000), "123 KB");
        assert_eq!(size(1000 * 1024), "1.0 MB");
        assert_eq!(size(1_023_488), "1.0 MB");
        assert_eq!(size(14 * 1024 * 1024), "14 MB");
        assert_eq!(size(1000 * 1024 * 1024), "1.0 GB");
        for ms in (0..999_950).step_by(7) {
            let cols = if ms < 99_950 { NUM_COL } else { NUM_COL + 1 };
            assert!(cells(&time(ms)) <= cols, "{ms}: {}", time(ms));
            assert_eq!(time(ms).contains('.'), ms >= 1000, "{ms}: {}", time(ms));
        }
        for bytes in (0..1000 * 1024 * 1024).step_by(997) {
            assert!(cells(&size(bytes)) <= NUM_COL, "{bytes}: {}", size(bytes));
        }
    }

    /// Final review M5: a control character in a space, folder, request,
    /// environment, selector or option name shows as `?`, so it takes the
    /// one line it is measured to and sends the terminal nothing.
    #[test]
    fn control_characters_in_names_show_as_question_marks() {
        let odd = "a\nb\tc\u{1b}[31m";
        let shown = "a?b?c?[31m";
        let line = Line::Space { slug: "main".into(), name: odd.into() };
        let space = line_row(&line, None, 0, Instant::now(), 0);
        assert_eq!(paint(&space, false), shown);
        let folder = line_row(
            &Line::Folder { depth: 1, path: "main/a".into(), name: odd.into() },
            None,
            0,
            Instant::now(),
            0,
        );
        assert_eq!(paint(&folder, false), format!("  {shown}/"));
        let lines = [request(1, Some(Method::Get), odd)];
        assert_eq!(name_column(&lines), cells(shown));
        let r = row(&lines[0], &RowState::Waiting, name_column(&lines));
        assert_eq!(paint(&r, false), format!("  · GET    {shown}"));
        let mut p = plan(vec![(odd.into(), odd.into())], 1);
        p.env = Some(odd.into());
        p.space = Some(odd.into());
        let head = paint(&header(&p), false);
        assert_eq!(head.matches(shown).count(), 4, "{head:?}");
        assert!(!head.chars().any(char::is_control), "{head:?}");
    }

    /// A URL or a message with a control character in it shows it as `?`
    /// too, in a running row, a finished one and a refused one.
    #[test]
    fn control_characters_in_urls_and_messages_show_as_question_marks() {
        let line = request(1, Some(Method::Get), "x");
        let now = Instant::now();
        let running = RowState::Running { since: now, url: Some("http://a\tb/\u{1b}[2J".into()) };
        let mut done = result(Some(200), None);
        done.url = Some("http://a\rb".into());
        let refused = result(None, Some("bad\tvalue\u{1b}[31m\nmore"));
        for (state, shown) in [
            (running, "http://a?b/?[2J"),
            (RowState::Done(done), "http://a?b"),
            (RowState::Done(refused), "bad?value?[31m"),
        ] {
            let text = paint(&line_row(&line, Some(&state), 1, now, 0), false);
            assert!(text.ends_with(shown), "{text:?}");
            assert!(!text.chars().any(char::is_control), "{text:?}");
        }
    }

    /// Triage spec T11: a line that fills the width exactly takes the one
    /// line, a wide character that doesn't fit goes to the next, and what
    /// terminals may lay out differently isn't counted.
    #[test]
    fn screen_lines_counts_what_wrapped() {
        assert_eq!(screen_lines("", 10), Some(1));
        assert_eq!(screen_lines("abcdefghij", 10), Some(1));
        assert_eq!(screen_lines("abcdefghijk", 10), Some(2));
        assert_eq!(screen_lines("✓bcdefghij", 10), Some(1));
        assert_eq!(screen_lines("✓bcdefghijk", 10), Some(2));
        // Three to a line of seven columns, not three and a half.
        assert_eq!(screen_lines("名前名前名前名", 7), Some(3));
        assert_eq!(screen_lines("a\tb", 10), None);
        // A family: one of two columns, or three people of two each.
        let family = "👩\u{200d}👩\u{200d}👧";
        assert_eq!(screen_lines(family, 10), Some(1));
        assert_eq!(screen_lines(&format!("abcdef{family}"), 10), None);
    }

    #[test]
    fn a_passed_row_reads_like_the_mockup() {
        let r = row(
            &request(2, Some(Method::Get), "Get user"),
            &RowState::Done(result(Some(200), None)),
            15,
        );
        assert_eq!(
            paint(&r, false),
            "    ✓ GET    Get user         200  120 ms   512 B  https://dev/users/42"
        );
    }

    #[test]
    fn status_tones() {
        for (status, tone) in
            [(204, Tone::Ok), (301, Tone::Redirect), (404, Tone::Bad), (500, Tone::Bad)]
        {
            let r = row(
                &request(1, Some(Method::Get), "x"),
                &RowState::Done(result(Some(status), None)),
                1,
            );
            let seg = r.iter().find(|s| s.text.trim() == status.to_string()).unwrap();
            assert_eq!(seg.tone, Some(tone), "{status}");
        }
    }

    #[test]
    fn a_refused_row_shows_its_message() {
        let mut res = result(None, Some("{{id}} has no value"));
        res.method = Some(Method::Post);
        let r = row(&request(1, Some(Method::Post), "List"), &RowState::Done(res), 4);
        assert_eq!(paint(&r, false), "  ! POST   List  {{id}} has no value");
        assert_eq!(r.last().unwrap().tone, Some(Tone::NotSent));
    }

    #[test]
    fn a_broken_file_has_a_blank_method() {
        let r = row(
            &request(1, None, "Broken"),
            &RowState::Done(result(None, Some("cannot read it"))),
            6,
        );
        assert_eq!(paint(&r, false), "  !        Broken  cannot read it");
    }

    #[test]
    fn a_multi_line_error_goes_under_when_final() {
        let state = RowState::Done(result(None, Some("a\nb")));
        let r = row(&request(1, Some(Method::Get), "L"), &state, 1);
        assert!(paint(&r, false).ends_with("  a"));
        assert!(!paint(&r, false).contains('b'));
        assert_eq!(under(&state, 1, 3, 80), [seg("      b", Some(Tone::NotSent), 0)]);
        assert!(under(&RowState::Done(result(Some(200), None)), 1, 3, 80).is_empty());
    }

    #[test]
    fn waiting_and_skipped_rows_are_all_dim() {
        for state in [RowState::Waiting, RowState::Skipped] {
            let r = row(&request(1, Some(Method::Get), "Audit"), &state, 5);
            assert!(r.iter().all(|s| s.tone == Some(Tone::Dim)));
        }
        let r = row(&request(1, Some(Method::Get), "Audit"), &RowState::Skipped, 5);
        assert_eq!(paint(&r, false), "  – GET    Audit  skipped");
        let r = row(&request(1, Some(Method::Get), "Audit"), &RowState::Waiting, 5);
        assert_eq!(paint(&r, false), "  · GET    Audit");
    }

    #[test]
    fn running_row_spins_with_the_frame() {
        let now = Instant::now();
        let state = RowState::Running { since: now, url: None };
        let r = line_row(&request(1, Some(Method::Get), "Stats"), Some(&state), 5, now, 2);
        assert!(paint(&r, false).starts_with("  ⠹ GET"));
        assert_eq!(r[1].tone, Some(Tone::Spin));
        let r = line_row(&request(1, Some(Method::Get), "Stats"), Some(&state), 5, now, 12);
        assert!(paint(&r, false).starts_with("  ⠹ GET"));
    }

    #[test]
    fn a_running_row_shows_its_time() {
        let now = Instant::now();
        let state = RowState::Running { since: now - Duration::from_millis(2100), url: None };
        let r = line_row(&request(1, Some(Method::Put), "Update"), Some(&state), 6, now, 0);
        assert!(paint(&r, false).ends_with("       2.1 s"));
    }

    /// The URL of a running row starts in the column a finished row's does
    /// (spec §5.1 mockup).
    #[test]
    fn a_running_url_lines_up_with_a_finished_one() {
        let now = Instant::now();
        let url = "https://dev/users/42";
        let line = request(2, Some(Method::Get), "Get user");
        let running = RowState::Running { since: now, url: Some(url.into()) };
        let running = paint(&line_row(&line, Some(&running), 15, now, 0), false);
        let done = paint(&row(&line, &RowState::Done(result(Some(200), None)), 15), false);
        let col = |s: &str| cells(&s[..s.find(url).unwrap()]);
        assert_eq!(col(&running), col(&done));
    }

    #[test]
    fn space_and_folder_lines() {
        let line = Line::Space { slug: "main".into(), name: "main".into() };
        let s = line_row(&line, None, 0, Instant::now(), 0);
        assert_eq!(s, [toned("main", Tone::Space)]);
        let f = line_row(
            &Line::Folder { depth: 2, path: "main/a/users".into(), name: "users".into() },
            None,
            0,
            Instant::now(),
            0,
        );
        assert_eq!(paint(&f, false), "    users/");
        assert_eq!(f[1].tone, Some(Tone::Folder));
    }

    #[test]
    fn name_column_is_the_widest_name_capped() {
        let lines = [
            Line::Space {
                slug: "main".into(),
                name: "a very long space name indeed, longer than any request".into(),
            },
            request(1, None, "Get user"),
            request(1, None, "名前"),
        ];
        assert_eq!(name_column(&lines), 8);
        assert_eq!(name_column(&[request(1, None, &"n".repeat(50))]), 32);
        assert_eq!(name_column(&[]), 0);
    }

    #[test]
    fn fit_never_exceeds_the_width() {
        for w in [20, 30, 40, 80] {
            let mut r = long_row();
            fit(&mut r, w);
            assert!(width(&r) <= w, "{w}: {}", paint(&r, false));
        }
        for w in [0, 1, 2, 5] {
            let mut r = long_row();
            fit(&mut r, w);
            assert!(width(&r) <= w, "{w}");
        }
    }

    #[test]
    fn fit_clips_the_url_before_the_name() {
        let mut r = long_row();
        let full = width(&r);
        fit(&mut r, full - 10);
        let text = paint(&r, false);
        assert!(text.contains("A rather long request name here"), "{text}");
        assert!(text.ends_with('…'), "{text}");
        assert_eq!(width(&r), full - 10);
    }

    #[test]
    fn fit_clips_the_name_when_the_url_is_gone() {
        let mut r = long_row();
        // 34 columns of icon, method, status, time and size, then the name.
        fit(&mut r, 40);
        let text = paint(&r, false);
        assert!(text.contains("A rat…"), "{text}");
        assert!(!text.ends_with(' '), "{text}");
        assert!(!text.contains("https"), "{text}");
        assert_eq!(width(&r), 40);
    }

    #[test]
    fn fit_leaves_a_row_that_fits() {
        let mut r = long_row();
        let before = r.clone();
        fit(&mut r, 200);
        assert_eq!(r, before);
    }

    #[test]
    fn fit_measures_display_width() {
        let name = "名前のリクエスト";
        assert_eq!(name.len(), 24);
        assert_eq!(name.chars().count(), 8);
        let r =
            row(&request(1, Some(Method::Get), name), &RowState::Done(result(Some(200), None)), 16);
        assert_eq!(cells(&r[5].text), 16);
        let mut r = r;
        fit(&mut r, 30);
        assert!(width(&r) <= 30);
        // Whole characters only: 7 columns hold three wide ones and the `…`.
        assert_eq!(clip(name, 7), "名前の…");
        assert_eq!(clip(name, 8), "名前の…");
        assert_eq!(clip("🎉🎉🎉", 4), "🎉…");
    }

    /// #361: a middle cut keeps the start and the end, measured in display
    /// columns between graphemes, and never exceeds the width.
    #[test]
    fn clip_middle_keeps_both_ends() {
        let blue = "customer-portal-staging-blue";
        assert_eq!(clip_middle(blue, 28), blue);
        assert_eq!(clip_middle(blue, 25), "customer-por…staging-blue");
        assert_eq!(clip_middle(blue, 26), "customer-port…staging-blue");
        assert_eq!(clip_middle("abcdef", 3), "a…f");
        assert_eq!(clip_middle("abcdef", 2), "a…");
        assert_eq!(clip_middle("abcdef", 1), "");
        assert_eq!(clip_middle("abcdef", 0), "");
        let name = "名前のリクエスト";
        assert_eq!(clip_middle(name, 9), "名前…スト");
        // The column a wide character leaves of the start's half is the
        // end's.
        assert_eq!(clip_middle(name, 7), "名…スト");
        assert_eq!(clip_middle(name, 2), "");
        // A mark stays with its base, on either side.
        assert_eq!(clip_middle("e\u{301}xxxxe\u{301}", 3), "e\u{301}…e\u{301}");
        for text in [blue, name, "a 名b 前c のd", "🎉🎉👨‍👩‍👧🎉🎉"] {
            for cols in 0..30 {
                assert!(cells(&clip_middle(text, cols)) <= cols, "{text} {cols}");
            }
        }
    }

    #[test]
    fn a_name_past_the_cap_is_clipped_to_its_column() {
        let r = row(
            &request(1, Some(Method::Get), "abcdefghij"),
            &RowState::Done(result(Some(200), None)),
            6,
        );
        assert_eq!(r[5].text, "abcde…");
    }

    #[test]
    fn no_color_has_no_escapes() {
        assert!(!paint(&header(&plan(Vec::new(), 1)), false).contains('\x1b'));
        assert!(!paint(&long_row(), false).contains('\x1b'));
    }

    #[test]
    fn color_wraps_each_toned_segment() {
        let s = [Seg { text: "200".into(), tone: Some(Tone::Ok), shrink: 0 }];
        assert_eq!(paint(&s, true), "\x1b[32m200\x1b[0m");
        let both = [plain("a"), toned("b", Tone::Space)];
        assert_eq!(paint(&both, true), "a\x1b[1;34mb\x1b[0m");
    }

    #[test]
    fn header_lists_changed_selectors_and_jobs() {
        let p = plan(vec![("customer".into(), "globex".into())], 3);
        assert_eq!(
            paint(&header(&p), false),
            "postui suite  env Dev  space all  customer globex · 9 requests · 3 at a time"
        );
        assert_eq!(
            paint(&header(&plan(Vec::new(), 1)), false),
            "postui suite  env Dev  space all · 9 requests · one at a time"
        );
        let mut p = plan(Vec::new(), 1);
        p.env = None;
        p.space = Some("main".into());
        assert_eq!(
            paint(&header(&p), false),
            "postui suite  env (none)  space main · 9 requests · one at a time"
        );
    }

    #[test]
    fn progress_line() {
        assert_eq!(
            paint(&progress(5, 9, 3, 2, Duration::from_millis(2400)), false),
            " 5 of 9 · 3 passed · 2 failed · 2.4 s"
        );
    }

    #[test]
    fn totals_for_nothing() {
        assert_eq!(
            paint(&totals(Badge::Ok, 0, 0, 0, 0, Duration::ZERO), false),
            "  OK   0 requests · 0 passed · 0 failed · 0 ms"
        );
    }

    /// #363: `0 failed` is grey, while the run goes and at its end; any
    /// other count is red.
    #[test]
    fn none_failed_is_not_red() {
        let second = Duration::from_secs(1);
        for (failed, shown) in [(0, "\x1b[90m0 failed\x1b[0m"), (2, "\x1b[31m2 failed\x1b[0m")] {
            let end = paint(&totals(Badge::Ok, 9, 9 - failed, failed, 0, second), true);
            assert!(end.contains(shown), "{end:?}");
            let going = paint(&progress(5, 9, 5 - failed, failed, second), true);
            assert!(going.contains(shown), "{going:?}");
        }
    }

    #[test]
    fn cancelled_totals_count_skipped() {
        let t = paint(&totals(Badge::Cancelled, 9, 4, 1, 4, Duration::from_secs(3)), false);
        assert!(t.contains(" CANCELLED "), "{t}");
        assert!(t.contains("· 4 skipped"), "{t}");
        let t = paint(&totals(Badge::Fail, 9, 7, 2, 0, Duration::from_secs(3)), false);
        assert!(t.starts_with("  FAIL   9 requests"), "{t}");
        assert!(!t.contains("skipped"));
    }

    #[test]
    fn sgr_table() {
        assert_eq!(sgr(Tone::Method(Method::Patch)), "33");
        assert_eq!(sgr(Tone::Method(Method::Options)), "90");
        assert_eq!(sgr(Tone::BadgeFail), "1;97;41");
    }
}
