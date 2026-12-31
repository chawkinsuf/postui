//! The compare live view (suite compare spec 2026-12-20 §11): the list drawn
//! at a terminal as both sides go, as the ordinary live view draws it
//! (`super::super::live`): final lines print once and scroll away, the band
//! under them is redrawn in place, and under the band a progress bar a side.
//! [`CompareBoard`] says which lines are which, [`paint`](super::paint)
//! makes them text. It never holds a side back: the band is cut to the
//! screen, the rows that don't fit standing as `… N more`, so the screen
//! stays with the slower side while the faster one runs ahead. A column
//! header saying which side has which settings is printed once at the top
//! of the table, and once it has scrolled off the screen a copy heads the
//! band, a blank line each side of it (#358). Its `│` is in the column of the
//! rows' drawn with it (#361).

use super::super::SuiteResult;
use super::super::live::{FileNote, after_totals, put, wipe};
use super::super::outline::Line;
use super::super::paint::{Badge, Seg, Tone, fit, paint, printable, totals, width};
use super::board::CompareBoard;
use super::paint::{Layout, bar, floor, head_lines, header, heads, lead, row, total_row, under};
use super::{
    ComparePlan, CompareReport, CompareResult, CompareWatch, Details, Reported, Speed, at,
};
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
    /// The rows' lead ([`lead`]): where every row's cells start.
    lead: usize,
    /// The narrowest the lead gets on a narrow terminal ([`floor`]).
    floor: usize,
    /// What the column header lists ([`heads`]): at the top of the table,
    /// and the copy at the head of the band, drawn for the terminal's
    /// width ([`columns`](Self::columns)).
    heads: Vec<(String, [String; 2])>,
    /// The screen rows from the first line of the column header at the top
    /// of the table through the last line printed for good, at least as
    /// many as they took: a line that wraps counted at the most rows a
    /// terminal could take for it (#358, H4).
    below_head: usize,
    /// The widest the terminal has been since `begin`, in columns.
    widest: usize,
    /// The column header at the top may have scrolled off the screen, or its
    /// `│` is not in the rows' column any more: a copy heads the band for
    /// the rest of the run. It is never cleared.
    head_off: bool,
    /// What the rows' time column shows (#355).
    speed: Speed,
    total: usize,
    /// What a row printed for good has under it (#370).
    details: Details,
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
            below_head: 0,
            widest: 0,
            head_off: false,
            speed: Speed::default(),
            total: 0,
            details: Details::default(),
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
    /// line still in the band prints for good, then the total row
    /// ([`total_row`]), the totals line, what became of `-o`'s file, the
    /// warnings, and the cursor comes back (§11).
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
        self.redraw(Some((report, &end)));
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

    /// How the rows are laid out on a terminal `cols` wide, the band's and
    /// the rows printed for good alike, whatever goes under them
    /// ([`Layout::fit`]): on one too narrow the rows still line up, the
    /// time column (#355) the first column to go once the names are
    /// shortened to a minimum (task #353, T11; #356). Where the terminal
    /// has columns to spare, the rows' cells move a little right for a long
    /// value in the column header, which takes its `│`'s column from here
    /// ([`Layout::shifted`], #361).
    fn layout(&self, cols: usize) -> Layout {
        let layout = Layout::fit(cols, self.lead, self.floor, self.speed);
        layout.shifted(&self.heads, cols, self.details)
    }

    /// The column header's lines on a terminal `cols` wide, over rows of
    /// `layout`; a line still to be cut at the edge when even the
    /// gaps don't fit.
    fn columns(&self, layout: Layout, cols: usize) -> Vec<Vec<Seg>> {
        head_lines(&self.heads, layout, &self.labels, cols)
    }

    /// Wipes the band, prints the lines that just became final, then draws
    /// the band again. When the run is over `end` is its report and the
    /// totals line, and the total row, laid out as the rows are (#363), and
    /// that line take the band's place, a blank line over each.
    ///
    /// Each list line is laid out and fitted to the terminal's
    /// width as a band line is, so a row does not shift when it prints for
    /// good and the list stays a table, a line a request (task #353, T3a,
    /// T11; #356): a line that wrapped would break it. The layout has set
    /// the names and the columns by then, so the fit takes only a
    /// description, a broken file's message or the row's end. What is cut
    /// stays cut once printed. The lines `--details` puts under a row
    /// follow it whole: they are text, not columns, and wrap. A broken
    /// file's row that was cut has its whole message under it, the first
    /// line too, so the message is printed whole somewhere.
    ///
    /// The band has a copy of the column header at its head once the one
    /// at the top of the table may be off the screen (#358, H4): once the
    /// rows from its first line through the band could be more than the
    /// terminal holds over the cursor's line, or the terminal is narrower
    /// than a width lines were printed at. It has one too once a wider
    /// terminal has moved the rows' `│` (#361). Where on the screen the run
    /// began doesn't change that: until the output reaches the bottom
    /// nothing has scrolled, and after it the header's row is the screen's
    /// height less that count. The view can't see how a terminal draws, so
    /// it counts the most rows a line under a row could take, and the copy
    /// may come while the header at the top is still on the screen.
    fn redraw(&mut self, end: Option<(&CompareReport, &[Seg])>) {
        let mut buf = Vec::new();
        wipe(&mut buf, self.drawn);
        let now = Instant::now();
        let (cols, rows) = (self.size)();
        let (cols, rows) = (usize::from(cols), usize::from(rows));
        let layout = self.layout(cols);
        // Narrower than a width something was printed at, the terminal may
        // have wrapped those lines onto more rows than were counted. Wider,
        // it can have the rows' `│` in another column than the header at
        // the top has it (#361).
        if cols < self.widest || layout.bar() != self.layout(self.widest).bar() {
            self.head_off = true;
        }
        self.widest = self.widest.max(cols);
        for at in self.board.take_final() {
            let mut segs = self.row(at, layout, now);
            let cut = width(&segs) > cols;
            fit(&mut segs, cols);
            let mut lines = vec![segs];
            if self.details != Details::None
                && let Line::Request { index, depth, .. } = &self.board.lines()[at]
                && let Some(done) = self.board.done(*index)
            {
                lines.extend(under(done, &self.labels, *depth, cut));
            }
            for (n, segs) in lines.into_iter().enumerate() {
                let text = paint(&segs, false);
                // The row is fitted to the width: one screen row, as the
                // band counts each of its lines (spec §11, H4, the review
                // round 5 note). A line under it wraps.
                self.below_head += if n == 0 { 1 } else { screen_rows(&text, cols) };
                put(&mut buf, &paint(&segs, self.color));
                #[cfg(test)]
                self.finals.push(text);
            }
        }
        self.drawn = match end {
            Some((report, line)) => {
                // The copy goes with the band: the table's column header is
                // the one at its top (#358, H6).
                let (requests, sums) = report.compared();
                if let Some(total) = total_row(sums, requests, self.total, layout) {
                    put(&mut buf, "");
                    put(&mut buf, &paint(&total, self.color));
                }
                put(&mut buf, "");
                put(&mut buf, &paint(line, self.color));
                0
            }
            None => {
                let mut band = self.band(layout, cols, rows, now);
                if !self.head_off && self.below_head + band.len() > rows.saturating_sub(1) {
                    self.head_off = true;
                    band = self.band(layout, cols, rows, now);
                }
                for line in &band {
                    put(&mut buf, line);
                }
                band.len()
            }
        };
        self.write(&buf);
    }

    /// The band's lines, each fitted to the terminal's width: never more
    /// than the terminal is high less one, or the next redraw couldn't
    /// reach its top. Once the column header at the top of the table is off
    /// the screen, a copy heads it, a blank line over it and one under it
    /// (#358, H3). On a terminal too short for it all the copy's blank lines
    /// give way first, then its lines from the last, then the band's blank
    /// line, then `… N more`, then band lines from the bottom; the bars
    /// stay, and one band line is always drawn (§11). The terminal is
    /// `cols` by `rows`, and the rows are laid out as `layout`.
    fn band(&self, layout: Layout, cols: usize, rows: usize, now: Instant) -> Vec<String> {
        let fitted = |mut segs: Vec<Seg>| {
            fit(&mut segs, cols);
            paint(&segs, self.color)
        };
        let room = rows.saturating_sub(1).max(1);
        // The copy takes the lines the terminal has past a row, `… N more`,
        // the blank line and the bars (#354's rule): its blank lines only
        // when there is room for them and all its lines.
        let columns = if self.head_off { self.columns(layout, cols) } else { Vec::new() };
        let spare = room.saturating_sub(5);
        let spaced = !columns.is_empty() && spare >= columns.len() + 2;
        let head = columns.len().min(spare);
        let under_head = room - head - if spaced { 2 } else { 0 };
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
        let mut lines: Vec<String> = Vec::new();
        if spaced {
            lines.push(String::new());
        }
        lines.extend(columns.into_iter().take(head).map(fitted));
        if spaced {
            lines.push(String::new());
        }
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
        lines
    }

    /// Writes `buf` out in one go. The view has nowhere to report a failed
    /// write to the terminal, so it carries on; the run's result stands.
    fn write(&mut self, buf: &[u8]) {
        let _ = self.out.write_all(buf);
        let _ = self.out.flush();
    }
}

