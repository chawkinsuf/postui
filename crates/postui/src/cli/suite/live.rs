//! The live view: the suite's list drawn at a terminal as the run goes
//! (spec 2026-11-13 §5). Lines that are final print once and scroll away
//! like any output; the band under them (the first unfinished request down
//! to the end of the list, then the progress line) is redrawn in place by
//! moving the cursor up over it and clearing its lines. [`Board`] says which
//! lines are which, [`paint`](super::paint) makes them text. It never
//! enters raw mode, so keys typed during the run echo as in any command
//! (§5.5). The redraw goes up as many lines as it drew, so anything else
//! that moves the cursor (an Enter typed during the run, a terminal that
//! rewraps the band on a resize) makes the next wipe stop short, and part
//! of the old band stays above the new one.

use super::super::read::warnings_text;
use super::board::Board;
use super::excerpt::LIVE_LINES;
use super::outline::Line;
use super::paint::{
    Badge, Layout, RowState, Seg, Tone, band_row, band_under, fit, header, line_row, paint,
    progress, total_row, totals, under,
};
use super::{Columns, Plan, SuiteReport, SuiteResult, Watch};
use crossterm::cursor::{Hide, MoveToNextLine, MoveToPreviousLine, Show};
use crossterm::queue;
use crossterm::terminal::{Clear, ClearType};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

/// [`line_row`] or [`band_row`].
type RowShape = fn(&Line, Option<&RowState>, Layout, Instant, usize) -> Vec<Seg>;

/// What the finish says of `-o`'s file.
pub(in crate::cli) enum FileNote {
    /// No `-o`, or it could not be written (a warning says so).
    None,
    Written(PathBuf),
    /// The run was cancelled, so the file was not written (spec §5.4).
    Cancelled(PathBuf),
}

/// The live view on `out`, a [`Watch`] of the run. Dropping it shows the
/// cursor again, so a panic or an early return doesn't leave it hidden.
pub(in crate::cli) struct Live<W: Write> {
    out: W,
    color: bool,
    /// The terminal's (columns, rows), read at each redraw so a resize is
    /// picked up (spec §5.2).
    size: Box<dyn Fn() -> (u16, u16)>,
    /// How many rows of an error body go under its row; 0 is all of it.
    error_lines: usize,
    board: Board,
    /// The names' width is the same for the whole table: of the list and the
    /// terminal as they were at the start. `cols` is the terminal's at the
    /// last redraw.
    layout: Layout,
    total: usize,
    /// When the run began, for the progress line's wall time.
    began: Instant,
    /// The spinner's frame.
    frame: usize,
    /// Lines the band took at the last redraw: how far up the next starts.
    drawn: usize,
    /// The cursor is hidden and is to be shown again.
    hidden: bool,
    /// Each list line printed for good, unpainted, in the order printed.
    #[cfg(test)]
    finals: Vec<String>,
}

impl<W: Write> Live<W> {
    /// `error_lines` is `--error-lines` as given; `None` is the usual few.
    /// `columns` is `--columns`.
    pub(in crate::cli) fn new(
        out: W,
        color: bool,
        size: Box<dyn Fn() -> (u16, u16)>,
        error_lines: Option<usize>,
        columns: Columns,
    ) -> Live<W> {
        Live {
            out,
            color,
            size,
            error_lines: error_lines.unwrap_or(LIVE_LINES),
            board: Board::new(Vec::new()),
            layout: Layout { columns, ..Layout::default() },
            total: 0,
            began: Instant::now(),
            frame: 0,
            drawn: 0,
            hidden: false,
            #[cfg(test)]
            finals: Vec::new(),
        }
    }

    /// After [`Watch::begin`]: only the requests that `results`, by request
    /// index, has nothing for are sent, and the others are done with what it
    /// has (triage spec 2026-12-30 T3).
    pub(super) fn already(&mut self, results: Vec<Option<SuiteResult>>) {
        self.board.already(results);
    }

    /// The lines the band may use: the terminal's height less the progress
    /// line, the blank line over it, and the one line the cursor sits on
    /// after the band.
    fn budget(&self) -> usize {
        usize::from((self.size)().1).saturating_sub(3)
    }

    /// Ends the view: a cancelled run's unfinished rows are skipped, every
    /// line still in the band prints for good, then the total row
    /// ([`total_row`]), the totals line, what became of `-o`'s file, the
    /// warnings, and the cursor comes back (spec §5.3, §5.4). After a resend
    /// `report` is the whole run's, and a request that wasn't finished has its
    /// result there (triage spec 2026-12-30 T5).
    pub(in crate::cli) fn finish(&mut self, report: &SuiteReport, file: FileNote) {
        let cancelled = report.cancelled();
        if cancelled {
            self.board.skip_unfinished();
        } else {
            self.board.settle(&report.results);
        }
        let counts = self.board.counts();
        // The badge agrees with the exit status (R16): a failed `-o` write
        // fails the run as a failed request does.
        let badge = if cancelled {
            Badge::Cancelled
        } else if report.status() == ExitCode::SUCCESS {
            Badge::Ok
        } else {
            Badge::Fail
        };
        let end = totals(
            badge,
            self.total,
            counts.passed,
            counts.failed,
            counts.skipped,
            Duration::from_millis(report.totals.elapsed_ms),
        );
        let total = total_row(
            report.totals.passed_ms,
            report.totals.passed,
            self.total,
            self.last_depth(),
            self.layout,
        );
        let end: Vec<Vec<Seg>> = total.into_iter().chain([end]).collect();
        self.redraw(Some(&end));
        let mut buf = after_totals(file, &report.warnings).into_bytes();
        if self.hidden {
            let _ = queue!(buf, Show);
            self.hidden = false;
        }
        self.write(&buf);
    }

