//! The compare live view (suite compare spec 2026-12-20 §11): the list drawn
//! at a terminal as both sides go, as the ordinary live view draws it
//! (`super::super::live`): final lines print once and scroll away, the band
//! under them is redrawn in place, and under the band a progress bar a side.
//! [`CompareBoard`] says which lines are which, [`paint`](super::paint)
//! makes them text. It never holds a side back: the band is cut to the
//! screen, the rows that don't fit standing as `… N more`, so the screen
//! stays with the slower side while the faster one runs ahead.

use super::super::SuiteResult;
use super::super::live::{FileNote, after_totals, put, wipe};
use super::super::outline::Line;
use super::super::paint::{Badge, Seg, Tone, fit, name_column, paint, printable, totals};
use super::board::CompareBoard;
use super::paint::{bar, header, name_room, row, side_totals, under};
use super::{ComparePlan, CompareReport, CompareResult, CompareWatch, Reported, at};
use crate::ui::cells;
use crossterm::cursor::{Hide, Show};
use crossterm::queue;
use postui_core::compare::Side;
use std::io::Write;
use std::process::ExitCode;
use std::time::{Duration, Instant};

/// The live view of a compare run on `out`, a [`CompareWatch`] of it.
/// Dropping it shows the cursor again, as the ordinary view's does.
pub(in crate::cli) struct CompareLive<W: Write> {
    out: W,
    color: bool,
    /// The terminal's (columns, rows), read at each redraw.
    size: Box<dyn Fn() -> (u16, u16)>,
    board: CompareBoard,
    labels: [String; 2],
    name_col: usize,
    total: usize,
    /// `--brief` (task #353): a line printed for good has nothing under it
    /// and is fitted to the terminal's width, and the name column narrows
    /// with the terminal.
    brief: bool,
    /// When the run began, for the bars' times.
    began: Instant,
    /// When each side had landed every request: its bar's time stops.
    ended: [Option<Instant>; 2],
    /// The spinner's frame.
    frame: usize,
    /// Lines the band took at the last redraw: how far up the next starts.
    drawn: usize,
    /// The cursor is hidden and is to be shown again.
    hidden: bool,
    /// Each line printed for good, a list line or one under it, unpainted,
    /// in the order printed.
    #[cfg(test)]
    finals: Vec<String>,
}

impl<W: Write> CompareLive<W> {
    pub(in crate::cli) fn new(
        out: W,
        color: bool,
        size: Box<dyn Fn() -> (u16, u16)>,
    ) -> CompareLive<W> {
        CompareLive {
            out,
            color,
            size,
            board: CompareBoard::new(Vec::new()),
            labels: [String::new(), String::new()],
            name_col: 0,
            total: 0,
            brief: false,
            began: Instant::now(),
            ended: [None, None],
            frame: 0,
            drawn: 0,
            hidden: false,
            #[cfg(test)]
            finals: Vec::new(),
        }
    }

    /// Ends the view: a cancelled run's unfinished rows are skipped, every
    /// line still in the band prints for good, then the totals line, each
    /// side's time over the requests that passed their checks on both,
    /// what became of `-o`'s file, the warnings, and the cursor comes back
    /// (§11).
    pub(in crate::cli) fn finish(&mut self, report: &CompareReport, file: FileNote) {
        let cancelled = report.cancelled();
        if cancelled {
            self.board.skip_unfinished();
        }
        let counts = self.board.counts();
        // The badge agrees with the exit status, as the ordinary view's.
        let badge = if cancelled {
            Badge::Cancelled
        } else if report.status() == ExitCode::SUCCESS {
            Badge::Ok
        } else {
            Badge::Fail
        };
        let elapsed = Duration::from_millis(report.elapsed_ms());
        let end = totals(badge, self.total, counts.passed, counts.failed, counts.skipped, elapsed);
        let (requests, ms) = report.compared();
        let sides = side_totals(report.labels(), ms, requests);
        self.redraw(Some(&[end, sides]));
        let mut buf = after_totals(file, &report.warnings).into_bytes();
        if self.hidden {
            let _ = queue!(buf, Show);
            self.hidden = false;
        }
        self.write(&buf);
    }

