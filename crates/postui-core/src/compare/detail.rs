//! What `--details list` and `diff` print under a compare run's row (compare
//! details spec 2026-12-24): every place where the two responses differ,
//! with both values, or in place of the body's a line [`diff`] of the two.
//! The bodies are dropped once a request is compared, so the lines are made
//! with the comparison.

mod diff;

use std::time::Duration;

use self::diff::NoDiff;
use super::{Difference, Found, MAX_DIFFERENCES, Side, first_differing_line};
use crate::jq::diff::{Masks, SecretPart};
use crate::jq::{self, JqDocument};

/// The longest a diff may take (D12).
pub(super) const DIFF_TIME: Duration = Duration::from_secs(5);

/// What to write of a comparison beside the comparison itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detail {
    /// Nothing: a [`Comparison`](super::Comparison) has the summary.
    Summary,
    /// Each place that differs with both values, `limit` of them and as
    /// many headers. 0 is no limit, and nothing cut (D6).
    List { limit: usize },
    /// As a list, but `limit` lines of a diff for the bodies, compared
    /// `exact`: `shape`'s differences aren't of values.
    Diff { limit: usize },
}

impl Detail {
    /// How many headers to keep: the comparison's own, or more if more are
    /// shown.
    pub(super) fn head_cap(self) -> usize {
        match self {
            Detail::Summary => MAX_DIFFERENCES,
            Detail::List { limit: 0 } | Detail::Diff { limit: 0 } => usize::MAX,
            Detail::List { limit } | Detail::Diff { limit } => limit.max(MAX_DIFFERENCES),
        }
    }

    /// How many of the body's differences to keep. A diff has no use for
    /// them.
    pub(super) fn body_cap(self) -> usize {
        match self {
            Detail::Diff { .. } => MAX_DIFFERENCES,
            _ => self.head_cap(),
        }
    }

    /// How many of a longer array's extra items to keep.
    pub(super) fn extras(self) -> usize {
        match self {
            Detail::Summary | Detail::Diff { .. } => 0,
            Detail::List { limit: 0 } => usize::MAX,
            Detail::List { .. } => 3,
        }
    }
}

/// What to write, what the two sides are called (masked already), and the
/// mask everything from a response goes through.
pub struct View<'a> {
    pub detail: Detail,
    pub labels: [&'a str; 2],
    pub mask: &'a dyn Fn(&str) -> String,
    /// The secrets that are JSON themselves (`jq::diff::secret_parts`).
    pub json_secrets: &'a [SecretPart],
}

impl View<'_> {
    pub(super) fn masks(&self) -> Masks<'_> {
        Masks::new(self.mask, self.json_secrets)
    }
}

/// One line under a row, masked and with no control character in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailLine {
    pub kind: LineKind,
    pub text: String,
}

/// What a [`DetailLine`] is, for its colour and what goes before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// Where the responses differ, or a difference said in one line.
    Head,
    /// What one side has there: `text` is the value, without the side's
    /// label.
    Side(Side),
    /// A diff's line both sides have: `text` starts with two spaces.
    Same,
    /// A diff's line only side A has: `text` starts with `- `.
    Removed,
    /// A diff's line only side B has: `text` starts with `+ `.
    Added,
    /// About the lines around it: which sides a diff is of, where in the
    /// bodies its next lines are, what a limit left out.
    Note,
}

/// The most characters of a value shown (D6).
const SHOWN_CHARS: usize = 200;
/// How many of them come before the point where two cut values part.
const BEFORE_PARTING: usize = 40;

/// The two bodies, for what the differences found don't hold.
pub(super) struct Bodies<'a> {
    /// As they arrived.
    pub sent: [&'a [u8]; 2],
    /// Compared `exact`, two JSON bodies as they were compared, the skip
    /// paths removed.
    pub json: Option<(JqDocument, JqDocument)>,
}

