//! The compare live view's header, column header, rows, the lines under a
//! final row, the two progress bars and the finish's per-side line, as
//! styled segments (suite compare spec 2026-12-20 §11). A row is the
//! ordinary view's icon, method and name, then each side's cell and whether
//! the two match, and after `differs` how much does (task #353); the cells
//! start in one column on every row, under the column header's values. No
//! row shows a URL: there are two. Nothing here touches a terminal.

use super::super::super::checks::total_failed;
use super::super::outline::Line;
use super::super::paint::{
    METHOD_COL, NAME_CAP, NUM_COL, SPINNER, STATUS_COL, Seg, Tone, clip, line_row, pad_left,
    pad_right, plain, printable, seg, status_tone, time, toned,
};
use super::board::Cell;
use super::{ComparePlan, CompareResult};
use crate::cli::out::count;
use crate::ui::cells;
use postui_core::model::Method;
use std::time::{Duration, Instant};

/// A side's cell is this wide in every state, so the `│` and side B's cell
/// keep their column.
const CELL_COL: usize = 14;
/// The bar's cells.
const BAR_COL: usize = 20;

/// The most lines the column header has ([`columns`]).
const HEAD_CAP: usize = 5;

/// The line above the list: the run, both sides, and how many go at once
/// on each. It has in full what the column header ([`columns`]) clips or
/// leaves out.
pub(super) fn header(plan: &ComparePlan) -> Vec<Seg> {
    let name = |name: &Option<String>| name.clone().unwrap_or_else(|| "(none)".to_string());
    let [a, b] = &plan.envs;
    // One name when both sides use one environment.
    let env = if plan.one_env { name(a) } else { format!("{} ↔ {}", name(a), name(b)) };
    let mut row = vec![
        toned("postui suite", Tone::Bold),
        toned("  env ", Tone::Dim),
        plain(env),
        toned("  space ", Tone::Dim),
        plain(plan.space.as_deref().unwrap_or("all")),
    ];
    for (selector, a, b) in &plan.differing {
        row.push(toned(format!("  {selector} "), Tone::Dim));
        row.push(plain(format!("{} ↔ {}", name(a), name(b))));
    }
    for (var, _) in &plan.one_side_vars {
        row.push(toned("  var ", Tone::Dim));
        row.push(plain(var));
    }
    for (selector, option) in &plan.changed {
        row.push(toned(format!("  {selector} "), Tone::Dim));
        row.push(plain(option));
    }
    row.push(toned("  compare ", Tone::Dim));
    row.push(plain(plan.strictness.as_str()));
    let at_once = if plan.jobs > 1 {
        format!("{} at a time", plan.jobs)
    } else {
        "one at a time".to_string()
    };
    row.push(toned(format!(" · {} requests · {at_once} each side", plan.total), Tone::Dim));
    row
}

/// A request's method as its row shows it: padded to the ordinary view's
/// [`METHOD_COL`], which `OPTIONS` is a column wider than.
fn method_text(method: Option<Method>) -> String {
    pad_right(method.map_or("", Method::as_str), METHOD_COL)
}

/// The rows' lead: the widest a request's indent, method and name get
/// together over `lines`, a name counted to its cap. [`row`] pads each name
/// out to it, so both sides' cells start in one column whatever folder a
/// request is in and whatever its method, and the column header
/// ([`columns`]) can stand over them. The ordinary view pads every name
/// alike, so its columns step right with each folder.
pub(super) fn lead(lines: &[Line]) -> usize {
    lines
        .iter()
        .filter_map(|l| match l {
            Line::Request { depth, method, name, .. } => Some(
                depth * 2 + cells(&method_text(*method)) + cells(&printable(name)).min(NAME_CAP),
            ),
            _ => None,
        })
        .max()
        .unwrap_or(0)
}

/// What the column header lists for `plan`, the head of the live view's
/// band and under the rows at its finish (§11, #354): one line for each
/// thing that differs between the sides, its name, then side A's value and
/// side B's. [`head_lines`] draws them. None for a run with no request:
/// there are no cells to head.
///
/// The side labels come first: as an `env` line when they are the
/// environments' names, else as a `side` line, with an `env` line after it
/// if the sides are not on one environment all the same (a side without
/// one). Whether they are is the plan's `one_env`, not the names: two
/// environments can show one name. Then each selector whose pick differs,
/// and each variable a one-side flag gave: `set` under a side given it,
/// never its value.
pub(super) fn heads(plan: &ComparePlan) -> Vec<(String, [String; 2])> {
    if plan.total == 0 {
        return Vec::new();
    }
    let name = |name: &Option<String>| name.clone().unwrap_or_else(|| "(none)".to_string());
    let [a, b] = &plan.envs;
    let envs = [name(a), name(b)];
    let mut lines: Vec<(String, [String; 2])> = Vec::new();
    // The `env` line would say the labels over again when they are the
    // environments' names.
    if plan.one_env || plan.labels != envs {
        lines.push(("side".to_string(), plan.labels.clone()));
    }
    if !plan.one_env {
        lines.push(("env".to_string(), envs));
    }
    for (selector, a, b) in &plan.differing {
        lines.push((selector.clone(), [name(a), name(b)]));
    }
    let given = |given: bool| if given { "set" } else { "–" }.to_string();
    for (var, sides) in &plan.one_side_vars {
        lines.push((format!("var {var}"), sides.map(given)));
    }
    lines
}

