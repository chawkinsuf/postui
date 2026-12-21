//! A compare run's two times compared, for display only (compare response
//! time spec 2026-12-20, task #355): side B is the side described, side A
//! the one it is compared against, so `slower` and `+` mean side B took
//! longer (R9). A factor (`2.89× slower`) and a difference (`+231 ms`), and
//! `--speed` says which of them show (R2). Nothing here decides a match, a
//! pass or the exit status (R7).

use super::super::paint::{Seg, Tone, pad_left, pad_right, plain, seg, time, toned};
use crate::cli::out::count;
use serde::Serialize;

/// The factor column's width: the number in 4, `×`, a space, `slower`.
const FACTOR_COL: usize = 12;
/// The difference column's width: `+`/`-` and a time as a cell shows it.
const DIFF_COL: usize = 7;

/// What a compare run shows of the two times (`--speed`, R2, R6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Speed {
    /// The factor, `2.89× slower`: the default (R6).
    #[default]
    Factor,
    /// The difference, `+231 ms`.
    Diff,
    Both,
    /// Neither: the rows and the finish as before #355.
    Off,
}

impl Speed {
    /// Each value, in the order `-i` steps through them.
    pub const ALL: [Speed; 4] = [Speed::Factor, Speed::Diff, Speed::Both, Speed::Off];

    /// The word `--speed` takes.
    pub fn as_str(self) -> &'static str {
        match self {
            Speed::Factor => "factor",
            Speed::Diff => "diff",
            Speed::Both => "both",
            Speed::Off => "none",
        }
    }

    pub fn parse(word: &str) -> Option<Speed> {
        Speed::ALL.into_iter().find(|speed| speed.as_str() == word)
    }

    fn factor(self) -> bool {
        matches!(self, Speed::Factor | Speed::Both)
    }

    fn diff(self) -> bool {
        matches!(self, Speed::Diff | Speed::Both)
    }
}

/// Which side was faster, as the JSON says it (R15).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(in crate::cli) enum Faster {
    A,
    B,
    Same,
}

/// Two sides' times to the last byte, in whole milliseconds (R4, R16).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::cli) struct Times {
    pub a: u64,
    pub b: u64,
}

impl Times {
    pub fn faster(self) -> Faster {
        match self.a.cmp(&self.b) {
            std::cmp::Ordering::Less => Faster::A,
            std::cmp::Ordering::Greater => Faster::B,
            std::cmp::Ordering::Equal => Faster::Same,
        }
    }

    /// `slower` or `faster`, for side B; never asked of equal times.
    fn word(self) -> &'static str {
        if self.b > self.a { "slower" } else { "faster" }
    }

    /// The slower time over the faster, each taken as at least 1 ms: two
    /// decimals under 10, one under 100, whole from there (R10).
    fn ratio(self) -> String {
        let (hi, lo) = (self.a.max(self.b).max(1), self.a.min(self.b).max(1));
        let f = hi as f64 / lo as f64;
        // By the text, so a value that rounds up to 10 or 100 takes the
        // next form.
        let two = format!("{f:.2}");
        if two.len() <= 4 {
            return two;
        }
        let one = format!("{f:.1}");
        if one.len() <= 4 { one } else { format!("{f:.0}") }
    }

    /// The factor with `mark` after the number (`×`, or `x` in the plain
    /// text), then `slower` or `faster`; `equal` when the times are (R3).
    fn factor(self, mark: &str) -> String {
        if self.a == self.b {
            return "equal".to_string();
        }
        format!("{}{mark} {}", self.ratio(), self.word())
    }

    /// Side B's time less side A's, signed, in `form` (R11).
    fn diff(self, form: fn(u64) -> String) -> String {
        let sign = match self.faster() {
            Faster::A => "+",
            Faster::B => "-",
            Faster::Same => "",
        };
        format!("{sign}{}", form(self.a.abs_diff(self.b)))
    }

    /// The colour of the live view's numbers: green when side B is faster,
    /// red when it is slower, none when the times are equal (R13).
    fn tone(self) -> Option<Tone> {
        match self.faster() {
            Faster::A => Some(Tone::Slower),
            Faster::B => Some(Tone::Faster),
            Faster::Same => None,
        }
    }

    /// The live view's factor, [`FACTOR_COL`] wide: the number right in 4
    /// columns, wider only past 9999× (spec §4), then the word, dim.
    fn factor_cell(self) -> Vec<Seg> {
        if self.a == self.b {
            return vec![plain(pad_right("equal", FACTOR_COL))];
        }
        vec![
            seg(format!("{}×", pad_left(&self.ratio(), 4)), self.tone(), 0),
            toned(format!(" {}", self.word()), Tone::Dim),
        ]
    }

    /// The live view's difference, right in [`DIFF_COL`], in the cells'
    /// time form (`+1.2 s`).
    fn diff_cell(self) -> Vec<Seg> {
        vec![seg(pad_left(&self.diff(time), DIFF_COL), self.tone(), 0)]
    }
}