/// The lines for `head`, the status and the headers, then `body`. A diff
/// that takes longer than `diff_time` gives way to the list.
pub(super) fn lines(
    view: &View,
    head: &Found,
    body: &Found,
    bodies: &Bodies,
    diff_time: Duration,
) -> Vec<DetailLine> {
    let (Detail::List { limit } | Detail::Diff { limit }) = view.detail else {
        return Vec::new();
    };
    let mut out = Writer { view, whole: limit == 0, sent: bodies.sent, lines: Vec::new() };
    let count = if limit == 0 { usize::MAX } else { limit };
    out.entries(head, count, "header");
    if let Detail::Diff { .. } = view.detail {
        let diffed = match (body.kept.first(), &bodies.json) {
            (None, _) => Ok(()),
            (Some(Difference::Text { .. }), _) => out.text_diff(count, diff_time),
            (Some(_), Some((a, b))) => out.json_diff(a, b, count, diff_time),
            // One line each.
            (Some(_), None) => {
                out.entries(body, count, "difference");
                Ok(())
            }
        };
        let Err(why) = diffed else { return out.lines };
        if why == NoDiff::TooLong {
            let secs = DIFF_TIME.as_secs();
            let note = format!("the diff took over {secs} seconds, so this is the list");
            out.push(LineKind::Note, note);
        }
        if let Some((a, b)) = &bodies.json {
            // `body` holds what a diff needs, not a list.
            let list = Detail::List { limit };
            let (cap, extras) = (list.body_cap(), list.extras());
            let mut found = Found { cap, extras, mask: view.masks(), ..Found::default() };
            jq::diff::exact(a, b, &mut found);
            out.entries(&found, count, "difference");
            return out.lines;
        }
    }
    out.entries(body, count, "difference");
    out.lines
}

struct Writer<'a> {
    view: &'a View<'a>,
    /// Values are shown whole.
    whole: bool,
    /// The bodies as they arrived.
    sent: [&'a [u8]; 2],
    lines: Vec<DetailLine>,
}

impl Writer<'_> {
    fn push(&mut self, kind: LineKind, text: impl Into<String>) {
        self.lines.push(DetailLine { kind, text: text.into() });
    }

    /// `text`, from a response, as it is printed.
    fn shown(&self, text: &str) -> String {
        escaped(&(self.view.mask)(text))
    }

    fn label(&self, side: Side) -> &str {
        match side {
            Side::A => self.view.labels[0],
            Side::B => self.view.labels[1],
        }
    }

    /// The first `limit` of `found`'s entries, the status not counted, and
    /// how many `what`s are left.
    fn entries(&mut self, found: &Found, limit: usize, what: &str) {
        let is_status = |d: &&Difference| matches!(d, Difference::Status { .. });
        for status in found.kept.iter().filter(is_status) {
            self.entry(status);
        }
        let counted = || found.kept.iter().filter(|d| !is_status(d));
        for d in counted().take(limit) {
            self.entry(d);
        }
        let left = counted().count().saturating_sub(limit) + found.more;
        self.left_out(left, what);
    }

    /// The last line of what a limit cut.
    fn left_out(&mut self, left: usize, what: &str) {
        if left > 0 {
            let more = more(left, what);
            self.push(LineKind::Note, format!("{more} (--details-limit 0 for all)"));
        }
    }

    fn entry(&mut self, d: &Difference) {
        match d {
            // One line says all there is.
            Difference::Status { .. }
            | Difference::Bytes { .. }
            | Difference::JsonOnOne { .. }
            | Difference::Skip { .. } => {
                let line = escaped(&d.line(self.view.labels, self.view.mask));
                self.push(LineKind::Head, line);
            }
            Difference::Header { name, a, b } => {
                let at = format!("header {}", self.shown(name));
                self.place(at, a.as_deref(), b.as_deref());
            }
            Difference::Value { at, a, b } | Difference::Kinds { at, a, b } => {
                self.place(self.shown(at), Some(a), Some(b));
            }
            Difference::OnlyOn { at, side: Side::A, value, .. } => {
                self.place(self.shown(at), Some(value), None);
            }
            Difference::OnlyOn { at, side: Side::B, value, .. } => {
                self.place(self.shown(at), None, Some(value));
            }
            Difference::Length { at, a, b, extra } => self.length(at, *a, *b, extra),
            Difference::Text { .. } => self.text(),
        }
    }

    /// `at` and under it what each side has there. A side that has nothing
    /// is named in the first line only.
    fn place(&mut self, at: String, a: Option<&str>, b: Option<&str>) {
        let only = |side| format!("{at}: only on {}", self.label(side));
        let head = match (a, b) {
            (Some(_), None) => only(Side::A),
            (None, Some(_)) => only(Side::B),
            _ => at,
        };
        self.push(LineKind::Head, head);
        let values = [a, b].map(|v| v.map(|v| self.shown(v)));
        let texts = values.each_ref().map(|v| v.as_deref().unwrap_or_default());
        let cut = if self.whole { texts.map(str::to_string) } else { cut(texts) };
        for ((side, had), text) in [Side::A, Side::B].into_iter().zip(&values).zip(cut) {
            if had.is_some() {
                self.push(LineKind::Side(side), text);
            }
        }
    }

    /// Two arrays of `a` and `b` items at `at`, or streams of that many
    /// values when it is empty, and the first of the longer one's `extra`.
    fn length(&mut self, at: &str, a: usize, b: usize, extra: &[String]) {
        let (at, what) = match at {
            "" => (String::new(), "value"),
            at => (format!("{}: ", self.shown(at)), "item"),
        };
        self.push(LineKind::Head, format!("{at}{a} {what}s vs {b}"));
        let side = LineKind::Side(if a > b { Side::A } else { Side::B });
        for (n, value) in extra.iter().enumerate() {
            let value = self.shown(value);
            let value = if self.whole { value } else { cut([&value, ""])[0].clone() };
            let n = a.min(b) + n;
            let index = if at.is_empty() { format!("value {}:", n + 1) } else { format!("[{n}]") };
            self.push(side, format!("{index} {value}"));
        }
        let left = a.abs_diff(b) - extra.len();
        if left > 0 {
            self.push(side, more(left, what));
        }
    }

    /// Two bodies that aren't JSON, each masked whole.
    fn masked_bodies(&self) -> [String; 2] {
        self.sent.map(|body| (self.view.mask)(&String::from_utf8_lossy(body)))
    }

    /// The first line where two bodies that aren't JSON differ, once masked
    /// whole: a secret may run over lines.
    fn text(&mut self) {
        let [a, b] = self.masked_bodies();
        if a == b {
            self.push(LineKind::Head, ONLY_MASKED);
            return;
        }
        let line = first_differing_line(&a, &b);
        let nth = |text: &'_ str| text.split('\n').nth(line - 1).map(str::to_string);
        let (a, b) = (nth(&a), nth(&b));
        self.place(format!("body, line {line}"), a.as_deref(), b.as_deref());
    }
}

