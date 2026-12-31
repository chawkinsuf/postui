//! The compare live view's model (suite compare spec 2026-12-20 §11): each
//! request's two sides as they go, which lines of the list are final, which
//! are in the band that is redrawn, and how far each side has got. It draws
//! nothing; `live` asks it what to draw.
//!
//! A row is final once both its sides have landed and it is finished, and
//! so is every line above the first request that isn't. The band never
//! holds a side back: it is only ever as tall as its budget, rows that
//! don't fit left out, whatever state they are in.

use super::super::SuiteResult;
use super::super::board::Counts;
use super::super::outline::Line;
use super::{CompareResult, at};
use postui_core::compare::Side;
use std::ops::Range;
use std::time::Instant;

/// One side of a request, as its row shows it.
pub(super) enum Cell {
    Waiting,
    Running {
        since: Instant,
    },
    Landed(SuiteResult),
    /// The run ended before this side had its result.
    Skipped,
}

pub(super) struct CompareBoard {
    lines: Vec<Line>,
    /// Each request's two sides, by request index.
    cells: Vec<[Cell; 2]>,
    /// Each request once both sides are in and it is compared.
    done: Vec<Option<CompareResult>>,
    /// The line each request is on, by request index.
    row_of: Vec<usize>,
    /// Lines before this one are final: printed for good.
    flushed: usize,
    /// The run ended early: every request not finished is skipped.
    skipped: bool,
}

impl CompareBoard {
    pub(super) fn new(lines: Vec<Line>) -> CompareBoard {
        let mut row_of = Vec::new();
        for (at, line) in lines.iter().enumerate() {
            if let Line::Request { index, .. } = line {
                debug_assert_eq!(*index, row_of.len(), "requests are numbered in order");
                row_of.push(at);
            }
        }
        let cells = row_of.iter().map(|_| [Cell::Waiting, Cell::Waiting]).collect();
        let done = row_of.iter().map(|_| None).collect();
        CompareBoard { lines, cells, done, row_of, flushed: 0, skipped: false }
    }

    pub(super) fn lines(&self) -> &[Line] {
        &self.lines
    }

    pub(super) fn cells(&self, index: usize) -> &[Cell; 2] {
        &self.cells[index]
    }

    /// Request `index` once it is finished.
    pub(super) fn done(&self, index: usize) -> Option<&CompareResult> {
        self.done[index].as_ref()
    }

    /// Whether request `index` was skipped: the run ended before it
    /// finished.
    pub(super) fn is_skipped(&self, index: usize) -> bool {
        self.skipped && self.done[index].is_none()
    }

    /// `side` of request `index` is in flight.
    pub(super) fn start(&mut self, side: Side, index: usize, now: Instant) {
        self.cells[index][at(side)] = Cell::Running { since: now };
    }

    /// `side` of request `index` has its result.
    pub(super) fn land(&mut self, side: Side, index: usize, result: SuiteResult) {
        self.cells[index][at(side)] = Cell::Landed(result);
    }

    /// Request `index` has both sides and its comparison, if any.
    pub(super) fn finish(&mut self, index: usize, result: CompareResult) {
        self.done[index] = Some(result);
    }

    /// The run ended early: every side not landed is skipped, and so is
    /// every request not finished.
    pub(super) fn skip_unfinished(&mut self) {
        for cell in self.cells.iter_mut().flatten() {
            if matches!(cell, Cell::Waiting | Cell::Running { .. }) {
                *cell = Cell::Skipped;
            }
        }
        self.skipped = true;
    }

    /// The lines that just became final: from the last flushed line up to
    /// the first line holding a request neither finished nor skipped, or to
    /// the end when there is none. Moves the flushed mark forward.
    pub(super) fn take_final(&mut self) -> Range<usize> {
        let open = (0..self.done.len())
            .position(|index| self.done[index].is_none() && !self.skipped)
            .map_or(self.lines.len(), |index| self.row_of[index]);
        let from = self.flushed;
        self.flushed = self.flushed.max(open);
        from..self.flushed
    }

    /// The lines to draw from the flushed mark, never more than `budget`,
    /// and how many request lines were left out below them: one line of the
    /// budget is kept for `… N more` whenever any is.
    pub(super) fn band(&self, budget: usize) -> (Range<usize>, usize) {
        let (from, all) = (self.flushed, self.lines.len());
        if all - from <= budget {
            return (from..all, 0);
        }
        let end = from + budget.saturating_sub(1);
        let more = self.lines[end..].iter().filter(|l| matches!(l, Line::Request { .. })).count();
        if more == 0 {
            // Only headers are left over: no `… N more` line to keep room for.
            return (from..from + budget, 0);
        }
        (from..end, more)
    }

    /// How many requests `side` has landed, or skipped.
    pub(super) fn side_done(&self, side: Side) -> usize {
        let side = at(side);
        self.cells.iter().filter(|c| matches!(c[side], Cell::Landed(_) | Cell::Skipped)).count()
    }

    /// The finished requests, by [`CompareResult::passed`], and the skipped.
    pub(super) fn counts(&self) -> Counts {
        let mut counts = Counts { done: 0, passed: 0, failed: 0, skipped: 0 };
        for done in &self.done {
            match done {
                Some(r) => {
                    counts.done += 1;
                    if r.passed() {
                        counts.passed += 1;
                    } else {
                        counts.failed += 1;
                    }
                }
                None if self.skipped => counts.skipped += 1,
                None => {}
            }
        }
        counts
    }
}

