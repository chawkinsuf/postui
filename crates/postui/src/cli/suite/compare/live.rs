//! The compare live view (suite compare spec 2026-12-20 §11): the list drawn
//! at a terminal as both sides go, as the ordinary live view draws it
//! (`super::super::live`): final lines print once and scroll away, the band
//! under them is redrawn in place, and under the band a progress bar a side.
//! [`CompareBoard`] says which lines are which, [`paint`](super::paint)
//! makes them text. It never holds a side back: the band is cut to the
//! screen, the rows that don't fit standing as `… N more`, so the screen
//! stays with the slower side while the faster one runs ahead. A column
//! header over the two sides' cells heads the band, and the finish prints
//! it once where it was, under the last rows.

use super::super::SuiteResult;
use super::super::live::{FileNote, after_totals, put, wipe};
use super::super::outline::Line;
use super::super::paint::{Badge, Seg, Tone, fit, paint, printable, totals, width};
use super::board::CompareBoard;
use super::paint::{
    Layout, bar, floor, head_lines, header, heads, lead, row, side_totals, speed_totals, under,
};
use super::{ComparePlan, CompareReport, CompareResult, CompareWatch, Reported, Speed, at};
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
    /// The rows' lead ([`lead`]): where every row's cells start, and the
    /// column header's values over them.
    lead: usize,
    /// The narrowest the lead gets on a narrow terminal ([`floor`]).
    floor: usize,
    /// What the column header lists ([`heads`]): the head of the band, and
    /// printed under the rows at the finish, drawn for the rows' lead
    /// ([`columns`](Self::columns)).
    heads: Vec<(String, [String; 2])>,
    /// What the rows' time column shows (#355).
    speed: Speed,
    total: usize,
    /// `--brief` (task #353): a row printed for good has nothing under it.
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
            lead: 0,
            floor: 0,
            heads: Vec::new(),
            speed: Speed::default(),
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
    /// line still in the band prints for good, then the column header, the
    /// totals line, each side's time over the requests that passed their
    /// checks on both and side B's against side A's (#355), what became of
    /// `-o`'s file, the warnings, and the cursor comes back (§11).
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
        let mut lines = vec![end, sides];
        lines.extend(report.speed_summary(true).map(speed_totals));
        self.redraw(Some(&lines));
        let mut buf = after_totals(file, &report.warnings).into_bytes();
        if self.hidden {
            let _ = queue!(buf, Show);
            self.hidden = false;
        }
        self.write(&buf);
    }

    /// Line `at` of the list as segments, laid out as `layout`.
    fn row(&self, at: usize, layout: Layout, now: Instant) -> Vec<Seg> {
        let line = &self.board.lines()[at];
        let (cells, done, skipped) = match line {
            Line::Request { index, .. } => (
                Some(self.board.cells(*index)),
                self.board.done(*index),
                self.board.is_skipped(*index),
            ),
            Line::Space { .. } | Line::Folder { .. } => (None, None, false),
        };
        row(line, cells, done, skipped, layout, now, self.frame)
    }

    /// How the rows and the column header are laid out on a terminal `cols`
    /// wide, the band's and the rows printed for good alike, with `--brief`
    /// or without ([`Layout::fit`]): on one too narrow the rows still line
    /// up, under the header, the time column (#355) the first column to go
    /// once the names are shortened to a minimum (task #353, T11; #356).
    fn layout(&self, cols: usize) -> Layout {
        Layout::fit(cols, self.lead, self.floor, self.speed)
    }

    /// The column header's lines for `layout`, not yet cut to a width.
    fn columns(&self, layout: Layout) -> Vec<Vec<Seg>> {
        head_lines(&self.heads, layout, &self.labels)
    }

    /// Wipes the band, prints the lines that just became final, then draws
    /// the band again, or the column header and `end` in its place when the
    /// run is over. Each list line is laid out and fitted to the terminal's
    /// width as a band line is, so a row does not shift when it prints for
    /// good and the list stays a table, a line a request (task #353, T3a,
    /// T11; #356): a line that wrapped would break it. The layout has set
    /// the names and the columns by then, so the fit takes only a
    /// description, a broken file's message or the row's end. What is cut
    /// stays cut once printed. Without `--brief` the lines under a row
    /// follow it whole: they are text, not columns, and wrap. A broken
    /// file's row that was cut has its whole message under it, the first
    /// line too, so the message is printed whole somewhere.
    fn redraw(&mut self, end: Option<&[Vec<Seg>]>) {
        let mut buf = Vec::new();
        wipe(&mut buf, self.drawn);
        let now = Instant::now();
        let (cols, rows) = (self.size)();
        let (cols, rows) = (usize::from(cols), usize::from(rows));
        let layout = self.layout(cols);
        for at in self.board.take_final() {
            let mut segs = self.row(at, layout, now);
            let cut = width(&segs) > cols;
            fit(&mut segs, cols);
            let mut lines = vec![segs];
            if !self.brief
                && let Line::Request { index, depth, .. } = &self.board.lines()[at]
                && let Some(done) = self.board.done(*index)
            {
                let under = under(done, &self.labels, *depth, cut);
                lines.extend(under.into_iter().map(|line| vec![line]));
            }
            for segs in lines {
                put(&mut buf, &paint(&segs, self.color));
                #[cfg(test)]
                self.finals.push(paint(&segs, false));
            }
        }
        self.drawn = match end {
            Some(end) => {
                // The column header stays where the band had it, under the
                // rows (#354), cut to the width as the band's is.
                for mut line in self.columns(layout) {
                    fit(&mut line, cols);
                    put(&mut buf, &paint(&line, self.color));
                }
                put(&mut buf, "");
                for line in end {
                    put(&mut buf, &paint(line, self.color));
                }
                0
            }
            None => self.band(&mut buf, layout, cols, rows, now),
        };
        self.write(&buf);
    }

    /// Draws the band into `buf`, each line fitted to the terminal's width,
    /// and gives how many lines it took: never more than the terminal is
    /// high less one, or the next redraw couldn't reach its top. On a
    /// terminal too short for it all the column header at its head gives
    /// way first, from its last line, then the blank line, then `… N
    /// more`, then band lines from the bottom; the bars stay, and one band
    /// line is always drawn (§11). The terminal is `cols` by `rows`, and the
    /// rows are laid out as `layout`.
    fn band(
        &self,
        buf: &mut Vec<u8>,
        layout: Layout,
        cols: usize,
        rows: usize,
        now: Instant,
    ) -> usize {
        let fitted = |mut segs: Vec<Seg>| {
            fit(&mut segs, cols);
            paint(&segs, self.color)
        };
        let room = rows.saturating_sub(1).max(1);
        // The column header heads the band (#354), on the lines the
        // terminal has past a row, `… N more`, the blank line and the bars.
        let columns = self.columns(layout);
        let head = columns.len().min(room.saturating_sub(5));
        let under_head = room - head;
        let mut blank = true;
        // The band's budget: the room under its head, less the blank line
        // and the two bars.
        let (mut range, mut more) = self.board.band(under_head.saturating_sub(3));
        if range.is_empty() && more > 0 {
            blank = false;
            (range, more) = self.board.band(under_head.saturating_sub(2));
        }
        if range.is_empty() && more > 0 {
            // `… N more` gives way, and one band line is drawn.
            (range, _) = self.board.band(2);
            range.end = range.start + 1;
            more = 0;
        }
        let mut lines: Vec<String> = columns.into_iter().take(head).map(fitted).collect();
        lines.extend(range.map(|at| fitted(self.row(at, layout, now))));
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
        self.lead = lead(&plan.lines);
        self.floor = floor(&plan.lines);
        self.heads = heads(plan);
        self.labels = plan.labels.clone();
        self.speed = plan.speed;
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
            one_env: false,
            space: None,
            strictness: Strictness::Exact,
            speed: Speed::Factor,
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
            speed: Speed::Factor,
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

    /// The finals line of request `index` that matched, as `matched` gives it:
    /// the two times are equal (#355).
    fn matched_row(index: usize) -> String {
        format!("  ✓ GET    {}  ✓ 200  120 ms  │ ✓ 200  120 ms   equal         match", name(index))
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
        // The header line and a blank line. The column header is the
        // band's (#354): nothing of it is printed here.
        assert!(
            text.starts_with(
                "postui suite  env v1 ↔ v2  space all  compare exact · 3 requests · 3 at a time \
                 each side\r\n\r\n\x1b[?25l"
            ),
            "{text:?}"
        );
        // Hidden once, shown once: dropping after the finish adds nothing.
        assert_eq!(text.matches("\x1b[?25l").count(), 1);
        assert_eq!(text.matches("\x1b[?25h").count(), 1);
        assert!(text.ends_with("\x1b[?25h"), "{text:?}");
    }

    /// The display column `text`'s `│` stands in.
    fn divider(text: &str) -> usize {
        cells(&text[..text.find('│').unwrap_or_else(|| panic!("no │ in {text:?}"))])
    }

    /// The column header of [`plan`]'s run: `v1` and `v2` over the cells of
    /// rows one level in with six-column names.
    const HEADER: &str = "              env  v1             │ v2";

    /// The lines of the band last drawn.
    fn band_lines(live: &CompareLive<&mut Vec<u8>>) -> Vec<String> {
        let band = last_band(live.out);
        let lines: Vec<&str> = band.split("\r\n").collect();
        let lines = &lines[..lines.len() - 1];
        lines[lines.len() - live.drawn..].iter().map(|line| line.to_string()).collect()
    }

    /// What every band of [`plan`]'s run on `rows` rows is: no taller than
    /// the screen, the column header its first line and nowhere else in it,
    /// over its rows' cells, and both bars its last.
    fn headed(live: &CompareLive<&mut Vec<u8>>, rows: usize) {
        assert!(live.drawn < rows, "drew {}", live.drawn);
        let band = band_lines(live);
        assert_eq!(band[0], HEADER, "{band:#?}");
        assert_eq!(band.iter().filter(|line| *line == HEADER).count(), 1, "{band:#?}");
        for row in band[1..].iter().filter(|line| line.contains('│')) {
            assert_eq!(divider(row), divider(HEADER), "{row:?}");
        }
        let bars = &band[band.len() - 2..];
        assert!(bars[0].starts_with(" v1  ") && bars[1].starts_with(" v2  "), "{band:#?}");
    }

    /// #354: the column header heads the band in every run, a list that
    /// fits the screen or one far taller, redrawn with it over the rows
    /// still going. It is not printed before the list. The finish prints it
    /// once, for good, where it was: under the last rows, over the totals.
    #[test]
    fn the_column_header_heads_every_band() {
        for (n, rows) in [(3, 24), (18, 24), (19, 24), (40, 24), (40, 10)] {
            let mut out = Vec::new();
            let mut live = live(&mut out, false, 80, rows);
            live.begin(&plan(n, 3));
            assert!(!String::from_utf8(live.out.clone()).unwrap().contains(HEADER), "{n}");
            let mut seen = 0;
            let results = drive(&mut live, n, 2, &mut |live| {
                headed(live, usize::from(rows));
                seen += 1;
            });
            assert!(seen > 0);
            live.finish(&report(results, false, Vec::new()), FileNote::None);
            each_line_once(&live.finals, n);
            // Every row was final before the finish: what follows its wipe
            // is the column header, a blank line and the totals.
            let end = last_band(live.out);
            let totals = format!("{HEADER}\r\n\r\n  OK   {n} requests · ");
            assert!(end.starts_with(&totals), "{n}: {end:?}");
            assert_eq!(end.matches(HEADER).count(), 1, "{n}: {end:?}");
        }
    }

    /// #354: the column header the finish prints is cut to the terminal's
    /// width, as the band's is: it never wraps. At 16 columns both sides'
    /// cells are left out (#356), and what is left is the note.
    #[test]
    fn the_finish_cuts_the_column_header_to_the_width() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 16, 24);
        live.begin(&plan(1, 1));
        let results = drive(&mut live, 1, 0, &mut |_| {});
        live.finish(&report(results, false, Vec::new()), FileNote::None);
        let end = last_band(live.out);
        assert!(end.starts_with("hidden for widt…\r\n\r\n"), "{end:?}");
    }

    /// Request `index`, both sides `ok`, differing in three things: three
    /// lines go under its row.
    fn differing(index: usize) -> CompareResult {
        let lines: Vec<String> =
            ["status", "header x-a", "body"].map(|what| format!("{what} differs")).into();
        let differences = lines
            .iter()
            .map(|line| ShownDifference {
                kind: "body",
                at: None,
                a: None,
                b: None,
                line: line.clone(),
            })
            .collect();
        let summary = "status, 1 header, 1 field".to_string();
        let comparison = Shown { differences, more: 0, lines, summary };
        CompareResult { comparison: Some(comparison), ..matched(index) }
    }

    /// #354, review round 3: sixteen requests on 24 rows, a list that fits,
    /// the first six differing with three lines under each. What is printed
    /// for good soon fills the screen, and the column header is over the
    /// rows still going all the same: it is the band's, whatever was
    /// printed above it.
    #[test]
    fn the_column_header_stays_when_rows_print_lines_under_them() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 24);
        live.begin(&plan(16, 3));
        for index in 0..16 {
            for side in [Side::A, Side::B] {
                live.started(side, index);
                live.tick();
                headed(&live, 24);
                live.landed(side, index, &ok(index));
            }
            let done = if index < 6 { differing(index) } else { matched(index) };
            live.finished(index, &done);
            headed(&live, 24);
        }
        // `finals` has the lines under the rows too (task #353).
        let listed: Vec<String> =
            live.finals.iter().filter(|line| !line.starts_with("      ")).cloned().collect();
        each_line_once(&listed, 16);
        assert_eq!(live.finals.len(), 17 + 18);
        // The six rows' eighteen lines were printed: with the list, more
        // than the screen's rows.
        let text = String::from_utf8(live.out.clone()).unwrap();
        assert_eq!(text.matches("      status differs\r\n").count(), 6, "{text:?}");
        assert_eq!(text.matches("      body differs\r\n").count(), 6, "{text:?}");
    }

    /// A [`plan`] with two picks that differ: a column header of three
    /// lines.
    fn plan_with_picks(n: usize) -> ComparePlan {
        let pick = |selector: &str| (selector.to_string(), Some("a".into()), Some("b".into()));
        ComparePlan { differing: vec![pick("region"), pick("tier")], ..plan(n, 3) }
    }

    /// #354: a short terminal shows as much of the column header as it has
    /// lines for past a row, `… N more`, the blank line and the bars, down
    /// to none. Both bars and a row stay, and the band keeps to the screen.
    #[test]
    fn a_short_terminal_shows_the_column_header_it_has_lines_for() {
        for (rows, head) in [(5, 0), (6, 0), (7, 1), (8, 2), (9, 3), (24, 3)] {
            let mut out = Vec::new();
            let mut live = live(&mut out, false, 80, rows);
            live.begin(&plan_with_picks(20));
            drive(&mut live, 20, 6, &mut |live| {
                assert!(live.drawn < usize::from(rows), "drew {}", live.drawn);
                let band = band_lines(live);
                let shown: Vec<&String> = band
                    .iter()
                    .filter(|line| ["env", "region", "tier"].iter().any(|name| line.contains(name)))
                    .collect();
                assert_eq!(shown.len(), head, "{rows}: {band:#?}");
                // What shows is its first lines, the side labels first.
                assert_eq!(shown.first().is_some_and(|line| *line == HEADER), head > 0);
                assert!(band.iter().any(|line| line.starts_with(" v1  ")), "{band:#?}");
                assert!(band.iter().any(|line| line.starts_with(" v2  ")), "{band:#?}");
            });
        }
    }

    /// #354: a run with no request draws the bars and no column header, and
    /// its finish prints none.
    #[test]
    fn a_run_with_no_request_draws_no_column_header() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 24);
        live.begin(&plan_with_picks(0));
        live.tick();
        let band = band_lines(&live);
        assert_eq!(band.len(), 3, "{band:#?}");
        assert_eq!(band[0], "");
        assert!(band[1].starts_with(" v1  ") && band[2].starts_with(" v2  "), "{band:#?}");
        live.finish(&report(Vec::new(), false, Vec::new()), FileNote::None);
        let end = last_band(live.out);
        assert!(end.starts_with("\r\n  OK   0 requests · "), "{end:?}");
    }

    /// #354: requests in folders at different depths have their cells in
    /// one column, in the band and printed for good, and the column
    /// header's values stand over them.
    #[test]
    fn rows_at_every_depth_stand_under_the_column_header() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 24);
        let request = |depth: usize, index: usize| Line::Request {
            depth,
            index,
            method: Some(Method::Get),
            name: name(index),
        };
        let mut plan = plan(3, 3);
        plan.lines = vec![
            Line::Space { name: "main".into() },
            request(1, 0),
            Line::Folder { depth: 1, name: "accounts".into() },
            request(2, 1),
            Line::Folder { depth: 2, name: "deep".into() },
            request(3, 2),
        ];
        live.begin(&plan);
        let header = "                  env  v1             │ v2";
        let mut band_rows = 0;
        let results = drive(&mut live, 3, 1, &mut |live| {
            assert_eq!(band_lines(live)[0], header);
            for line in last_band(live.out).split("\r\n").filter(|line| line.contains('│')) {
                assert_eq!(divider(line), divider(header), "{line:?}");
                band_rows += 1;
            }
        });
        assert!(band_rows > 0);
        live.finish(&report(results, false, Vec::new()), FileNote::None);
        let rows: Vec<&String> = live.finals.iter().filter(|line| line.contains('│')).collect();
        assert_eq!(rows.len(), 3, "{:#?}", live.finals);
        for row in rows {
            assert_eq!(divider(row), divider(header), "{row:?}");
        }
    }

    /// #354: on a narrow terminal a column header line is cut to the width
    /// from side B's value, and never wraps. At 55 columns both sides'
    /// cells still show, the names narrowed for them (#356).
    #[test]
    fn the_column_header_keeps_to_a_narrow_terminal() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 55, 24);
        let mut plan = plan(2, 1);
        let b = "staging-eu-west-green-canary";
        plan.envs = [Some("staging-eu-west-blue".into()), Some(b.into())];
        plan.labels = ["staging-eu-west-blue".into(), b.into()];
        plan.differing = vec![("region".into(), Some("east".into()), Some("west".into()))];
        live.begin(&plan);
        live.tick();
        let band = band_lines(&live);
        assert_eq!(
            band[..2],
            [
                "          env  staging-eu-we… │ staging-eu-west-green-…",
                "       region  east           │ west",
            ],
            "{band:#?}"
        );
        // Then the note for the time column (#355) the rows leave out, and
        // the rows: nothing more of the column header follows.
        assert_eq!(band[2], "hidden for width: speed", "{band:#?}");
        assert!(band[3].starts_with("  · GET "), "{band:#?}");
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
        // The space line is final; the column header, four rows, then the
        // rest as one line.
        assert_eq!(band_lines(&live)[0], HEADER);
        assert!(band.contains("… 36 more"), "{band:?}");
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

    /// Review Focus 5: every line is one line on a terminal 30 columns wide:
    /// nothing wider than the columns is drawn in the band, nor printed for
    /// good in the list (#356).
    #[test]
    fn band_lines_fit_a_narrow_terminal() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 30, 24);
        live.begin(&plan(5, 3));
        let mut checked = 0;
        let results = drive(&mut live, 5, 2, &mut |live| {
            let band = last_band(live.out);
            let lines: Vec<&str> = band.split("\r\n").collect();
            let lines = &lines[..lines.len() - 1];
            assert!(lines.len() >= live.drawn);
            for line in lines {
                assert!(cells(line) <= 30, "{line:?}");
            }
            assert!(lines.iter().any(|l| l.starts_with(" v1  ")), "{band:?}");
            checked += 1;
        });
        assert!(checked > 0);
        live.finish(&report(results, false, Vec::new()), FileNote::None);
        each_line_once(&live.finals, 5);
        for line in &live.finals {
            assert!(cells(line) <= 30, "{line:?}");
        }
    }

    /// #355, #356: on a terminal too narrow for a row with the time column,
    /// rows with names this short leave it out and keep their name and
    /// `match`, in the band
    /// and printed for good alike. The width that holds it is a row's that
    /// ends in `differs`, two columns wider than one that ends in `match`.
    #[test]
    fn a_narrow_terminal_leaves_out_the_time_column() {
        let wide = matched_row(1);
        let narrow = "  ✓ GET    req-01  ✓ 200  120 ms  │ ✓ 200  120 ms   match";
        let full = cells(&wide) + 2;
        for (cols, shown) in [(full, wide.as_str()), (full - 1, narrow)] {
            let mut out = Vec::new();
            let mut live = live(&mut out, false, cols as u16, 24);
            live.begin(&plan(2, 2));
            land(&mut live, Side::A, 0);
            land(&mut live, Side::A, 1);
            // Request 1 is done, behind request 0, still going on side B.
            land(&mut live, Side::B, 1);
            let band = band_lines(&live);
            assert!(band.iter().any(|line| line == shown), "{cols}: {band:#?}");
            land(&mut live, Side::B, 0);
            assert_eq!(live.finals[2], shown, "{cols}");
        }
    }

    /// #356 round 2: on an 80-column terminal, requests a folder deep with
    /// names of 15 to 20 characters keep the time column and have their
    /// names cut with `…` instead; a name that fits stays whole, and no
    /// note says anything is hidden. With `--brief` or without.
    #[test]
    fn long_names_shrink_before_the_time_column_goes() {
        let names =
            ["Update user profile", "Delete user account", "List orders", "Get user by email"];
        for brief in [false, true] {
            let mut plan = ComparePlan { brief, ..plan(names.len(), 1) };
            for (line, name) in plan.lines.iter_mut().skip(1).zip(names) {
                if let Line::Request { name: text, .. } = line {
                    *text = name.into();
                }
            }
            let results = (0..names.len()).map(matched).collect();
            let (finals, text) = run_plan(&plan, 80, results);
            let row = |name: &str| {
                format!(
                    "  ✓ GET    {name:<13}  ✓ 200  120 ms  │ ✓ 200  120 ms   equal         match"
                )
            };
            assert_eq!(
                finals,
                [
                    "main".to_string(),
                    row("Update user…"),
                    row("Delete user…"),
                    row("List orders"),
                    row("Get user by…"),
                ],
                "{brief}"
            );
            let end = last_band(text.as_bytes());
            assert!(!end.contains("hidden for width"), "{brief}: {end:?}");
        }
    }

    /// §11: the finish is the totals line, then each side's time over the
    /// requests that passed their checks on both sides, then side B's
    /// against side A's (#355), then what became of `-o`'s file and the
    /// warnings.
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
                 v2 36.15 s  (2 requests that passed their checks on both sides)\r\n        \
                 v2 2.53× slower than v1 overall · equal on 2 requests\r\n\
                 written to /tmp/r.txt\n\nwarnings\n  a warning\n"
            ),
            "{text:?}"
        );
    }

    /// #355: with `none` the finish has no line for the times, nor with no
    /// request compared; the rows have no time column.
    #[test]
    fn the_finish_without_a_speed_line() {
        let finish = |speed: Speed, results: Vec<CompareResult>| {
            let mut out = Vec::new();
            let mut live = live(&mut out, false, 80, 24);
            live.begin(&ComparePlan { speed, ..plan(results.len(), 1) });
            let n = results.len();
            drive(&mut live, n, 0, &mut |_| {});
            let mut report = report(results, false, Vec::new());
            report.speed = speed;
            live.finish(&report, FileNote::None);
            let finals = live.finals.clone();
            drop(live);
            (finals, String::from_utf8(out).unwrap())
        };
        let (finals, text) = finish(Speed::Off, vec![matched(0)]);
        assert_eq!(finals[1], "  ✓ GET    req-00  ✓ 200  120 ms  │ ✓ 200  120 ms   match");
        assert!(!text.contains("overall"), "{text:?}");
        let (_, text) = finish(Speed::Both, vec![matched(0)]);
        assert!(
            text.contains("\r\n        v2 and v1 equal overall · equal on 1 request\r\n"),
            "{text:?}"
        );
        let (_, text) = finish(Speed::Both, Vec::new());
        assert!(!text.contains("overall"), "{text:?}");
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
        // The time column is blank, its width kept (#355).
        let blank = " ".repeat(14);
        assert_eq!(
            finals[2],
            format!("  – GET    req-01  ✓ 200  120 ms  │ –             {blank}  skipped")
        );
        assert_eq!(
            finals[3],
            format!("  – GET    req-02  –              │ –             {blank}  skipped")
        );
        let text = String::from_utf8(out).unwrap();
        // #354: the column header is under the skipped rows.
        assert!(text.contains(&format!("skipped\r\n{HEADER}\r\n\r\n  CANCELLED ")), "{text:?}");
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
        run_at(brief, cols, results, Speed::Factor)
    }

    /// [`run_of`] with the time column (#355) as `speed` says.
    fn run_at(
        brief: bool,
        cols: u16,
        results: Vec<CompareResult>,
        speed: Speed,
    ) -> (Vec<String>, String) {
        let mut plan = ComparePlan { brief, speed, ..plan(results.len(), 1) };
        // A file that can't be read has no method on its line either.
        for (line, result) in plan.lines.iter_mut().skip(1).zip(&results) {
            if let Line::Request { method, .. } = line {
                *method = result.method;
            }
        }
        run_plan(&plan, cols, results)
    }

    /// [`run_of`] for `plan`, whose requests are `results` in order.
    fn run_plan(
        plan: &ComparePlan,
        cols: u16,
        results: Vec<CompareResult>,
    ) -> (Vec<String>, String) {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, cols, 24);
        live.begin(plan);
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
                "  ✗ GET    req-00  ✓ 200  120 ms  │ ✓ 200  120 ms   equal         differs  5 fields",
                "      body differs at .v (and 4 more)",
                "  ✗ GET    req-01  ✗ 404  120 ms  │ ✗ 404  120 ms                 match",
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
                "  ✗ GET    req-00  ✓ 200  120 ms  │ ✓ 200  120 ms   equal         differs  5 fields",
                "  ✗ GET    req-01  ✗ 404  120 ms  │ ✗ 404  120 ms                 match",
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

    /// Task #353 (T11) with #354's column header: the header is drawn for
    /// the rows' narrowed lead, so its `│` stays over theirs on a terminal
    /// too narrow for the names, with `--brief` or without (#356).
    #[test]
    fn the_column_header_stays_over_the_narrowed_rows() {
        for brief in [false, true] {
            for cols in [56, 60, 70, 80, 120] {
                let mut out = Vec::new();
                let mut live = live(&mut out, false, cols, 24);
                live.begin(&ComparePlan { brief, ..plan(3, 1) });
                // The `│`'s column.
                let bar = |segs: &[Seg]| {
                    let line = paint(segs, false);
                    line.find('│').map(|at| cells(&line[..at]))
                };
                let layout = live.layout(usize::from(cols));
                let head = live.columns(layout);
                assert!(!head.is_empty(), "{brief} {cols}");
                let row = live.row(1, layout, Instant::now());
                assert_eq!(bar(&head[0]), bar(&row), "{brief} {cols}");
            }
        }
    }

    /// Task #353 (T3a, T11): with `--brief` a row printed for good never
    /// wraps, and the rows' columns line up. On a terminal too narrow, a
    /// row gives up its description, then every row's name is shortened
    /// alike, then side B's cells are left out. With no time column (#355):
    /// the one that goes first is in [`rows_line_up_at_every_width`].
    /// Without `--brief` the rows are the same (#356), and the lines under
    /// them follow whole.
    #[test]
    fn brief_rows_are_a_table_on_a_narrow_terminal() {
        let run_of = |brief, cols, results| run_at(brief, cols, results, Speed::Off);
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
        // Narrower than the floor and both sides' cells: side B's are left
        // out, and the names have their room back.
        let (finals, text) = run_of(true, 50, troubled());
        assert_eq!(
            finals[1..],
            [
                "  ✗ GET    req-00  ✓ 200  120 ms   differs  5 fie…",
                "  ✗ GET    req-01  ✗ 404  120 ms   match",
                "  ✗ GET    req-02  ✓ 200  120 ms ",
                "  !        req-03  main/req-03.toml: TOML parse e…",
            ]
        );
        let end = last_band(text.as_bytes());
        let head = format!("{}env  v1\r\nhidden for width: v2\r\n\r\n", " ".repeat(14));
        assert!(end.starts_with(&head), "{end:?}");
        let (finals, _) = run_of(true, 40, troubled());
        assert_eq!(
            finals[1..],
            [
                "  ✗ GET    req…  ✓ 200  120 ms   differs",
                "  ✗ GET    req…  ✗ 404  120 ms   match",
                "  ✗ GET    req…  ✓ 200  120 ms ",
                "  !        req…  main/req-03.toml: TOML…",
            ]
        );
        // Without it the rows are the same at every width, and the lines
        // under them follow whole: they are text, not columns. A broken
        // file's row cut short has its message's first line under it too.
        let message = "main/req-03.toml: TOML parse error";
        for cols in 20..=100 {
            let (brief, _) = run_of(true, cols, troubled());
            let (full, _) = run_of(false, cols, troubled());
            let first = format!("      {message}");
            let mut under = vec![
                "      body differs at .v (and 4 more)",
                "      v1: check failed: status 404, expected 200",
                "      v2: check failed: status 404, expected 200",
                "      v2: connection refused",
            ];
            if !brief[4].ends_with(message) {
                under.push(&first);
            }
            under.push("      at line 1");
            let (lines_under, rows): (Vec<String>, Vec<String>) =
                full.into_iter().partition(|line| under.contains(&line.as_str()));
            assert_eq!(rows, brief, "{cols}");
            assert_eq!(lines_under, under, "{cols}");
        }
        // The row that was whole at 56 columns is cut at 50.
        let (full, _) = run_of(false, 56, troubled());
        assert_eq!(
            full[full.len() - 2..],
            ["  !        re…  main/req-03.toml: TOML parse error", "      at line 1"]
        );
        let (full, _) = run_of(false, 50, troubled());
        assert_eq!(
            full[full.len() - 3..],
            [
                "  !        req-03  main/req-03.toml: TOML parse e…",
                "      main/req-03.toml: TOML parse error",
                "      at line 1",
            ]
        );
    }

    /// Requests at three depths, an `OPTIONS` one among them, two differing
    /// and two matching: a [`plan`] with `--brief` and no time column
    /// (#355), and their results.
    fn deep_run() -> (ComparePlan, Vec<CompareResult>) {
        deep_run_at(Speed::Off)
    }

    /// [`deep_run`] with the time column as `speed` says.
    fn deep_run_at(speed: Speed) -> (ComparePlan, Vec<CompareResult>) {
        let request = |depth: usize, index: usize, method: Method| Line::Request {
            depth,
            index,
            method: Some(method),
            name: name(index),
        };
        let lines = vec![
            Line::Space { name: "main".into() },
            request(1, 0, Method::Get),
            Line::Folder { depth: 1, name: "accounts".into() },
            request(2, 1, Method::Options),
            request(2, 2, Method::Get),
            Line::Folder { depth: 2, name: "admin".into() },
            request(3, 3, Method::Get),
        ];
        let plan = ComparePlan { lines, brief: true, speed, ..plan(4, 1) };
        (plan, vec![differing(0), matched(1), matched(2), differing(3)])
    }

    /// The display column `pat` starts in, in `line`.
    fn column_of(line: &str, pat: &str) -> Option<usize> {
        line.find(pat).map(|at| cells(&line[..at]))
    }

    /// The lines a [`differing`] request at `depth` has under its row.
    fn differing_under(depth: usize) -> Vec<String> {
        let indent = " ".repeat(depth * 2 + 4);
        ["status", "header x-a", "body"].map(|what| format!("{indent}{what} differs")).into()
    }

    /// Task #353 (T11), review round 3: with `--brief`, rows at three
    /// depths and an `OPTIONS` row line up at every width from 20 to 100,
    /// for each time column (#355): each is one line no wider than the
    /// terminal; side A's cells, the `│` and side B's cells, the time
    /// column, and `match`/`differs`, are each in one column on every row
    /// that has them; the column header the finish prints stands over
    /// them; with names this short the time column goes before any is
    /// shortened (#356 round 2: longer ones are shortened first); and the
    /// note is there exactly when a column is left out, naming it. Without
    /// `--brief` (#356) the rows and the column header are the same at
    /// every width, and each row that differs has its lines under it,
    /// whole.
    #[test]
    fn rows_line_up_at_every_width() {
        for speed in Speed::ALL {
            let (plan, results) = deep_run_at(speed);
            let full = ComparePlan { brief: false, ..deep_run_at(speed).0 };
            for cols in 20..=100u16 {
                let at = format!("{speed:?} at {cols}");
                let (finals, text) = run_plan(&plan, cols, results.clone());
                let (with_under, full_text) = run_plan(&full, cols, results.clone());
                let mut expected = finals.clone();
                // Request 3 is the last line, request 0 the second.
                expected.extend(differing_under(3));
                expected.splice(2..2, differing_under(1));
                assert_eq!(with_under, expected, "{at}");
                assert_eq!(last_band(full_text.as_bytes()), last_band(text.as_bytes()), "{at}");
                let width = usize::from(cols);
                assert_eq!(finals.len(), 7, "{at}: {finals:#?}");
                for line in &finals {
                    assert!(cells(line) <= width, "{at}: {line:?}");
                }
                let rows: Vec<&String> = finals
                    .iter()
                    .filter(|l| l.contains(" GET ") || l.contains(" OPTIONS "))
                    .collect();
                assert_eq!(rows.len(), 4, "{at}: {finals:#?}");
                // Each column's place, on every row that shows it. Both
                // sides take 120 ms: the time column says `equal`, or
                // `0 ms` at `diff`.
                let pats = ["✓ 200", "│", "equal", "  0 ms", "match", "differs"];
                let mut places: Vec<(&str, usize)> = Vec::new();
                for row in &rows {
                    for pat in pats {
                        if let Some(at) = column_of(row, pat) {
                            places.push((pat, at));
                        }
                    }
                }
                let place = |pat: &str| -> Option<usize> {
                    let mut place = places.iter().filter(|(p, _)| *p == pat).map(|(_, at)| *at);
                    let first = place.next();
                    assert!(place.all(|other| Some(other) == first), "{at} {pat}: {finals:#?}");
                    first
                };
                let [a, divider, equal, zero, matched, differs] = pats.map(place);
                if let (Some(matched), Some(differs)) = (matched, differs) {
                    assert_eq!(matched, differs, "{at}: {finals:#?}");
                }
                let time = equal.or(zero);
                let timed = speed != Speed::Off;
                // Every name, this short, whole while the time column is
                // drawn.
                if time.is_some() {
                    assert!(rows.iter().all(|row| row.contains("req-0")), "{at}: {finals:#?}");
                }
                // The column header the finish prints.
                let end = last_band(text.as_bytes());
                let head: Vec<&str> =
                    end.split("\r\n").take_while(|line| !line.is_empty()).collect();
                let note = head.iter().find(|line| line.starts_with("hidden for width: "));
                let hidden = divider.is_none() || (timed && time.is_none());
                assert_eq!(note.is_some(), hidden, "{at}: {head:#?} {finals:#?}");
                if let Some(note) = note.filter(|note| !note.ends_with('…')) {
                    let speed_named = note.ends_with("speed");
                    assert_eq!(speed_named, timed && time.is_none(), "{at}: {note:?}");
                }
                if let Some(divider) = divider {
                    assert_eq!(column_of(head[0], "│"), Some(divider), "{at}: {head:#?}");
                    assert_eq!(head.len(), 1 + usize::from(note.is_some()), "{at}: {head:#?}");
                }
                if let Some(a) = a {
                    assert_eq!(column_of(head[0], "v1"), Some(a), "{at}: {head:#?} {finals:#?}");
                }
            }
        }
        // With names this short the time column goes first: a column short
        // of what a row with it and its whole name needs, the names are
        // whole and it is gone.
        let (factor, results) = deep_run_at(Speed::Factor);
        let (finals, _) = run_plan(&factor, 77, results.clone());
        assert_eq!(
            finals[1],
            "  ✗ GET    req-00      ✓ 200  120 ms  │ ✓ 200  120 ms   equal         differs"
        );
        let (finals, text) = run_plan(&factor, 76, results.clone());
        assert_eq!(
            finals[1],
            "  ✗ GET    req-00      ✓ 200  120 ms  │ ✓ 200  120 ms   differs  status, 1…"
        );
        let end = last_band(text.as_bytes());
        let head = format!(
            "{}env  v1             │ v2\r\nhidden for width: speed\r\n\r\n",
            " ".repeat(18)
        );
        assert!(end.starts_with(&head), "{end:?}");
        // At the floor: neither the deepest row nor the `OPTIONS` row has a
        // name left, and both sides' cells still line up.
        let (plan, results) = deep_run();
        let (finals, _) = run_plan(&plan, 57, results.clone());
        assert_eq!(
            finals,
            [
                "main",
                "  ✗ GET    req…  ✓ 200  120 ms  │ ✓ 200  120 ms   differs",
                "  accounts/",
                "    ✓ OPTIONS    ✓ 200  120 ms  │ ✓ 200  120 ms   match",
                "    ✓ GET    r…  ✓ 200  120 ms  │ ✓ 200  120 ms   match",
                "    admin/",
                "      ✗ GET      ✓ 200  120 ms  │ ✓ 200  120 ms   differs",
            ]
        );
        // A column narrower: side B's cells go, and the names come back.
        let (finals, text) = run_plan(&plan, 56, results.clone());
        assert_eq!(
            finals[1..],
            [
                "  ✗ GET    req-00      ✓ 200  120 ms   differs  status,…",
                "  accounts/",
                "    ✓ OPTIONS req-01   ✓ 200  120 ms   match",
                "    ✓ GET    req-02    ✓ 200  120 ms   match",
                "    admin/",
                "      ✗ GET    req-03  ✓ 200  120 ms   differs  status,…",
            ]
        );
        let end = last_band(text.as_bytes());
        let head = format!("{}env  v1\r\nhidden for width: v2\r\n\r\n", " ".repeat(18));
        assert!(end.starts_with(&head), "{end:?}");
        // Neither side's cells: no column header line but the note.
        let (finals, text) = run_plan(&plan, 30, results.clone());
        assert_eq!(finals[1], "  ✗ GET    req-00      differs");
        let end = last_band(text.as_bytes());
        assert!(end.starts_with("hidden for width: v1, v2\r\n\r\n"), "{end:?}");
        // Too narrow even for that: every row cut at its edge, at the floor.
        let (finals, _) = run_plan(&plan, 20, results);
        assert_eq!(finals[1], "  ✗ GET    req…  dif");
        assert_eq!(finals[6], "      ✗ GET      dif");
    }

    /// #356: a finished row in the band, behind one still going, is the
    /// line it prints for good, at every width, with `--brief` or without,
    /// for each time column: nothing shifts when it is printed.
    #[test]
    fn a_finished_row_prints_as_the_band_drew_it() {
        for brief in [false, true] {
            for speed in Speed::ALL {
                let (plan, results) = deep_run_at(speed);
                let plan = ComparePlan { brief, ..plan };
                for cols in 20..=100u16 {
                    let at = format!("{brief} {speed:?} at {cols}");
                    let mut out = Vec::new();
                    let mut live = live(&mut out, false, cols, 24);
                    live.begin(&plan);
                    for (index, result) in results.iter().enumerate() {
                        live.started(Side::A, index);
                        live.landed(Side::A, index, &result.sides[0]);
                    }
                    // Requests 1 to 3 finish behind request 0, still going.
                    for index in (1..4).rev() {
                        live.started(Side::B, index);
                        live.landed(Side::B, index, &results[index].sides[1]);
                        live.finished(index, &results[index]);
                    }
                    live.started(Side::B, 0);
                    live.tick();
                    let band = band_lines(&live);
                    // The list: the six lines over the blank line.
                    let blank = band.iter().rposition(String::is_empty).expect(&at);
                    let drawn = band[blank - 6..blank].to_vec();
                    live.landed(Side::B, 0, &results[0].sides[1]);
                    live.finished(0, &results[0]);
                    let under = [differing_under(1), differing_under(3)].concat();
                    let printed: Vec<String> = live
                        .finals
                        .iter()
                        .skip(1)
                        .filter(|line| !under.contains(line))
                        .cloned()
                        .collect();
                    assert_eq!(printed.len(), 6, "{at}: {:#?}", live.finals);
                    // Request 0's row, still going in the band, is not
                    // compared; the rest are, line for line.
                    assert_eq!(printed[1..], drawn[1..], "{at}");
                }
            }
        }
    }

    /// Task #353 (T11): the band's column header, and its note, follow the
    /// rows' layout while the run goes, not only at the finish.
    #[test]
    fn the_band_says_what_is_hidden() {
        let (plan, _) = deep_run();
        let (factor, _) = deep_run_at(Speed::Factor);
        for (plan, cols, note) in [
            (&plan, 70, None),
            (&plan, 56, Some("hidden for width: v2")),
            (&plan, 30, Some("hidden for width: v1, v2")),
            (&factor, 77, None),
            (&factor, 76, Some("hidden for width: speed")),
            (&factor, 56, Some("hidden for width: v2, speed")),
        ] {
            let mut out = Vec::new();
            let mut live = live(&mut out, false, cols, 24);
            live.begin(plan);
            live.tick();
            let band = band_lines(&live);
            let shown = band.iter().find(|line| line.starts_with("hidden for width"));
            assert_eq!(shown.map(String::as_str), note, "{cols}: {band:#?}");
        }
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
