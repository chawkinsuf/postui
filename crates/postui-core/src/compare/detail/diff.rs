//! `--details diff`: a line diff of two bodies that differ, in place of the
//! list of where they do (compare details spec 2026-12-24).

use std::hash::Hash;
use std::time::{Duration, Instant};

use similar::{Algorithm, DiffOp, capture_diff_slices_deadline, group_diff_ops};

use super::{LineKind, ONLY_MASKED, Writer, escaped, is_long, parting, window};
use crate::compare::Side;
use crate::jq::JqDocument;
use crate::jq::lines::{Line, Places, is_stream, lines};

/// The lines around a change that are printed with it.
const CONTEXT: usize = 3;

/// Why there is no diff to print, and a list is instead.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum NoDiff {
    /// It took longer than it may. `similar` then calls all that is left
    /// removed and added, so what it has is not worth printing (D12).
    TooLong,
    /// The bodies differ and none of their lines do: integers past 2^53
    /// against floats could, whose `==` isn't transitive.
    NoChange,
}

/// What each side's body is to [`Writer::changes`].
struct Sides<'a, L> {
    a: &'a [L],
    b: &'a [L],
    /// A line as it is printed, but for its gutter and the cut.
    text: &'a dyn Fn(&L) -> String,
    /// Where in that text, in bytes, what may be cut starts.
    value: &'a dyn Fn(&L, &str) -> usize,
    /// Where a line of one side is, or would be put before it. Asked for
    /// from the first line on.
    place: &'a mut dyn FnMut(Side, usize) -> String,
}