/// The most screen rows `text`, unpainted, can take on a terminal `cols`
/// wide, where it wraps: one at least, for an empty line. Terminals differ
/// on how wide they draw much of Unicode (a ZWJ family, a flag, an emoji
/// with VS16, an East Asian ambiguous character), so each character past
/// ASCII is counted two columns, the most a terminal draws one, and an
/// ASCII one a column, as every terminal draws it. One that doesn't fit in
/// what is left of a row starts the next, as a terminal puts a wide one
/// that would straddle the last column. `text` is a line painted from
/// [`Seg`]s, whose text [`Seg::new`] made [`printable`]: it holds no tab or
/// other control character.
fn screen_rows(text: &str, cols: usize) -> usize {
    let (mut rows, mut col) = (1, 0);
    for c in text.chars() {
        let w = if c.is_ascii() { 1 } else { 2 };
        if col > 0 && col + w > cols {
            rows += 1;
            col = 0;
        }
        col += w;
    }
    rows
}

impl<W: Write> CompareWatch for CompareLive<W> {
    /// The header and a blank line, then the column header at the top of
    /// the table (#358, H1), cut to the width as a band line is, and the
    /// cursor hidden for the run.
    fn begin(&mut self, plan: &ComparePlan) {
        self.board = CompareBoard::new(plan.lines.clone());
        self.lead = lead(&plan.lines);
        self.floor = floor(&plan.lines);
        self.heads = heads(plan);
        self.labels = plan.labels.clone();
        self.speed = plan.speed;
        self.total = plan.total;
        self.details = plan.details;
        self.began = Instant::now();
        let mut buf = Vec::new();
        put(&mut buf, &paint(&header(plan), self.color));
        put(&mut buf, "");
        let cols = usize::from((self.size)().0);
        self.widest = cols;
        for mut line in self.columns(self.layout(cols), cols) {
            fit(&mut line, cols);
            put(&mut buf, &paint(&line, self.color));
            self.below_head += 1;
        }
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
    use crate::http::Failure;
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
            named: false,
            strictness: Strictness::Exact,
            speed: Speed::Factor,
            jobs,
            differing: Vec::new(),
            one_side_vars: Vec::new(),
            changed: Vec::new(),
            lines: std::iter::once(Line::Space { slug: "main".into(), name: "main".into() })
                .chain(requests)
                .collect(),
            total: n,
            details: Details::Summary,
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

    /// Request `index`, both sides `ok` and matching.
    fn matched(index: usize) -> CompareResult {
        CompareResult {
            request: format!("main/{}", name(index)),
            method: Some(Method::Get),
            sides: [ok(index), ok(index)],
            comparison: Some(Shown::default()),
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
            named: false,
            jobs: 1,
            totals: totals_of(&results, 0),
            results,
            warnings,
            output_file: None,
            labels: ["v1".into(), "v2".into()],
            details: Details::Summary,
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
        // The header line, a blank line and the column header at the top
        // of the table (#358).
        assert!(
            text.starts_with(&format!(
                "postui suite  env v1 ↔ v2  space all  compare exact · 3 requests · 3 at a time \
                 each side\r\n\r\n{HEADER}\r\n\x1b[?25l"
            )),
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

    /// The column header of [`plan`]'s run: `v1` and `v2`, its `│` in the
    /// rows' column (#361).
    const HEADER: &str = "  env                          v1 │ v2";

    /// The same over rows with no `│`, side B's cells left out.
    const OWN_HEADER: &str = "  env  v1 │ v2";

    /// [`HEADER`] for rows whose lead is `lead`.
    fn header_over(lead: usize) -> String {
        format!("  env{:>1$} │ v2", "v1", lead + 14)
    }

    /// The lines of the band last drawn.
    fn band_lines(live: &CompareLive<&mut Vec<u8>>) -> Vec<String> {
        let band = last_band(live.out);
        let lines: Vec<&str> = band.split("\r\n").collect();
        let lines = &lines[..lines.len() - 1];
        lines[lines.len() - live.drawn..].iter().map(|line| line.to_string()).collect()
    }

    /// The column header at the top of the table (#358): the lines `begin`
    /// printed after the header line and its blank line.
    fn top(text: &str) -> Vec<String> {
        let after = &text[text.find("\r\n\r\n").expect(text) + 4..];
        let head = &after[..after.find("\x1b[?25l").expect(text)];
        head.split_terminator("\r\n").map(str::to_string).collect()
    }

    /// The screen of a terminal `cols` by `rows` that `out` was written
    /// to, as xterm draws it: the lines on it at the end, without their
    /// trailing blanks. The run starts on the screen's top line, or under
    /// earlier output on its last (`at_bottom`). Only what the view writes
    /// is known: lines, carriage returns, line moves and clears, and the
    /// cursor codes; each character is as wide as [`cells`] says, a wide
    /// one with no room left on its line going on the next, one of no
    /// width left out. So it draws by the character: a ZWJ family of three
    /// is six columns.
    fn screen(out: &[u8], cols: usize, rows: usize, at_bottom: bool) -> Vec<String> {
        let text = String::from_utf8(out.to_vec()).unwrap();
        let earlier = |_| if at_bottom { "earlier output".chars().collect() } else { Vec::new() };
        let mut lines: Vec<Vec<char>> = (0..rows).map(earlier).collect();
        let mut row = if at_bottom { rows - 1 } else { 0 };
        lines[row].clear();
        let mut col = 0;
        // A line feed on the last line scrolls the screen up.
        let feed = |lines: &mut Vec<Vec<char>>, row: &mut usize| {
            if *row + 1 == rows {
                lines.remove(0);
                lines.push(Vec::new());
            } else {
                *row += 1;
            }
        };
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            match c {
                '\r' => col = 0,
                '\n' => feed(&mut lines, &mut row),
                '\x1b' => {
                    assert_eq!(chars.next(), Some('['), "{text:?}");
                    let mut params = String::new();
                    let code = loop {
                        let c = chars.next().unwrap();
                        if c.is_ascii_alphabetic() {
                            break c;
                        }
                        params.push(c);
                    };
                    let n = params.parse::<usize>().unwrap_or(1);
                    match code {
                        'F' => (row, col) = (row.saturating_sub(n), 0),
                        'E' => (row, col) = ((row + n).min(rows - 1), 0),
                        'K' => lines[row].clear(),
                        'l' | 'h' => {}
                        other => panic!("{other}: {text:?}"),
                    }
                }
                c => {
                    // A character past the last column goes on the next line.
                    let w = cells(&c.to_string());
                    if w == 0 {
                        continue;
                    }
                    if col + w > cols {
                        feed(&mut lines, &mut row);
                        col = 0;
                    }
                    let line = &mut lines[row];
                    line.resize(line.len().max(col + w), ' ');
                    line[col] = c;
                    // The second column of a wide one holds nothing.
                    for cell in &mut line[col + 1..col + w] {
                        *cell = '\0';
                    }
                    col += w;
                }
            }
        }
        lines
            .into_iter()
            .map(|line| {
                line.into_iter().filter(|c| *c != '\0').collect::<String>().trim_end().into()
            })
            .collect()
    }

    /// What a [`plan`]-like run on a terminal `cols` by `rows` shows while
    /// it goes, whichever line of the screen it began on: `header`, the
    /// column header's first line, exactly once on the screen. Either the
    /// one at the top of the table is on it and the band has no copy, or
    /// it has scrolled off and the copy heads the band, a blank line each
    /// side, until the finish. Gives whether the copy was drawn.
    fn header_once(live: &CompareLive<&mut Vec<u8>>, header: &str, cols: u16, rows: u16) -> bool {
        header_shown(live, header, cols, rows, true)
    }

    /// [`header_once`], or with `once` false: `header` at least once on the
    /// screen, the copy allowed to come while the one at the top is still
    /// there, as it does where the view can't tell the rows a line takes.
    fn header_shown(
        live: &CompareLive<&mut Vec<u8>>,
        header: &str,
        cols: u16,
        rows: u16,
        once: bool,
    ) -> bool {
        let (cols, rows) = (usize::from(cols), usize::from(rows));
        assert!(live.drawn < rows, "drew {}", live.drawn);
        for at_bottom in [false, true] {
            let shown = screen(live.out, cols, rows, at_bottom);
            let count = shown.iter().filter(|line| *line == header).count();
            if once {
                assert_eq!(count, 1, "{at_bottom}: {shown:#?}");
            } else {
                assert!(count >= 1, "{at_bottom}: {shown:#?}");
            }
        }
        let band = band_lines(live);
        let copy = band.iter().filter(|line| *line == header).count();
        assert_eq!(copy, usize::from(live.head_off), "{band:#?}");
        if live.head_off {
            assert_eq!((band[0].as_str(), band[2].as_str()), ("", ""), "{band:#?}");
            assert_eq!(band[1], header, "{band:#?}");
        }
        let bars = &band[band.len() - 2..];
        assert!(bars[0].starts_with(" v1  ") && bars[1].starts_with(" v2  "), "{band:#?}");
        live.head_off
    }

    /// #358 (H1, H2, H6): the column header is printed once at the top of
    /// the table, over the list's first line. While it is on the screen
    /// the band has none, and the finish prints none: the blank line, the
    /// total row (#363) and the totals follow the last rows.
    #[test]
    fn the_column_header_is_at_the_top_of_the_table() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 24);
        live.begin(&plan(3, 3));
        assert_eq!(top(&String::from_utf8(live.out.clone()).unwrap()), [HEADER]);
        let results = drive(&mut live, 3, 2, &mut |live| {
            assert!(!header_once(live, HEADER, 80, 24));
        });
        live.finish(&report(results, false, Vec::new()), FileNote::None);
        let end = last_band(live.out);
        assert!(end.starts_with("\r\n  total "), "{end:?}");
        assert!(end.contains("equal\r\n\r\n  OK   3 requests · "), "{end:?}");
        let text = String::from_utf8(live.out.clone()).unwrap();
        assert_eq!(text.matches(HEADER).count(), 1, "{text:?}");
        // On the screen: the header over the list, the rows under it.
        let shown = screen(live.out, 80, 24, false);
        let at = shown.iter().position(|line| line == HEADER).expect("the header");
        assert_eq!(shown[at + 1..at + 3], ["main".to_string(), matched_row(0)], "{shown:#?}");
    }

    /// #358 (H3, H4): a list that fits the screen keeps the column header
    /// at its top on the screen, with no copy, to the last row; a list a
    /// row taller pushes it off at once, and the copy heads every band.
    /// The header is on the screen exactly once at every step, wherever
    /// the run began. A list that gets the copy part way through, and
    /// keeps it, is the one with lines under its rows, below.
    #[test]
    fn a_copy_heads_the_band_once_the_top_one_scrolls_off() {
        for (n, rows, first, last) in [
            (3, 24, false, false),
            (18, 24, false, false),
            (19, 24, true, true),
            (40, 24, true, true),
            (40, 12, true, true),
        ] {
            let mut out = Vec::new();
            let mut live = live(&mut out, false, 80, rows);
            live.begin(&plan(n, 3));
            let mut copies: Vec<bool> = Vec::new();
            let results = drive(&mut live, n, 2, &mut |live| {
                copies.push(header_once(live, HEADER, 80, rows));
            });
            assert_eq!((copies[0], *copies.last().unwrap()), (first, last), "{n} {rows}");
            // Once there, it stays.
            let on = copies.iter().position(|copy| *copy).unwrap_or(copies.len());
            assert!(copies[on..].iter().all(|copy| *copy), "{n} {rows}: {copies:?}");
            live.finish(&report(results, false, Vec::new()), FileNote::None);
            each_line_once(&live.finals, n);
            let end = last_band(live.out);
            assert!(end.starts_with("\r\n  total "), "{n}: {end:?}");
            let line = format!("equal\r\n\r\n  OK   {n} requests · ");
            assert!(end.contains(&line), "{n}: {end:?}");
        }
    }

    /// #358 (H4), the case #354's first form missed (its review round 3):
    /// sixteen requests on 24 rows, a list that fits, the first six
    /// differing with three lines under each. What is printed for good
    /// soon fills the screen, and the copy comes when the header at the
    /// top goes, not later.
    #[test]
    fn the_column_header_stays_when_rows_print_lines_under_them() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 24);
        live.begin(&plan(16, 3));
        let mut copies = Vec::new();
        for index in 0..16 {
            for side in [Side::A, Side::B] {
                live.started(side, index);
                live.tick();
                copies.push(header_once(&live, HEADER, 80, 24));
                live.landed(side, index, &ok(index));
            }
            let done = if index < 6 { differing(index) } else { matched(index) };
            live.finished(index, &done);
            copies.push(header_once(&live, HEADER, 80, 24));
        }
        assert!(!copies[0] && *copies.last().unwrap(), "{copies:?}");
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