    /// How many levels in the list's last request is: the total row lines
    /// up with that row, since rows further in have their times further
    /// right.
    fn last_depth(&self) -> usize {
        let depth = |line: &Line| match line {
            Line::Request { depth, .. } => Some(*depth),
            Line::Space { .. } | Line::Folder { .. } => None,
        };
        self.board.lines().iter().rev().find_map(depth).unwrap_or(1)
    }

    /// Line `at` of the list as segments, laid out by `layout`, by `shape`:
    /// [`line_row`] as it is printed for good, or [`band_row`] as the band
    /// shows it.
    fn row(&self, at: usize, layout: Layout, now: Instant, shape: RowShape) -> Vec<Seg> {
        let line = &self.board.lines()[at];
        let state = match line {
            Line::Request { index, .. } => Some(self.board.state(*index)),
            Line::Space { .. } | Line::Folder { .. } => None,
        };
        shape(line, state, layout, now, self.frame)
    }

    /// The line under line `at` of the list in the band ([`band_under`]).
    fn under_in_band(&self, at: usize) -> Option<Seg> {
        let Line::Request { index, depth, .. } = &self.board.lines()[at] else { return None };
        band_under(self.board.state(*index), *depth, self.layout)
    }

    /// Wipes the band, prints the lines that just became final, whole and
    /// with a `!` row's further lines or a row's failed checks and error
    /// body under it, then draws the band again, or in its place, when the
    /// run is over, each line of `end` with a blank line above it.
    fn redraw(&mut self, end: Option<&[Vec<Seg>]>) {
        let mut buf = Vec::new();
        wipe(&mut buf, self.drawn);
        let now = Instant::now();
        self.layout.cols = usize::from((self.size)().0);
        let layout = self.layout;
        // Before the band (R14): the band and `may_start` count from the
        // mark this moves.
        for at in self.board.take_final() {
            let segs = self.row(at, layout, now, line_row);
            put(&mut buf, &paint(&segs, self.color));
            if let Line::Request { index, depth, .. } = &self.board.lines()[at] {
                for line in under(self.board.state(*index), *depth, self.error_lines, layout) {
                    put(&mut buf, &paint(&[line], self.color));
                }
            }
            #[cfg(test)]
            self.finals.push(paint(&segs, false));
        }
        self.drawn = match end {
            Some(end) => {
                for line in end {
                    put(&mut buf, "");
                    put(&mut buf, &paint(line, self.color));
                }
                0
            }
            None => self.band(&mut buf, now),
        };
        self.write(&buf);
    }

    /// Draws the band into `buf`, each line clipped to the terminal's width
    /// so it takes one line, and gives how many lines it took: never more
    /// than the terminal is high less one, or the next redraw couldn't
    /// reach its top (spec §5.2).
    fn band(&self, buf: &mut Vec<u8>, now: Instant) -> usize {
        let (cols, rows) = (self.size)();
        let (cols, rows) = (usize::from(cols), usize::from(rows));
        let fitted = |mut segs: Vec<Seg>| {
            fit(&mut segs, cols);
            paint(&segs, self.color)
        };
        let budget = rows.saturating_sub(3);
        let (mut band, mut more) = self.board.band(budget);
        // Waiting rows give way to the lines under rows with no room for
        // their message (#379).
        let unders = band.iter().filter(|at| self.under_in_band(**at).is_some()).count();
        if unders > 0 {
            (band, more) = self.board.band(budget.saturating_sub(unders));
        }
        let mut spare = budget.saturating_sub(band.len() + usize::from(more > 0));
        let mut lines: Vec<String> = Vec::new();
        for at in band {
            match self.under_in_band(at) {
                Some(under) if spare > 0 => {
                    spare -= 1;
                    lines.push(fitted(self.row(at, self.layout, now, band_row)));
                    lines.push(fitted(vec![under]));
                }
                Some(_) => {
                    // No line for it: on the row, what fits of it.
                    let layout = Layout { cols: usize::MAX, ..self.layout };
                    lines.push(fitted(self.row(at, layout, now, band_row)));
                }
                None => lines.push(fitted(self.row(at, self.layout, now, band_row))),
            }
        }
        let mut more = (more > 0)
            .then(|| fitted(vec![Seg::new(format!("… {more} more"), Some(Tone::Dim), 0)]));
        let mut blank = true;
        // The progress line.
        let counts = self.board.counts();
        let mut under = Some(fitted(progress(
            counts.done,
            self.total,
            counts.passed,
            counts.failed,
            now.saturating_duration_since(self.began),
        )));
        // R13: on a terminal too short for it all, the blank line gives
        // way first, then the progress line, then `… N more`, then the
        // band's own lines past the room (one is always drawn).
        let room = rows.saturating_sub(1).max(1);
        let height =
            |lines: &[String], more: &Option<String>, blank: bool, under: &Option<String>| {
                lines.len()
                    + usize::from(more.is_some())
                    + usize::from(blank)
                    + usize::from(under.is_some())
            };
        if height(&lines, &more, blank, &under) > room {
            blank = false;
        }
        if height(&lines, &more, blank, &under) > room {
            under = None;
        }
        if height(&lines, &more, blank, &under) > room {
            more = None;
        }
        lines.truncate(room);
        let drawn = height(&lines, &more, blank, &under);
        for line in lines.iter().chain(&more) {
            put(buf, line);
        }
        if blank {
            put(buf, "");
        }
        if let Some(under) = &under {
            put(buf, under);
        }
        drawn
    }