/// The column header of `lines` ([`heads`]), for rows of `lead`: each
/// line's name on the left, side A's value over side A's cells and side
/// B's over side B's. At most [`HEAD_CAP`] lines: with more to list, the
/// last counts the ones left out, which the header line ([`header`]) has.
///
/// Side A's value keeps to its cell and the name to the room left of the
/// cells, so the divider stands over the rows'. Side B's value comes last
/// and is what [`fit`](super::super::paint::fit) shortens. On a terminal
/// narrower than the rows, `fit` cuts each band row's name on its own, as
/// before #354, so there the rows' dividers leave the header's (spec §11,
/// "Widths"; #356). With `--brief` the live view draws the rows and this
/// header for a lead no wider than [`lead_room`], so they keep together
/// (task #353, T11).
pub(super) fn head_lines(lines: &[(String, [String; 2])], lead: usize) -> Vec<Vec<Seg>> {
    // A row's cells start `lead + 5` columns in: its lead, its icon and the
    // gaps. A line's name has that less the two columns before the cells.
    let room = lead + 3;
    let line = |at: usize, (what, [a, b]): (String, [String; 2])| {
        // The first line is the side labels.
        let tone = (at == 0).then_some(Tone::Bold);
        vec![
            toned(pad_left(&clip(&printable(&what), room), room), Tone::Dim),
            plain("  "),
            seg(pad_right(&clip(&printable(&a), CELL_COL), CELL_COL), tone, 0),
            toned(" │ ", Tone::Dim),
            seg(b, tone, 1),
        ]
    };
    // Past the cap, the last line is the count of what the others leave out.
    let shown = if lines.len() > HEAD_CAP { HEAD_CAP - 1 } else { lines.len() };
    let more = lines.len() - shown;
    let listed = lines.iter().take(shown).cloned().enumerate();
    let mut head: Vec<Vec<Seg>> = listed.map(|(at, listed)| line(at, listed)).collect();
    if more > 0 {
        head.push(vec![toned(pad_left(&format!("… {more} more"), room), Tone::Dim)]);
    }
    head
}

/// The column header for `plan` over rows of `lead`.
#[cfg(test)]
pub(super) fn columns(plan: &ComparePlan, lead: usize) -> Vec<Vec<Seg>> {
    head_lines(&heads(plan), lead)
}

/// One side's cell, [`CELL_COL`] wide: `·` waiting, a spinner and the time
/// in flight, `✓` or `✗` for that side's checks with its status and time,
/// `! not sent` when nothing came back, `–` skipped.
fn cell(cell: &Cell, now: Instant, frame: usize) -> Vec<Seg> {
    let rest = |used: usize| plain(" ".repeat(CELL_COL - used));
    match cell {
        Cell::Waiting => vec![toned("·", Tone::Dim), rest(1)],
        Cell::Skipped => vec![toned("–", Tone::Dim), rest(1)],
        Cell::Running { since } => {
            let ms = now.saturating_duration_since(*since).as_millis() as u64;
            vec![
                toned(SPINNER[frame % SPINNER.len()], Tone::Spin),
                plain(" ".repeat(1 + STATUS_COL + 2)),
                toned(pad_left(&time(ms), NUM_COL), Tone::Spin),
                rest(1 + 1 + STATUS_COL + 2 + NUM_COL),
            ]
        }
        Cell::Landed(r) => {
            let Some(status) = r.status else {
                let text = "! not sent";
                return vec![toned(text, Tone::NotSent), rest(cells(text))];
            };
            let mark = if r.passed() { ("✓", Tone::Ok) } else { ("✗", Tone::Bad) };
            let ms = r.elapsed_ms.map(time).unwrap_or_default();
            let time_tone = if total_failed(&r.checks) { Tone::Bad } else { Tone::Dim };
            vec![
                toned(mark.0, mark.1),
                plain(" "),
                toned(format!("{status:>STATUS_COL$}"), status_tone(status, &r.checks)),
                plain("  "),
                toned(pad_left(&ms, NUM_COL), time_tone),
                rest(1 + 1 + STATUS_COL + 2 + NUM_COL),
            ]
        }
    }
}

/// The [`lead`] the rows can have and still fit a terminal `cols` wide
/// through `differs`, the last thing every row of the table may need; 0
/// when the rest alone doesn't fit. With `--brief` the rows' lead is no
/// wider, so on a terminal too narrow for the names every name is
/// shortened alike and the cells, and the column header over them, still
/// line up (task #353, T11). It counts what [`row`] draws.
pub(super) fn lead_room(cols: usize) -> usize {
    // The icon with a space after it, the space after the method, the gap
    // after the name, the two cells and the `│` between them, `differs`.
    let rest = 1 + 1 + 1 + 2 + CELL_COL + " │ ".chars().count() + CELL_COL + "  differs".len();
    cols.saturating_sub(rest)
}