/// Two text bodies differ, and masked they don't.
const ONLY_MASKED: &str = "the bodies differ only in masked values";

/// `… 1 more item`, `… 17 more items`.
fn more(n: usize, what: &str) -> String {
    format!("… {n} more {what}{}", if n == 1 { "" } else { "s" })
}

/// `text` with each control character as an escape (`\r`, `\u{1b}`): a
/// response can't send commands to the terminal or break its line.
fn escaped(text: &str) -> String {
    if !text.contains(char::is_control) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() { out.extend(c.escape_debug()) } else { out.push(c) }
    }
    out
}

/// What each side has at one place, both whole when both are short enough.
/// Else both are cut to the same [`SHOWN_CHARS`] characters, from a little
/// before the point where they part so that it shows, with `…` as the first
/// or last of them where something was cut.
fn cut(texts: [&str; 2]) -> [String; 2] {
    let long = |text: &&str| text.chars().nth(SHOWN_CHARS).is_some();
    if !texts.iter().any(long) {
        return texts.map(str::to_string);
    }
    let parting = texts[0].chars().zip(texts[1].chars()).take_while(|(a, b)| a == b).count();
    let start = if parting < SHOWN_CHARS - BEFORE_PARTING { 0 } else { parting - BEFORE_PARTING };
    texts.map(|text| {
        let mut chars = text.chars().skip(start);
        let mut shown: Vec<char> = chars.by_ref().take(SHOWN_CHARS).collect();
        if chars.next().is_some() {
            shown[SHOWN_CHARS - 1] = '…';
        }
        match shown.first_mut() {
            Some(first) if start > 0 => *first = '…',
            _ => {}
        }
        shown.into_iter().collect()
    })
}

#[cfg(test)]
mod tests {
    use super::super::{Response, Skips, Strictness, compare};
    use super::*;
    use std::time::Duration;

    type Headers = Vec<(String, Vec<u8>)>;

    /// The mask of a run with no secrets.
    pub(super) fn plain(text: &str) -> String {
        text.to_string()
    }