    /// Writes `buf` out in one go. The view has nowhere to report a failed
    /// write to the terminal, so it carries on; the run's result stands.
    fn write(&mut self, buf: &[u8]) {
        let _ = self.out.write_all(buf);
        let _ = self.out.flush();
    }
}

/// Wipes the `up` lines above the cursor, and the line it is on, and leaves
/// the cursor where the first of them was. A line at a time, not one clear to
/// the end of the screen: from the top-left corner, where a band as high as
/// the screen starts, tmux (`scroll-on-clear`) takes that for clearing the
/// screen and pushes it into scrollback first, leaving a copy of the band
/// there. The picker wipes its form the same way.
pub(super) fn wipe(buf: &mut Vec<u8>, up: usize) {
    buf.push(b'\r');
    let up = u16::try_from(up).unwrap_or(u16::MAX);
    if up > 0 {
        let _ = queue!(buf, MoveToPreviousLine(up));
        for _ in 0..up {
            let _ = queue!(buf, Clear(ClearType::CurrentLine), MoveToNextLine(1));
        }
    }
    let _ = queue!(buf, Clear(ClearType::CurrentLine));
    if up > 0 {
        let _ = queue!(buf, MoveToPreviousLine(up));
    }
}

/// What the finish prints after the totals: what became of `-o`'s `file`,
/// then the `warnings`.
pub(super) fn after_totals(file: FileNote, warnings: &[String]) -> String {
    let mut text = match file {
        FileNote::None => String::new(),
        FileNote::Written(path) => format!("written to {}\n", path.display()),
        FileNote::Cancelled(path) => format!("not written to {}: cancelled\n", path.display()),
    };
    text.push_str(&warnings_text(warnings));
    text
}

/// `line` and the line end the view uses.
pub(super) fn put(buf: &mut Vec<u8>, line: &str) {
    buf.extend_from_slice(line.as_bytes());
    buf.extend_from_slice(b"\r\n");
}

impl<W: Write> Watch for Live<W> {
    /// The header and a blank line, and the cursor hidden for the run.
    fn begin(&mut self, plan: &Plan) {
        self.board = Board::new(plan.lines.clone());
        let cols = usize::from((self.size)().0);
        self.layout = Layout::new(self.layout.columns, &plan.lines, cols);
        self.total = plan.total;
        self.began = Instant::now();
        let mut buf = Vec::new();
        put(&mut buf, &paint(&header(plan), self.color));
        put(&mut buf, "");
        let _ = queue!(buf, Hide);
        self.hidden = true;
        self.write(&buf);
    }

    fn may_start(&self, index: usize) -> bool {
        self.board.may_start(index, self.budget())
    }

    fn started(&mut self, index: usize, url: Option<&str>) {
        self.board.start(index, Instant::now(), url.map(str::to_string));
    }

    /// Redrawn at once (R14), so the final mark is current when the run
    /// asks [`Watch::may_start`] next. A request that never went out is
    /// finished without having started (R15).
    fn finished(&mut self, index: usize, result: &SuiteResult) {
        self.board.finish(index, result.clone());
        self.redraw(None);
    }

    fn ticks(&self) -> bool {
        true
    }

    fn tick(&mut self) {
        self.frame += 1;
        self.redraw(None);
    }
}