/// One line of the list. `cells` and `done` are `None` for a space or
/// folder line; `done` is the request once it is finished, and `skipped`
/// says the run ended before it was. `lead` is the rows' ([`lead`]): the
/// name is padded to what the row's indent and method leave of it. `now`
/// and `frame` drive the running times and spinners. On a row too wide
/// [`fit`](super::super::paint::fit) shortens what follows `differs`, or a
/// broken file's message, and then the name.
pub(super) fn row(
    line: &Line,
    cells: Option<&[Cell; 2]>,
    done: Option<&CompareResult>,
    skipped: bool,
    lead: usize,
    now: Instant,
    frame: usize,
) -> Vec<Seg> {
    let Line::Request { depth, method, name, .. } = line else {
        return line_row(line, None, 0, now, frame);
    };
    let method_text = method_text(*method);
    let name_col = lead.saturating_sub(depth * 2 + crate::ui::cells(&method_text));
    let waiting = [Cell::Waiting, Cell::Waiting];
    let sides = cells.unwrap_or(&waiting);
    // A file that can't be read: one result for both sides, as the
    // ordinary view shows it.
    let broken = match sides {
        [Cell::Landed(a), Cell::Landed(b)] if a.method.is_none() && b.method.is_none() => Some(a),
        _ => None,
    };
    let icon = if skipped {
        ("–", Tone::Dim)
    } else if broken.is_some() {
        ("!", Tone::NotSent)
    } else if let Some(done) = done {
        if done.passed() { ("✓", Tone::Ok) } else { ("✗", Tone::Bad) }
    } else if matches!(sides, [Cell::Waiting, Cell::Waiting]) {
        ("·", Tone::Dim)
    } else {
        (SPINNER[frame % SPINNER.len()], Tone::Spin)
    };
    // A row neither side has started, or one skipped, is dim up to its cells.
    let dim = matches!(icon.0, "·" | "–");
    let dimmed = dim.then_some(Tone::Dim);
    let method_tone = method.map(Tone::Method).filter(|_| !dim).or(dimmed);
    let mut row = vec![
        seg("  ".repeat(*depth), dimmed, 0),
        seg(icon.0, Some(icon.1), 0),
        seg(" ", dimmed, 0),
        seg(method_text, method_tone, 0),
        seg(" ", dimmed, 0),
        seg(pad_right(&clip(&printable(name), name_col), name_col), dimmed, 2),
        plain("  "),
    ];
    if let Some(broken) = broken {
        let first = broken.error.as_deref().and_then(|e| e.lines().next()).unwrap_or("");
        row.push(seg(first, Some(Tone::NotSent), 1));
        return row;
    }
    row.extend(cell(&sides[0], now, frame));
    row.push(toned(" │ ", Tone::Dim));
    row.extend(cell(&sides[1], now, frame));
    if skipped {
        row.push(toned("  ", Tone::Dim));
        row.push(toned("skipped", Tone::Dim));
    } else {
        match done.and_then(CompareResult::matched) {
            Some(true) => row.extend([plain("  "), toned("match", Tone::Ok)]),
            Some(false) => {
                row.extend([plain("  "), toned("differs", Tone::Bad)]);
                // How much differs (task #353), last on the row so no
                // column moves. Its gap is its own, so a description
                // clipped away leaves no trailing spaces.
                let summary = done.and_then(|d| d.comparison.as_ref()).map(|c| c.summary.as_str());
                if let Some(summary) = summary.filter(|s| !s.is_empty()) {
                    row.push(seg(format!("  {summary}"), Some(Tone::Dim), 1));
                }
            }
            None => {}
        }
    }
    row
}

/// The lines under a final row, each indented 4 more than the row (`depth`
/// levels in): each side's send error or failed checks, its label first,
/// then what differs (§11). A file that can't be read gives its message
/// after the first line, which its row shows.
pub(super) fn under(done: &CompareResult, labels: &[String; 2], depth: usize) -> Vec<Seg> {
    let indent = " ".repeat(depth * 2 + 4);
    let (skip, tone) = if done.method.is_none() { (1, Tone::NotSent) } else { (0, Tone::Bad) };
    let lines = done.under(labels).into_iter().skip(skip);
    lines.map(|line| seg(format!("{indent}{line}"), Some(tone), 0)).collect()
}

/// A side's progress line: its label padded to `label_col`, a bar of the
/// `done` of `total` requests it has finished, the count, and its
/// wall-clock time, then `done` once it has `finished`.
pub(super) fn bar(
    label: &str,
    label_col: usize,
    done: usize,
    total: usize,
    wall: Duration,
    finished: bool,
) -> Vec<Seg> {
    // Rounded to the nearest cell; an empty run is all done.
    let filled = if total == 0 { BAR_COL } else { (done * BAR_COL * 2 + total) / (total * 2) };
    let filled = filled.min(BAR_COL);
    let digits = total.to_string().len();
    let mut row = vec![
        plain(" "),
        plain(pad_right(&printable(label), label_col)),
        plain("  "),
        toned("█".repeat(filled), Tone::Spin),
        toned("░".repeat(BAR_COL - filled), Tone::Dim),
        plain(format!("  {done:>digits$} of {total}")),
        toned(" · ", Tone::Dim),
        toned(pad_left(&time(wall.as_millis() as u64), NUM_COL), Tone::Dim),
    ];
    if finished {
        row.extend([plain("  "), toned("done", Tone::Ok)]);
    }
    row
}

