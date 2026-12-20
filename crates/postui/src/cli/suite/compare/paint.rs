//! The compare live view's header, rows, the lines under a final row, the
//! two progress bars and the finish's per-side line, as styled segments
//! (suite compare spec 2026-12-20 §11). A row is the ordinary view's icon,
//! method and name, then each side's cell and whether the two match, and
//! after `differs` how much does (task #353). No row shows a URL: there are
//! two. Nothing here touches a terminal.

use super::super::super::checks::total_failed;
use super::super::outline::Line;
use super::super::paint::{
    METHOD_COL, NUM_COL, SPINNER, STATUS_COL, Seg, Tone, clip, line_row, pad_left, pad_right,
    plain, printable, seg, status_tone, time, toned,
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

/// The line above the list: the run, both sides, and how many go at once
/// on each.
pub(super) fn header(plan: &ComparePlan) -> Vec<Seg> {
    let name = |name: &Option<String>| name.clone().unwrap_or_else(|| "(none)".to_string());
    let [a, b] = &plan.envs;
    // One name when both sides use one environment.
    let env = if a == b { name(a) } else { format!("{} ↔ {}", name(a), name(b)) };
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
    for var in &plan.one_side_vars {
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

/// The name column a row `depth` levels in can have and still fit a
/// terminal `cols` wide through `differs`, the last thing every row of the
/// table may need; 0 when the rest alone doesn't fit. With `--brief` every
/// row gets it, so the columns line up on a terminal too narrow for the
/// names (task #353, T11). It counts what [`row`] draws.
pub(super) fn name_room(depth: usize, cols: usize) -> usize {
    // The indent, the icon and method with a space after each, the gap
    // after the name, the two cells and the `│` between them, `differs`.
    let lead = depth * 2 + 1 + 1 + METHOD_COL + 1;
    let rest = 2 + CELL_COL + " │ ".chars().count() + CELL_COL + "  differs".len();
    cols.saturating_sub(lead + rest)
}

/// One line of the list. `cells` and `done` are `None` for a space or
/// folder line; `done` is the request once it is finished, and `skipped`
/// says the run ended before it was. `now` and `frame` drive the running
/// times and spinners. On a row too wide [`fit`](super::super::paint::fit)
/// shortens what follows `differs`, or a broken file's message, and then
/// the name.
pub(super) fn row(
    line: &Line,
    cells: Option<&[Cell; 2]>,
    done: Option<&CompareResult>,
    skipped: bool,
    name_col: usize,
    now: Instant,
    frame: usize,
) -> Vec<Seg> {
    let Line::Request { depth, method, name, .. } = line else {
        return line_row(line, None, name_col, now, frame);
    };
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
        seg(pad_right(method.map_or("", Method::as_str), METHOD_COL), method_tone, 0),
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

    fn request(name: &str) -> Line {
        Line::Request { depth: 2, index: 0, method: Some(Method::Get), name: name.into() }
    }

    fn labels() -> [String; 2] {
        ["v1".into(), "v2".into()]
    }

    /// The row of a finished request named `Get user`, in a 10-column name.
    fn done_row(done: &CompareResult) -> String {
        let cells = landed(done);
        text(&row(&request("Get user"), Some(&cells), Some(done), false, 10, Instant::now(), 0))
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
        let fitted = |cols: usize| {
            let mut segs =
                row(&request("Get user"), Some(&cells), Some(&done), false, 10, Instant::now(), 0);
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

    /// Task #353 (T11): `name_room` is the name column a row can have in a
    /// terminal `cols` wide and still fit through `differs`, the widest a
    /// row gets before its description; none when the other columns alone
    /// don't fit. It counts what `row` draws, so a column added to a row
    /// has to be added to it.
    #[test]
    fn name_room_is_what_the_rest_of_a_row_leaves() {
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
            let wide =
                |name_col| width(&row(&line, Some(&cells), Some(&done), false, name_col, now, 0));
            let rest = wide(0);
            assert_eq!(rest, 51 + depth * 2);
            for cols in [rest + 1, rest + 7, 80, 120] {
                assert_eq!(wide(name_room(depth, cols)), cols, "{depth} {cols}");
            }
            for cols in [0, 10, rest - 1, rest] {
                assert_eq!(name_room(depth, cols), 0, "{depth} {cols}");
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
        let r = row(&request("Update"), Some(&cells), None, false, 6, now, 2);
        assert_eq!(text(&r), "    ⠹ GET    Update  ✓ 200  200 ms  │ ⠹       2.1 s ");
        assert_eq!(r[1].tone, Some(Tone::Spin));
        let waiting = [Cell::Waiting, Cell::Waiting];
        let r = row(&request("Search"), Some(&waiting), None, false, 6, now, 2);
        assert_eq!(text(&r), "    · GET    Search  ·              │ ·             ");
        assert!(r[..6].iter().all(|s| s.tone == Some(Tone::Dim)));
        // One side landed, the other not started: the row has started.
        let cells = [Cell::Landed(sent(200, 60)), Cell::Waiting];
        let r = row(&request("Search"), Some(&cells), None, false, 6, now, 2);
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
        let r = row(&line, Some(&cells), Some(&done), false, 1, Instant::now(), 0);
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
        let r = row(&request("Search"), Some(&cells), None, true, 6, Instant::now(), 0);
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

    fn plan(envs: [Option<&str>; 2], jobs: usize) -> ComparePlan {
        ComparePlan {
            labels: ["v1".into(), "v2".into()],
            envs: envs.map(|e| e.map(str::to_string)),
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

    #[test]
    fn the_header() {
        assert_eq!(
            text(&header(&plan([Some("v1"), Some("v2")], 3))),
            "postui suite  env v1 ↔ v2  space all  compare exact · 40 requests · 3 at a time each side"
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
        p.one_side_vars = vec!["model".into()];
        p.changed = vec![("customer".into(), "globex".into())];
        assert_eq!(
            text(&header(&p)),
            "postui suite  env v1 ↔ v2  space all  region east ↔ west  var model  customer globex  \
             compare exact · 40 requests · 3 at a time each side"
        );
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
            paint(&row(&request("x"), Some(&cells), Some(done), false, 1, Instant::now(), 0), true)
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