    /// #358 (H4): a line under a row too wide for the terminal wraps, and
    /// counts the screen rows it takes, so the copy comes when the header
    /// at the top is pushed off, not rows later. A wide character on a
    /// row's last column goes to the next, so it can take a row more than
    /// its width says.
    #[test]
    fn lines_under_rows_count_the_rows_they_wrap_to() {
        let (cols, rows) = (60, 16);
        // Under a row one level in, a line starts 6 columns in.
        let long = |index: usize| {
            format!("body differs at .items[{index}].a.long.path.to.a.field (and 4 more)")
        };
        let wide = |index: usize| {
            let at = format!("body differs at .items[{index}].");
            format!("{at}{}名{}", "a".repeat(cols - 1 - 6 - cells(&at)), "b".repeat(59))
        };
        let lines: [&dyn Fn(usize) -> String; 2] = [&long, &wide];
        for (case, text) in lines.into_iter().enumerate() {
            let differing = |index: usize| {
                let line = text(index);
                let differences = vec![ShownDifference {
                    kind: "body",
                    at: None,
                    a: None,
                    b: None,
                    line: line.clone(),
                }];
                let shown = Shown {
                    differences,
                    more: 4,
                    lines: vec![line],
                    summary: "5 fields".into(),
                    detail: None,
                };
                CompareResult { comparison: Some(shown), ..matched(index) }
            };
            // Six requests on 16 rows: the list fits with room to spare,
            // and the lines under the rows push the header at the top off
            // part way through. Counted as fewer screen rows than they
            // take, they would leave the screen with no header for a few
            // steps before the copy came.
            let mut out = Vec::new();
            let mut live = live(&mut out, false, cols as u16, rows);
            live.begin(&ComparePlan { speed: Speed::Off, ..plan(6, 1) });
            let header = top(&String::from_utf8(live.out.clone()).unwrap())[0].clone();
            assert!(header.contains('│'), "{header:?}");
            let mut copies = Vec::new();
            for index in 0..6 {
                for side in [Side::A, Side::B] {
                    live.started(side, index);
                    live.tick();
                    copies.push(header_once(&live, &header, cols as u16, rows));
                    live.landed(side, index, &ok(index));
                }
                live.finished(index, &differing(index));
                copies.push(header_once(&live, &header, cols as u16, rows));
            }
            assert!(!copies[0] && *copies.last().unwrap(), "{case}: {copies:?}");
            let under: Vec<&String> =
                live.finals.iter().filter(|line| line.starts_with("      body")).collect();
            assert_eq!(under.len(), 6, "{case}: {:#?}", live.finals);
            // The long line takes two of the screen's rows; the wide one is
            // two rows wide, and takes three.
            let taken = [2, 3][case];
            for line in under {
                assert!(cells(line) > cols && cells(line) <= cols * 2, "{case}: {line:?}");
                assert_eq!(screen_rows(line, cols), taken, "{case}: {line:?}");
            }
        }
    }