/// Whole milliseconds, as the plain text's cells give a time.
fn ms(ms: u64) -> String {
    format!("{ms} ms")
}

/// The live view's column for a row: the two spaces and each form `speed`
/// shows, blank to the same width when the row is not compared (R8).
pub(super) fn column(times: Option<Times>, speed: Speed) -> Vec<Seg> {
    let blank = |cols: usize| vec![plain(" ".repeat(cols))];
    let mut out = Vec::new();
    if speed.factor() {
        out.push(plain("  "));
        out.extend(times.map_or_else(|| blank(FACTOR_COL), Times::factor_cell));
    }
    if speed.diff() {
        out.push(plain("  "));
        out.extend(times.map_or_else(|| blank(DIFF_COL), Times::diff_cell));
    }
    out
}

/// The plain text's columns for a row, ASCII, `-` where the row is not
/// compared (R14).
pub(super) fn plain_columns(times: Option<Times>, speed: Speed) -> Vec<String> {
    let shown = |form: fn(Times) -> String| times.map_or_else(|| "-".to_string(), form);
    let mut out = Vec::new();
    if speed.factor() {
        out.push(shown(|t| t.factor("x")));
    }
    if speed.diff() {
        out.push(shown(|t| t.diff(ms)));
    }
    out
}

/// How many compared requests side A was faster on, side B, and neither:
/// side B slower, faster, equal.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub(in crate::cli) struct FasterCounts {
    pub a: usize,
    pub b: usize,
    pub same: usize,
}

impl FasterCounts {
    pub fn add(&mut self, faster: Faster) {
        match faster {
            Faster::A => self.a += 1,
            Faster::B => self.b += 1,
            Faster::Same => self.same += 1,
        }
    }
}

/// The finish's line under the per-side sums (R12): side B against side A
/// over the sums `sums`, by what `speed` shows, then how many requests it
/// was slower, faster and equal on, a count of 0 left out. `None` with
/// `none`, or with nothing compared. `live` is the live view's form (`×`,
/// a second to two decimals, ` · `); else the plain text's (`x`, whole
/// milliseconds, `, `).
pub(super) fn summary(
    labels: &[String; 2],
    sums: Times,
    counts: FasterCounts,
    speed: Speed,
    live: bool,
) -> Option<String> {
    let compared = counts.a + counts.b + counts.same;
    if speed == Speed::Off || compared == 0 {
        return None;
    }
    let [a, b] = labels;
    let overall = if sums.a == sums.b {
        format!("{b} and {a} equal overall")
    } else {
        let mut by = Vec::new();
        if speed.factor() {
            by.push(format!("{}{}", sums.ratio(), if live { "×" } else { "x" }));
        }
        if speed.diff() {
            let gap = sums.a.abs_diff(sums.b);
            by.push(if live { format!("{:.2} s", gap as f64 / 1000.0) } else { ms(gap) });
        }
        format!("{b} {} {} than {a} overall", by.join(" and "), sums.word())
    };
    let mut parts = vec![overall];
    // The noun goes on the first count shown.
    let mut noun = true;
    for (n, what) in [(counts.a, "slower"), (counts.b, "faster"), (counts.same, "equal")] {
        if n == 0 {
            continue;
        }
        let n = if noun { count(n, "request") } else { n.to_string() };
        parts.push(format!("{what} on {n}"));
        noun = false;
    }
    Some(parts.join(if live { " · " } else { ", " }))
}