impl<W: Write> Drop for Live<W> {
    fn drop(&mut self) {
        if self.hidden {
            let _ = queue!(self.out, Show);
            let _ = self.out.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::suite::Totals;
    use crate::cli::suite::screen::Screen;
    use postui_core::model::Method;
    use std::collections::VecDeque;

    /// Request `index`'s name: fixed width, so no name holds another.
    fn name(index: usize) -> String {
        format!("req-{index:02}")
    }

    /// A space line, then `n` requests.
    fn lines(n: usize) -> Vec<Line> {
        let requests = (0..n).map(|index| Line::Request {
            depth: 1,
            index,
            method: Some(Method::Get),
            name: name(index),
        });
        std::iter::once(Line::Space { slug: "main".into(), name: "main".into() })
            .chain(requests)
            .collect()
    }

    fn plan(n: usize, jobs: usize) -> Plan {
        Plan {
            env: None,
            space: None,
            named: false,
            changed: Vec::new(),
            jobs,
            lines: lines(n),
            total: n,
        }
    }

    fn ok(index: usize) -> SuiteResult {
        SuiteResult {
            request: format!("main/{}", name(index)),
            method: Some(Method::Get),
            url: Some(format!("http://x/{index}")),
            status: Some(200),
            ttfb_ms: Some(40),
            elapsed_ms: Some(120),
            size: Some(512),
            error: None,
            failure: None,
            checks: Vec::new(),
            error_text: None,
            warnings: Vec::new(),
        }
    }

    /// #379: a name longer than a URL would leave it room for is whole when
    /// the terminal has the room, and cut to it when not, so the row stays on
    /// one line.
    #[test]
    fn a_long_name_gets_the_room_the_url_had() {
        let shown = |columns: Columns, cols: u16| {
            let mut live =
                Live::new(Vec::new(), false, Box::new(move || (cols, 24)), None, columns);
            let mut plan = plan(1, 1);
            let Line::Request { name, .. } = &mut plan.lines[1] else { unreachable!() };
            *name = "List the invoices of one customer, newest first".into();
            live.begin(&plan);
            live.finished(0, &ok(0));
            live.finals[1].clone()
        };
        let (usual, all) = (Columns::default(), Columns::ALL);
        let whole =
            "  ✓ GET    List the invoices of one customer, newest first  200  120 ms   512 B";
        assert_eq!(shown(usual, 200), whole);
        assert_eq!(shown(usual, 79), whole);
        let cut = "  ✓ GET    List the invoices of one custom…  200  120 ms   512 B";
        assert_eq!(shown(usual, 64), cut);
        let with_url =
            "  ✓ GET    List the invoices of one custom…  200  120 ms   512 B  http://x/0";
        assert_eq!(shown(all, 200), with_url);
    }

    /// What is on a terminal of `cols` and `rows` while request 0 of twelve
    /// is still out and request 1, of a 60 column name, gave `result`; then
    /// what is there once the run is over.
    fn beside_a_long_name(
        columns: Columns,
        (cols, rows): (u16, u16),
        result: SuiteResult,
    ) -> [Vec<String>; 2] {
        let mut plan = plan(12, 2);
        let Line::Request { name, .. } = &mut plan.lines[2] else { unreachable!() };
        *name = "x".repeat(60);
        let mut live = Live::new(Vec::new(), false, Box::new(move || (cols, rows)), None, columns);
        live.begin(&plan);
        live.started(0, None);
        live.started(1, None);
        live.finished(1, &result);
        assert!(live.drawn < usize::from(rows), "{} of {rows}", live.drawn);
        let going = Screen::after(cols, rows, &live.out).text();
        let results: Vec<_> =
            (0..12).map(|i| if i == 1 { result.clone() } else { ok(i) }).collect();
        live.finish(&report(results, false, Vec::new()), FileNote::None);
        [going, Screen::after(cols, 500, &live.out).text()]
    }

    /// The line after the one of the 60 column name in `text`, with that one.
    fn long_row(text: &[String]) -> [&str; 2] {
        let at = text.iter().rposition(|line| line.contains("xxx")).expect("the row");
        [&text[at], &text[at + 1]]
    }

    /// #379: a name with all the room doesn't hide why its request failed.
    /// What has no room at the end of the row is under it, the waiting rows
    /// giving way; it is on the row where it fits, as with a short name.
    #[test]
    fn a_message_with_no_room_beside_the_name_is_under_the_row() {
        let checked = |expected: u16| crate::cli::checks::checked(&[expected], &[], 200, "");
        let failed = SuiteResult { checks: checked(201), ..ok(1) };
        let refused =
            SuiteResult { status: None, error: Some("unresolved: customer_id".into()), ..ok(1) };
        let why = "check failed: status 200, expected 201";
        let cut = format!("  ✗ GET    {}…  200  120 ms   512 B", "x".repeat(47));
        for rows in [24, 10] {
            let [going, done] = beside_a_long_name(Columns::default(), (80, rows), failed.clone());
            assert_eq!(long_row(&going), [&cut, &format!("      {why}")], "{rows}");
            assert_eq!(long_row(&done), [&cut, &format!("      {why}")]);

            let [going, done] = beside_a_long_name(Columns::default(), (80, rows), refused.clone());
            let row = format!("  ! GET    {}…", "x".repeat(47));
            assert_eq!(long_row(&going), [&row, "      unresolved: customer_id"], "{rows}");
            assert_eq!(long_row(&done), [&row, "      unresolved: customer_id"]);
        }

        // Room for both on the row.
        let whole = "x".repeat(60);
        let [going, done] = beside_a_long_name(Columns::default(), (140, 24), failed.clone());
        let row = format!("  ✗ GET    {whole}  200  120 ms   512 B");
        assert_eq!(long_row(&going)[0], format!("{row}  {why}"));
        assert!(long_row(&going)[1].contains("req-02"));
        assert_eq!(long_row(&done), [&row, &format!("      {why}")]);
        let [going, done] = beside_a_long_name(Columns::default(), (140, 24), refused.clone());
        let row = format!("  ! GET    {whole}  unresolved: customer_id");
        assert_eq!((long_row(&going)[0], long_row(&done)[0]), (&*row, &*row));

        // The started rows leave no line for it: what of it fits on the row.
        let [going, _] = beside_a_long_name(Columns::default(), (80, 5), refused);
        let row = format!("  ! GET    {}…  unresolved: custom…", "x".repeat(47));
        assert_eq!(long_row(&going)[0], row);
    }

    /// #379: a skipped row stays on one line, whichever columns show.
    #[test]
    fn a_skipped_row_with_a_long_name_is_one_line() {
        for columns in ["none", "method", "method,time,size"] {
            let columns = Columns::parse(columns).unwrap();
            let mut live = Live::new(Vec::new(), false, Box::new(|| (40, 24)), None, columns);
            let mut plan = plan(1, 1);
            let Line::Request { name, .. } = &mut plan.lines[1] else { unreachable!() };
            *name = "x".repeat(60);
            live.begin(&plan);
            live.finish(&report(Vec::new(), true, Vec::new()), FileNote::None);
            let row = &live.finals[1];
            assert!(row.ends_with("…  skipped") && crate::ui::cells(row) <= 40, "{row}");
        }
    }

    /// Suite checks spec §2.3: a row that failed a check is printed for
    /// good with its URL, then each failure under it.
    #[test]
    fn a_failed_check_prints_under_its_final_row() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 24);
        live.begin(&plan(1, 1));
        live.started(0, Some("http://x/0"));
        let mut failed = ok(0);
        failed.checks = crate::cli::checks::checked(&[201], &[], 200, "");
        live.finished(0, &failed);
        assert_eq!(live.finals[1], "  ✗ GET    req-00  200  120 ms   512 B  http://x/0");
        drop(live);
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains("http://x/0\r\n      check failed: status 200, expected 201\r\n"),
            "{text:?}"
        );
    }

    /// Triage spec E1, E3, E7: a body prints under its row, after the failed
    /// checks, at the terminal's width: three rows, or as many as
    /// `--error-lines` says, a cut ending in `…`.
    #[test]
    fn an_error_body_prints_under_its_final_row() {
        let shown = |body: &str, cols: u16, error_lines: Option<usize>| {
            let mut out = Vec::new();
            let size = Box::new(move || (cols, 24));
            let mut live = Live::new(&mut out, false, size, error_lines, Columns::ALL);
            live.begin(&plan(1, 1));
            live.started(0, Some("http://x/0"));
            let failed = SuiteResult {
                status: Some(500),
                error_text: Some(vec![body.to_string()]),
                checks: crate::cli::checks::checked(&[200], &[], 500, ""),
                ..ok(0)
            };
            live.finished(0, &failed);
            drop(live);
            let text = String::from_utf8(out).unwrap();
            let (_, under) = text.split_once("expected 200\r\n").expect(&text);
            under
                .split("\r\n")
                .take_while(|l| l.starts_with("      "))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 24);
        live.begin(&plan(1, 1));
        live.started(0, Some("http://x/0"));
        let error_text = Some(vec![r#"{"error": "boom"}"#.to_string()]);
        live.finished(0, &SuiteResult { status: Some(500), error_text, ..ok(0) });
        drop(live);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("http://x/0\r\n      {\"error\": \"boom\"}\r\n"), "{text:?}");

        // Six columns of indent, fourteen of text.
        let body = "abcdefghijklmn".repeat(4);
        let row = "      abcdefghijklmn";
        assert_eq!(shown(&body, 20, None), format!("{row}\n{row}\n      abcdefghijklm…"));
        assert_eq!(shown(&body, 20, Some(1)), "      abcdefghijklm…");
        assert_eq!(shown(&body, 20, Some(0)), [row; 4].join("\n"));
    }

    fn report(results: Vec<SuiteResult>, cancelled: bool, warnings: Vec<String>) -> SuiteReport {
        SuiteReport {
            environment: None,
            space: None,
            named: false,
            jobs: 1,
            totals: Totals::of(&results, 0),
            results,
            warnings,
            output_file: None,
            write_failed: false,
            cancelled,
            error_lines: None,
            columns: Columns::ALL,
        }
    }

    /// With every column.
    fn live(out: &mut Vec<u8>, color: bool, cols: u16, rows: u16) -> Live<&mut Vec<u8>> {
        Live::new(out, color, Box::new(move || (cols, rows)), None, Columns::ALL)
    }

    /// The finals line of request `index` that passed, as `ok` gives it.
    fn passed_row(index: usize) -> String {
        format!("  ✓ GET    {}  200  120 ms   512 B  http://x/{index}", name(index))
    }

    /// Runs `n` requests as the run loop does, up to `jobs` at once while
    /// the live view lets them start, finishing the newest in flight and
    /// the oldest in turn; `after` is told after every event.
    fn drive(
        live: &mut Live<&mut Vec<u8>>,
        n: usize,
        jobs: usize,
        after: &mut dyn FnMut(&Live<&mut Vec<u8>>),
    ) -> Vec<SuiteResult> {
        let mut flight = VecDeque::new();
        let mut next = 0;
        let mut results = Vec::new();
        loop {
            while flight.len() < jobs && next < n && (flight.is_empty() || live.may_start(next)) {
                live.started(next, Some(&format!("http://x/{next}")));
                flight.push_back(next);
                next += 1;
                after(live);
            }
            let newest_first = results.len() % 2 == 0;
            let Some(index) = (if newest_first { flight.pop_back() } else { flight.pop_front() })
            else {
                break;
            };
            live.tick();
            after(live);
            live.finished(index, &ok(index));
            results.push(ok(index));
            after(live);
        }
        results.sort_by(|a, b| a.request.cmp(&b.request));
        results
    }

    /// Each line once, in list order, unpainted.
    fn each_line_once(finals: &[String], n: usize) {
        assert_eq!(finals.len(), n + 1, "{finals:#?}");
        assert_eq!(finals[0], "main");
        for index in 0..n {
            assert!(finals[index + 1].contains(&name(index)), "{index}: {finals:#?}");
        }
    }

    /// Spec 2026-11-13 §5.2, §5.3: rows print for good in sidebar order
    /// whatever order they finished in, each once; the finish ends with the
    /// totals and gives the cursor back.
    #[test]
    fn live_prints_every_row_once_in_order_by_the_finish() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 24);
        live.begin(&plan(3, 3));
        for index in 0..3 {
            live.started(index, Some(&format!("http://x/{index}")));
        }
        for index in [2, 0, 1] {
            live.finished(index, &ok(index));
        }
        live.finish(&report((0..3).map(ok).collect(), false, Vec::new()), FileNote::None);
        let finals = live.finals.clone();
        drop(live);
        assert_eq!(finals, ["main".to_string(), passed_row(0), passed_row(1), passed_row(2)]);
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.ends_with("  OK   3 requests · 3 passed · 0 failed · 0 ms\r\n\x1b[?25h"),
            "{text:?}"
        );
        assert!(text.starts_with("postui suite  env (none)  space all · 3 requests · 3 at a time"));
        // Hidden once, shown once: dropping after the finish adds nothing.
        assert_eq!(text.matches("\x1b[?25l").count(), 1);
        assert_eq!(text.matches("\x1b[?25h").count(), 1);
    }

    /// #369: the finish has the total row between the last row and the
    /// totals line, its time under the rows', and none when nothing passed.
    #[test]
    fn live_finish_has_the_total_row() {
        let run = |results: Vec<SuiteResult>, n: usize, cancelled: bool| {
            let mut out = Vec::new();
            let mut live = live(&mut out, false, 80, 24);
            live.begin(&plan(n, 1));
            for (index, result) in results.iter().enumerate() {
                live.started(index, Some("http://x"));
                live.finished(index, result);
            }
            live.finish(&report(results, cancelled, Vec::new()), FileNote::None);
            drop(live);
            String::from_utf8(out).unwrap()
        };
        let failed = |index| SuiteResult { status: Some(500), ..ok(index) };
        let text = run(vec![ok(0), ok(1)], 2, false);
        let foot = "\r\n  total                 240 ms\r\n\r\n  OK   2 requests · ";
        assert!(text.contains(foot), "{text:?}");
        // The failed one is not in the sum, and the label counts the rest.
        let text = run(vec![ok(0), failed(1), ok(2)], 3, false);
        assert!(text.contains("\r\n  total of 2            240 ms\r\n\r\n  FAIL "), "{text:?}");
        // Out of all the run's requests, not only those that finished.
        let text = run(vec![ok(0)], 2, true);
        assert!(
            text.contains("  skipped\r\n\r\n  total of 1            120 ms\r\n\r\n"),
            "{text:?}"
        );
        let text = run(vec![failed(0)], 1, false);
        assert!(!text.contains("total"), "{text:?}");
    }

    /// Spec 2026-11-13 §5.4: a cancelled run's unfinished rows are skipped,
    /// the badge says so, and the finish says `-o` was not written, then the
    /// warnings.
    #[test]
    fn live_finish_says_a_cancelled_file_was_not_written() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 24);
        live.begin(&plan(3, 1));
        live.started(0, Some("http://x/0"));
        live.finished(0, &ok(0));
        live.started(1, Some("http://x/1"));
        let report = report(vec![ok(0)], true, vec!["a warning".into()]);
        live.finish(&report, FileNote::Cancelled(PathBuf::from("/tmp/r.txt")));
        let finals = live.finals.clone();
        drop(live);
        each_line_once(&finals, 3);
        assert_eq!(finals[2], "  – GET    req-01  skipped");
        assert_eq!(finals[3], "  – GET    req-02  skipped");
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains(" CANCELLED "), "{text:?}");
        assert!(text.contains("3 requests · 1 passed · 0 failed · 2 skipped"), "{text:?}");
        let note = text.find("not written to /tmp/r.txt: cancelled\n").expect(&text);
        let warnings = text.find("\nwarnings\n  a warning\n").expect(&text);
        assert!(note < warnings);
        assert!(!text.contains("written to /tmp/r.txt\n"));
    }

    /// R16: the badge agrees with the exit status. A run whose every
    /// request passed but whose `-o` file could not be written exits 1, so
    /// it ends ` FAIL `, then the warning that says why.
    #[test]
    fn a_failed_write_ends_with_fail() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 24);
        live.begin(&plan(1, 1));
        live.started(0, Some("http://x/0"));
        live.finished(0, &ok(0));
        let mut report = report(vec![ok(0)], false, Vec::new());
        report.note_write_failure("could not write /tmp/r.txt".into());
        live.finish(&report, FileNote::None);
        drop(live);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("  FAIL   1 requests · 1 passed · 0 failed"), "{text:?}");
        assert!(!text.contains(" OK "), "{text:?}");
        assert!(text.contains("could not write /tmp/r.txt"), "{text:?}");
    }

    /// `written to <file>` after a run that wrote `-o`.
    #[test]
    fn live_finish_names_the_written_file() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 24);
        live.begin(&plan(0, 1));
        live.finish(&report(Vec::new(), false, Vec::new()), FileNote::Written("/tmp/r.txt".into()));
        drop(live);
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains(
                "  OK   0 requests · 0 passed · 0 failed · 0 ms\r\nwritten to /tmp/r.txt\n"
            )
        );
    }

    /// Review focus 5: an empty suite prints the header, its space line and
    /// ` OK  0 requests`.
    #[test]
    fn an_empty_suite_is_ok_with_nothing() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 24);
        live.begin(&plan(0, 1));
        live.finish(&report(Vec::new(), false, Vec::new()), FileNote::None);
        assert_eq!(live.finals, ["main"]);
        drop(live);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("main\r\n\r\n  OK   0 requests"), "{text:?}");
    }

    /// Spec 2026-11-13 §5.2: the band never takes more lines than the
    /// terminal is high minus one, so the redraw can always reach its top.
    #[test]
    fn live_never_draws_taller_than_the_screen() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 6);
        live.begin(&plan(20, 8));
        let mut most = 0;
        let results = drive(&mut live, 20, 8, &mut |live| {
            assert!(live.drawn <= 5, "{}", live.drawn);
            most = most.max(live.drawn);
        });
        assert!(most > 0);
        live.finish(&report(results, false, Vec::new()), FileNote::None);
        each_line_once(&live.finals, 20);
    }

    /// R13: on a terminal of 4, 3 or 2 rows the blank line, then the
    /// progress line, then `… N more` give way, then band rows; one request
    /// still runs, and every row still prints for good once.
    #[test]
    fn a_tiny_terminal_still_draws_within_it() {
        for rows in [4, 3, 2] {
            let mut out = Vec::new();
            let mut live = live(&mut out, false, 80, rows);
            live.begin(&plan(20, 8));
            let room = usize::from(rows) - 1;
            let results = drive(&mut live, 20, 8, &mut |live| {
                assert!(live.drawn <= room, "{rows} rows: drew {}", live.drawn);
            });
            live.finish(&report(results, false, Vec::new()), FileNote::None);
            each_line_once(&live.finals, 20);
        }
    }

    /// Every band line is one line however narrow the terminal (review
    /// focus 1): nothing wider than the columns is drawn in the band.
    #[test]
    fn band_lines_fit_a_narrow_terminal() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 20, 24);
        live.begin(&plan(3, 3));
        for index in 0..3 {
            live.started(index, Some("https://example.com/a/very/long/path"));
        }
        live.finished(1, &ok(1));
        drop(live);
        let text = String::from_utf8(out).unwrap();
        // The band is what follows the last wipe: its last line clear, then
        // the move back up over the wiped lines.
        let rest = text.rsplit("\x1b[2K").next().unwrap();
        let band =
            rest.strip_prefix("\x1b[").map_or(rest, |code| &code[code.find('F').unwrap() + 1..]);
        assert!(band.contains("1 of 3"), "{band:?}");
        for line in band.split("\r\n") {
            assert!(crate::ui::cells(line) <= 20, "{line:?}");
        }
    }

    /// The band is wiped a line at a time, never with a clear to the end of
    /// the screen: a band as high as the screen starts in its top-left
    /// corner, and tmux pushes a screen cleared from there into scrollback
    /// (`scroll-on-clear`), leaving a copy of the band behind.
    #[test]
    fn the_band_is_wiped_line_by_line() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 6);
        live.begin(&plan(20, 1));
        live.started(0, None);
        live.tick();
        assert_eq!(live.drawn, 5);
        let from = live.out.len();
        live.tick();
        let wipe = format!("\r\x1b[5F{}\x1b[2K\x1b[5F", "\x1b[2K\x1b[1E".repeat(5));
        assert!(live.out[from..].starts_with(wipe.as_bytes()), "{:?}", &live.out[from..]);
        live.finished(0, &ok(0));
        live.finish(&report(vec![ok(0)], true, Vec::new()), FileNote::None);
        drop(live);
        assert!(!String::from_utf8(out).unwrap().contains("\x1b[J"));
    }

    /// R15: a request refused before it went out is finished without ever
    /// starting; its row is final like any other.
    #[test]
    fn a_row_finished_without_starting_is_final() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 24);
        live.begin(&plan(2, 1));
        let mut refused = ok(0);
        (refused.status, refused.elapsed_ms, refused.size) = (None, None, None);
        refused.error = Some("{{id}} has no value\nsecond line".into());
        live.finished(0, &refused);
        assert_eq!(live.finals, ["main", "  ! GET    req-00  {{id}} has no value"]);
        drop(live);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("{{id}} has no value\r\n      second line\r\n"), "{text:?}");
    }

    /// The lines of a refused row's message under it show a control
    /// character as `?`, as the row itself does.
    #[test]
    fn control_characters_under_a_row_show_as_question_marks() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 24);
        live.begin(&plan(1, 1));
        let mut refused = ok(0);
        (refused.status, refused.elapsed_ms, refused.size) = (None, None, None);
        refused.error = Some("first\nsecond\t\u{1b}[2Jline".into());
        live.finished(0, &refused);
        drop(live);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("\r\n      second??[2Jline\r\n"), "{text:?}");
    }

    /// Spec 2026-11-13 §4: without color the live view writes no SGR code,
    /// only the cursor's; with it, the rows are colored.
    #[test]
    fn no_color_writes_only_cursor_codes() {
        let run = |color: bool| {
            let mut out = Vec::new();
            let mut live = live(&mut out, color, 80, 24);
            live.begin(&plan(2, 2));
            live.started(0, Some("http://x/0"));
            live.started(1, Some("http://x/1"));
            live.tick();
            live.finished(1, &ok(1));
            live.finished(0, &ok(0));
            live.finish(&report(vec![ok(0), ok(1)], false, Vec::new()), FileNote::None);
            drop(live);
            String::from_utf8(out).unwrap()
        };
        let plain = run(false);
        // Hide and show the cursor, move it up or down lines, clear a line.
        for code in plain.split("\x1b[").skip(1) {
            let rest = code.trim_start_matches(|c: char| c.is_ascii_digit());
            assert!(code.starts_with("?25") || rest.starts_with(['F', 'E', 'K']), "{code:?}");
        }
        assert!(run(true).contains("\x1b[32m✓\x1b[0m"));
    }

    /// Request `index` failing with a body of `lines` lines.
    fn failing(index: usize, lines: usize) -> SuiteResult {
        let error_text = Some((0..lines).map(|n| format!("line {n}")).collect());
        SuiteResult { status: Some(500), error_text, ..ok(index) }
    }

    /// The lines of a run of `results`, on a terminal of any height.
    fn table_text(cols: u16, results: &[SuiteResult]) -> Vec<String> {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, cols, 500);
        live.begin(&plan(results.len(), 1));
        live.finish(&report(results.to_vec(), false, Vec::new()), FileNote::None);
        drop(live);
        Screen::after(cols, 500, &out).text()
    }

    /// Triage spec T2, T3, T5: whatever the terminal's height, a resend's
    /// table reads as that of a run which gave the same results: rows that
    /// wrap, those with lines under them and those a stopped resend didn't
    /// finish included.
    #[test]
    fn a_resend_prints_one_whole_table() {
        let long = |index: usize, status: u16| SuiteResult {
            url: Some(format!("http://x/{}", "a-long-path/".repeat(6))),
            status: Some(status),
            ..failing(index, 1)
        };
        let mut old: Vec<SuiteResult> = (0..9).map(ok).collect();
        old[1] = SuiteResult { url: long(1, 0).url, ..ok(1) };
        (old[2], old[5], old[7]) = (long(2, 500), failing(5, 3), failing(7, 0));
        let mut new = old.clone();
        (new[2], new[5], new[7]) = (ok(2), failing(5, 1), long(7, 404));

        for sent in [&[2, 5, 7][..], &[5]] {
            for (rows, stopped) in (4..30).flat_map(|rows| [(rows, false), (rows, true)]) {
                let mut now = old.clone();
                let size = Box::new(move || (60, rows));
                let mut live = Live::new(Vec::new(), false, size, None, Columns::ALL);
                live.begin(&plan(old.len(), 1));
                let kept = |i: usize| (!sent.contains(&i)).then(|| old[i].clone());
                live.already((0..old.len()).map(kept).collect());
                for &index in sent {
                    live.started(index, new[index].url.as_deref());
                    live.tick();
                    assert!(live.drawn < usize::from(rows), "{} of {rows}", live.drawn);
                    if !stopped {
                        live.finished(index, &new[index]);
                        now[index] = new[index].clone();
                    }
                }
                live.finish(&report(now.clone(), false, Vec::new()), FileNote::None);
                let text = Screen::after(60, rows, &live.out).text();
                assert_eq!(text, table_text(60, &now), "{sent:?} on {rows}, stopped {stopped}");
            }
        }
    }

    /// Triage spec T3: failures far apart in a table too tall for the screen
    /// go out together, up to `jobs`, and each shows its progress, whatever
    /// passed between them.
    #[test]
    fn failures_far_apart_are_sent_together() {
        let (n, sent) = (121, [2, 40, 80, 120]);
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 24);
        live.begin(&plan(n, 4));
        live.already((0..n).map(|i| (!sent.contains(&i)).then(|| ok(i))).collect());
        for index in sent {
            assert!(live.may_start(index), "{index}");
            live.started(index, Some("http://x"));
            live.tick();
        }
        assert!(live.drawn < 24, "{}", live.drawn);
        let text = Screen::after(80, 24, live.out).text();
        let band = &text[text.len() - live.drawn..];
        for index in sent {
            assert!(band.iter().any(|line| line.contains(&name(index))), "{index}: {band:#?}");
        }
    }

    /// Spec 2026-11-13 §5.5: the cursor comes back however the view ends.
    #[test]
    fn dropping_mid_run_shows_the_cursor() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 24);
        live.begin(&plan(2, 1));
        live.started(0, None);
        live.tick();
        drop(live);
        let text = String::from_utf8(out).unwrap();
        assert!(text.ends_with("\x1b[?25h"), "{text:?}");
    }
}
