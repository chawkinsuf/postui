//! A parsed body as the lines `--details diff` compares (compare details
//! spec 2026-12-24, D10): keys sorted, a line a scalar or a bracket, no
//! commas. Two lines are equal when their depth, key and value are, the
//! value as jq's `==` has it, so the lines of two bodies differ exactly
//! when `diff::exact` finds a difference, but for integers past 2^53
//! against floats, where `==` isn't transitive.

use std::hash::{Hash, Hasher};

use jaq_json::Val;

use crate::jq::JqDocument;
use crate::jq::diff::{Masks, write_scalar};
use crate::jq::path::push_bracket;
use crate::prepare::SECRET_MASK;

/// The stream's values one after the other, each from depth 0. What `mask`
/// hides whole is one line.
pub(crate) fn lines<'a>(doc: &'a JqDocument, mask: Masks) -> Vec<Line<'a>> {
    let mut out = Vec::new();
    for value in doc.0.iter() {
        push(value, 0, None, None, mask, &mut out);
    }
    out
}

/// Whether paths in these two bodies start `value N: `, as `diff::exact`
/// has it: when either has more than one value.
pub(crate) fn is_stream(a: &JqDocument, b: &JqDocument) -> bool {
    a.0.len() > 1 || b.0.len() > 1
}

/// One line of a body.
#[derive(PartialEq, Eq)]
pub(crate) struct Line<'a> {
    depth: u32,
    /// An object's member has its key.
    key: Option<&'a Val>,
    what: What<'a>,
}

#[derive(PartialEq, Eq)]
enum What<'a> {
    /// `[` or `{`, with something in it.
    Open(Kind),
    Close(Kind),
    /// Anything on one line: an empty array or object too.
    Value(&'a Val),
    /// Anything [`Masks::hides`], on one line.
    Secret(&'a Val),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Array,
    Object,
}

/// The lines of `value`, a member's under its `key`; `under` is the nearest
/// key around it, its own among them.
fn push<'a>(
    value: &'a Val,
    depth: u32,
    key: Option<&'a Val>,
    under: Option<&'a Val>,
    mask: Masks,
    out: &mut Vec<Line<'a>>,
) {
    let kind = match value {
        _ if mask.hides(under, value) => {
            return out.push(Line { depth, key, what: What::Secret(value) });
        }
        Val::Arr(items) if !items.is_empty() => Kind::Array,
        Val::Obj(map) if !map.is_empty() => Kind::Object,
        _ => return out.push(Line { depth, key, what: What::Value(value) }),
    };
    out.push(Line { depth, key, what: What::Open(kind) });
    match value {
        Val::Arr(items) => {
            for item in items.iter() {
                push(item, depth + 1, None, under, mask, out);
            }
        }
        Val::Obj(map) => {
            let mut members: Vec<(&Val, &Val)> = map.iter().collect();
            members.sort_by_key(|(key, _)| *key);
            for (key, value) in members {
                push(value, depth + 1, Some(key), Some(key), mask, out);
            }
        }
        _ => {}
    }
    out.push(Line { depth, key: None, what: What::Close(kind) });
}

/// Agrees with `==`: `Val`'s own hash tells `0` from `-0.0`, which are
/// equal.
impl Hash for Line<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.depth.hash(state);
        self.key.hash(state);
        match &self.what {
            What::Open(kind) => (0u8, kind).hash(state),
            What::Close(kind) => (1u8, kind).hash(state),
            What::Value(value @ Val::Num(_)) if **value == Val::from(0usize) => 2u8.hash(state),
            What::Value(value) => (3u8, value).hash(state),
            // Zeros in it would hash by their sign.
            What::Secret(_) => 4u8.hash(state),
        }
    }
}

impl Line<'_> {
    /// The line as text, indented by two a level, what it holds through
    /// `mask`, the one [`lines`] was given.
    pub(crate) fn text(&self, mask: Masks) -> String {
        let mut out = "  ".repeat(self.depth as usize);
        if let Some(key) = self.key {
            write_scalar(key, mask, &mut out);
            out.push_str(": ");
        }
        match &self.what {
            What::Open(Kind::Array) => out.push('['),
            What::Open(Kind::Object) => out.push('{'),
            What::Close(Kind::Array) => out.push(']'),
            What::Close(Kind::Object) => out.push('}'),
            What::Value(Val::Arr(_)) => out.push_str("[]"),
            What::Value(Val::Obj(_)) => out.push_str("{}"),
            What::Value(value) => write_scalar(value, mask, &mut out),
            What::Secret(_) => out.push_str(SECRET_MASK),
        }
        out
    }
}

/// Where the lines of a body are, asked for from the first on.
pub(crate) struct Places<'a> {
    lines: &'a [Line<'a>],
    mask: Masks<'a>,
    /// Paths start `value N: `.
    stream: bool,
    /// The line [`Places::at`] is before.
    next: usize,
    /// The jq path of the innermost array or object open there.
    path: String,
    open: Vec<Open>,
    /// How many of the stream's values are over.
    values: usize,
}

struct Open {
    /// How long the path was before it.
    outer: usize,
    /// An array's items so far; `None` for an object.
    items: Option<usize>,
}