#[cfg(test)]
mod tests {
    use super::super::super::paint::paint;
    use super::*;
    use crate::ui::cells;

    fn t(a: u64, b: u64) -> Times {
        Times { a, b }
    }

    /// R3, R9: side B slower, faster, equal.
    #[test]
    fn the_verdict() {
        assert_eq!(t(122, 353).faster(), Faster::A);
        assert_eq!(t(642, 191).faster(), Faster::B);
        assert_eq!(t(41, 41).faster(), Faster::Same);
        assert_eq!(t(0, 0).faster(), Faster::Same);
        assert_eq!(t(0, 3).faster(), Faster::A);
    }

    /// R10: two decimals under 10×, one under 100×, whole from there, and a
    /// value that rounds up to the next form takes it.
    #[test]
    fn the_factor() {
        assert_eq!(t(122, 353).factor("×"), "2.89× slower");
        assert_eq!(t(642, 191).factor("×"), "3.36× faster");
        assert_eq!(t(41, 42).factor("x"), "1.02x slower");
        assert_eq!(t(41, 41).factor("×"), "equal");
        assert_eq!(t(10, 123).factor("×"), "12.3× slower");
        assert_eq!(t(1, 123).factor("×"), "123× slower");
        assert_eq!(t(1, 1234).factor("×"), "1234× slower");
        // 9.996 is 10.00 to two decimals: one decimal.
        assert_eq!(t(1000, 9996).factor("×"), "10.0× slower");
        assert_eq!(t(10, 9996).factor("×"), "1000× slower");
        // Under 0.5% apart: still says which way (§8, call 4).
        assert_eq!(t(1000, 1004).factor("×"), "1.00× slower");
    }

    /// R10: 0 ms counts as 1 ms, so there is always a factor.
    #[test]
    fn zero_ms_counts_as_one() {
        assert_eq!(t(0, 1).factor("×"), "1.00× slower");
        assert_eq!(t(0, 5).factor("×"), "5.00× slower");
        assert_eq!(t(7, 0).factor("×"), "7.00× faster");
        assert_eq!(t(0, 0).factor("×"), "equal");
    }

    /// R11: signed, in the cells' form live and whole milliseconds plain;
    /// `0 ms` when equal.
    #[test]
    fn the_difference() {
        assert_eq!(t(122, 353).diff(time), "+231 ms");
        assert_eq!(t(642, 191).diff(time), "-451 ms");
        assert_eq!(t(1442, 2641).diff(time), "+1.2 s");
        assert_eq!(t(1442, 2641).diff(ms), "+1199 ms");
        assert_eq!(t(41, 41).diff(time), "0 ms");
        assert_eq!(t(41, 41).diff(ms), "0 ms");
    }

    /// Spec §4: each option's column is as wide on every row, blank or not,
    /// and a factor past 9999× takes the columns it needs.
    #[test]
    fn the_live_column() {
        let column = |times, speed| paint(&super::column(times, speed), false);
        let pair = Some(t(122, 353));
        assert_eq!(column(pair, Speed::Factor), "  2.89× slower");
        assert_eq!(column(Some(t(41, 41)), Speed::Factor), "  equal       ");
        assert_eq!(column(Some(t(10, 123)), Speed::Factor), "  12.3× slower");
        assert_eq!(column(Some(t(1, 123)), Speed::Factor), "   123× slower");
        assert_eq!(column(pair, Speed::Diff), "  +231 ms");
        assert_eq!(column(Some(t(1442, 2641)), Speed::Diff), "   +1.2 s");
        assert_eq!(column(Some(t(41, 41)), Speed::Diff), "     0 ms");
        assert_eq!(column(pair, Speed::Both), "  2.89× slower  +231 ms");
        assert_eq!(column(pair, Speed::Off), "");
        // A row gains 14 columns with `factor`, 9 with `diff`, 23 with
        // `both` and none with `none`, compared or not.
        for (speed, width) in Speed::ALL.into_iter().zip([14, 9, 23, 0]) {
            for times in [pair, Some(t(41, 41)), Some(t(1, 123)), Some(t(1, 9000)), None] {
                assert_eq!(cells(&column(times, speed)), width, "{speed:?} {times:?}");
            }
        }
        assert_eq!(column(Some(t(1, 12_345)), Speed::Factor), "  12345× slower");
    }