    /// A 200 with `headers` and `body`.
    pub(super) fn response<'a>(headers: &'a Headers, body: &'a str) -> Response<'a> {
        Response { status: 200, headers, body: body.as_bytes() }
    }

    /// `lines` as the plain text has them: a side's under its label.
    fn joined(lines: Vec<DetailLine>) -> Vec<String> {
        let line = |line: DetailLine| match line.kind {
            LineKind::Side(Side::A) => format!("  v1  {}", line.text),
            LineKind::Side(Side::B) => format!("  v2  {}", line.text),
            _ => line.text,
        };
        lines.into_iter().map(line).collect()
    }

    /// What `detail` writes for two responses, with `mask`.
    pub(super) fn lines_with(
        strictness: Strictness,
        detail: Detail,
        a: &Response,
        b: &Response,
        mask: &dyn Fn(&str) -> String,
    ) -> Vec<String> {
        let view = View { detail, labels: ["v1", "v2"], mask, json_secrets: &[] };
        let time = Duration::from_secs(1);
        joined(compare(strictness, a, b, &Skips::default(), time, &view).1)
    }

    /// The list for two responses, with `mask`.
    fn list_with(
        strictness: Strictness,
        limit: usize,
        a: &Response,
        b: &Response,
        mask: &dyn Fn(&str) -> String,
    ) -> Vec<String> {
        lines_with(strictness, Detail::List { limit }, a, b, mask)
    }

    /// The list for two bodies, `exact` and unmasked.
    fn list(limit: usize, a: &str, b: &str) -> Vec<String> {
        let no = Headers::new();
        let mask = |text: &str| text.to_string();
        list_with(Strictness::Exact, limit, &response(&no, a), &response(&no, b), &mask)
    }

    pub(super) fn headers(pairs: &[(&str, &str)]) -> Headers {
        pairs.iter().map(|(n, v)| (n.to_string(), v.as_bytes().to_vec())).collect()
    }

    /// §2 of the spec: the example, whole.
    #[test]
    fn a_list_has_each_place_with_both_values() {
        let (ha, hb) = (headers(&[("x-served-by", "a")]), headers(&[("x-served-by", "b")]));
        let a = response(
            &ha,
            r#"{"total":120,"items":[{"price":1},{"price":40}],"customer":{},"legacy_id":"ord_991"}"#,
        );
        let b = response(
            &hb,
            r#"{"total":118.5,"items":[{"price":1},{"price":38.5},{"sku":"C-3","price":0}],"customer":{"phone":null}}"#,
        );
        let plain = |text: &str| text.to_string();
        assert_eq!(
            list_with(Strictness::Exact, 100, &a, &b, &plain),
            [
                "header x-served-by",
                "  v1  a",
                "  v2  b",
                ".total",
                "  v1  120",
                "  v2  118.5",
                ".items: 2 items vs 3",
                r#"  v2  [2] {"sku":"C-3","price":0}"#,
                ".items[1].price",
                "  v1  40",
                "  v2  38.5",
                ".customer.phone: only on v2",
                "  v2  null",
                ".legacy_id: only on v1",
                r#"  v1  "ord_991""#,
            ]
        );
        assert_eq!(list_with(Strictness::Exact, 100, &a, &a, &plain), [""; 0]);
    }