    /// Line `at` of the list as segments. With `--brief` the name column is
    /// no wider than the terminal leaves the rows of the line's level, so
    /// on one too narrow every name is shortened alike and the columns
    /// after it still line up (task #353, T11).
    fn row(&self, at: usize, now: Instant) -> Vec<Seg> {
        let line = &self.board.lines()[at];
        let (cells, done, skipped) = match line {
            Line::Request { index, .. } => (
                Some(self.board.cells(*index)),
                self.board.done(*index),
                self.board.is_skipped(*index),
            ),
            Line::Space { .. } | Line::Folder { .. } => (None, None, false),
        };
        let name_col = match line {
            Line::Request { depth, .. } if self.brief => {
                self.name_col.min(name_room(*depth, usize::from((self.size)().0)))
            }
            _ => self.name_col,
        };
        row(line, cells, done, skipped, name_col, now, self.frame)
    }

    /// Wipes the band, prints the lines that just became final, each with
    /// what goes under it, then draws the band again, or `end` in its place
    /// when the run is over. With `--brief` nothing goes under a line, and
    /// each is fitted to the terminal's width as a band line is, so the
    /// list stays a table, a line a request (task #353, T3a): a line that
    /// wrapped would break it. [`row`](Self::row) has narrowed the names
    /// by then, so the fit takes only a description or the row's end. What
    /// is cut stays cut once printed.
    fn redraw(&mut self, end: Option<&[Vec<Seg>]>) {
        let mut buf = Vec::new();
        wipe(&mut buf, self.drawn);
        let now = Instant::now();
        let cols = self.brief.then(|| usize::from((self.size)().0));
        for at in self.board.take_final() {
            let mut lines = vec![self.row(at, now)];
            if !self.brief
                && let Line::Request { index, depth, .. } = &self.board.lines()[at]
                && let Some(done) = self.board.done(*index)
            {
                lines.extend(under(done, &self.labels, *depth).into_iter().map(|line| vec![line]));
            }
            for mut segs in lines {
                if let Some(cols) = cols {
                    fit(&mut segs, cols);
                }
                put(&mut buf, &paint(&segs, self.color));
                #[cfg(test)]
                self.finals.push(paint(&segs, false));
            }
        }
        self.drawn = match end {
            Some(end) => {
                put(&mut buf, "");
                for line in end {
                    put(&mut buf, &paint(line, self.color));
                }
                0
            }
            None => self.band(&mut buf, now),
        };
        self.write(&buf);
    }

    /// Draws the band into `buf`, each line fitted to the terminal's width,
    /// and gives how many lines it took: never more than the terminal is
    /// high less one, or the next redraw couldn't reach its top. On a
    /// terminal too short for it all the blank line gives way first, then
    /// `… N more`, then band lines from the bottom; the bars stay, and one
    /// band line is always drawn (§11).
    fn band(&self, buf: &mut Vec<u8>, now: Instant) -> usize {
        let (cols, rows) = (self.size)();
        let (cols, rows) = (usize::from(cols), usize::from(rows));
        let fitted = |mut segs: Vec<Seg>| {
            fit(&mut segs, cols);
            paint(&segs, self.color)
        };
        let room = rows.saturating_sub(1).max(1);
        let mut blank = true;
        // The band's budget: the room less the blank line and the two bars.
        let (mut range, mut more) = self.board.band(room.saturating_sub(3));
        if range.is_empty() && more > 0 {
            blank = false;
            (range, more) = self.board.band(room.saturating_sub(2));
        }
        if range.is_empty() && more > 0 {
            // `… N more` gives way, and one band line is drawn.
            (range, _) = self.board.band(2);
            range.end = range.start + 1;
            more = 0;
        }
        let mut lines: Vec<String> = range.map(|at| fitted(self.row(at, now))).collect();
        if more > 0 {
            lines.push(fitted(vec![Seg::new(format!("… {more} more"), Some(Tone::Dim), 0)]));
        }
        if blank {
            lines.push(String::new());
        }
        let label_col = self.labels.iter().map(|l| cells(&printable(l))).max().unwrap_or(0);
        for side in [Side::A, Side::B] {
            let ended = self.ended[at(side)];
            let wall = ended.unwrap_or(now).saturating_duration_since(self.began);
            let done = self.board.side_done(side);
            let label = &self.labels[at(side)];
            lines.push(fitted(bar(label, label_col, done, self.total, wall, ended.is_some())));
        }
        // A terminal under four rows can't hold a band line and both bars:
        // the bars give way from the bottom, so the redraw still reaches
        // its top.
        lines.truncate(room);
        for line in &lines {
            put(buf, line);
        }
        lines.len()
    }

