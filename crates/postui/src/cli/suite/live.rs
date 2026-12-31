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
//! of the old band stays above the new one. A resend then doesn't draw over
//! that table ([`Table::lost`]).
//!
//! The finish gives a [`Table`], with which [`Live::again`] shows some of
//! the run's requests being sent again: over what was printed, when that is
//! still on the screen, or as a whole new table (triage spec 2026-12-30 §5,
//! "The table after a resend").

use super::super::read::warnings_text;
use super::board::Board;
use super::excerpt::LIVE_LINES;
use super::outline::Line;
use super::paint::{
    Badge, RowState, Seg, Tone, band_row, fit, header, line_row, name_column, paint, progress,
    screen_lines, total_row, totals, under,
};
use super::{Plan, SuiteReport, SuiteResult, Watch};
use crossterm::cursor::{Hide, MoveToNextLine, MoveToPreviousLine, Show};
use crossterm::queue;
use crossterm::terminal::{Clear, ClearType};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

/// [`line_row`] or [`band_row`].
type RowShape = fn(&Line, Option<&RowState>, usize, Instant, usize) -> Vec<Seg>;

/// What the finish says of `-o`'s file.
pub(in crate::cli) enum FileNote {
    /// No `-o`, or it could not be written (a warning says so).
    None,
    Written(PathBuf),
    /// The run was cancelled, so the file was not written (spec §5.4).
    Cancelled(PathBuf),
}

/// A run's table as it was last printed: its list, and how many lines of the
/// screen it took, so that a resend can draw over it.
#[derive(Default)]
pub(in crate::cli) struct Table {
    plan: Plan,
    /// Of each line of the list, what goes under it included. `None` when it
    /// isn't printed, or how many it takes now can't be told.
    heights: Vec<Option<usize>>,
    /// Of all that is under the list.
    foot: Option<usize>,
    /// The terminal's (columns, rows) that the heights are for.
    size: (u16, u16),
}

impl Table {
    /// The terminal has `size` now. What was printed at another one may have
    /// been wrapped again, or have gone off the screen.
    pub(super) fn resized(&mut self, size: (u16, u16)) {
        if size != self.size {
            self.size = size;
            self.lost();
        }
    }

    /// The cursor may not be on the line after what is printed so far, or
    /// something else may be in it: a resend is not to draw over it (triage
    /// spec T12).
    pub(super) fn lost(&mut self) {
        self.heights.fill(None);
    }

    /// How many lines over the cursor line `at` of the list starts, with the
    /// cursor on the line after the table. `None` unless it is still on the
    /// screen (triage spec T11): the cursor has the lowest line at most, and
    /// the line of keys, wiped since, scrolled the screen by one.
    fn up_to(&self, at: usize) -> Option<usize> {
        let list: Option<usize> = self.heights[at..].iter().copied().sum();
        list.zip(self.foot)
            .map(|(list, foot)| list + foot)
            .filter(|up| up + 2 <= usize::from(self.size.1))
    }
}