    /// D9: the status first, alone when it ends the comparison; a header
    /// one side has; a skip entry's error.
    #[test]
    fn a_list_starts_with_the_status_and_headers() {
        let (ha, hb) = (headers(&[("etag", "1")]), headers(&[]));
        let plain = |text: &str| text.to_string();
        let a = response(&ha, "1");
        let b = |status| Response { status, ..response(&hb, "2") };
        assert_eq!(
            list_with(Strictness::Exact, 100, &a, &b(201), &plain),
            [
                "status differs: 200 vs 201",
                "header etag: only on v1",
                "  v1  1",
                ".",
                "  v1  1",
                "  v2  2"
            ]
        );
        assert_eq!(
            list_with(Strictness::Exact, 100, &a, &b(400), &plain),
            ["status differs: 200 vs 400, headers and body not compared"]
        );
        let skips = Skips { headers: vec!["etag".into()], paths: vec![".x[".into()] };
        let detail = Detail::List { limit: 9 };
        let view = View { detail, labels: ["v1", "v2"], mask: &plain, json_secrets: &[] };
        let time = Duration::from_secs(1);
        let (_, lines) = compare(Strictness::Exact, &a, &b(200), &skips, time, &view);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].text.starts_with("compare: skip '.x[' doesn't compile: "), "{lines:?}");
    }

    /// The kinds of `shape`; a stream's values; bodies that aren't JSON.
    #[test]
    fn a_list_of_each_kind_of_body() {
        let no = Headers::new();
        let plain = |text: &str| text.to_string();
        let shape = |a: &str, b: &str| {
            list_with(Strictness::Shape, 100, &response(&no, a), &response(&no, b), &plain)
        };
        assert_eq!(
            shape(r#"{"id":1}"#, r#"{"id":"a","n":[]}"#),
            [".id", "  v1  number", "  v2  string", ".n: only on v2", "  v2  array"]
        );
        assert_eq!(
            list(100, r#"{"a":1} {"a":2}"#, r#"{"a":1}"#),
            ["2 values vs 1", r#"  v1  value 2: {"a":2}"#]
        );
        assert_eq!(
            list(100, "<p>\none\n</p>", "<p>\ntwo\n</p>"),
            ["body, line 2", "  v1  one", "  v2  two"]
        );
        assert_eq!(
            list(100, "a\nb", "a\nb\r\n\u{1b}[2J"),
            ["body, line 2", "  v1  b", r"  v2  b\r"]
        );
        assert_eq!(list(100, "a\nb", "a\nb\nc"), ["body, line 3: only on v2", "  v2  c"]);
        assert_eq!(list(100, "{}", "<p>"), ["body differs: JSON on v1, not on v2"]);
        let bytes = |body| Response { status: 200, headers: &no, body };
        assert_eq!(
            list_with(Strictness::Exact, 9, &bytes(b"\xff"), &bytes(b"\xff\x00"), &plain),
            ["body differs (1 B vs 2 B)"]
        );
    }

    /// D5, D6: the limit counts differences, and headers on their own; 0 is
    /// all of them.
    #[test]
    fn a_limit_counts_what_it_leaves_out() {
        let array = |v: u8| format!("[{}]", vec![format!(r#"{{"v":{v}}}"#); 3000].join(","));
        let (a, b) = (array(1), array(2));
        for (limit, left) in [(100, "2900"), (1000, "2000")] {
            let lines = list(limit, &a, &b);
            assert_eq!(lines.len(), limit * 3 + 1);
            assert_eq!(
                lines.last().unwrap(),
                &format!("… {left} more differences (--details-limit 0 for all)")
            );
        }
        assert_eq!(list(0, &a, &b).len(), 9000);
        assert_eq!(list(3000, &a, &b).len(), 9000);
        assert_eq!(
            list(2999, &a, &b).last().unwrap(),
            "… 1 more difference (--details-limit 0 for all)"
        );

        let many = |v: &str| -> Headers {
            (0..150).map(|n| (format!("x-{n}"), v.as_bytes().to_vec())).collect()
        };
        let (ha, hb) = (many("1"), many("2"));
        let plain = |text: &str| text.to_string();
        let (ra, rb) = (response(&ha, "[1]"), Response { status: 201, ..response(&hb, "[2]") });
        let lines = list_with(Strictness::Exact, 100, &ra, &rb, &plain);
        assert_eq!(lines.len(), 1 + 300 + 1 + 3);
        assert_eq!(lines[301], "… 50 more headers (--details-limit 0 for all)");
        assert_eq!(lines[302], ".[0]");
        assert_eq!(list_with(Strictness::Exact, 0, &ra, &rb, &plain).len(), 1 + 450 + 3);
    }

    /// What a list keeps doesn't show in the comparison: the first 100 and
    /// the same counts.
    #[test]
    fn the_comparison_is_the_same_with_a_list() {
        let many = |v: &str| -> Headers {
            (0..150).map(|n| (format!("x-{n}"), v.as_bytes().to_vec())).collect()
        };
        let (ha, hb) = (many("1"), many("2"));
        let plain = |text: &str| text.to_string();
        let array = |v: u8| format!("[{}]", vec![v.to_string(); 300].join(","));
        let (ba, bb) = (array(1), array(2));
        for headers in [true, false] {
            let hb = if headers { &hb } else { &ha };
            let (a, b) = (response(&ha, &ba), Response { status: 201, ..response(hb, &bb) });
            let with = |detail| {
                let view = View { detail, labels: ["v1", "v2"], mask: &plain, json_secrets: &[] };
                let time = Duration::from_secs(1);
                compare(Strictness::Exact, &a, &b, &Skips::default(), time, &view).0
            };
            let summary = with(Detail::Summary);
            assert_eq!(summary.differences.len(), 100);
            assert_eq!(summary.more, if headers { 351 } else { 201 });
            assert_eq!(summary.more_headers, if headers { 51 } else { 0 });
            for limit in [0, 1, 100, 1000] {
                assert_eq!(with(Detail::List { limit }), summary, "{limit}");
                assert_eq!(with(Detail::Diff { limit }), summary, "{limit}");
            }
        }
    }

    /// D6: at 0 a value is whole and every extra item shows; any other
    /// limit cuts both.
    #[test]
    fn a_limit_of_0_lifts_the_cuts() {
        let long = "x".repeat(500);
        let (a, b) = (format!(r#"["{long}",[]]"#), format!(r#"["y",{:?}]"#, vec![7; 20]));
        let whole = list(0, &a, &b);
        assert_eq!(whole[1], format!("  v1  \"{long}\""));
        assert_eq!(whole.len(), 3 + 1 + 20);
        assert_eq!(whole.last().unwrap(), "  v2  [19] 7");
        let cut = list(1000, &a, &b);
        assert_eq!(cut[1], format!("  v1  \"{}…", "x".repeat(198)));
        assert_eq!(cut[2], r#"  v2  "y""#);
        assert_eq!(
            cut[3..],
            [
                ".[1]: 0 items vs 20",
                "  v2  [0] 7",
                "  v2  [1] 7",
                "  v2  [2] 7",
                "  v2  … 17 more items"
            ]
        );
    }

    /// Both sides show one window of 200 characters, with the point where
    /// they part in it.
    #[test]
    fn a_long_value_is_cut_around_where_they_part() {
        let (same, rest) = ("s".repeat(300), "r".repeat(300));
        let [a, b] = cut([&format!("{same}A{rest}"), &format!("{same}B")]);
        assert_eq!(a, format!("…{}A{}…", "s".repeat(39), "r".repeat(158)));
        assert_eq!(b, format!("…{}B", "s".repeat(39)));
        // Early enough, the start stays.
        let [a, b] = cut([&format!("{}A{rest}", "s".repeat(159)), "s"]);
        assert_eq!(a, format!("{}A{}…", "s".repeat(159), "r".repeat(39)));
        assert_eq!(b, "s");
        // One the start of the other: it ends where they part.
        let [a, b] = cut([&same, &"s".repeat(301)]);
        assert_eq!((a.chars().count(), b.chars().count()), (40, 41));
        // 200 is not cut, in characters.
        let full = "é".repeat(200);
        assert_eq!(cut([&full, "x"]), [full.clone(), "x".into()]);
    }

    /// D13: masked in a header, a value, a key and a path; two text bodies
    /// that differ only in a secret, one over two lines, say so.
    #[test]
    fn a_list_is_masked() {
        let mask = |text: &str| text.replace("s\"3\ncret", "***").replace("t0k", "***");
        let (ha, hb) = (headers(&[("x-t", "a t0k")]), headers(&[("x-t", "b")]));
        let (a, b) = (
            response(&ha, r#"{"t0k":"s\"3\ncret","k":{"s\"3\ncret":1}}"#),
            response(&hb, r#"{"t0k":"x"}"#),
        );
        assert_eq!(
            list_with(Strictness::Exact, 100, &a, &b, &mask),
            [
                "header x-t",
                "  v1  a ***",
                "  v2  b",
                ".***",
                r#"  v1  "***""#,
                r#"  v2  "x""#,
                ".k: only on v1",
                r#"  v1  {"***":1}"#,
            ]
        );
        let no = Headers::new();
        let text = |a: &str, b: &str| {
            list_with(Strictness::Exact, 100, &response(&no, a), &response(&no, b), &mask)
        };
        assert_eq!(text("x s\"3\ncret y", "x t0k y"), ["the bodies differ only in masked values"]);
        assert_eq!(
            text("x s\"3\ncret\none", "x t0k\ntwo"),
            ["body, line 2", "  v1  one", "  v2  two"]
        );
    }
}