    /// Writes `buf` out in one go. The view has nowhere to report a failed
    /// write to the terminal, so it carries on; the run's result stands.
    fn write(&mut self, buf: &[u8]) {
        let _ = self.out.write_all(buf);
        let _ = self.out.flush();
    }
}

impl<W: Write> CompareWatch for CompareLive<W> {
    /// The header and a blank line, and the cursor hidden for the run.
    fn begin(&mut self, plan: &ComparePlan) {
        self.board = CompareBoard::new(plan.lines.clone());
        self.name_col = name_column(&plan.lines);
        self.labels = plan.labels.clone();
        self.total = plan.total;
        self.brief = plan.brief;
        self.began = Instant::now();
        let mut buf = Vec::new();
        put(&mut buf, &paint(&header(plan), self.color));
        put(&mut buf, "");
        let _ = queue!(buf, Hide);
        self.hidden = true;
        self.write(&buf);
    }

    fn started(&mut self, side: Side, index: usize) {
        self.board.start(side, index, Instant::now());
    }

    /// The side's bar stops once it has landed every request.
    fn landed(&mut self, side: Side, index: usize, result: &SuiteResult) {
        self.board.land(side, index, result.clone());
        if self.board.side_done(side) == self.total {
            self.ended[at(side)].get_or_insert_with(Instant::now);
        }
    }