/// How many lines of a terminal `cols` wide `texts` take together.
fn lines_of<'a>(texts: impl IntoIterator<Item = &'a str>, cols: usize) -> Option<usize> {
    texts.into_iter().map(|text| screen_lines(text, cols)).sum()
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
    /// What is printed so far.
    table: Table,
    name_col: usize,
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
    pub(in crate::cli) fn new(
        out: W,
        color: bool,
        size: Box<dyn Fn() -> (u16, u16)>,
        error_lines: Option<usize>,
    ) -> Live<W> {
        Live {
            out,
            color,
            size,
            error_lines: error_lines.unwrap_or(LIVE_LINES),
            board: Board::new(Vec::new()),
            table: Table::default(),
            name_col: 0,
            began: Instant::now(),
            frame: 0,
            drawn: 0,
            hidden: false,
            #[cfg(test)]
            finals: Vec::new(),
        }
    }

    /// The view of some of `table`'s requests being sent again, `results`
    /// having what the others came to (triage spec T3 to T5). It draws over
    /// the table from request `first` down, if all of that is on the screen
    /// still; else it prints the whole table again below. The cursor is on
    /// the line after the table.
    pub(super) fn again(
        out: W,
        color: bool,
        size: Box<dyn Fn() -> (u16, u16)>,
        error_lines: Option<usize>,
        mut table: Table,
        results: Vec<Option<SuiteResult>>,
        first: usize,
    ) -> Live<W> {
        let mut live = Live::new(out, color, size, error_lines);
        table.resized((live.size)());
        let is_first = |l: &Line| matches!(l, Line::Request { index, .. } if *index == first);
        let up = table.plan.lines.iter().position(is_first).and_then(|at| table.up_to(at));
        live.board = Board::again(table.plan.lines.clone(), results, up.map(|_| first));
        live.name_col = name_column(&table.plan.lines);
        live.table = table;
        let mut buf = Vec::new();
        match up {
            Some(up) => live.drawn = up,
            None => {
                put(&mut buf, "");
                live.head(&mut buf);
            }
        }
        live.hide(&mut buf);
        live.write(&buf);
        live
    }

    /// The header and a blank line.
    fn head(&self, buf: &mut Vec<u8>) {
        put(buf, &paint(&header(&self.table.plan), self.color));
        put(buf, "");
    }

    /// Hides the cursor, for as long as the view draws.
    fn hide(&mut self, buf: &mut Vec<u8>) {
        let _ = queue!(buf, Hide);
        self.hidden = true;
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
    /// the `report` is the whole run's, and a request that wasn't finished
    /// has its result there (triage spec T6). The view holds no result any
    /// more: a large error body would be held for as long as it is.
    pub(in crate::cli) fn finish(&mut self, report: &SuiteReport, file: FileNote) -> Table {
        let cancelled = report.cancelled();
        if cancelled {
            self.board.skip_unfinished();
        } else {
            self.board.settle(&report.results);
        }
        let counts = self.board.counts();
        let of = self.table.plan.total;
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
            of,
            counts.passed,
            counts.failed,
            counts.skipped,
            Duration::from_millis(report.totals.elapsed_ms),
        );
        let total = total_row(
            report.totals.passed_ms,
            report.totals.passed,
            of,
            self.last_depth(),
            self.name_col,
        );
        let end: Vec<Vec<Seg>> = total.into_iter().chain([end]).collect();
        self.redraw(Some(&end));
        let after = after_totals(file, &report.warnings);
        let end: Vec<String> = end.iter().map(|line| paint(line, false)).collect();
        let foot = end.iter().flat_map(|line| ["", line.as_str()]).chain(after.lines());
        self.table.foot = lines_of(foot, usize::from(self.table.size.0));
        let mut buf = after.into_bytes();
        if self.hidden {
            let _ = queue!(buf, Show);
            self.hidden = false;
        }
        self.write(&buf);
        self.board = Board::new(Vec::new());
        std::mem::take(&mut self.table)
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

    /// Line `at` of the list as segments, by `shape`: [`line_row`] as it is
    /// printed for good, or [`band_row`] as the band shows it.
    fn row(&self, at: usize, now: Instant, shape: RowShape) -> Vec<Seg> {
        let line = &self.board.lines()[at];
        let state = match line {
            Line::Request { index, .. } => Some(self.board.state(*index)),
            Line::Space { .. } | Line::Folder { .. } => None,
        };
        shape(line, state, self.name_col, now, self.frame)
    }

    /// Wipes the band, prints the lines that just became final, whole and
    /// with a `!` row's further lines or a row's failed checks and error
    /// body under it, then draws the band again, or in its place, when the
    /// run is over, each line of `end` with a blank line above it.
    fn redraw(&mut self, end: Option<&[Vec<Seg>]>) {
        let mut buf = Vec::new();
        wipe(&mut buf, self.drawn);
        let now = Instant::now();
        self.table.resized((self.size)());
        let cols = usize::from(self.table.size.0);
        // Before the band (R14): the band and `may_start` count from the
        // mark this moves.
        for at in self.board.take_final() {
            let segs = self.row(at, now, line_row);
            let row = paint(&segs, false);
            put(&mut buf, &paint(&segs, self.color));
            let lines = match &self.board.lines()[at] {
                Line::Request { index, depth, .. } => {
                    under(self.board.state(*index), *depth, self.error_lines, cols)
                }
                Line::Space { .. } | Line::Folder { .. } => Vec::new(),
            };
            let texts = std::iter::once(row.as_str()).chain(lines.iter().map(Seg::text));
            self.table.heights[at] = lines_of(texts, cols);
            for line in lines {
                put(&mut buf, &paint(&[line], self.color));
            }
            #[cfg(test)]
            self.finals.push(row);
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
        let (band, more) = self.board.band(rows.saturating_sub(3));
        let row = |at: usize| fitted(self.row(at, now, band_row));
        let mut lines: Vec<String> = band.into_iter().map(row).collect();
        let mut more = (more > 0)
            .then(|| fitted(vec![Seg::new(format!("… {more} more"), Some(Tone::Dim), 0)]));
        let mut blank = true;
        // The progress line.
        let counts = self.board.counts();
        let mut under = Some(fitted(progress(
            counts.done,
            self.table.plan.total,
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
        self.name_col = name_column(&plan.lines);
        self.table = Table {
            plan: plan.clone(),
            heights: vec![None; plan.lines.len()],
            foot: None,
            size: (self.size)(),
        };
        self.began = Instant::now();
        let mut buf = Vec::new();
        self.head(&mut buf);
        self.hide(&mut buf);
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
            let mut live = Live::new(&mut out, false, size, error_lines);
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
        }
    }

    fn live(out: &mut Vec<u8>, color: bool, cols: u16, rows: u16) -> Live<&mut Vec<u8>> {
        Live::new(out, color, Box::new(move || (cols, rows)), None)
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

    /// What is on the terminal before the suite.
    const ABOVE: [&str; 3] = ["$ ls", "one two", "$ postui suite"];

    /// A run of `results` printed on `out`.
    fn first_run(
        out: &mut Vec<u8>,
        size: (u16, u16),
        results: &[SuiteResult],
        warnings: &[String],
    ) -> Table {
        let mut live = live(out, false, size.0, size.1);
        live.begin(&plan(results.len(), 1));
        for (index, result) in results.iter().enumerate() {
            live.started(index, result.url.as_deref());
            live.finished(index, result);
        }
        live.finish(&report(results.to_vec(), false, warnings.to_vec()), FileNote::None)
    }

    /// The lines of a run of `results`, on a terminal of any height.
    fn table_text(cols: u16, results: &[SuiteResult], warnings: &[String]) -> Vec<String> {
        let mut out = Vec::new();
        first_run(&mut out, (cols, 500), results, warnings);
        Screen::after(cols, 500, &out).text()
    }

    /// Request `index` failing with a body of `lines` lines.
    fn failing(index: usize, lines: usize) -> SuiteResult {
        let error_text = Some((0..lines).map(|n| format!("line {n}")).collect());
        SuiteResult { status: Some(500), error_text, ..ok(index) }
    }

    /// Prints a run of `old`, then sends `sent` again, which come to what
    /// `new` has for them, or none of them finishes when `stopped`. Gives all
    /// that is on the terminal, and whether it was drawn in place.
    fn sent_again(
        size: (u16, u16),
        then: (u16, u16),
        old: &[SuiteResult],
        new: &[SuiteResult],
        sent: &[usize],
        stopped: bool,
    ) -> (Vec<String>, bool) {
        let warnings = ["a warning".to_string()];
        let mut out = ABOVE.join("\r\n").into_bytes();
        out.extend(b"\r\n");
        let table = first_run(&mut out, size, old, &warnings);
        // The line of keys, there and gone.
        put(&mut out, "enter look");
        wipe(&mut out, 1);

        let others = (0..old.len()).map(|i| (!sent.contains(&i)).then(|| old[i].clone())).collect();
        let first = *sent.iter().min().unwrap();
        let mut live = Live::again(out, false, Box::new(move || then), None, table, others, first);
        let in_place = live.drawn > 0;
        live.tick();
        let mut all = old.to_vec();
        for &index in sent {
            live.started(index, new[index].url.as_deref());
            live.tick();
            assert!(live.drawn < usize::from(then.1), "{} of {then:?}", live.drawn);
            if !stopped {
                live.finished(index, &new[index]);
                all[index] = new[index].clone();
            }
        }
        live.finish(&report(all, false, warnings.to_vec()), FileNote::None);
        // `then` is wider or higher, if anything, so nothing had wrapped anew.
        let text = Screen::after(then.0, then.1, &live.out).text();
        (text, in_place)
    }

    /// Triage spec T3 to T6, T11, whatever the terminal's height: the table is
    /// redrawn in place, with nothing else on the terminal touched, exactly
    /// when the first row sent is on the screen; else the whole of it is
    /// printed again below. Rows wrap, and the lines under them come and go.
    #[test]
    fn a_resend_leaves_one_whole_table() {
        let long = |index: usize, status: u16| SuiteResult {
            url: Some(format!("http://x/{}", "a-long-path/".repeat(6))),
            status: Some(status),
            ..failing(index, 1)
        };
        let mut old: Vec<SuiteResult> = (0..9).map(ok).collect();
        old[1] = SuiteResult { url: long(1, 0).url, ..ok(1) };
        (old[2], old[5], old[7]) = (long(2, 500), failing(5, 3), failing(7, 0));
        let mut new = old.clone();
        // One passes, one has fewer lines, one has more.
        (new[2], new[5], new[7]) = (ok(2), failing(5, 1), long(7, 404));
        let warnings = ["a warning".to_string()];
        let (cols, before) = (60, table_text(60, &old, &["a warning".to_string()]));

        let mut edges = Vec::new();
        for sent in [&[2, 5, 7][..], &[5, 7], &[7], &[5], &[2]] {
            let starts = format!("{} ", name(sent[0]));
            let from = before.iter().position(|line| line.contains(&starts)).unwrap();
            for rows in 4..40 {
                for stopped in [false, true] {
                    let case = format!("{sent:?} on {rows} rows, stopped {stopped}");
                    let size = (cols, rows);
                    let (text, in_place) = sent_again(size, size, &old, &new, sent, stopped);
                    let mut now = old.clone();
                    for &index in sent.iter().filter(|_| !stopped) {
                        now[index] = new[index].clone();
                    }
                    let after = table_text(cols, &now, &warnings);
                    let above = ABOVE.map(String::from).to_vec();
                    let want = if in_place {
                        [above, after].concat()
                    } else {
                        [above, before.clone(), vec![String::new()], after].concat()
                    };
                    assert_eq!(text, want, "{case}");
                    // The line of keys and the cursor's take two.
                    let on_screen = before.len() - from + 2 <= usize::from(rows);
                    assert_eq!(in_place, on_screen, "{case}");
                    if before.len() - from + 2 == usize::from(rows) {
                        edges.push(sent);
                    }
                }
            }
        }
        // The top line of the screen was tried for each.
        assert_eq!(edges.len(), 10);
    }

    /// Triage spec T5: failures far apart in a table too tall for the screen
    /// go out together, up to `jobs`, and each shows its progress, whatever
    /// passed between them.
    #[test]
    fn failures_far_apart_are_sent_together() {
        let (n, sent) = (121, [2, 40, 80, 120]);
        let mut old: Vec<SuiteResult> = (0..n).map(ok).collect();
        for index in sent {
            old[index] = failing(index, 1);
        }
        let mut out = Vec::new();
        let table = first_run(&mut out, (80, 24), &old, &[]);
        let others = (0..n).map(|i| (!sent.contains(&i)).then(|| old[i].clone())).collect();
        let size = Box::new(|| (80, 24));
        let mut live = Live::again(out, false, size, None, table, others, sent[0]);
        live.tick();
        for index in sent {
            assert!(live.may_start(index), "{index}");
            live.started(index, Some("http://x"));
            live.tick();
        }
        assert!(live.drawn < 24, "{}", live.drawn);
        let text = Screen::after(80, 24, &live.out).text();
        let band = &text[text.len() - live.drawn..];
        for index in sent {
            assert!(band.iter().any(|line| line.contains(&name(index))), "{index}: {band:#?}");
        }
        for index in sent {
            live.finished(index, &ok(index));
        }
        let now: Vec<SuiteResult> = (0..n).map(ok).collect();
        live.finish(&report(now.clone(), false, Vec::new()), FileNote::None);
        let text = Screen::after(80, 24, &live.out).text();
        assert!(text.ends_with(&table_text(80, &now, &[])), "{text:#?}");
    }

    /// Triage spec T4: at a new size nothing is where it was.
    #[test]
    fn a_new_size_prints_the_table_below() {
        let old = [ok(0), failing(1, 2), ok(2)];
        let new = [ok(0), ok(1), ok(2)];
        let warnings = ["a warning".to_string()];
        for (then, stays) in [((80, 24), true), ((81, 24), false), ((80, 25), false)] {
            let (text, in_place) = sent_again((80, 24), then, &old, &new, &[1], false);
            assert_eq!(in_place, stays, "{then:?}");
            let after = table_text(80, &new, &warnings);
            assert!(text.ends_with(&after), "{text:#?}");
            assert!(text.starts_with(&ABOVE.map(String::from)), "{text:#?}");
            let tables = text.iter().filter(|line| line.starts_with("postui suite")).count();
            assert_eq!(tables, if stays { 1 } else { 2 });
        }
    }

    /// A terminal that had another size while the run printed has the table
    /// wrapped who knows how.
    #[test]
    fn a_new_size_during_the_run_counts() {
        let size = std::rc::Rc::new(std::cell::Cell::new((80, 24)));
        let shared = size.clone();
        let mut live = Live::new(Vec::new(), false, Box::new(move || shared.get()), None);
        live.begin(&plan(2, 1));
        live.finished(0, &failing(0, 1));
        size.set((90, 24));
        live.tick();
        size.set((80, 24));
        live.finished(1, &failing(1, 1));
        let results = vec![failing(0, 1), failing(1, 1)];
        let table = live.finish(&report(results, false, Vec::new()), FileNote::None);
        assert_eq!(table.up_to(1), None);
        assert!(table.up_to(2).is_some());
    }

    /// Triage spec T11: what may take another number of lines than counted.
    #[test]
    fn a_table_that_cannot_be_counted_is_not_drawn_over() {
        for (warning, counted) in [("plain", true), ("a\tb", false)] {
            let old = [failing(0, 1)];
            let mut out = Vec::new();
            let table = first_run(&mut out, (80, 24), &old, &[warning.to_string()]);
            assert_eq!(table.up_to(1).is_some(), counted, "{warning:?}");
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