/// The finish's second line: each side's time summed over the `requests`
/// that passed their checks on both sides (§7).
pub(super) fn side_totals(labels: &[String; 2], ms: [u64; 2], requests: usize) -> Vec<Seg> {
    let indent = plain(" ".repeat(8));
    if requests == 0 {
        return vec![indent, toned("(no request passed its checks on both sides)", Tone::Dim)];
    }
    let side = |at: usize| plain(format!("{} {:.2} s", labels[at], ms[at] as f64 / 1000.0));
    let their = if requests == 1 { "its" } else { "their" };
    vec![
        indent,
        side(0),
        toned(" · ", Tone::Dim),
        side(1),
        toned(
            format!("  ({} that passed {their} checks on both sides)", count(requests, "request")),
            Tone::Dim,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::super::super::super::checks::{checked, over};
    use super::super::super::super::mask::Mask;
    use super::super::super::SuiteResult;
    use super::super::super::paint::{fit, paint, width};
    use super::super::{Shown, ShownDifference};
    use super::*;
    use postui_core::checks::Timing;
    use postui_core::compare::Strictness;
    use postui_core::model::Checks;

    fn text(segs: &[Seg]) -> String {
        paint(segs, false)
    }

    fn sent(status: u16, ms: u64) -> SuiteResult {
        SuiteResult {
            request: "main/get-user".into(),
            method: Some(Method::Get),
            url: Some("https://dev/users/42".into()),
            status: Some(status),
            ttfb_ms: Some(10),
            elapsed_ms: Some(ms),
            size: Some(512),
            error: None,
            checks: Vec::new(),
        }
    }

    /// Never sent: `error` says why.
    fn unsent(error: &str) -> SuiteResult {
        SuiteResult {
            status: None,
            ttfb_ms: None,
            elapsed_ms: None,
            size: None,
            error: Some(error.into()),
            ..sent(200, 0)
        }
    }

    /// `sides` and a comparison with `lines` under it (`None`: there was
    /// none); it matched when `lines` is empty, and else differs by a field
    /// a line.
    fn result(sides: [SuiteResult; 2], lines: Option<&[&str]>) -> CompareResult {
        let comparison = lines.map(|lines| Shown {
            differences: lines
                .iter()
                .map(|line| ShownDifference {
                    kind: "body",
                    at: None,
                    a: None,
                    b: None,
                    line: line.to_string(),
                })
                .collect(),
            more: 0,
            lines: lines.iter().map(|l| l.to_string()).collect(),
            summary: if lines.is_empty() { String::new() } else { count(lines.len(), "field") },
        });
        CompareResult {
            request: "main/get-user".into(),
            method: sides[0].method.or(sides[1].method),
            sides,
            comparison,
        }
    }

    fn landed(sides: &CompareResult) -> [Cell; 2] {
        [Cell::Landed(sides.sides[0].clone()), Cell::Landed(sides.sides[1].clone())]
    }

    fn request_at(depth: usize, name: &str) -> Line {
        Line::Request { depth, index: 0, method: Some(Method::Get), name: name.into() }
    }

    /// A `GET` two levels in: its indent and method are 10 columns of a
    /// row's lead.
    fn request(name: &str) -> Line {
        request_at(2, name)
    }

    fn labels() -> [String; 2] {
        ["v1".into(), "v2".into()]
    }

    /// The row of a finished request named `Get user`, in a 10-column name.
    fn done_row(done: &CompareResult) -> String {
        let cells = landed(done);
        text(&row(&request("Get user"), Some(&cells), Some(done), false, 20, Instant::now(), 0))
    }

    /// The display column `text`'s `│` stands in.
    fn divider(text: &str) -> usize {
        cells(&text[..text.find('│').unwrap_or_else(|| panic!("no │ in {text:?}"))])
    }

    /// §11: each state of a side's cell, 14 columns in every one.
    #[test]
    fn each_cell_state() {
        let now = Instant::now();
        let cell_text = |c: &Cell| text(&cell(c, now, 2));
        let running = Cell::Running { since: now - Duration::from_millis(2100) };
        let mut failed = sent(200, 120);
        failed.checks = checked(&[201], &[], 200, "");
        for (c, shown) in [
            (Cell::Waiting, "·             "),
            (running, "⠹       2.1 s "),
            (Cell::Landed(sent(200, 120)), "✓ 200  120 ms "),
            (Cell::Landed(failed), "✗ 200  120 ms "),
            (Cell::Landed(unsent("connection refused")), "! not sent    "),
            (Cell::Skipped, "–             "),
        ] {
            assert_eq!(cell_text(&c), shown);
            assert_eq!(cells(&cell_text(&c)), CELL_COL, "{shown:?}");
        }
    }

    /// Spec §2.7 (T3), as the ordinary view: a failed `max_elapsed_ms`
    /// paints the side's time red; within its limit it stays dim.
    #[test]
    fn a_failed_total_limit_paints_the_cell_time_red() {
        let tone = |max_elapsed_ms: u32| {
            let mut r = sent(200, 120);
            let checks = Checks { max_elapsed_ms: Some(max_elapsed_ms), ..Checks::default() };
            let timing = Timing { ttfb_ms: 40, elapsed_ms: 120 };
            r.checks = over(&checks, 200, timing, "", &Mask::none());
            let segs = cell(&Cell::Landed(r), Instant::now(), 0);
            segs.iter().find(|s| text(std::slice::from_ref(*s)).trim() == "120 ms").unwrap().tone
        };
        assert_eq!(tone(100), Some(Tone::Bad));
        assert_eq!(tone(120), Some(Tone::Dim));
    }

    #[test]
    fn a_row_that_matches() {
        let done = result([sent(200, 120), sent(200, 131)], Some(&[]));
        assert_eq!(
            done_row(&done),
            "    ✓ GET    Get user    ✓ 200  120 ms  │ ✓ 200  131 ms   match"
        );
    }

    /// Task #353 (T4, T5): a row that differs says how much after
    /// `differs`, on every compare run.
    #[test]
    fn a_row_that_differs() {
        let done = result([sent(200, 80), sent(200, 310)], Some(&["body differs at .v"]));
        assert_eq!(
            done_row(&done),
            "    ✗ GET    Get user    ✓ 200   80 ms  │ ✓ 200  310 ms   differs  1 field"
        );
        let mut done = done;
        done.comparison.as_mut().unwrap().summary = "status, 3 headers, 12 fields".into();
        assert_eq!(
            done_row(&done),
            "    ✗ GET    Get user    ✓ 200   80 ms  │ ✓ 200  310 ms   differs  status, 3 headers, 12 fields"
        );
    }

    /// Task #353 (T11): the description is the last thing on the row and
    /// the first to give way on a row too wide, ending in `…`; then the
    /// name; then the row is cut at the edge.
    #[test]
    fn a_row_too_wide_loses_its_description_before_its_name() {
        let done = result([sent(200, 80), sent(200, 310)], Some(&["body differs at .v"]));
        let cells = landed(&done);
        // A lead for a name column of 10 two levels in.
        let lead = 4 + METHOD_COL + 10;
        let fitted = |cols: usize| {
            let mut segs = row(
                &request("Get user"),
                Some(&cells),
                Some(&done),
                false,
                lead,
                Instant::now(),
                0,
            );
            fit(&mut segs, cols);
            text(&segs)
        };
        let whole = "    ✗ GET    Get user    ✓ 200   80 ms  │ ✓ 200  310 ms   differs";
        assert_eq!(fitted(74), format!("{whole}  1 field"));
        assert_eq!(fitted(70), format!("{whole}  1…"));
        // Nothing but its gap would be left: the description goes whole.
        assert_eq!(fitted(67), whole);
        assert_eq!(fitted(65), whole);
        assert_eq!(fitted(60), "    ✗ GET    Get…  ✓ 200   80 ms  │ ✓ 200  310 ms   differs");
        let cut = fitted(40);
        assert_eq!(cut, "    ✗ GET      ✓ 200   80 ms  │ ✓ 200  3");
    }

    /// Task #353 (T11): `lead_room` is the lead the rows can have in a
    /// terminal `cols` wide and still fit through `differs`, the widest a
    /// row gets before its description; a row `depth` levels in has no
    /// name left once it is no more than that row's indent and method. It
    /// counts what `row` draws, so a column added to a row has to be added
    /// to it.
    #[test]
    fn lead_room_is_what_the_rest_of_a_row_leaves() {
        let mut done = result([sent(200, 80), sent(200, 310)], Some(&["body differs at .v"]));
        done.comparison.as_mut().unwrap().summary = String::new();
        let cells = landed(&done);
        let now = Instant::now();
        for depth in 0..4 {
            let line = Line::Request {
                depth,
                index: 0,
                method: Some(Method::Get),
                name: "A name far longer than any column here".into(),
            };
            let wide = |lead| width(&row(&line, Some(&cells), Some(&done), false, lead, now, 0));
            // The indent and the method: the lead with no name.
            let bare = depth * 2 + METHOD_COL;
            let rest = wide(bare);
            assert_eq!(rest, 51 + depth * 2);
            assert_eq!(wide(0), rest);
            for cols in [rest + 1, rest + 7, 80, 120] {
                assert_eq!(wide(lead_room(cols)), cols, "{depth} {cols}");
            }
            for cols in [0, 10, rest - 1, rest] {
                assert!(lead_room(cols) <= bare, "{depth} {cols}");
            }
        }
    }

    /// §7: both sides failing their checks alike still match, and fail.
    #[test]
    fn a_row_both_failed_but_matching() {
        let mut a = sent(404, 35);
        a.checks = checked(&[200], &[], 404, "");
        let mut b = sent(404, 40);
        b.checks = checked(&[200], &[], 404, "");
        let done = result([a, b], Some(&[]));
        assert_eq!(
            done_row(&done),
            "    ✗ GET    Get user    ✗ 404   35 ms  │ ✗ 404   40 ms   match"
        );
    }

    /// A side that sent nothing: no comparison, so neither `match` nor
    /// `differs`.
    #[test]
    fn a_row_with_a_side_not_sent() {
        let done = result([sent(200, 90), unsent("connection refused")], None);
        assert_eq!(done_row(&done), "    ✗ GET    Get user    ✓ 200   90 ms  │ ! not sent    ");
    }

    #[test]
    fn a_running_row_and_a_waiting_one() {
        let now = Instant::now();
        let cells = [
            Cell::Landed(sent(200, 200)),
            Cell::Running { since: now - Duration::from_millis(2100) },
        ];
        let r = row(&request("Update"), Some(&cells), None, false, 16, now, 2);
        assert_eq!(text(&r), "    ⠹ GET    Update  ✓ 200  200 ms  │ ⠹       2.1 s ");
        assert_eq!(r[1].tone, Some(Tone::Spin));
        let waiting = [Cell::Waiting, Cell::Waiting];
        let r = row(&request("Search"), Some(&waiting), None, false, 16, now, 2);
        assert_eq!(text(&r), "    · GET    Search  ·              │ ·             ");
        assert!(r[..6].iter().all(|s| s.tone == Some(Tone::Dim)));
        // One side landed, the other not started: the row has started.
        let cells = [Cell::Landed(sent(200, 60)), Cell::Waiting];
        let r = row(&request("Search"), Some(&cells), None, false, 16, now, 2);
        assert_eq!(text(&r), "    ⠹ GET    Search  ✓ 200   60 ms  │ ·             ");
    }

    /// A file that can't be read is one `!` row with its error, as the
    /// ordinary view's; the rest of the message goes under it.
    #[test]
    fn a_broken_file_is_one_row() {
        let mut broken = unsent("main/x.toml: TOML parse error\nat line 1");
        broken.method = None;
        let done = result([broken.clone(), broken], None);
        let cells = landed(&done);
        let line = Line::Request { depth: 1, index: 0, method: None, name: "x".into() };
        let r = row(&line, Some(&cells), Some(&done), false, 9, Instant::now(), 0);
        assert_eq!(text(&r), "  !        x  main/x.toml: TOML parse error");
        // Too wide, the message gives way before the name, as the
        // ordinary view's does.
        let mut narrow = r.clone();
        fit(&mut narrow, 30);
        assert_eq!(text(&narrow), "  !        x  main/x.toml: TO…");
        let lines: Vec<String> =
            under(&done, &labels(), 1).iter().map(|s| text(std::slice::from_ref(s))).collect();
        assert_eq!(lines, ["      at line 1"]);
    }

    /// §11: on a cancel an unfinished row is skipped, what landed on a side
    /// still showing.
    #[test]
    fn a_skipped_row() {
        let cells = [Cell::Landed(sent(200, 60)), Cell::Skipped];
        let r = row(&request("Search"), Some(&cells), None, true, 16, Instant::now(), 0);
        assert_eq!(text(&r), "    – GET    Search  ✓ 200   60 ms  │ –               skipped");
    }

    /// §11: under a final row, each side's send error and failed checks,
    /// labelled, then what differs.
    #[test]
    fn under_a_row_errors_then_checks_then_differences() {
        let mut a = sent(200, 10);
        a.checks = checked(&[201], &[], 200, "");
        let done = result(
            [a, unsent("connection refused")],
            Some(&["status differs: 200 vs 500", "body differs at .v"]),
        );
        let lines: Vec<String> =
            under(&done, &labels(), 2).iter().map(|s| text(std::slice::from_ref(s))).collect();
        assert_eq!(
            lines,
            [
                "        v1: check failed: status 200, expected 201",
                "        v2: connection refused",
                "        status differs: 200 vs 500",
                "        body differs at .v",
            ]
        );
    }

    /// A plan whose sides use `envs`, one environment when the two names
    /// are one, labelled as a run labels them (§5): by the environments'
    /// names when both have one and they differ, else `A` and `B`.
    fn plan(envs: [Option<&str>; 2], jobs: usize) -> ComparePlan {
        let one_env = envs[0] == envs[1];
        let labels = match envs {
            [Some(a), Some(b)] if !one_env => [a.to_string(), b.to_string()],
            _ => ["A".to_string(), "B".to_string()],
        };
        ComparePlan {
            labels,
            envs: envs.map(|e| e.map(str::to_string)),
            one_env,
            space: None,
            strictness: Strictness::Exact,
            jobs,
            differing: Vec::new(),
            one_side_vars: Vec::new(),
            changed: Vec::new(),
            lines: Vec::new(),
            total: 40,
            brief: false,
        }
    }

    /// §11: the line has both sides in full, the column header or not
    /// (#354): the two environments, each pick that differs with both
    /// options, each one-side variable by name.
    #[test]
    fn the_header() {
        assert_eq!(
            text(&header(&plan([Some("v1"), Some("v2")], 3))),
            "postui suite  env v1 ↔ v2  space all  compare exact · 40 requests · 3 at a time each side"
        );
        assert_eq!(
            text(&header(&plan([None, Some("v2")], 3))),
            "postui suite  env (none) ↔ v2  space all  compare exact · 40 requests · 3 at a time \
             each side"
        );
        assert_eq!(
            text(&header(&plan([Some("dev"), Some("dev")], 3))),
            "postui suite  env dev  space all  compare exact · 40 requests · 3 at a time each side"
        );
        let mut p = plan([Some("dev"), Some("dev")], 1);
        p.strictness = Strictness::Shape;
        p.space = Some("main".into());
        assert_eq!(
            text(&header(&p)),
            "postui suite  env dev  space main  compare shape · 40 requests · one at a time each side"
        );
        let mut p = plan([Some("v1"), Some("v2")], 3);
        p.differing = vec![("region".into(), Some("east".into()), Some("west".into()))];
        p.one_side_vars = vec![("model".into(), [true, false])];
        p.changed = vec![("customer".into(), "globex".into())];
        assert_eq!(
            text(&header(&p)),
            "postui suite  env v1 ↔ v2  space all  region east ↔ west  var model  customer globex  \
             compare exact · 40 requests · 3 at a time each side"
        );
    }

    /// The column header's lines as text, over rows whose lead is `lead`.
    fn column_lines(plan: &ComparePlan, lead: usize) -> Vec<String> {
        columns(plan, lead).iter().map(|line| text(line)).collect()
    }

    /// #354: two environments are one line, each name over its side's
    /// cells.
    #[test]
    fn the_column_header_names_two_environments() {
        let lines = column_lines(&plan([Some("v1"), Some("v2")], 3), 20);
        assert_eq!(lines, ["                    env  v1             │ v2"]);
        let done = result([sent(200, 120), sent(200, 131)], Some(&[]));
        assert_eq!(divider(&lines[0]), divider(&done_row(&done)));
    }

    /// #354: one environment on both sides: the sides are `A` and `B`, then
    /// a line for each pick that differs and each one-side variable, which
    /// shows the sides given it and never its value.
    #[test]
    fn the_column_header_lists_what_differs() {
        let mut p = plan([Some("dev"), Some("dev")], 3);
        p.differing = vec![
            ("region".into(), Some("east".into()), Some("west".into())),
            ("tier".into(), None, Some("gold".into())),
        ];
        p.one_side_vars = vec![("model".into(), [true, false]), ("token".into(), [true, true])];
        // A pick both sides share is the header line's, not a column's.
        p.changed = vec![("customer".into(), "globex".into())];
        assert_eq!(
            column_lines(&p, 20),
            [
                "                   side  A              │ B",
                "                 region  east           │ west",
                "                   tier  (none)         │ gold",
                "              var model  set            │ –",
                "              var token  set            │ set",
            ]
        );
        // Two environments: their line is the sides', and the rest follow.
        let mut p = plan([Some("v1"), Some("v2")], 3);
        p.differing = vec![("region".into(), Some("east".into()), Some("west".into()))];
        p.one_side_vars = vec![("model".into(), [false, true])];
        assert_eq!(
            column_lines(&p, 20),
            [
                "                    env  v1             │ v2",
                "                 region  east           │ west",
                "              var model  –              │ set",
            ]
        );
    }

    /// A side without an environment: the labels are `A` and `B` (§5), and
    /// an `env` line says what each side has.
    #[test]
    fn the_column_header_with_an_environment_on_one_side() {
        assert_eq!(
            column_lines(&plan([None, Some("v2")], 1), 20),
            [
                "                   side  A              │ B",
                "                    env  (none)         │ v2",
            ]
        );
    }

    /// #354: two environments that show one name are two sides all the
    /// same: the header line has both, and the column header has one
    /// under each side.
    #[test]
    fn two_environments_with_one_name_are_not_one() {
        let mut p = plan([Some("Prod"), Some("Prod")], 3);
        p.one_env = false;
        p.labels = ["Prod".into(), "Prod".into()];
        assert_eq!(
            text(&header(&p)),
            "postui suite  env Prod ↔ Prod  space all  compare exact · 40 requests · 3 at a time \
             each side"
        );
        assert_eq!(column_lines(&p, 20), ["                    env  Prod           │ Prod"]);
    }

    /// #354: the column header has five lines at most. With more to list,
    /// the fifth says how many it leaves out; the header line has them all.
    #[test]
    fn the_column_header_has_at_most_five_lines() {
        let pick = |n: usize| (format!("sel-{n}"), Some("a".to_string()), Some("b".to_string()));
        let mut p = plan([Some("v1"), Some("v2")], 3);
        // The environments and four picks: five lines, all listed.
        p.differing = (1..=4).map(pick).collect();
        assert_eq!(
            column_lines(&p, 20),
            [
                "                    env  v1             │ v2",
                "                  sel-1  a              │ b",
                "                  sel-2  a              │ b",
                "                  sel-3  a              │ b",
                "                  sel-4  a              │ b",
            ]
        );
        // One more: the first four, and the two they leave out counted.
        p.one_side_vars = vec![("model".into(), [true, false])];
        let lines = column_lines(&p, 20);
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[3], "                  sel-3  a              │ b");
        // Its end is where the names end.
        assert_eq!(lines[4], pad_left("… 2 more", cells("                  sel-3")));
        let head = text(&header(&p));
        for said in ["sel-4 a ↔ b", "var model"] {
            assert!(head.contains(said), "{said}: {head}");
        }
        // Many more: still five.
        p.differing = (1..=20).map(pick).collect();
        let lines = column_lines(&p, 20);
        assert_eq!(lines.len(), 5);
        assert!(lines[4].ends_with("  … 18 more"), "{lines:#?}");
        // The count line is dim, as the names are.
        assert_eq!(columns(&p, 20)[4][0].tone, Some(Tone::Dim));
    }

    /// #354: a run with no request has no row for a header to stand over,
    /// and no column header.
    #[test]
    fn a_run_with_no_request_has_no_column_header() {
        let mut p = plan([Some("dev"), Some("dev")], 3);
        p.total = 0;
        p.differing = vec![("region".into(), Some("east".into()), Some("west".into()))];
        assert_eq!(column_lines(&p, lead(&p.lines)), Vec::<String>::new());
    }

    /// The side labels are bold, the names and the divider dim, the other
    /// values plain.
    #[test]
    fn the_column_header_tones() {
        let mut p = plan([Some("v1"), Some("v2")], 3);
        p.differing = vec![("region".into(), Some("east".into()), Some("west".into()))];
        let lines = columns(&p, 20);
        let tones = |line: &[Seg]| line.iter().map(|s| s.tone).collect::<Vec<_>>();
        let (dim, bold) = (Some(Tone::Dim), Some(Tone::Bold));
        assert_eq!(tones(&lines[0]), [dim, None, bold, dim, bold]);
        assert_eq!(tones(&lines[1]), [dim, None, None, dim, None]);
    }

    /// #354: side A's value keeps to its cell and a name to the room left of
    /// the cells, each clipped with `…`, so the divider never moves; side
    /// B's value comes last and is the one [`fit`] shortens.
    #[test]
    fn the_column_header_clips_to_its_columns() {
        let mut p = plan([Some("staging-eu-west-blue"), Some("staging-eu-west-green")], 3);
        p.differing = vec![(
            "a-selector-with-a-long-name".into(),
            Some("fourteen-wide!".into()),
            Some("an-option-with-a-long-name".into()),
        )];
        let lines = column_lines(&p, 14);
        assert_eq!(
            lines,
            [
                "              env  staging-eu-we… │ staging-eu-west-green",
                "a-selector-with-…  fourteen-wide! │ an-option-with-a-long-name",
            ]
        );
        let mut line = columns(&p, 14).remove(0);
        fit(&mut line, 44);
        assert_eq!(text(&line), "              env  staging-eu-we… │ staging…");
        // Narrower than the cells: the end is cut, the line still one line.
        let mut line = columns(&p, 14).remove(0);
        fit(&mut line, 30);
        assert_eq!(text(&line), "              env  staging-eu-");
    }

    /// Widths are display columns: a wide name clips by its cells and a
    /// control character shows as the `?` it is measured as, so the divider
    /// stays over the rows'.
    #[test]
    fn the_column_header_measures_display_width() {
        let p = plan([Some("日本語の環境テスト"), Some("a\tb")], 3);
        let lines = column_lines(&p, 20);
        assert_eq!(lines, ["                    env  日本語の環境…  │ a?b"]);
        let mut p = plan([Some("a\tb"), Some("v2")], 3);
        p.differing = vec![("日本語のセレクタ名前です長い".into(), Some("x".into()), None)];
        let lines = column_lines(&p, 20);
        assert_eq!(
            lines,
            [
                "                    env  a?b            │ v2",
                "日本語のセレクタ名前で…  x              │ (none)",
            ]
        );
        let done = result([sent(200, 120), sent(200, 131)], Some(&[]));
        for line in &lines {
            assert_eq!(divider(line), divider(&done_row(&done)), "{line:?}");
        }
    }

    /// #354: the lead is the widest indent, method and name together, a
    /// name counted to its cap, and with it every row's cells start in one
    /// column, under the column header's values, whatever its depth.
    #[test]
    fn cells_start_in_one_column_at_every_depth() {
        let lines = [
            Line::Space { name: "a space with a long name".into() },
            request_at(1, "Health"),
            Line::Folder { depth: 1, name: "accounts".into() },
            request_at(2, "Get user"),
            request_at(3, "x"),
        ];
        assert_eq!(lead(&lines), 18);
        assert_eq!(lead(&[request_at(1, &"n".repeat(40)), request_at(4, "x")]), 40);
        assert_eq!(lead(&[]), 0);

        let done = result([sent(200, 120), sent(200, 131)], Some(&[]));
        let cells = landed(&done);
        let rows: Vec<String> = lines
            .iter()
            .filter(|line| matches!(line, Line::Request { .. }))
            .map(|line| text(&row(line, Some(&cells), Some(&done), false, 18, Instant::now(), 0)))
            .collect();
        assert_eq!(
            rows,
            [
                "  ✓ GET    Health      ✓ 200  120 ms  │ ✓ 200  131 ms   match",
                "    ✓ GET    Get user  ✓ 200  120 ms  │ ✓ 200  131 ms   match",
                "      ✓ GET    x       ✓ 200  120 ms  │ ✓ 200  131 ms   match",
            ]
        );
        let header = column_lines(&plan([Some("v1"), Some("v2")], 3), 18);
        for row in &rows {
            assert_eq!(divider(row), divider(&header[0]), "{row:?}");
        }
    }

    /// #354: a row's cells are under the column header whatever its method.
    /// `OPTIONS` is a column wider than the method's six: its name starts a
    /// column later, as in the ordinary view, and its cells do not.
    #[test]
    fn cells_start_in_one_column_for_every_method() {
        let request = |depth: usize, method: Option<Method>, name: &str| Line::Request {
            depth,
            index: 0,
            method,
            name: name.into(),
        };
        let mut lines: Vec<Line> =
            Method::ALL.iter().map(|m| request(1, Some(*m), "Probe")).collect();
        // A file that can't be read has no method.
        lines.push(request(1, None, "Probe"));
        let done = result([sent(200, 120), sent(200, 131)], Some(&[]));
        let cells = landed(&done);
        let rows = |lines: &[Line]| -> Vec<String> {
            let lead = lead(lines);
            let row =
                |line| text(&row(line, Some(&cells), Some(&done), false, lead, Instant::now(), 0));
            lines.iter().map(row).collect()
        };
        let header = |lines: &[Line]| column_lines(&plan([Some("v1"), Some("v2")], 3), lead(lines));
        let shown = rows(&lines);
        assert_eq!(shown[0], "  ✓ GET    Probe   ✓ 200  120 ms  │ ✓ 200  131 ms   match");
        assert_eq!(shown[6], "  ✓ OPTIONS Probe  ✓ 200  120 ms  │ ✓ 200  131 ms   match");
        for row in &shown {
            assert_eq!(divider(row), divider(&header(&lines)[0]), "{row:?}");
        }
        // With a deeper row the widest, not the `OPTIONS` one.
        let mut deeper = lines.clone();
        deeper.push(request(2, Some(Method::Get), "Get user"));
        let shown = rows(&deeper);
        assert_eq!(shown[0], "  ✓ GET    Probe       ✓ 200  120 ms  │ ✓ 200  131 ms   match");
        assert_eq!(shown[6], "  ✓ OPTIONS Probe      ✓ 200  120 ms  │ ✓ 200  131 ms   match");
        assert_eq!(shown[8], "    ✓ GET    Get user  ✓ 200  120 ms  │ ✓ 200  131 ms   match");
        for row in &shown {
            assert_eq!(divider(row), divider(&header(&deeper)[0]), "{row:?}");
        }
    }

    /// R4: the filled cells are `done * 20 / total`, rounded.
    #[test]
    fn the_bar() {
        let wall = Duration::from_millis(4900);
        assert_eq!(
            text(&bar("v1", 2, 0, 40, wall, false)),
            " v1  ░░░░░░░░░░░░░░░░░░░░   0 of 40 ·  4.9 s"
        );
        assert_eq!(
            text(&bar("v1", 2, 34, 40, wall, false)),
            " v1  █████████████████░░░  34 of 40 ·  4.9 s"
        );
        assert_eq!(
            text(&bar("B", 2, 40, 40, wall, true)),
            " B   ████████████████████  40 of 40 ·  4.9 s  done"
        );
        // Rounded: 1 of 40 is half a cell.
        assert_eq!(text(&bar("v1", 2, 1, 40, wall, false)).matches('█').count(), 1);
    }

    #[test]
    fn side_totals_both_ways() {
        assert_eq!(
            text(&side_totals(&labels(), [14_290, 36_150], 36)),
            "        v1 14.29 s · v2 36.15 s  (36 requests that passed their checks on both sides)"
        );
        assert_eq!(
            text(&side_totals(&labels(), [0, 0], 0)),
            "        (no request passed its checks on both sides)"
        );
    }

    /// `match` is green and `differs` red.
    #[test]
    fn match_and_differs_are_colored() {
        let draw = |done: &CompareResult| {
            let cells = landed(done);
            paint(&row(&request("x"), Some(&cells), Some(done), false, 11, Instant::now(), 0), true)
        };
        let matched = draw(&result([sent(200, 1), sent(200, 1)], Some(&[])));
        assert!(matched.contains("\x1b[32mmatch\x1b[0m"), "{matched:?}");
        let differs = draw(&result([sent(200, 1), sent(200, 1)], Some(&["body differs"])));
        // How much is dim, as an ordinary row's URL is.
        assert!(differs.ends_with("\x1b[31mdiffers\x1b[0m\x1b[90m  1 field\x1b[0m"), "{differs:?}");
    }

    /// A space or folder line reads as the ordinary view's.
    #[test]
    fn space_and_folder_lines() {
        let now = Instant::now();
        let space = row(&Line::Space { name: "main".into() }, None, None, false, 0, now, 0);
        assert_eq!(text(&space), "main");
        let folder = Line::Folder { depth: 1, name: "accounts".into() };
        assert_eq!(text(&row(&folder, None, None, false, 0, now, 0)), "  accounts/");
    }
}