    fn finished(&mut self, index: usize, result: &CompareResult) {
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

impl<W: Write> Drop for CompareLive<W> {
    fn drop(&mut self) {
        if self.hidden {
            let _ = queue!(self.out, Show);
            let _ = self.out.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Shown, ShownDifference, SideOf, totals_of};
    use super::*;
    use crate::cli::checks::checked;
    use postui_core::compare::Strictness;
    use postui_core::model::Method;
    use std::path::PathBuf;

    /// Request `index`'s name: fixed width, so no name holds another.
    fn name(index: usize) -> String {
        format!("req-{index:02}")
    }

    /// A space line, then `n` requests.
    fn plan(n: usize, jobs: usize) -> ComparePlan {
        let requests = (0..n).map(|index| Line::Request {
            depth: 1,
            index,
            method: Some(Method::Get),
            name: name(index),
        });
        ComparePlan {
            labels: ["v1".into(), "v2".into()],
            envs: [Some("v1".into()), Some("v2".into())],
            space: None,
            strictness: Strictness::Exact,
            jobs,
            differing: Vec::new(),
            one_side_vars: Vec::new(),
            changed: Vec::new(),
            lines: std::iter::once(Line::Space { name: "main".into() }).chain(requests).collect(),
            total: n,
            brief: false,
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
            checks: Vec::new(),
        }
    }

    /// Request `index`, both sides `ok` and matching.
    fn matched(index: usize) -> CompareResult {
        CompareResult {
            request: format!("main/{}", name(index)),
            method: Some(Method::Get),
            sides: [ok(index), ok(index)],
            comparison: Some(Shown {
                differences: Vec::new(),
                more: 0,
                lines: Vec::new(),
                summary: String::new(),
            }),
        }
    }

    fn report(
        results: Vec<CompareResult>,
        cancelled: bool,
        warnings: Vec<String>,
    ) -> CompareReport {
        let side = |label: &str| SideOf { label: label.into(), environment: Some(label.into()) };
        CompareReport {
            compare: Strictness::Exact,
            sides: [side("v1"), side("v2")],
            space: None,
            jobs: 1,
            totals: totals_of(&results, 0),
            results,
            warnings,
            output_file: None,
            labels: ["v1".into(), "v2".into()],
            brief: false,
            write_failed: false,
            cancelled,
        }
    }

    fn live(out: &mut Vec<u8>, color: bool, cols: u16, rows: u16) -> CompareLive<&mut Vec<u8>> {
        CompareLive::new(out, color, Box::new(move || (cols, rows)))
    }

    /// The finals line of request `index` that matched, as `matched` gives it.
    fn matched_row(index: usize) -> String {
        format!("  ✓ GET    {}  ✓ 200  120 ms  │ ✓ 200  120 ms   match", name(index))
    }

    /// `side` of request `index` goes out and lands; the request finishes
    /// when it was the second side.
    fn land(live: &mut CompareLive<&mut Vec<u8>>, side: Side, index: usize) {
        live.started(side, index);
        live.tick();
        live.landed(side, index, &ok(index));
        let other = match side {
            Side::A => Side::B,
            Side::B => Side::A,
        };
        if matches!(live.board.cells(index)[at(other)], super::super::board::Cell::Landed(_)) {
            live.finished(index, &matched(index));
        }
    }

    /// Runs `n` requests with side B `lag` requests behind side A; `after`
    /// is told after every event.
    fn drive(
        live: &mut CompareLive<&mut Vec<u8>>,
        n: usize,
        lag: usize,
        after: &mut dyn FnMut(&CompareLive<&mut Vec<u8>>),
    ) -> Vec<CompareResult> {
        for step in 0..n + lag {
            if step < n {
                land(live, Side::A, step);
                after(live);
            }
            if step >= lag {
                land(live, Side::B, step - lag);
                after(live);
            }
        }
        (0..n).map(matched).collect()
    }

    /// The band last drawn: what follows the last wipe, its last line clear,
    /// then the move back up over the wiped lines.
    fn last_band(out: &[u8]) -> String {
        let text = String::from_utf8(out.to_vec()).unwrap();
        let rest = text.rsplit("\x1b[2K").next().unwrap();
        let band =
            rest.strip_prefix("\x1b[").map_or(rest, |code| &code[code.find('F').unwrap() + 1..]);
        band.to_string()
    }

    /// Each line once, in list order, unpainted.
    fn each_line_once(finals: &[String], n: usize) {
        assert_eq!(finals.len(), n + 1, "{finals:#?}");
        assert_eq!(finals[0], "main");
        for index in 0..n {
            assert!(finals[index + 1].contains(&name(index)), "{index}: {finals:#?}");
        }
    }

    /// §11: rows print for good in sidebar order whatever order their sides
    /// landed in, each once, with nothing left above the band at the end.
    #[test]
    fn every_row_prints_once_in_order_by_the_finish() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 24);
        live.begin(&plan(3, 3));
        for index in [2, 0, 1] {
            land(&mut live, Side::A, index);
        }
        for index in [1, 2] {
            land(&mut live, Side::B, index);
        }
        // Request 0 has only side A: nothing below it is final.
        assert_eq!(live.finals, ["main"]);
        land(&mut live, Side::B, 0);
        live.finish(&report((0..3).map(matched).collect(), false, Vec::new()), FileNote::None);
        let finals = live.finals.clone();
        drop(live);
        assert_eq!(finals, ["main".to_string(), matched_row(0), matched_row(1), matched_row(2)]);
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.starts_with(
                "postui suite  env v1 ↔ v2  space all  compare exact · 3 requests · 3 at a time each side\r\n"
            ),
            "{text:?}"
        );
        // Hidden once, shown once: dropping after the finish adds nothing.
        assert_eq!(text.matches("\x1b[?25l").count(), 1);
        assert_eq!(text.matches("\x1b[?25h").count(), 1);
        assert!(text.ends_with("\x1b[?25h"), "{text:?}");
    }