impl Writer<'_> {
    /// The diff of two JSON bodies, `limit` lines of it.
    pub(super) fn json_diff(
        &mut self,
        a: &JqDocument,
        b: &JqDocument,
        limit: usize,
        time: Duration,
    ) -> Result<(), NoDiff> {
        let stream = is_stream(a, b);
        let (a, b) = (lines(a), lines(b));
        let mask = self.view.mask;
        let (mut in_a, mut in_b) = (Places::new(&a, stream, mask), Places::new(&b, stream, mask));
        let text = |line: &Line| escaped(&mask(&line.text(mask)));
        // After the indent and the key; after the indent alone when the key
        // is long itself, or a mask lies over its end.
        let value = |line: &Line, text: &str| {
            let indent = text.len() - text.trim_start_matches(' ').len();
            let head = escaped(&mask(&line.head(mask)));
            match text.strip_prefix(&head) {
                Some(_) if !is_long(head.trim_start_matches(' ')) => head.len(),
                _ => indent,
            }
        };
        let mut place = |side, at| match side {
            Side::A => in_a.at(at),
            Side::B => in_b.at(at),
        };
        let sides = Sides { a: &a, b: &b, text: &text, value: &value, place: &mut place };
        self.changes(sides, limit, time)
    }

    /// The diff of two bodies that aren't JSON, masked whole first: a
    /// secret may run over lines.
    pub(super) fn text_diff(&mut self, limit: usize, time: Duration) -> Result<(), NoDiff> {
        let [a, b] = self.masked_bodies();
        if a == b {
            self.push(LineKind::Head, ONLY_MASKED);
            return Ok(());
        }
        let (a, b): (Vec<&str>, Vec<&str>) = (a.split('\n').collect(), b.split('\n').collect());
        let mut place = |_, at| format!("line {}", at + 1);
        let text = |line: &&str| escaped(line);
        let sides = Sides { a: &a, b: &b, text: &text, value: &|_, _| 0, place: &mut place };
        self.changes(sides, limit, time)
    }

    fn changes<L: Hash + Eq>(
        &mut self,
        mut sides: Sides<L>,
        limit: usize,
        time: Duration,
    ) -> Result<(), NoDiff> {
        let end = Instant::now() + time;
        let ops = capture_diff_slices_deadline(Algorithm::Myers, sides.a, sides.b, Some(end));
        if Instant::now() >= end {
            return Err(NoDiff::TooLong);
        }
        let groups = group_diff_ops(ops, CONTEXT);
        if groups.is_empty() {
            return Err(NoDiff::NoChange);
        }
        self.push(LineKind::Note, format!("--- {}", self.label(Side::A)));
        self.push(LineKind::Note, format!("+++ {}", self.label(Side::B)));
        let mut left = Left { limit, over: 0 };
        for group in groups {
            self.group(&mut sides, &group, &mut left);
        }
        self.left_out(left.over, "line");
        Ok(())
    }

    /// One `@@` line and the changes near each other under it.
    fn group<L>(&mut self, sides: &mut Sides<L>, ops: &[DiffOp], left: &mut Left) {
        if left.take(1) == 1 {
            let first = ops.iter().find(|op| !is_equal(op)).expect("a group has a change");
            let at_a = self.shown(&(sides.place)(Side::A, first.old_range().start));
            let at_b = self.shown(&(sides.place)(Side::B, first.new_range().start));
            let at = if at_a == at_b {
                at_a
            } else {
                format!("{} {at_a}, {} {at_b}", self.label(Side::A), self.label(Side::B))
            };
            self.push(LineKind::Note, format!("@@ {at} @@"));
        }
        let Sides { a, b, .. } = *sides;
        for run in ops.chunk_by(|x, y| !is_equal(x) && !is_equal(y)) {
            let old = run[0].old_range().start..run[run.len() - 1].old_range().end;
            let new = run[0].new_range().start..run[run.len() - 1].new_range().end;
            if is_equal(&run[0]) {
                self.side(LineKind::Same, &a[old], &[], sides, left);
            } else {
                self.side(LineKind::Removed, &a[old.clone()], &b[new.clone()], sides, left);
                self.side(LineKind::Added, &b[new], &a[old], sides, left);
            }
        }
    }

    /// `lines` as `kind`, a long value cut around where its line parts from
    /// the one of `others` that starts most like it.
    fn side<L>(
        &mut self,
        kind: LineKind,
        lines: &[L],
        others: &[L],
        sides: &Sides<L>,
        left: &mut Left,
    ) {
        let gutter = match kind {
            LineKind::Removed => "- ",
            LineKind::Added => "+ ",
            _ => "  ",
        };
        // The texts of `others`, sorted, once a line is cut.
        let mut sorted: Option<Vec<String>> = None;
        for line in &lines[..left.take(lines.len())] {
            let mut text = (sides.text)(line);
            if !self.whole && is_long(&text) {
                let (head, value) = text.split_at((sides.value)(line, &text));
                if is_long(value) {
                    let others = sorted.get_or_insert_with(|| {
                        let mut texts: Vec<String> = others.iter().map(sides.text).collect();
                        texts.sort_unstable();
                        texts
                    });
                    let parting = longest_start(others, &text).saturating_sub(head.chars().count());
                    text = format!("{head}{}", window(value, parting));
                }
            }
            self.push(kind, format!("{gutter}{text}"));
        }
    }
}

/// How many characters `text` starts with alike with the one of `sorted`
/// that shares the most. That is a neighbour of where `text` would go.
fn longest_start(sorted: &[String], text: &str) -> usize {
    let at = sorted.partition_point(|other| other.as_str() < text);
    let near = &sorted[at.saturating_sub(1)..sorted.len().min(at + 1)];
    near.iter().map(|other| parting(text, other)).max().unwrap_or(0)
}

fn is_equal(op: &DiffOp) -> bool {
    matches!(op, DiffOp::Equal { .. })
}

/// How many more lines may be printed, and how many weren't.
struct Left {
    limit: usize,
    over: usize,
}