    /// R14: the plain text's columns, ASCII, `-` where not compared.
    #[test]
    fn the_plain_columns() {
        let pair = Some(t(1442, 2641));
        assert_eq!(plain_columns(pair, Speed::Both), ["1.83x slower", "+1199 ms"]);
        assert_eq!(plain_columns(pair, Speed::Factor), ["1.83x slower"]);
        assert_eq!(plain_columns(pair, Speed::Diff), ["+1199 ms"]);
        assert_eq!(plain_columns(None, Speed::Both), ["-", "-"]);
        assert!(plain_columns(pair, Speed::Off).is_empty());
    }

    fn labels() -> [String; 2] {
        ["v1".into(), "v2".into()]
    }

    fn counts(a: usize, b: usize, same: usize) -> FasterCounts {
        FasterCounts { a, b, same }
    }

    /// R12: the line for each option, live and plain.
    #[test]
    fn the_summary_for_each_option() {
        let sums = t(2534, 3538);
        let c = counts(4, 2, 1);
        let line = |speed, live| summary(&labels(), sums, c, speed, live);
        assert_eq!(
            line(Speed::Factor, true).unwrap(),
            "v2 1.40× slower than v1 overall · slower on 4 requests · faster on 2 · equal on 1"
        );
        assert_eq!(
            line(Speed::Diff, true).unwrap(),
            "v2 1.00 s slower than v1 overall · slower on 4 requests · faster on 2 · equal on 1"
        );
        assert_eq!(
            line(Speed::Both, true).unwrap(),
            "v2 1.40× and 1.00 s slower than v1 overall · slower on 4 requests · faster on 2 · \
             equal on 1"
        );
        assert_eq!(
            line(Speed::Both, false).unwrap(),
            "v2 1.40x and 1004 ms slower than v1 overall, slower on 4 requests, faster on 2, \
             equal on 1"
        );
        assert_eq!(line(Speed::Off, true), None);
    }

    /// R12: side B faster and equal overall, a count of 0 left out, one
    /// request, and no line when nothing was compared.
    #[test]
    fn the_summary_each_way() {
        let line = |sums, c, live| summary(&labels(), sums, c, Speed::Factor, live);
        assert_eq!(
            line(t(3000, 1000), counts(0, 3, 0), true).unwrap(),
            "v2 3.00× faster than v1 overall · faster on 3 requests"
        );
        assert_eq!(
            line(t(500, 500), counts(1, 1, 0), true).unwrap(),
            "v2 and v1 equal overall · slower on 1 request · faster on 1"
        );
        assert_eq!(
            line(t(41, 41), counts(0, 0, 1), false).unwrap(),
            "v2 and v1 equal overall, equal on 1 request"
        );
        assert_eq!(line(t(0, 0), counts(0, 0, 0), true), None);
        let ab = ["A".to_string(), "B".to_string()];
        assert_eq!(
            summary(&ab, t(1000, 1400), counts(1, 0, 0), Speed::Factor, true).unwrap(),
            "B 1.40× slower than A overall · slower on 1 request"
        );
    }

    #[test]
    fn the_words() {
        for speed in Speed::ALL {
            assert_eq!(Speed::parse(speed.as_str()), Some(speed));
        }
        assert_eq!(Speed::parse("fast"), None);
        assert_eq!(Speed::default(), Speed::Factor);
        assert_eq!(serde_json::to_value(Faster::Same).unwrap(), "same");
    }
}