#[cfg(test)]
mod tests {
    use super::super::Shown;
    use super::*;
    use postui_core::model::Method;

    fn request(index: usize) -> Line {
        Line::Request { depth: 1, index, method: Some(Method::Get), name: format!("r{index}") }
    }

    /// A space line, then `n` requests.
    fn board(n: usize) -> CompareBoard {
        let requests = (0..n).map(request);
        CompareBoard::new(
            std::iter::once(Line::Space { slug: "main".into(), name: "main".into() })
                .chain(requests)
                .collect(),
        )
    }

    fn result(status: Option<u16>) -> SuiteResult {
        SuiteResult {
            request: "x".into(),
            method: Some(Method::Get),
            url: None,
            status,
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

    /// Both sides 200, and a comparison that matched or not.
    fn compared(matched: bool) -> CompareResult {
        let differences = if matched {
            Vec::new()
        } else {
            vec![super::super::ShownDifference {
                kind: "body",
                at: Some(".v".into()),
                a: Some("1".into()),
                b: Some("2".into()),
                line: "body differs at .v".into(),
            }]
        };
        CompareResult {
            request: "x".into(),
            method: Some(Method::Get),
            sides: [result(Some(200)), result(Some(200))],
            comparison: Some(Shown { differences, ..Shown::default() }),
        }
    }

    /// §11: a row is final once both sides landed and it finished; a side
    /// that landed alone keeps it in the band.
    #[test]
    fn a_row_is_final_when_both_sides_finished() {
        let mut board = CompareBoard::new((0..3).map(request).collect());
        for index in 0..3 {
            board.land(Side::A, index, result(Some(200)));
        }
        assert!(board.take_final().is_empty());
        board.land(Side::B, 0, result(Some(200)));
        board.finish(0, compared(true));
        assert_eq!(board.take_final(), 0..1);
        assert!(board.take_final().is_empty());
    }

    /// A space line above the first unfinished request is final at once.
    #[test]
    fn a_header_above_the_first_unfinished_is_final() {
        let mut board = board(2);
        assert_eq!(board.take_final(), 0..1);
        assert_eq!(board.band(10), (1..3, 0));
    }

    /// A request finished below an unfinished one waits for it.
    #[test]
    fn out_of_order_finishes_wait() {
        let mut board = board(3);
        board.finish(1, compared(true));
        assert_eq!(board.take_final(), 0..1);
        board.finish(0, compared(true));
        assert_eq!(board.take_final(), 1..3);
    }

    /// No side is held back: however far one side is ahead, the band keeps
    /// to its budget, the last line of it kept for `… N more`.
    #[test]
    fn the_band_never_exceeds_its_budget() {
        let mut board = CompareBoard::new((0..10).map(request).collect());
        for index in 0..10 {
            board.land(Side::A, index, result(Some(200)));
        }
        assert_eq!(board.band(4), (0..3, 7));
        // Everything fits: nothing is left out.
        assert_eq!(board.band(10), (0..10, 0));
        // A budget of one is all `… N more`.
        assert_eq!(board.band(1), (0..0, 10));
    }

    /// Only headers below the band are not "more".
    #[test]
    fn trailing_headers_are_not_more() {
        let board = CompareBoard::new(vec![
            request(0),
            Line::Space { slug: "a".into(), name: "a".into() },
            Line::Space { slug: "b".into(), name: "b".into() },
        ]);
        assert_eq!(board.band(2), (0..2, 0));
    }

    #[test]
    fn side_done_counts_a_side() {
        let mut board = board(4);
        board.start(Side::A, 0, Instant::now());
        assert_eq!(board.side_done(Side::A), 0);
        board.land(Side::A, 0, result(Some(200)));
        board.land(Side::A, 1, result(None));
        board.land(Side::B, 0, result(Some(200)));
        assert_eq!((board.side_done(Side::A), board.side_done(Side::B)), (2, 1));
        board.skip_unfinished();
        assert_eq!((board.side_done(Side::A), board.side_done(Side::B)), (4, 4));
    }

    /// A cancel skips every side not landed and every request not finished;
    /// what finished stays, and the whole list is final.
    #[test]
    fn skip_unfinished_keeps_what_finished() {
        let mut board = board(3);
        board.land(Side::A, 0, result(Some(200)));
        board.land(Side::B, 0, result(Some(200)));
        board.finish(0, compared(true));
        board.land(Side::A, 1, result(Some(200)));
        board.start(Side::B, 1, Instant::now());
        board.skip_unfinished();
        assert!(board.done(0).is_some() && !board.is_skipped(0));
        assert!(board.is_skipped(1) && board.is_skipped(2));
        assert!(matches!(board.cells(1), [Cell::Landed(_), Cell::Skipped]));
        assert!(matches!(board.cells(2), [Cell::Skipped, Cell::Skipped]));
        assert_eq!(board.take_final(), 0..4);
        let counts = board.counts();
        assert_eq!((counts.done, counts.passed, counts.skipped), (1, 1, 2));
    }

    /// §7: a request passes when both sides pass and they match.
    #[test]
    fn counts_follow_passed() {
        let mut board = board(4);
        board.finish(0, compared(true));
        board.finish(1, compared(false));
        let mut failed = compared(true);
        failed.sides[1].status = None;
        failed.comparison = None;
        board.finish(2, failed);
        let counts = board.counts();
        assert_eq!((counts.done, counts.passed, counts.failed, counts.skipped), (3, 1, 2, 0));
    }
}