impl Left {
    /// How many of the next `n` lines are printed.
    fn take(&mut self, n: usize) -> usize {
        let taken = n.min(self.limit);
        self.limit -= taken;
        self.over += n - taken;
        taken
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{headers, lines_with, plain, response};
    use super::super::{Bodies, Detail, DetailLine, View};
    use super::*;
    use crate::compare::{Difference, Found, Response, Skips, Strictness, compare};
    use crate::jq;

    /// The diff of two bodies, unmasked.
    fn diff(limit: usize, a: &str, b: &str) -> Vec<String> {
        masked_diff(limit, a, b, &plain)
    }

    fn masked_diff(limit: usize, a: &str, b: &str, mask: &dyn Fn(&str) -> String) -> Vec<String> {
        let no = headers(&[]);
        let (a, b) = (response(&no, a), response(&no, b));
        lines_with(Strictness::Exact, Detail::Diff { limit }, &a, &b, mask)
    }

    /// The `@@` lines of a diff.
    fn places(a: &str, b: &str) -> Vec<String> {
        diff(0, a, b).into_iter().filter(|line| line.starts_with("@@")).collect()
    }

    /// §2 of the spec: the example, whole.
    #[test]
    fn a_diff_is_of_the_sorted_bodies() {
        let (ha, hb) = (headers(&[("x-served-by", "a")]), headers(&[("x-served-by", "b")]));
        let a = response(
            &ha,
            r#"{"total":120,"note":"please","legacy_id":"ord_991",
                "items":[{"sku":"A-1","qty":1,"price":5},{"sku":"B-7","qty":1,"price":40}],
                "customer":{"id":7,"name":"Customer 7","email":"c7@example.com"}}"#,
        );
        let b = response(
            &hb,
            r#"{"customer":{"name":"Customer 7","id":7,"phone":null,"email":"c7@example.com"},
                "items":[{"sku":"A-1","qty":1,"price":5.0},{"sku":"B-7","qty":1,"price":38.5},
                         {"sku":"C-3","qty":1,"price":0}],
                "discount":{"code":"XMAS","amount":1.5},"note":"thanks","total":118.5}"#,
        );
        assert_eq!(
            lines_with(Strictness::Exact, Detail::Diff { limit: 100 }, &a, &b, &plain),
            [
                "header x-served-by",
                "  v1  a",
                "  v2  b",
                "--- v1",
                "+++ v2",
                "@@ .customer @@",
                r#"      "email": "c7@example.com""#,
                r#"      "id": 7"#,
                r#"      "name": "Customer 7""#,
                r#"+     "phone": null"#,
                "+   }",
                r#"+   "discount": {"#,
                r#"+     "amount": 1.5"#,
                r#"+     "code": "XMAS""#,
                "    }",
                r#"    "items": ["#,
                "      {",
                "@@ .items[1] @@",
                r#"        "sku": "A-1""#,
                "      }",
                "      {",
                r#"-       "price": 40"#,
                r#"+       "price": 38.5"#,
                r#"        "qty": 1"#,
                r#"        "sku": "B-7""#,
                "      }",
                "+     {",
                r#"+       "price": 0"#,
                r#"+       "qty": 1"#,
                r#"+       "sku": "C-3""#,
                "+     }",
                "    ]",
                r#"-   "legacy_id": "ord_991""#,
                r#"-   "note": "please""#,
                r#"-   "total": 120"#,
                r#"+   "note": "thanks""#,
                r#"+   "total": 118.5"#,
                "  }",
            ]
        );
    }

    /// D10: what the verdict calls a match prints nothing, and a skipped
    /// path isn't in the diff.
    #[test]
    fn a_diff_is_of_what_the_verdict_compared() {
        for (a, b) in [
            (r#"{"a":1,"b":[2]}"#, "{\"b\": [2.0],\n\"a\":1.00}"),
            (r#"{"a":1,"a":2}"#, r#"{"a":2}"#),
            ("text\n", "text\n"),
        ] {
            assert_eq!(diff(100, a, b), [""; 0], "{a} {b}");
        }
        let no = headers(&[]);
        let (a, b) = (response(&no, r#"{"id":1,"v":1.10}"#), response(&no, r#"{"id":2,"v":2}"#));
        let view = View { detail: Detail::Diff { limit: 9 }, labels: ["v1", "v2"], mask: &plain };
        let skips = Skips { headers: vec![], paths: vec![".id".into()] };
        let time = Duration::from_secs(1);
        let (_, lines) = compare(Strictness::Exact, &a, &b, &skips, time, &view);
        let texts: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(
            texts,
            ["--- v1", "+++ v2", "@@ . @@", "  {", r#"-   "v": 1.10"#, r#"+   "v": 2"#, "  }"]
        );
        use LineKind::{Added, Note, Removed, Same};
        let kinds: Vec<LineKind> = lines.iter().map(|line| line.kind).collect();
        assert_eq!(kinds, [Note, Note, Note, Same, Removed, Added, Same]);
    }

    /// An item added at the start or the end shows as that item.
    #[test]
    fn an_added_item_is_the_only_change() {
        assert_eq!(diff(100, "[1,2]", "[0,1,2]")[3..], ["  [", "+   0", "    1", "    2", "  ]"]);
        assert_eq!(diff(100, "[1,2]", "[1,2,3]")[3..], ["  [", "    1", "    2", "+   3", "  ]"]);
    }

    #[test]
    fn the_place_line_has_the_paths() {
        assert_eq!(places(r#"{"a":[1,2]}"#, r#"{"a":[1,3]}"#), ["@@ .a @@"]);
        // What one side alone has goes into the object or array around it.
        assert_eq!(places(r#"{"a":1}"#, r#"{"a":1,"b":{"c":1}}"#), ["@@ . @@"]);
        assert_eq!(places(r#"{"a":1,"b":[7]}"#, r#"{"a":1}"#), ["@@ . @@"]);
        // Far enough apart, each change has its own.
        let items =
            |first: &str, v: u8| format!(r#"{{"items":[{first}{}{{"v":{v}}}]}}"#, "5,".repeat(8));
        assert_eq!(
            places(&items("", 1), &items("7,", 2)),
            ["@@ .items @@", "@@ v1 .items[8], v2 .items[9] @@"]
        );
        // A stream's.
        assert_eq!(places("1 [2]", "1 [3]"), ["@@ value 2: . @@"]);
        assert_eq!(places("1 [2]", "1 [2] 3"), ["@@ value 3 @@"]);
        assert_eq!(places("1", "1 {\"a\":1}"), ["@@ value 2 @@"]);
        // Text has lines.
        assert_eq!(places("a\nb", "a\nc"), ["@@ line 2 @@"]);
        let text = |first: &str, last: &str| format!("{first}{}{last}", "s\n".repeat(8));
        assert_eq!(
            places(&text("", "x"), &text("new\n", "y")),
            ["@@ line 1 @@", "@@ v1 line 9, v2 line 10 @@"]
        );
    }

    #[test]
    fn a_text_diff_is_of_its_lines_as_they_are() {
        assert_eq!(
            diff(100, "b\na", "b\na\r\n\u{1b}[2J\n"),
            ["--- v1", "+++ v2", "@@ line 2 @@", "  b", "- a", r"+ a\r", r"+ \u{1b}[2J", "+ "]
        );
        // Not a diff's to show.
        assert_eq!(diff(100, "{}", "<p>"), ["body differs: JSON on v1, not on v2"]);
        let no = headers(&[]);
        let bytes = |body| Response { status: 200, headers: &no, body };
        let (a, b) = (bytes(b"\xff"), bytes(b"\xff\x00"));
        assert_eq!(
            lines_with(Strictness::Exact, Detail::Diff { limit: 9 }, &a, &b, &plain),
            ["body differs (1 B vs 2 B)"]
        );
    }

    /// D5, D6: the limit counts the lines after `+++`, headers their own;
    /// 0 is all of them, uncut.
    #[test]
    fn a_limit_counts_the_lines_it_leaves_out() {
        let array = |v: u8| format!("[{}]", vec![v.to_string(); 200].join(","));
        let (a, b) = (array(1), array(2));
        let whole = 2 + 1 + 1 + 400 + 1;
        assert_eq!(diff(0, &a, &b).len(), whole);
        assert_eq!(diff(whole - 2, &a, &b).len(), whole);
        for (limit, left) in [(1, "402 more lines"), (100, "303 more lines"), (402, "1 more line")]
        {
            let lines = diff(limit, &a, &b);
            assert_eq!(lines.len(), 2 + limit + 1);
            let last = format!("… {left} (--details-limit 0 for all)");
            assert_eq!(lines.last().unwrap(), &last);
        }

        let many = |v: &str| -> Vec<(String, Vec<u8>)> {
            (0..5).map(|n| (format!("x-{n}"), v.into())).collect()
        };
        let (ha, hb) = (many("1"), many("2"));
        let (a, b) = (response(&ha, "1"), response(&hb, "2"));
        let lines = lines_with(Strictness::Exact, Detail::Diff { limit: 3 }, &a, &b, &plain);
        assert_eq!(lines[9], "… 2 more headers (--details-limit 0 for all)");
        assert_eq!(lines[10..], ["--- v1", "+++ v2", "@@ . @@", "- 1", "+ 2"]);
    }

    /// The changed lines of a diff.
    fn changed(a: &str, b: &str) -> Vec<String> {
        let lines = diff(100, a, b).into_iter().skip(2);
        lines.filter(|line| line.starts_with(['-', '+'])).collect()
    }

    /// Each long value is cut around where it parts from the other side's;
    /// at 0 it is whole.
    #[test]
    fn a_long_line_is_cut_around_where_the_pair_parts() {
        let long = |end: &str| format!(r#"["{}{end}"]"#, "s".repeat(500));
        let (a, b) = (long("A"), long("B"));
        let lines = diff(100, &a, &b);
        assert_eq!(lines[4], format!("-   …{}A\"", "s".repeat(39)));
        assert_eq!(lines[5], format!("+   …{}B\"", "s".repeat(39)));
        let lines = diff(0, &a, &b);
        assert_eq!(lines[4], format!("-   \"{}A\"", "s".repeat(500)));
        assert_eq!(lines[5], format!("+   \"{}B\"", "s".repeat(500)));
    }

    /// The nth removed line and the nth added one need not be of the same
    /// thing.
    #[test]
    fn a_long_line_is_cut_against_the_one_that_starts_most_like_it() {
        let (s, tail) = ("s".repeat(300), format!("…{}", "s".repeat(39)));
        // A key only one side has, on either side.
        let (one, two) =
            (format!(r#"{{"id":"x","note":"{s}A"}}"#), format!(r#"{{"note":"{s}B"}}"#));
        assert_eq!(
            changed(&one, &two),
            [
                r#"-   "id": "x""#.to_string(),
                format!(r#"-   "note": {tail}A""#),
                format!(r#"+   "note": {tail}B""#)
            ]
        );
        assert_eq!(
            changed(&two, &one),
            [
                format!(r#"-   "note": {tail}B""#),
                r#"+   "id": "x""#.to_string(),
                format!(r#"+   "note": {tail}A""#)
            ]
        );
        // An item removed.
        assert_eq!(
            changed(&format!(r#"["x","{s}A"]"#), &format!(r#"["{s}B"]"#)),
            [r#"-   "x""#.to_string(), format!(r#"-   {tail}A""#), format!(r#"+   {tail}B""#)]
        );
        // An object added before the one that changed.
        assert_eq!(
            changed(
                &format!(r#"[{{"note":"{s}A"}}]"#),
                &format!(r#"[{{"note":"new"}},{{"note":"{s}B"}}]"#)
            ),
            [
                format!(r#"-     "note": {tail}A""#),
                r#"+     "note": "new""#.to_string(),
                "+   }".to_string(),
                "+   {".to_string(),
                format!(r#"+     "note": {tail}B""#)
            ]
        );
        // Text.
        assert_eq!(
            changed(&format!("same\nold\n{s}A\n"), &format!("same\n{s}B\n")),
            ["- old".to_string(), format!("- {tail}A"), format!("+ {tail}B")]
        );
    }

    /// The indent and the key stay, so two long fields can be told apart,
    /// and so can lines nested deep.
    #[test]
    fn a_long_line_keeps_its_indent_and_key() {
        let (s, tail) = ("s".repeat(300), format!("…{}", "s".repeat(39)));
        let two = |end: &str| format!(r#"{{"about":"{s}{end}","terms":"{s}{end}{end}"}}"#);
        assert_eq!(
            changed(&two("A"), &two("B")),
            [
                format!(r#"-   "about": {tail}A""#),
                format!(r#"-   "terms": {tail}AA""#),
                format!(r#"+   "about": {tail}B""#),
                format!(r#"+   "terms": {tail}BB""#)
            ]
        );
        let deep = |v: &str| format!("{}{v}{}", "[".repeat(120), "]".repeat(120));
        let indent = "  ".repeat(120);
        let lines = diff(100, &deep(r#"{"k":1,"n":1}"#), &deep(r#"{"k":1,"n":2}"#));
        assert_eq!(
            lines[3..8],
            [
                format!("  {}[", "  ".repeat(119)),
                format!("  {indent}{{"),
                format!(r#"  {indent}  "k": 1"#),
                format!(r#"- {indent}  "n": 1"#),
                format!(r#"+ {indent}  "n": 2"#)
            ]
        );
    }

    /// With nothing on the other side that starts as it does, a long value
    /// is cut from its start: one of another key is no match, though it
    /// starts the same.
    #[test]
    fn a_long_line_without_a_match_is_cut_from_its_start() {
        let s = "s".repeat(300);
        let start = format!("\"{}…", "s".repeat(198));
        assert_eq!(
            changed(&format!(r#"{{"old":"{s}A"}}"#), &format!(r#"{{"new":"{s}B"}}"#)),
            [format!(r#"-   "old": {start}"#), format!(r#"+   "new": {start}"#)]
        );
        assert_eq!(changed("[1]", &format!(r#"[1,"{s}"]"#)), [format!("+   {start}")]);
    }

    /// A key over 200 characters is cut with its value, as one text.
    #[test]
    fn a_very_long_key_is_cut_too() {
        let (k, tail) = ("k".repeat(300), format!("…{}", "k".repeat(39)));
        let body = |end: &str| format!(r#"{{"{k}{end}":1}}"#);
        assert_eq!(
            changed(&body("A"), &body("B")),
            [format!(r#"-   {tail}A": 1"#), format!(r#"+   {tail}B": 1"#)]
        );
    }

    /// The window is of the masked text, so an edge of it that falls on a
    /// secret cuts the mask and never the secret.
    #[test]
    fn a_cut_across_a_secret_shows_only_its_mask() {
        let mask = |text: &str| text.replace("t0k-abcdef", "●●●●●●");
        let s = |n: usize| "s".repeat(n);
        // The window starts 40 characters before the parting.
        let start = |end: &str| format!(r#"{{"v":"{}t0k-abcdef{}{end}"}}"#, s(300), s(36));
        // And ends 160 after it.
        let past = |c: &str| format!(r#"{{"v":"{c}{}t0k-abcdef{}"}}"#, s(195), s(90));
        let lines = [
            masked_diff(100, &start("A"), &start("B"), &mask),
            masked_diff(100, &past("A"), &past("B"), &mask),
        ];
        assert_eq!(lines[0][4], format!(r#"-   "v": …●●●{}A""#, s(36)));
        assert_eq!(lines[1][4], format!(r#"-   "v": "A{}●●…"#, s(195)));
        // One that lies over the key and the value.
        let over = |text: &str| text.replace("v\": \"sss", "●●●●●●");
        let body = |end: &str| format!(r#"{{"v":"{}{end}"}}"#, s(300));
        let lines = masked_diff(100, &body("A"), &body("B"), &over);
        assert_eq!(lines[4], format!("-   …{}A\"", s(39)));
    }

    /// D13: compared as they came and shown masked, so two secrets that
    /// differ show as lines that read alike.
    #[test]
    fn a_diff_is_masked() {
        let mask = |text: &str| {
            text.replace("s\"3\ncret", "***").replace("t0k", "***").replace("90210", "***")
        };
        assert_eq!(
            masked_diff(
                100,
                r#"{"s\"3\ncret":1,"n":90210,"v":"a s\"3\ncret"}"#,
                r#"{"n":1,"v":"a t0k"}"#,
                &mask
            )[2..],
            [
                "@@ . @@",
                "  {",
                r#"-   "n": ***"#,
                r#"-   "***": 1"#,
                r#"-   "v": "a ***""#,
                r#"+   "n": 1"#,
                r#"+   "v": "a ***""#,
                "  }",
            ]
        );
        let only = ["the bodies differ only in masked values"];
        assert_eq!(masked_diff(100, "x s\"3\ncret y", "x t0k y", &mask), only);
        assert_eq!(
            masked_diff(100, "x s\"3\ncret\none", "x t0k\ntwo", &mask)[2..],
            ["@@ line 2 @@", "  x ***", "- one", "+ two"]
        );
    }

    /// D13: a secret that is a key is masked on the `@@` line.
    #[test]
    fn a_secret_key_is_masked_in_the_place() {
        let mask = |text: &str| text.replace("p\"w", "***");
        let (a, b) = (r#"{"p\"w":{"n":1}}"#, r#"{"p\"w":{"n":2}}"#);
        assert_eq!(masked_diff(100, a, b, &mask)[2], r#"@@ .["***"] @@"#);
    }

    /// D12: past its time, the list with a line that says so.
    #[test]
    fn a_diff_that_takes_too_long_is_the_list() {
        let list = |a: &str, b: &str, limit| {
            let view = View { detail: Detail::Diff { limit }, labels: ["v1", "v2"], mask: &plain };
            let docs = |text: &str| jq::JqDocument::parse(text).ok();
            let json = docs(a).zip(docs(b));
            let mut body = Found::default();
            match &json {
                Some((a, b)) => jq::diff::exact(a, b, &mut body),
                None => body.push(Difference::Text { line: 1 }),
            }
            let bodies = Bodies { sent: [a.as_bytes(), b.as_bytes()], json };
            super::super::lines(&view, &Found::default(), &body, &bodies, Duration::ZERO)
                .into_iter()
                .map(|DetailLine { text, .. }| text)
                .collect::<Vec<_>>()
        };
        let note = "the diff took over 5 seconds, so this is the list";
        assert_eq!(
            list(r#"{"a":1,"b":[1]}"#, r#"{"a":2,"b":[]}"#, 100),
            [note, ".a", "1", "2", ".b: 1 items vs 0", "[0] 1"]
        );
        // With the list's own limit, which may be more than the 100 of a
        // comparison.
        let array = |v: u8| format!("[{}]", vec![v.to_string(); 200].join(","));
        assert_eq!(list(&array(1), &array(2), 150).len(), 1 + 450 + 1);
        assert_eq!(list(&array(1), &array(2), 0).len(), 1 + 600);
        assert_eq!(list("x", "y", 100), [note, "body, line 1", "x", "y"]);
    }

    /// D10: a body differs exactly when its diff has a changed line, over
    /// made-up pairs of bodies with integers under 2^53.
    #[test]
    fn a_body_differs_exactly_when_its_diff_does() {
        /// Numbers that repeat from run to run (xorshift).
        struct Dice(u64);
        impl Dice {
            fn roll(&mut self, sides: u64) -> u64 {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 7;
                self.0 ^= self.0 << 17;
                self.0 % sides
            }
            fn value(&mut self, depth: u64) -> String {
                let one_of = |dice: &mut Dice, all: &[&str]| {
                    all[dice.roll(all.len() as u64) as usize].to_string()
                };
                match self.roll(if depth == 0 { 3 } else { 5 }) {
                    0 | 1 => one_of(self, &["0", "-0.0", "0.0", "1", "1.0", "10e-1", "1.5"]),
                    2 => one_of(self, &["null", "true", r#""1""#, r#""a\n""#, "[]", "{}", "7"]),
                    3 => {
                        let items: Vec<_> =
                            (0..self.roll(4)).map(|_| self.value(depth - 1)).collect();
                        format!("[{}]", items.join(","))
                    }
                    _ => {
                        let members: Vec<_> = (0..self.roll(4))
                            .map(|_| {
                                let key = one_of(self, &["a", "b", "c d"]);
                                format!("{key:?}: {}", self.value(depth - 1))
                            })
                            .collect();
                        format!("{{{}}}", members.join(", "))
                    }
                }
            }
        }
        let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
        let mut matched = 0;
        for _ in 0..20_000 {
            let (a, b) = (dice.value(3), dice.value(3));
            let docs = [&a, &b].map(|text| jq::JqDocument::parse(text).unwrap());
            let mut found = Found::default();
            jq::diff::exact(&docs[0], &docs[1], &mut found);
            matched += usize::from(found.kept.is_empty());
            let diff = diff(0, &a, &b);
            let changed = diff.iter().skip(2).any(|line| line.starts_with(['-', '+']));
            assert_eq!(changed, !found.kept.is_empty(), "{a}\n{b}\n{diff:#?}");
        }
        // Both happen often enough to say something.
        assert!((500..19_500).contains(&matched), "{matched}");
    }
}