    /// Review Focus 5: side A has landed all 40, side B none; the band is
    /// cut to the screen, never held back, and both bars show.
    #[test]
    fn a_side_far_ahead_draws_no_taller_than_the_screen() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 10);
        live.begin(&plan(40, 3));
        for index in 0..40 {
            live.started(Side::A, index);
            live.tick();
            assert!(live.drawn <= 9, "{}", live.drawn);
            live.landed(Side::A, index, &ok(index));
            live.tick();
            assert!(live.drawn <= 9, "{}", live.drawn);
        }
        assert_eq!(live.drawn, 9);
        let band = last_band(live.out);
        // The space line is final; five rows, then the rest as one line.
        assert!(band.contains("… 35 more"), "{band:?}");
        assert!(band.contains(" v1  ████████████████████  40 of 40 · "), "{band:?}");
        assert_eq!(band.matches("  done\r\n").count(), 1, "{band:?}");
        assert!(band.contains(" v2  ░░░░░░░░░░░░░░░░░░░░   0 of 40 · "), "{band:?}");
        // Side B's not yet started: the screen stays with it.
        assert!(band.contains(&name(0)), "{band:?}");
    }

    /// Review Focus 5: on a terminal 5 rows high the blank line and `… N
    /// more` give way, both bars stay and one band line is drawn; every row
    /// still prints for good once.
    #[test]
    fn a_tiny_terminal_still_draws_within_it() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 5);
        live.begin(&plan(20, 3));
        let results = drive(&mut live, 20, 6, &mut |live| {
            assert!(live.drawn <= 4, "drew {}", live.drawn);
            let band = last_band(live.out);
            assert!(band.contains(" v1  ") && band.contains(" v2  "), "{band:?}");
        });
        live.finish(&report(results, false, Vec::new()), FileNote::None);
        each_line_once(&live.finals, 20);
    }

    /// Review Focus 5: every band line is one line on a terminal 30 columns
    /// wide: nothing wider than the columns is drawn in the band.
    #[test]
    fn band_lines_fit_a_narrow_terminal() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 30, 24);
        live.begin(&plan(5, 3));
        let mut checked = 0;
        drive(&mut live, 5, 2, &mut |live| {
            // A final row printed in this redraw may wrap, as the ordinary
            // view's do; the band's lines, the last ones drawn, may not.
            let band = last_band(live.out);
            let lines: Vec<&str> = band.split("\r\n").collect();
            let lines = &lines[..lines.len() - 1];
            assert!(lines.len() >= live.drawn);
            for line in &lines[lines.len() - live.drawn..] {
                assert!(cells(line) <= 30, "{line:?}");
            }
            assert!(lines.iter().any(|l| l.starts_with(" v1  ")), "{band:?}");
            checked += 1;
        });
        assert!(checked > 0);
    }

    /// §11: the finish is the totals line, then each side's time over the
    /// requests that passed their checks on both sides, then what became
    /// of `-o`'s file and the warnings.
    #[test]
    fn the_finish_has_both_total_lines() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 24);
        live.begin(&plan(2, 1));
        let results = drive(&mut live, 2, 0, &mut |_| {});
        let mut report = report(results, false, vec!["a warning".into()]);
        report.totals.elapsed_ms = 14_700;
        report.totals.compared_ms = [14_290, 36_150];
        live.finish(&report, FileNote::Written(PathBuf::from("/tmp/r.txt")));
        drop(live);
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains(
                "\r\n  OK   2 requests · 2 passed · 0 failed · 15 s\r\n        v1 14.29 s · \
                 v2 36.15 s  (2 requests that passed their checks on both sides)\r\n\
                 written to /tmp/r.txt\n\nwarnings\n  a warning\n"
            ),
            "{text:?}"
        );
    }

    /// §11, as the ordinary view: a cancelled run's unfinished rows are
    /// skipped, what one side landed still showing, the badge says so, and
    /// `-o` was not written.
    #[test]
    fn a_cancel_skips_unfinished_rows() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 24);
        live.begin(&plan(3, 1));
        land(&mut live, Side::A, 0);
        land(&mut live, Side::B, 0);
        land(&mut live, Side::A, 1);
        live.started(Side::B, 1);
        let report = report(vec![matched(0)], true, Vec::new());
        live.finish(&report, FileNote::Cancelled(PathBuf::from("/tmp/r.txt")));
        let finals = live.finals.clone();
        drop(live);
        each_line_once(&finals, 3);
        assert_eq!(finals[2], "  – GET    req-01  ✓ 200  120 ms  │ –               skipped");
        assert_eq!(finals[3], "  – GET    req-02  –              │ –               skipped");
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains(" CANCELLED "), "{text:?}");
        assert!(text.contains("3 requests · 1 passed · 0 failed · 2 skipped"), "{text:?}");
        assert!(text.contains("not written to /tmp/r.txt: cancelled\n"), "{text:?}");
    }

    /// Four requests that each have something to go under their row: a
    /// difference, a failed check on both sides, a side not sent, and a
    /// file that can't be read.
    fn troubled() -> Vec<CompareResult> {
        let differs = Shown {
            differences: vec![ShownDifference {
                kind: "body",
                at: Some(".v".into()),
                a: Some("1".into()),
                b: Some("2".into()),
                line: "body differs at .v".into(),
            }],
            more: 4,
            lines: vec!["body differs at .v (and 4 more)".into()],
            summary: "5 fields".into(),
        };
        let differing = CompareResult { comparison: Some(differs), ..matched(0) };
        let mut missing = ok(1);
        missing.status = Some(404);
        missing.checks = checked(&[200], &[], 404, "");
        let failed = CompareResult { sides: [missing.clone(), missing], ..matched(1) };
        let unsent = SuiteResult {
            status: None,
            ttfb_ms: None,
            elapsed_ms: None,
            size: None,
            error: Some("connection refused".into()),
            ..ok(2)
        };
        let not_sent =
            CompareResult { sides: [ok(2), unsent.clone()], comparison: None, ..matched(2) };
        let broken = SuiteResult {
            method: None,
            error: Some("main/req-03.toml: TOML parse error\nat line 1".into()),
            ..unsent
        };
        let unread = CompareResult {
            request: "main/req-03".into(),
            method: None,
            sides: [broken.clone(), broken],
            comparison: None,
        };
        vec![differing, failed, not_sent, unread]
    }

    /// Lands and finishes each of `results` in order, then ends the view;
    /// gives every line it printed for good.
    fn run_of(brief: bool, cols: u16, results: Vec<CompareResult>) -> (Vec<String>, String) {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, cols, 24);
        let mut plan = ComparePlan { brief, ..plan(results.len(), 1) };
        // A file that can't be read has no method on its line either.
        for (line, result) in plan.lines.iter_mut().skip(1).zip(&results) {
            if let Line::Request { method, .. } = line {
                *method = result.method;
            }
        }
        live.begin(&plan);
        for (index, result) in results.iter().enumerate() {
            for side in [Side::A, Side::B] {
                live.started(side, index);
                live.tick();
                live.landed(side, index, &result.sides[at(side)]);
            }
            live.finished(index, result);
        }
        live.finish(&report(results, false, Vec::new()), FileNote::None);
        let finals = live.finals.clone();
        drop(live);
        (finals, String::from_utf8(out).unwrap())
    }

    /// Task #353 (T5): without `--brief` a row that differs says how much,
    /// and every row has under it what it had: what differs, each side's
    /// failed checks or send error, the rest of a broken file's message.
    #[test]
    fn rows_print_with_their_lines_under_them() {
        let (finals, _) = run_of(false, 100, troubled());
        assert_eq!(
            finals,
            [
                "main",
                "  ✗ GET    req-00  ✓ 200  120 ms  │ ✓ 200  120 ms   differs  5 fields",
                "      body differs at .v (and 4 more)",
                "  ✗ GET    req-01  ✗ 404  120 ms  │ ✗ 404  120 ms   match",
                "      v1: check failed: status 404, expected 200",
                "      v2: check failed: status 404, expected 200",
                "  ✗ GET    req-02  ✓ 200  120 ms  │ ! not sent    ",
                "      v2: connection refused",
                "  !        req-03  main/req-03.toml: TOML parse error",
                "      at line 1",
            ]
        );
    }

    /// Task #353 (T1, T3, T12): with `--brief` the rows print for good
    /// with nothing under them, a line a request, and the finish is the
    /// one without it.
    #[test]
    fn brief_prints_the_rows_alone() {
        let (finals, text) = run_of(true, 100, troubled());
        assert_eq!(
            finals,
            [
                "main",
                "  ✗ GET    req-00  ✓ 200  120 ms  │ ✓ 200  120 ms   differs  5 fields",
                "  ✗ GET    req-01  ✗ 404  120 ms  │ ✗ 404  120 ms   match",
                "  ✗ GET    req-02  ✓ 200  120 ms  │ ! not sent    ",
                "  !        req-03  main/req-03.toml: TOML parse error",
            ]
        );
        for hidden in ["body differs at", "check failed", "connection refused", "at line 1"] {
            assert!(!text.contains(hidden), "{hidden}: {text:?}");
        }
        let finish = |text: &str| text[text.find(" FAIL ").expect(text)..].to_string();
        assert_eq!(finish(&text), finish(&run_of(false, 100, troubled()).1));
        assert!(finish(&text).contains("4 requests · 0 passed · 4 failed"), "{text:?}");
    }

    /// Task #353 (T3a, T11): with `--brief` a row printed for good never
    /// wraps, and the rows' columns line up. On a terminal too narrow, a
    /// row gives up its description, then every row's name is shortened
    /// alike, then the rows are cut at the edge. Without `--brief` a row is
    /// printed whole, and wraps.
    #[test]
    fn brief_rows_are_a_table_on_a_narrow_terminal() {
        let (finals, text) = run_of(true, 60, troubled());
        assert_eq!(
            finals,
            [
                "main",
                "  ✗ GET    req-00  ✓ 200  120 ms  │ ✓ 200  120 ms   differs",
                "  ✗ GET    req-01  ✗ 404  120 ms  │ ✗ 404  120 ms   match",
                "  ✗ GET    req-02  ✓ 200  120 ms  │ ! not sent    ",
                "  !        req-03  main/req-03.toml: TOML parse error",
            ]
        );
        // What was printed is what `finals` holds: each line as it is.
        for line in &finals {
            assert!(text.contains(&format!("{line}\r\n")), "{line:?}: {text:?}");
        }
        let (finals, _) = run_of(true, 65, troubled());
        assert_eq!(finals[1], "  ✗ GET    req-00  ✓ 200  120 ms  │ ✓ 200  120 ms   differs  5 f…");
        // Too narrow for the names: every row's is shortened, the one that
        // had room to spare too, so each side's cell keeps its column.
        let (finals, text) = run_of(true, 56, troubled());
        assert_eq!(
            finals,
            [
                "main",
                "  ✗ GET    re…  ✓ 200  120 ms  │ ✓ 200  120 ms   differs",
                "  ✗ GET    re…  ✗ 404  120 ms  │ ✗ 404  120 ms   match",
                "  ✗ GET    re…  ✓ 200  120 ms  │ ! not sent    ",
                "  !        re…  main/req-03.toml: TOML parse error",
            ]
        );
        // The rows still being redrawn are laid out the same way: no row
        // shifts when it prints for good.
        for whole in ["req-00", "req-01", "req-02", " req-03"] {
            assert!(!text.contains(whole), "{whole}: {text:?}");
        }
        for cols in 20..=70 {
            let (finals, _) = run_of(true, cols, troubled());
            assert_eq!(finals.len(), 5, "{cols}: {finals:#?}");
            for line in &finals {
                assert!(cells(line) <= usize::from(cols), "{cols}: {line:?}");
            }
            // Where the `│` is, on the rows that still have one.
            let bars: Vec<usize> = finals.iter().filter_map(|line| line.find('│')).collect();
            assert!(bars.windows(2).all(|pair| pair[0] == pair[1]), "{cols}: {finals:#?}");
        }
        // Narrower than the other columns: no name, and the rows' ends cut.
        let (finals, _) = run_of(true, 50, troubled());
        assert_eq!(
            finals[1..],
            [
                "  ✗ GET      ✓ 200  120 ms  │ ✓ 200  120 ms   diff",
                "  ✗ GET      ✗ 404  120 ms  │ ✗ 404  120 ms   matc",
                "  ✗ GET      ✓ 200  120 ms  │ ! not sent    ",
                "  !          main/req-03.toml: TOML parse error",
            ]
        );
        let (finals, _) = run_of(true, 40, troubled());
        assert_eq!(finals[4], "  !          main/req-03.toml: TOML par…");
        // Without it a final row is printed whole, however narrow.
        let (finals, _) = run_of(false, 30, troubled());
        assert_eq!(
            finals[1],
            "  ✗ GET    req-00  ✓ 200  120 ms  │ ✓ 200  120 ms   differs  5 fields"
        );
    }

    /// Without color the view writes no SGR code, only the cursor's; with
    /// it, the rows are colored.
    #[test]
    fn no_color_writes_only_cursor_codes() {
        let run = |color: bool| {
            let mut out = Vec::new();
            let mut live = live(&mut out, color, 80, 24);
            live.begin(&plan(2, 2));
            let results = drive(&mut live, 2, 1, &mut |_| {});
            live.finish(&report(results, false, Vec::new()), FileNote::None);
            drop(live);
            String::from_utf8(out).unwrap()
        };
        let plain = run(false);
        // Hide and show the cursor, move it up or down lines, clear a line.
        for code in plain.split("\x1b[").skip(1) {
            let rest = code.trim_start_matches(|c: char| c.is_ascii_digit());
            assert!(code.starts_with("?25") || rest.starts_with(['F', 'E', 'K']), "{code:?}");
        }
        assert!(run(true).contains("\x1b[32mmatch\x1b[0m"));
    }

    /// The cursor comes back however the view ends.
    #[test]
    fn dropping_mid_run_shows_the_cursor() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 24);
        live.begin(&plan(2, 1));
        live.started(Side::A, 0);
        live.tick();
        drop(live);
        let text = String::from_utf8(out).unwrap();
        assert!(text.ends_with("\x1b[?25h"), "{text:?}");
    }
}