    /// #358 (H4): a tab in a line under a row, as in a TOML error quoting a
    /// line indented with one, reaches neither the count nor the terminal:
    /// it is printed as `?`, one column, and counted so.
    #[test]
    fn a_tab_under_a_row_is_counted_as_it_is_printed() {
        let mut results = troubled();
        let broken = &mut results[3].sides;
        let error = "main/req-03.toml: TOML parse error\n\tkey = 1\x1b[31m";
        for side in broken.iter_mut() {
            side.error = Some(error.into());
        }
        let (finals, text) = run_of(Details::Summary, 60, results);
        assert!(!text.contains('\t') && !text.contains("\x1b[31m"), "{text:?}");
        let line = "      ?key = 1?[31m";
        assert_eq!(finals.last().map(String::as_str), Some(line), "{finals:#?}");
        assert!(text.contains(&format!("{line}\r\n")), "{text:?}");
        assert_eq!(screen_rows(line, 60), 1);
    }

    /// #358 (H4), review round 4: a line under a row full of ZWJ families,
    /// which this crate measures two columns each and a terminal that
    /// draws by the character six. The count is at
    /// least the rows the terminal takes, so the header at the top never
    /// leaves the screen before the copy comes; the copy may come early.
    #[test]
    fn lines_under_rows_count_at_least_the_rows_a_terminal_takes() {
        let (cols, rows) = (60, 16);
        let family = "👨\u{200d}👩\u{200d}👧";
        let line = |index: usize| format!("body differs at .items[{index}] {}", family.repeat(10));
        let differing = |index: usize| {
            let line = line(index);
            let differences = vec![ShownDifference {
                kind: "body",
                at: None,
                a: None,
                b: None,
                line: line.clone(),
            }];
            let shown = Shown {
                differences,
                more: 0,
                lines: vec![line],
                summary: "1 field".into(),
                detail: None,
            };
            CompareResult { comparison: Some(shown), ..matched(index) }
        };
        // This crate's measure: one row; the terminal's: two.
        let under = format!("      {}", line(0));
        assert!(cells(&under) <= cols, "{under:?}");
        let drawn = screen(under.as_bytes(), cols, 4, false);
        assert!(!drawn[1].is_empty() && drawn[2].is_empty(), "{drawn:#?}");
        let mut out = Vec::new();
        let mut live = live(&mut out, false, cols as u16, rows);
        live.begin(&ComparePlan { speed: Speed::Off, ..plan(6, 1) });
        let header = top(&String::from_utf8(live.out.clone()).unwrap())[0].clone();
        let mut copies = Vec::new();
        for index in 0..6 {
            for side in [Side::A, Side::B] {
                live.started(side, index);
                live.tick();
                copies.push(header_shown(&live, &header, cols as u16, rows, false));
                live.landed(side, index, &ok(index));
            }
            live.finished(index, &differing(index));
            copies.push(header_shown(&live, &header, cols as u16, rows, false));
        }
        assert!(!copies[0] && *copies.last().unwrap(), "{copies:?}");
    }

    /// #358 (H4), review round 4: a terminal made narrower mid-run may
    /// wrap what was printed at the wider width onto more rows, which the
    /// count can't know, so the copy comes at the next redraw. Made wider,
    /// nothing printed takes more rows than it did, and the count stands;
    /// here the rows' `│` keeps its column too.
    #[test]
    fn a_narrower_terminal_brings_the_copy() {
        use std::cell::Cell;
        use std::rc::Rc;
        for (from, to, copy) in [(120, 60, true), (60, 120, false), (80, 80, false)] {
            let size = Rc::new(Cell::new((from, 24)));
            let mut out = Vec::new();
            let shared = Rc::clone(&size);
            let mut live = CompareLive::new(&mut out, false, Box::new(move || shared.get()));
            live.begin(&plan(6, 1));
            for index in 0..3 {
                land(&mut live, Side::A, index);
                land(&mut live, Side::B, index);
            }
            // The list fits either way: until the resize, no copy.
            assert!(!live.head_off, "{from} to {to}");
            size.set((to, 24));
            live.tick();
            assert_eq!(live.head_off, copy, "{from} to {to}");
            assert_eq!(band_lines(&live).iter().any(|line| line == HEADER), copy, "{from} to {to}");
            // Back to the width it began at: the copy stays, and from the
            // wider one it comes.
            size.set((from, 24));
            live.tick();
            assert_eq!(live.head_off, from != to, "{from} to {to}");
        }
    }

    /// #358 (H4): the screen rows a line takes, as a terminal wraps it, and
    /// past ASCII the most it could take: each character two columns.
    #[test]
    fn screen_rows_wrap_as_a_terminal_does() {
        for (text, cols, taken) in [
            ("", 10, 1),
            ("abcdefghij", 10, 1),
            ("abcdefghijk", 10, 2),
            // A wide one on the last column goes to the next row.
            ("abcdefghi名", 10, 2),
            ("abcdefgh名", 10, 1),
            ("abcdefghi名abcdefgh", 10, 2),
            ("abcdefghi名abcdefghi", 10, 3),
            // Drawn one column by most terminals, two by some.
            ("abcdefgh│", 10, 1),
            ("abcdefghi│", 10, 2),
            // A ZWJ family of three: five characters, ten columns.
            ("👨\u{200d}👩\u{200d}👧", 10, 1),
            ("a👨\u{200d}👩\u{200d}👧", 10, 2),
            // A heart with VS16, and an `e` with a combining accent.
            ("abcdef❤\u{fe0f}", 10, 1),
            ("abcdefg❤\u{fe0f}", 10, 2),
            ("abcdefghe\u{301}", 10, 2),
        ] {
            assert_eq!(screen_rows(text, cols), taken, "{text:?} at {cols}");
        }
    }