impl<'a> Places<'a> {
    pub(crate) fn new(lines: &'a [Line<'a>], stream: bool, mask: Masks<'a>) -> Places<'a> {
        Places { lines, mask, stream, next: 0, path: String::new(), open: Vec::new(), values: 0 }
    }

    /// The path of the array or object that line `at` is in, or that a line
    /// put before it would be in; `at` is never before the last one asked
    /// for. In a stream, `value N` alone when that is no array or object
    /// but the stream.
    pub(crate) fn at(&mut self, at: usize) -> String {
        while self.next < at {
            self.pass(self.next);
            self.next += 1;
        }
        let path = if self.path.is_empty() { "." } else { &self.path };
        match (self.stream, self.open.is_empty()) {
            (false, _) => path.to_string(),
            (true, true) => format!("value {}", self.values + 1),
            (true, false) => format!("value {}: {path}", self.values + 1),
        }
    }

    fn pass(&mut self, at: usize) {
        let line = &self.lines[at];
        match line.what {
            What::Open(kind) => {
                let outer = self.path.len();
                if let Some(key) = line.key {
                    self.mask.push_key(&mut self.path, key);
                } else if let Some(Open { items: Some(n), .. }) = self.open.last() {
                    push_bracket(&mut self.path, &n.to_string());
                }
                self.open.push(Open { outer, items: (kind == Kind::Array).then_some(0) });
                return;
            }
            What::Close(_) => {
                if let Some(open) = self.open.pop() {
                    self.path.truncate(open.outer);
                }
            }
            What::Value(_) | What::Secret(_) => {}
        }
        // A value is over.
        match self.open.last_mut() {
            Some(Open { items: Some(n), .. }) => *n += 1,
            Some(_) => {}
            None => self.values += 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::hash::DefaultHasher;

    fn doc(text: &str) -> JqDocument {
        JqDocument::parse(text).expect("fixture is JSON")
    }

    fn plain() -> Masks<'static> {
        Masks::new(&|text| text.to_string(), &[])
    }

    fn lines(doc: &JqDocument) -> Vec<Line<'_>> {
        super::lines(doc, plain())
    }

    fn texts(text: &str) -> Vec<String> {
        lines(&doc(text)).iter().map(|line| line.text(plain())).collect()
    }

    #[test]
    fn a_body_is_sorted_lines_without_commas() {
        assert_eq!(
            texts(r#"{"b":[1.10,[],{"é \"q\"":null}],"a":{},"B":"x\ny","b2":0,"a":{"k":true}}"#),
            [
                "{",
                r#"  "B": "x\ny""#,
                r#"  "a": {"#,
                r#"    "k": true"#,
                "  }",
                r#"  "b": ["#,
                "    1.10",
                "    []",
                "    {",
                r#"      "é \"q\"": null"#,
                "    }",
                "  ]",
                r#"  "b2": 0"#,
                "}",
            ]
        );
        assert_eq!(texts("1 [2]"), ["1", "[", "  2", "]"]);
    }

    /// Equal lines hash alike, whatever the number is written as.
    #[test]
    fn equal_numbers_are_equal_lines_and_hash_alike() {
        let hash = |line: &Line| {
            let mut state = DefaultHasher::new();
            line.hash(&mut state);
            state.finish()
        };
        for (a, b) in [
            ("1", "1.0"),
            ("0", "-0.0"),
            ("0", "0.0"),
            ("-0.0", "0e5"),
            ("100", "1e2"),
            ("36893488147419103232", "36893488147419103232.0"),
        ] {
            let (da, db) = (doc(a), doc(b));
            let (la, lb) = (lines(&da), lines(&db));
            assert!(la == lb, "{a} {b}");
            assert_eq!(hash(&la[0]), hash(&lb[0]), "{a} {b}");
        }
        for (a, b) in [("1", "2"), ("1", "\"1\""), ("[]", "{}"), ("[1]", "[[1]]")] {
            assert!(lines(&doc(a)) != lines(&doc(b)), "{a} {b}");
        }
    }

    #[test]
    fn a_place_is_the_array_or_object_a_line_is_in() {
        let places = |text: &str, stream: bool| -> Vec<String> {
            let doc = doc(text);
            let lines = lines(&doc);
            let mut places = Places::new(&lines, stream, plain());
            (0..=lines.len()).map(|at| places.at(at)).collect()
        };
        assert_eq!(
            places(r#"{"a b":[1,{"c":2},3],"z":0}"#, false),
            [
                ".",              // {
                ".",              // "a b": [
                r#".["a b"]"#,    // 1
                r#".["a b"]"#,    // {
                r#".["a b"][1]"#, // "c": 2
                r#".["a b"][1]"#, // }
                r#".["a b"]"#,    // 3
                r#".["a b"]"#,    // ]
                ".",              // "z": 0
                ".",              // }
                ".",              // the end
            ]
        );
        assert_eq!(
            places(r#"1 {"a":[2]}"#, true),
            [
                "value 1",
                "value 2",
                "value 2: .",
                "value 2: .a",
                "value 2: .a",
                "value 2: .",
                "value 3",
            ]
        );
    }
}