    /// #358: the column header at the top is cut to the terminal's width,
    /// as a band line is: it never wraps. At 16 columns both sides' cells
    /// are left out of the rows (#356), and the note says so; the column
    /// header line still has both values, around its own `│`. The finish prints no
    /// column header.
    #[test]
    fn the_top_column_header_is_cut_to_the_width() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 16, 24);
        live.begin(&plan(1, 1));
        let results = drive(&mut live, 1, 0, &mut |_| {});
        live.finish(&report(results, false, Vec::new()), FileNote::None);
        let text = String::from_utf8(live.out.clone()).unwrap();
        assert_eq!(top(&text), [OWN_HEADER, "hidden for widt…"]);
        let end = last_band(live.out);
        assert!(end.starts_with("\r\n  OK "), "{end:?}");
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
        let comparison = Shown { differences, lines, summary, ..Shown::default() };
        CompareResult { comparison: Some(comparison), ..matched(index) }
    }

    /// A [`plan`] with two picks that differ: a column header of three
    /// lines.
    fn plan_with_picks(n: usize) -> ComparePlan {
        let pick = |selector: &str| (selector.to_string(), Some("a".into()), Some("b".into()));
        ComparePlan { differing: vec![pick("region"), pick("tier")], ..plan(n, 3) }
    }

    /// #354, #358 (H5): a list taller than a short terminal has the copy
    /// from the start, and the band shows as much of it as it has lines
    /// for past a row, `… N more`, the blank line and the bars, down to
    /// none: its two blank lines go first, together, then its lines from
    /// the last. Both bars and a row stay, and the band keeps to the
    /// screen. The top one is printed whole, whatever the terminal's
    /// height.
    #[test]
    fn a_short_terminal_shows_the_copy_it_has_lines_for() {
        for (rows, head, spaced) in [
            (5, 0, false),
            (6, 0, false),
            (7, 1, false),
            (8, 2, false),
            (9, 3, false),
            (10, 3, false),
            (11, 3, true),
            (24, 3, true),
        ] {
            let mut out = Vec::new();
            let mut live = live(&mut out, false, 80, rows);
            live.begin(&plan_with_picks(20));
            assert_eq!(top(&String::from_utf8(live.out.clone()).unwrap()).len(), 3);
            drive(&mut live, 20, 6, &mut |live| {
                assert!(live.drawn < usize::from(rows), "drew {}", live.drawn);
                let band = band_lines(live);
                let shown: Vec<&String> = band
                    .iter()
                    .filter(|line| ["env", "region", "tier"].iter().any(|name| line.contains(name)))
                    .collect();
                assert_eq!(shown.len(), head, "{rows}: {band:#?}");
                // What shows is its first lines, the side labels first.
                let first = shown.first().is_some_and(|line| *line == HEADER);
                assert_eq!(first, head > 0, "{rows}: {band:#?}");
                // The band's own blank line is over the bars: with no row
                // left to draw, it may be the first.
                if band.iter().any(|line| line.contains(" GET ")) {
                    assert_eq!(band[0].is_empty(), spaced, "{rows}: {band:#?}");
                }
                if spaced {
                    assert_eq!(band[head + 1], "", "{rows}: {band:#?}");
                }
                assert!(band.iter().any(|line| line.starts_with(" v1  ")), "{band:#?}");
                assert!(band.iter().any(|line| line.starts_with(" v2  ")), "{band:#?}");
            });
        }
    }

    /// #354: a run with no request draws the bars and no column header, at
    /// the top or in the band, and its finish prints none.
    #[test]
    fn a_run_with_no_request_draws_no_column_header() {
        let mut out = Vec::new();
        let mut live = live(&mut out, false, 80, 24);
        live.begin(&plan_with_picks(0));
        assert!(top(&String::from_utf8(live.out.clone()).unwrap()).is_empty());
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
    /// header's `│` is in the rows' column (#361).
    #[test]
    fn rows_at_every_depth_have_their_cells_in_one_column() {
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
            Line::Space { slug: "main".into(), name: "main".into() },
            request(1, 0),
            Line::Folder { depth: 1, path: "main/accounts".into(), name: "accounts".into() },
            request(2, 1),
            Line::Folder { depth: 2, path: "main/accounts/deep".into(), name: "deep".into() },
            request(3, 2),
        ];
        live.begin(&plan);
        let head = top(&String::from_utf8(live.out.clone()).unwrap());
        assert_eq!(head, [header_over(18)]);
        let mut band_rows = Vec::new();
        let results = drive(&mut live, 3, 1, &mut |live| {
            for line in last_band(live.out).split("\r\n").filter(|line| line.contains('│')) {
                band_rows.push(divider(line));
            }
        });
        assert!(!band_rows.is_empty());
        live.finish(&report(results, false, Vec::new()), FileNote::None);
        let rows: Vec<&String> = live.finals.iter().filter(|line| line.contains('│')).collect();
        assert_eq!(rows.len(), 3, "{:#?}", live.finals);
        let column = divider(rows[0]);
        assert_eq!(divider(&head[0]), column);
        for row in rows {
            assert_eq!(divider(row), column, "{row:?}");
        }
        assert!(band_rows.iter().all(|at| *at == column), "{band_rows:?}");
    }

    /// #354: on a narrow terminal a column header line keeps to the width
    /// and never wraps. #358, #361: side A's value has the room left of the
    /// rows' `│` but its own line's name, not its cell alone; side B's is
    /// cut at the edge. At 55 columns both sides' cells still show in the
    /// rows, the names narrowed for them (#356). The list under it fits the
    /// screen: the band has no copy.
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
        // Then the note for the time column (#355) the rows leave out.
        assert_eq!(
            top(&String::from_utf8(live.out.clone()).unwrap()),
            [
                "  env    staging-eu-west-blue │ staging-eu-…reen-canary",
                "  region                 east │ west",
                "hidden for width: speed",
            ],
        );
        let band = band_lines(&live);
        assert!(band[0].starts_with("  · GET "), "{band:#?}");
        assert_eq!(divider(&band[0]), 30, "{band:#?}");
    }

    /// #361: every line of the column header, at the top and in the copy
    /// alike, has its `│` in the display column of the rows' drawn with it,
    /// for short, long and wide names. A terminal resized mid-run moves the
    /// rows' `│`, and the copy's with it.
    #[test]
    fn the_copys_bar_is_the_rows_bar_through_a_resize() {
        use std::cell::Cell;
        use std::rc::Rc;
        for envs in [
            ["v1", "v2"],
            ["staging-eu-west-blue", "staging-eu-west-green"],
            ["日本語の環境テスト", "環境"],
        ] {
            let mut plan = plan_with_picks(30);
            plan.envs = envs.map(|name| Some(name.to_string()));
            plan.labels = envs.map(str::to_string);
            for line in &mut plan.lines {
                if let Line::Request { index, name, .. } = line {
                    *name = format!("要求 a long name {index:02}");
                }
            }
            let size = Rc::new(Cell::new((100, 24)));
            let shared = Rc::clone(&size);
            let mut out = Vec::new();
            let mut live = CompareLive::new(&mut out, false, Box::new(move || shared.get()));
            live.begin(&plan);
            let head = top(&String::from_utf8(live.out.clone()).unwrap());
            assert_eq!(head.len(), 3, "{head:#?}");
            let mut bars = Vec::new();
            for cols in [100, 62, 56, 100] {
                size.set((cols, 24));
                live.tick();
                assert!(live.head_off, "{envs:?} {cols}");
                let band = band_lines(&live);
                let barred: Vec<&String> = band.iter().filter(|line| line.contains('│')).collect();
                let count = |what: &str| barred.iter().filter(|line| line.contains(what)).count();
                let counts = [" env  ", " region  ", " tier  "].map(count);
                assert_eq!(counts, [1, 1, 1], "{band:#?}");
                assert!(count(" GET ") > 3, "{band:#?}");
                for line in &barred {
                    assert_eq!(divider(line), divider(barred[0]), "{envs:?} {cols}: {band:#?}");
                }
                bars.push(divider(barred[0]));
            }
            assert!(bars[0] > bars[1] && bars[1] > bars[2] && bars[3] == bars[0], "{bars:?}");
            for line in &head {
                assert_eq!(divider(line), bars[0], "{envs:?}: {head:#?}");
            }
        }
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
        // The space line is final; the copy of the column header with a
        // blank line each side (#358), two rows, then the rest as one line.
        assert_eq!(band_lines(&live)[..3], ["", HEADER, ""]);
        assert!(band.contains("… 38 more"), "{band:?}");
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
    /// note says anything is hidden. With `--details none` or without.
    #[test]
    fn long_names_shrink_before_the_time_column_goes() {
        let names =
            ["Update user profile", "Delete user account", "List orders", "Get user by email"];
        for details in [Details::Summary, Details::None] {
            let mut plan = ComparePlan { details, ..plan(names.len(), 1) };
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
                "{details:?}"
            );
            let end = last_band(text.as_bytes());
            assert!(!end.contains("hidden for width"), "{details:?}: {end:?}");
        }
    }

    /// §11, #363: the finish is the total row, each side's time over the
    /// requests that passed their checks on both sides under its column,
    /// then the totals line, then what became of `-o`'s file and the
    /// warnings.
    #[test]
    fn the_finish_has_the_total_row_then_the_totals_line() {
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
        // The last row, for the columns.
        assert!(text.contains(&format!("{}\r\n", matched_row(1))), "{text:?}");
        assert!(
            text.contains(
                "\r\n  total                 14.29 s   │      36.15 s    2.53× slower\r\n\r\n  \
                 OK   2 requests · 2 passed · 0 failed · 14.7 s\r\n\
                 written to /tmp/r.txt\n\nwarnings\n  a warning\n"
            ),
            "{text:?}"
        );
    }

    /// #363: the total row's sums have their space where the rows' times
    /// do (#368) and its `│` is theirs, at every width, shifted or not,
    /// whatever columns are left out; what the rows leave out it leaves out,
    /// and with neither side's cells drawn there is no row. It never wraps.
    #[test]
    fn the_total_row_keeps_the_rows_columns() {
        for speed in Speed::ALL {
            for long in [false, true] {
                for cols in 20..=120u16 {
                    let at = format!("{speed:?} {long} {cols}");
                    let (mut plan, mut results) = deep_run_at(speed);
                    if long {
                        let names = ["customer-portal-staging-blue", "customer-portal-staging-g"];
                        plan.envs = names.map(|name| Some(name.to_string()));
                        plan.labels = names.map(str::to_string);
                    }
                    for result in &mut results {
                        result.sides[1].elapsed_ms = Some(360);
                    }
                    let (finals, text) = run_plan(&plan, cols, results);
                    let total = text.lines().find(|line| line.starts_with("  total "));
                    let row = &finals[3];
                    if !row.contains("120 ms") {
                        assert_eq!(total, None, "{at}");
                        let end = last_band(text.as_bytes());
                        assert!(end.starts_with("\r\n  FAIL "), "{at}: {end:?}");
                        continue;
                    }
                    let total = total.unwrap_or_else(|| panic!("{at}: {text:?}"));
                    assert!(cells(total) <= usize::from(cols), "{at}: {total:?}");
                    assert_eq!(total, total.trim_end(), "{at}");
                    let end = |line: &str, pat: &str| column_of(line, pat).map(|c| c + cells(pat));
                    assert_eq!(end(total, "0.48"), end(row, "120"), "{at}: {total:?}");
                    assert_eq!(column_of(total, "│"), column_of(row, "│"), "{at}: {total:?}");
                    assert_eq!(end(total, "1.44"), end(row, "360"), "{at}: {total:?}");
                    assert_eq!(end(total, "slower"), end(row, "slower"), "{at}: {total:?}");
                    assert_eq!(end(total, "+0.96"), end(row, "+240"), "{at}: {total:?}");
                }
            }
        }
    }

    /// #363: the total row says how many requests it counts when that is
    /// not all of them, those skipped by a cancel included, and there is no
    /// row when it counts none.
    #[test]
    fn the_total_row_counts_what_passed_on_both_sides() {
        let (_, text) = run_of(Details::Summary, 100, troubled());
        let end = last_band(text.as_bytes());
        assert!(
            end.starts_with(
                "\r\n  total of 1              120 ms  │        120 ms   equal\r\n\r\n  FAIL   4 \
                 requests · 0 passed · 4 failed · "
            ),
            "{end:?}"
        );
        let (_, text) = run_of(Details::Summary, 100, troubled().split_off(1));
        assert!(!text.contains("total"), "{text:?}");
        let end = last_band(text.as_bytes());
        assert!(end.starts_with("\r\n  FAIL   3 requests"), "{end:?}");
    }

    /// #355: with `none` the total row has no comparison of the two, and
    /// with no request there is no row; the rows have no time column.
    #[test]
    fn the_finish_without_a_speed() {
        let finish = |speed: Speed, results: Vec<CompareResult>| {
            let mut out = Vec::new();
            let mut live = live(&mut out, false, 100, 24);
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
        assert!(
            text.contains("\r\n  total                   120 ms  │        120 ms\r\n"),
            "{text:?}"
        );
        let (_, text) = finish(Speed::Both, vec![matched(0)]);
        assert!(
            text.contains(
                "\r\n  total                   120 ms  │        120 ms   equal             0 ms\r\n"
            ),
            "{text:?}"
        );
        let (_, text) = finish(Speed::Both, Vec::new());
        assert!(!text.contains("total"), "{text:?}");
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
        // #358: nothing but the blank line comes between the skipped rows
        // and the finish, whose total row counts the one that finished of
        // the three (#363).
        assert!(
            text.contains(
                "skipped\r\n\r\n  total of 1              120 ms  │        120 ms   equal\r\n\r\n  \
                 CANCELLED "
            ),
            "{text:?}"
        );
        assert!(text.contains("3 requests · 1 passed · 0 failed · 2 skipped"), "{text:?}");
        assert!(text.contains("not written to /tmp/r.txt: cancelled\n"), "{text:?}");
    }

    /// Four requests that each have something to go under their row: a
    /// difference, a failed check on both sides, a side refused, and a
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
            detail: None,
            summary: "5 fields".into(),
        };
        let differing = CompareResult { comparison: Some(differs), ..matched(0) };
        let mut missing = ok(1);
        missing.status = Some(404);
        missing.checks = checked(&[200], &[], 404, "");
        let failed = CompareResult { sides: [missing.clone(), missing], ..matched(1) };
        let refused = SuiteResult {
            status: None,
            ttfb_ms: None,
            elapsed_ms: None,
            size: None,
            error: Some("connection refused".into()),
            failure: Some(Failure::NoResponse),
            ..ok(2)
        };
        let unanswered =
            CompareResult { sides: [ok(2), refused.clone()], comparison: None, ..matched(2) };
        let broken = SuiteResult {
            method: None,
            error: Some("main/req-03.toml: TOML parse error\nat line 1".into()),
            failure: Some(Failure::NotSent),
            ..refused
        };
        let unread = CompareResult {
            request: "main/req-03".into(),
            method: None,
            sides: [broken.clone(), broken],
            comparison: None,
        };
        vec![differing, failed, unanswered, unread]
    }

    /// Lands and finishes each of `results` in order, then ends the view;
    /// gives every line it printed for good.
    fn run_of(details: Details, cols: u16, results: Vec<CompareResult>) -> (Vec<String>, String) {
        run_at(details, cols, results, Speed::Factor)
    }

    /// [`run_of`] with the time column (#355) as `speed` says.
    fn run_at(
        details: Details,
        cols: u16,
        results: Vec<CompareResult>,
        speed: Speed,
    ) -> (Vec<String>, String) {
        let mut plan = ComparePlan { details, speed, ..plan(results.len(), 1) };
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

    /// Task #353 (T5): without `--details none` a row that differs says how
    /// much, and every row has under it what it had: what differs, each side's
    /// failed checks or send error, the rest of a broken file's message.
    #[test]
    fn rows_print_with_their_lines_under_them() {
        let (finals, _) = run_of(Details::Summary, 100, troubled());
        assert_eq!(
            finals,
            [
                "main",
                "  ✗ GET    req-00  ✓ 200  120 ms  │ ✓ 200  120 ms   equal         differs  5 fields",
                "      body differs at .v (and 4 more)",
                "  ✗ GET    req-01  ✗ 404  120 ms  │ ✗ 404  120 ms                 match",
                "      v1: check failed: status 404, expected 200",
                "      v2: check failed: status 404, expected 200",
                "  ✗ GET    req-02  ✓ 200  120 ms  │ ! no response ",
                "      v2: connection refused",
                "  !        req-03  main/req-03.toml: TOML parse error",
                "      at line 1",
            ]
        );
    }

    /// Task #353 (T1, T3, T12): with `--details none` the rows print for good
    /// with nothing under them, a line a request, and the finish is the
    /// one without it.
    #[test]
    fn details_none_prints_the_rows_alone() {
        let (finals, text) = run_of(Details::None, 100, troubled());
        assert_eq!(
            finals,
            [
                "main",
                "  ✗ GET    req-00  ✓ 200  120 ms  │ ✓ 200  120 ms   equal         differs  5 fields",
                "  ✗ GET    req-01  ✗ 404  120 ms  │ ✗ 404  120 ms                 match",
                "  ✗ GET    req-02  ✓ 200  120 ms  │ ! no response ",
                "  !        req-03  main/req-03.toml: TOML parse error",
            ]
        );
        for hidden in ["body differs at", "check failed", "connection refused", "at line 1"] {
            assert!(!text.contains(hidden), "{hidden}: {text:?}");
        }
        let finish = |text: &str| text[text.find(" FAIL ").expect(text)..].to_string();
        assert_eq!(finish(&text), finish(&run_of(Details::Summary, 100, troubled()).1));
        assert!(finish(&text).contains("4 requests · 0 passed · 4 failed"), "{text:?}");
    }

    /// #358 (you: "there is no reason to take the columns into account at
    /// all for size or pushing anything"), but for #361's shift (you: "maybe
    /// we could move the center line over just a bit too if there is room"):
    /// without width to spare the rows' layout is the same with a column
    /// header of long values as with short ones, with `--details none` or without
    /// (#356). With it, the rows' cells move right by what side A's value
    /// needs, here 5 columns, and nothing else changes. `--details none` has less
    /// to spare: a row's description is on no other line.
    #[test]
    fn the_column_header_moves_the_rows_only_into_spare_width() {
        let full = [(56, 0), (60, 0), (73, 0), (75, 2), (80, 5), (120, 5)];
        let alone = [(56, 0), (60, 0), (80, 0), (104, 0), (106, 2), (120, 5)];
        for (details, widths) in [(Details::Summary, full), (Details::None, alone)] {
            for (cols, moved) in widths {
                let mut out = Vec::new();
                let mut short = live(&mut out, false, cols, 24);
                short.begin(&ComparePlan { details, ..plan(3, 1) });
                let width = usize::from(cols);
                let layout = short.layout(width);
                let head = short.columns(layout, width);
                let row = paint(&short.row(1, layout, Instant::now()), false);
                assert_eq!(divider(&paint(&head[0], false)), divider(&row), "{details:?} {cols}");
                // Long values on both sides.
                let mut out = Vec::new();
                let mut long = live(&mut out, false, cols, 24);
                let mut plan = ComparePlan { details, ..plan(3, 1) };
                let names = ["staging-eu-west-blue-a-long-one", "staging-eu-west-green-a-long-one"];
                plan.envs = names.map(|name| Some(name.to_string()));
                plan.labels = names.map(str::to_string);
                long.begin(&plan);
                let layout = long.layout(width);
                let long_row = paint(&long.row(1, layout, Instant::now()), false);
                let (name, cells) = row.split_at(row.find("  ·  ").unwrap());
                assert_eq!(long_row, format!("{name}{}{cells}", " ".repeat(moved)), "{cols}");
                let head = paint(&long.columns(layout, width)[0], false);
                assert_eq!(divider(&head), divider(&long_row), "{details:?} {cols}");
            }
        }
    }

    /// #361: without `--details none` the shift may take a description's room:
    /// what the row leaves out is under it. With `--details none` nothing is, and
    /// the description keeps what room it had.
    #[test]
    fn a_shift_cuts_only_a_description_said_under_its_row() {
        let run = |details: Details| {
            let mut plan = ComparePlan { details, ..plan(1, 1) };
            let names = ["customer-portal-staging-blue", "customer-portal-staging-green"];
            plan.envs = names.map(|name| Some(name.to_string()));
            plan.labels = names.map(str::to_string);
            run_plan(&plan, 90, vec![differing(0)]).0
        };
        let row = |gap: &str, end: &str| {
            format!(
                "  ✗ GET    req-00{gap}  ✓ 200  120 ms  │ ✓ 200  120 ms   equal         differs  {end}"
            )
        };
        let mut full = vec!["main".to_string(), row("  ", "status, 1 he…")];
        full.extend(differing_under(1));
        assert_eq!(run(Details::Summary), full);
        assert_eq!(run(Details::None), ["main".to_string(), row("", "status, 1 head…")]);
    }

    /// #361: a terminal made wider mid-run can move the rows' `│`: into
    /// width the shift takes, with names that have room again, or with side
    /// B's cells back. The copy then comes, with its `│` in the rows'
    /// column, and stays. While the `│` keeps its column no copy comes.
    #[test]
    fn a_wider_terminal_that_moves_the_bar_brings_the_copy() {
        use std::cell::Cell;
        use std::rc::Rc;
        for (details, from, to, bars) in [
            (Details::None, 100, 120, [Some(34), Some(36)]),
            (Details::Summary, 73, 120, [Some(34), Some(36)]),
            (Details::Summary, 57, 65, [Some(32), Some(34)]),
            (Details::Summary, 50, 73, [None, Some(34)]),
            (Details::Summary, 75, 120, [Some(36), Some(36)]),
            (Details::None, 80, 104, [Some(34), Some(34)]),
        ] {
            let at = format!("{details:?} {from} to {to}");
            let mut plan = ComparePlan { details, ..plan(6, 1) };
            let names = ["customer-portal-staging-blue", "customer-portal-staging-green"];
            plan.envs = names.map(|name| Some(name.to_string()));
            plan.labels = names.map(str::to_string);
            let size = Rc::new(Cell::new((from, 24)));
            let shared = Rc::clone(&size);
            let mut out = Vec::new();
            let mut live = CompareLive::new(&mut out, false, Box::new(move || shared.get()));
            live.begin(&plan);
            live.tick();
            let row_bar = |live: &CompareLive<&mut Vec<u8>>| {
                let band = band_lines(live);
                let row = band.iter().find(|line| line.contains(" GET ")).unwrap();
                column_of(row, "│")
            };
            assert_eq!((row_bar(&live), live.head_off), (bars[0], false), "{at}");
            size.set((to, 24));
            // Later redraws at the new width change nothing.
            for _ in 0..2 {
                live.tick();
                assert_eq!(row_bar(&live), bars[1], "{at}");
                assert_eq!(live.head_off, bars[0] != bars[1], "{at}");
                let band = band_lines(&live);
                let copy = band.iter().find(|line| line.starts_with("  env  "));
                assert_eq!(copy.is_some(), live.head_off, "{at}: {band:#?}");
                if let Some(copy) = copy {
                    assert_eq!(column_of(copy, "│"), bars[1], "{at}: {band:#?}");
                }
            }
        }
    }

    /// #361: with a shift, the `│` is in one column on the header at the
    /// top, its copy, every band row whatever its state, and every row
    /// printed for good, nested rows included, from the first redraw to
    /// the finish: nothing that lands moves it.
    #[test]
    fn a_shifted_bar_is_in_one_column_all_run_long() {
        for details in [Details::Summary, Details::None] {
            let mut plan = ComparePlan { details, ..plan(30, 3) };
            // The deeper rows' lead is 16: without the shift the `│` would
            // be in column 36.
            let names = ["customer-portal-staging-blue-x", "customer-portal-staging-green"];
            plan.envs = names.map(|name| Some(name.to_string()));
            plan.labels = names.map(str::to_string);
            for line in &mut plan.lines {
                if let Line::Request { index, depth, .. } = line {
                    *depth = 1 + *index % 2;
                }
            }
            let mut out = Vec::new();
            let mut live = live(&mut out, false, 120, 12);
            live.begin(&plan);
            let head = top(&String::from_utf8(live.out.clone()).unwrap());
            assert_eq!(head, [format!("  env  {} │ {}", names[0], names[1])]);
            assert_eq!(divider(&head[0]), 38);
            let mut seen = 0;
            let results = drive(&mut live, 30, 4, &mut |live| {
                assert!(live.head_off);
                for line in band_lines(live).iter().filter(|line| line.contains('│')) {
                    seen += 1;
                    assert_eq!(divider(line), 38, "{line:?}");
                }
            });
            assert!(seen > 100, "{seen}");
            live.finish(&report(results, false, Vec::new()), FileNote::None);
            let rows: Vec<&String> = live.finals.iter().filter(|l| l.contains('│')).collect();
            assert_eq!(rows.len(), 30);
            assert!(rows.iter().all(|row| divider(row) == 38), "{rows:#?}");
        }
    }

    /// Task #353 (T3a, T11): with `--details none` a row printed for good never
    /// wraps, and the rows' columns line up. On a terminal too narrow, a
    /// row gives up its description, then every row's name is shortened
    /// alike, then side B's cells are left out. With no time column (#355):
    /// the one that goes first is in [`rows_line_up_at_every_width`].
    /// Without `--details none` the rows are the same (#356), and the lines under
    /// them follow whole.
    #[test]
    fn rows_alone_are_a_table_on_a_narrow_terminal() {
        let run_of = |details, cols, results| run_at(details, cols, results, Speed::Off);
        let (finals, text) = run_of(Details::None, 60, troubled());
        assert_eq!(
            finals,
            [
                "main",
                "  ✗ GET    req-00  ✓ 200  120 ms  │ ✓ 200  120 ms   differs",
                "  ✗ GET    req-01  ✗ 404  120 ms  │ ✗ 404  120 ms   match",
                "  ✗ GET    req-02  ✓ 200  120 ms  │ ! no response ",
                "  !        req-03  main/req-03.toml: TOML parse error",
            ]
        );
        // What was printed is what `finals` holds: each line as it is.
        for line in &finals {
            assert!(text.contains(&format!("{line}\r\n")), "{line:?}: {text:?}");
        }
        let (finals, _) = run_of(Details::None, 65, troubled());
        assert_eq!(finals[1], "  ✗ GET    req-00  ✓ 200  120 ms  │ ✓ 200  120 ms   differs  5 f…");
        // Too narrow for the names: every row's is shortened, the one that
        // had room to spare too, so each side's cell keeps its column.
        let (finals, text) = run_of(Details::None, 56, troubled());
        assert_eq!(
            finals,
            [
                "main",
                "  ✗ GET    re…  ✓ 200  120 ms  │ ✓ 200  120 ms   differs",
                "  ✗ GET    re…  ✗ 404  120 ms  │ ✗ 404  120 ms   match",
                "  ✗ GET    re…  ✓ 200  120 ms  │ ! no response ",
                "  !        re…  main/req-03.toml: TOML parse error",
            ]
        );
        // The rows still being redrawn are laid out the same way: no row
        // shifts when it prints for good.
        for whole in ["req-00", "req-01", "req-02", " req-03"] {
            assert!(!text.contains(whole), "{whole}: {text:?}");
        }
        for cols in 20..=70 {
            let (finals, _) = run_of(Details::None, cols, troubled());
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
        let (finals, text) = run_of(Details::None, 50, troubled());
        assert_eq!(
            finals[1..],
            [
                "  ✗ GET    req-00  ✓ 200  120 ms   differs  5 fie…",
                "  ✗ GET    req-01  ✗ 404  120 ms   match",
                "  ✗ GET    req-02  ✓ 200  120 ms ",
                "  !        req-03  main/req-03.toml: TOML parse e…",
            ]
        );
        assert_eq!(top(&text), [OWN_HEADER, "hidden for width: v2"]);
        let (finals, _) = run_of(Details::None, 40, troubled());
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
            let (alone, _) = run_of(Details::None, cols, troubled());
            let (full, _) = run_of(Details::Summary, cols, troubled());
            let first = format!("      {message}");
            let mut under = vec![
                "      body differs at .v (and 4 more)",
                "      v1: check failed: status 404, expected 200",
                "      v2: check failed: status 404, expected 200",
                "      v2: connection refused",
            ];
            if !alone[4].ends_with(message) {
                under.push(&first);
            }
            under.push("      at line 1");
            let (lines_under, rows): (Vec<String>, Vec<String>) =
                full.into_iter().partition(|line| under.contains(&line.as_str()));
            assert_eq!(rows, alone, "{cols}");
            assert_eq!(lines_under, under, "{cols}");
        }
        // The row that was whole at 56 columns is cut at 50.
        let (full, _) = run_of(Details::Summary, 56, troubled());
        assert_eq!(
            full[full.len() - 2..],
            ["  !        re…  main/req-03.toml: TOML parse error", "      at line 1"]
        );
        let (full, _) = run_of(Details::Summary, 50, troubled());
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
    /// and two matching: a [`plan`] with `--details none` and no time column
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
            Line::Space { slug: "main".into(), name: "main".into() },
            request(1, 0, Method::Get),
            Line::Folder { depth: 1, path: "main/accounts".into(), name: "accounts".into() },
            request(2, 1, Method::Options),
            request(2, 2, Method::Get),
            Line::Folder { depth: 2, path: "main/accounts/admin".into(), name: "admin".into() },
            request(3, 3, Method::Get),
        ];
        let plan = ComparePlan { lines, details: Details::None, speed, ..plan(4, 1) };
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

    /// Task #353 (T11), review round 3: with `--details none`, rows at three
    /// depths and an `OPTIONS` row line up at every width from 20 to 100,
    /// for each time column (#355): each is one line no wider than the
    /// terminal; side A's cells, the `│` and side B's cells, the time
    /// column, and `match`/`differs`, are each in one column on every row
    /// that has them; the `│` of the column header at the top of the table
    /// is in the rows' column too (#361), or its own when they have none;
    /// with names this short the time column goes before any is shortened
    /// (#356 round 2: longer ones are shortened first); and the
    /// note is there exactly when a column is left out, naming it. Without
    /// `--details none` (#356) the rows and the column header are the same at
    /// every width, and each row that differs has its lines under it,
    /// whole.
    #[test]
    fn rows_line_up_at_every_width() {
        for speed in Speed::ALL {
            let (plan, results) = deep_run_at(speed);
            let full = ComparePlan { details: Details::Summary, ..deep_run_at(speed).0 };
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
                let [_, divider, equal, zero, matched, differs] = pats.map(place);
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
                // The column header at the top of the table.
                let head = top(&text);
                assert_eq!(top(&full_text), head, "{at}");
                let note = head.iter().find(|line| line.starts_with("hidden for width: "));
                let hidden = divider.is_none() || (timed && time.is_none());
                assert_eq!(note.is_some(), hidden, "{at}: {head:#?} {finals:#?}");
                if let Some(note) = note.filter(|note| !note.ends_with('…')) {
                    let speed_named = note.ends_with("speed");
                    assert_eq!(speed_named, timed && time.is_none(), "{at}: {note:?}");
                }
                match divider {
                    Some(bar) => assert_eq!(column_of(&head[0], "│"), Some(bar), "{at}: {head:#?}"),
                    None => assert_eq!(head[0], OWN_HEADER, "{at}: {head:#?}"),
                }
                assert_eq!(head.len(), 1 + usize::from(note.is_some()), "{at}: {head:#?}");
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
        assert_eq!(top(&text), [header_over(18).as_str(), "hidden for width: speed"]);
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
        assert_eq!(top(&text), [OWN_HEADER, "hidden for width: v2"]);
        // Neither side's cells in the rows: the column header has both
        // values all the same, and the note.
        let (finals, text) = run_plan(&plan, 30, results.clone());
        assert_eq!(finals[1], "  ✗ GET    req-00      differs");
        assert_eq!(top(&text), [OWN_HEADER, "hidden for width: v1, v2"]);
        // Too narrow even for that: every row cut at its edge, at the floor.
        let (finals, _) = run_plan(&plan, 20, results);
        assert_eq!(finals[1], "  ✗ GET    req…  dif");
        assert_eq!(finals[6], "      ✗ GET      dif");
    }

    /// #356: a finished row in the band, behind one still going, is the
    /// line it prints for good, at every width, with `--details none` or without,
    /// for each time column: nothing shifts when it is printed.
    #[test]
    fn a_finished_row_prints_as_the_band_drew_it() {
        for details in [Details::Summary, Details::None] {
            for speed in Speed::ALL {
                let (plan, results) = deep_run_at(speed);
                let plan = ComparePlan { details, ..plan };
                for cols in 20..=100u16 {
                    let at = format!("{details:?} {speed:?} at {cols}");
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

    /// Task #353 (T11): the column header at the top, and the band's copy
    /// on a terminal too short for the list (#358), have the note for the
    /// rows' layout.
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
            let mut live = live(&mut out, false, cols, 10);
            live.begin(plan);
            let text = String::from_utf8(live.out.clone()).unwrap();
            let head = top(&text);
            let shown = head.iter().find(|line| line.starts_with("hidden for width"));
            assert_eq!(shown.map(String::as_str), note, "{cols}: {head:#?}");
            live.tick();
            assert!(live.head_off, "{cols}");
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
