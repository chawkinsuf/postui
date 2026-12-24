//! The differences between two parsed bodies (#346 spec, §8): `exact`,
//! value against value, and `shape`, structure only. Both walk jaq's
//! values directly and stop formatting once [`Found`] is full, so two huge
//! bodies that differ everywhere cost a walk and a count, not the text of
//! every difference.

use std::borrow::Cow;

use jaq_json::Val;

use crate::compare::{Difference, Found, Side};
use crate::jq::JqDocument;
use crate::jq::path::{push_bracket, push_key};
use crate::prepare::SECRET_MASK;

/// Keeps the difference `make` builds, or only counts it once `found` is
/// full, so a difference past the cap is never formatted.
fn add(found: &mut Found, make: impl FnOnce() -> Difference) {
    if found.full() {
        found.more += 1;
    } else {
        found.push(make());
    }
}

/// A scalar's text, an object key's among them: a string's own, without
/// quotes or escapes; anything else as jq prints it.
pub(super) fn key_text(key: &Val) -> Cow<'_, str> {
    match key {
        Val::TStr(bytes) | Val::BStr(bytes) => String::from_utf8_lossy(bytes),
        other => Cow::Owned(other.to_string()),
    }
}

/// Where a walk is: `prefix` (`value 2: ` in a stream) and the jq path
/// under it, empty at the root.
struct At<'p> {
    prefix: &'p str,
    path: String,
}

impl At<'_> {
    /// `prefix` and the path as [`crate::jq::render_path`] writes it: `.`
    /// at the root.
    fn text(&self) -> String {
        let path = if self.path.is_empty() { "." } else { &self.path };
        format!("{}{path}", self.prefix)
    }
}

/// `exact` (spec §8.1): the two documents hold the same values, in order.
/// Key order and whitespace aren't compared, numbers compare as jq's `==`,
/// array order and length are. A stream must have as many values as the
/// other, compared in order, and when either side has more than one, each
/// path is prefixed `value N: `.
pub(crate) fn exact(a: &JqDocument, b: &JqDocument, found: &mut Found) {
    let (a, b) = (&a.0, &b.0);
    if a.len() != b.len() {
        length(String::new, a, b, found);
    }
    let stream = a.len() > 1 || b.len() > 1;
    for (n, (a, b)) in a.iter().zip(b.iter()).enumerate() {
        let prefix = if stream { format!("value {}: ", n + 1) } else { String::new() };
        exact_value(a, b, &mut At { prefix: &prefix, path: String::new() }, found);
    }
}

/// Every difference between `a` and `b`, found at `at` and under it. When
/// either is a secret, neither's parts are shown: the other may hold most of
/// it.
fn exact_value(a: &Val, b: &Val, at: &mut At, found: &mut Found) {
    let outer = found.mask;
    found.mask.inside = outer.hides(a) || outer.hides(b);
    exact_parts(a, b, at, found);
    found.mask = outer;
}

fn exact_parts(a: &Val, b: &Val, at: &mut At, found: &mut Found) {
    match (a, b) {
        (Val::Obj(x), Val::Obj(y)) => {
            for (key, va) in x.iter() {
                let len = at.path.len();
                push_key(&mut at.path, &key_text(key));
                match y.get(key) {
                    Some(vb) => exact_value(va, vb, at, found),
                    None => {
                        let mask = found.mask;
                        add(found, || only_on(at, Side::A, false, json_text(va, mask)))
                    }
                }
                at.path.truncate(len);
            }
            for (key, vb) in y.iter().filter(|(key, _)| !x.contains_key(*key)) {
                let len = at.path.len();
                push_key(&mut at.path, &key_text(key));
                let mask = found.mask;
                add(found, || only_on(at, Side::B, false, json_text(vb, mask)));
                at.path.truncate(len);
            }
        }
        (Val::Arr(x), Val::Arr(y)) => {
            if x.len() != y.len() {
                length(|| at.text(), x, y, found);
            }
            for (i, (va, vb)) in x.iter().zip(y.iter()).enumerate() {
                let len = at.path.len();
                push_bracket(&mut at.path, &i.to_string());
                exact_value(va, vb, at, found);
                at.path.truncate(len);
            }
        }
        _ if a == b => {}
        _ => {
            let mask = found.mask;
            add(found, || Difference::Value {
                at: at.text(),
                a: json_text(a, mask),
                b: json_text(b, mask),
            })
        }
    }
}

/// Two arrays, or a stream's values, that are not of one length.
fn length(at: impl FnOnce() -> String, a: &[Val], b: &[Val], found: &mut Found) {
    let (mask, extras) = (found.mask, found.extras);
    add(found, || {
        let longer = if a.len() > b.len() { a } else { b };
        let extra = longer.iter().skip(a.len().min(b.len())).take(extras);
        Difference::Length {
            at: at(),
            a: a.len(),
            b: b.len(),
            extra: extra.map(|value| json_text(value, mask)).collect(),
        }
    });
}

/// What hides a run's secrets in the values written of two bodies (compare
/// details spec, D13).
#[derive(Clone, Copy)]
pub struct Masks<'m> {
    /// What each string, number and key goes through before it is written as
    /// JSON, where a `"` or `\` in a secret is escaped and no longer reads
    /// as it.
    pub text: &'m dyn Fn(&str) -> String,
    /// The secrets that are JSON themselves ([`json_secret`]). An array or
    /// object equal to one is written as one mask: a part of it is not the
    /// secret's text, so `text` would let it through.
    pub json: &'m [JqDocument],
    /// Every value is written as a mask: they are parts of such a secret.
    inside: bool,
}

impl<'m> Masks<'m> {
    pub fn new(text: &'m dyn Fn(&str) -> String, json: &'m [JqDocument]) -> Masks<'m> {
        Masks { text, json, inside: false }
    }

    /// Whether `value` is written as one mask.
    pub(super) fn hides(&self, value: &Val) -> bool {
        self.inside || self.json.iter().any(|secret| secret.0.first() == Some(value))
    }
}

/// The secret `text` for [`Masks::json`], when it is a JSON array or object
/// with something in it.
pub fn json_secret(text: &str) -> Option<JqDocument> {
    let doc = JqDocument::parse(text).ok()?;
    match &*doc.0 {
        [Val::Arr(items)] if !items.is_empty() => Some(doc),
        [Val::Obj(map)] if !map.is_empty() => Some(doc),
        _ => None,
    }
}

/// `value` as compact JSON, through `mask`. What isn't masked is written as
/// jq writes it.
fn json_text(value: &Val, mask: Masks) -> String {
    let mut out = String::new();
    write_json(value, mask, &mut out);
    out
}

pub(super) fn write_json(value: &Val, mask: Masks, out: &mut String) {
    if mask.hides(value) {
        return out.push_str(SECRET_MASK);
    }
    match value {
        Val::Arr(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_json(item, mask, out);
            }
            out.push(']');
        }
        Val::Obj(map) => {
            out.push('{');
            for (i, (key, value)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_json(key, mask, out);
                out.push(':');
                write_json(value, mask, out);
            }
            out.push('}');
        }
        _ => {
            let text = key_text(value);
            let masked = (mask.text)(&text);
            match value {
                Val::TStr(_) | Val::BStr(_) if masked != *text => {
                    out.push_str(&serde_json::to_string(&masked).expect("strings always encode"));
                }
                Val::TStr(_) | Val::BStr(_) => out.push_str(&value.to_string()),
                _ => out.push_str(&masked),
            }
        }
    }
}

/// A key only `side` has, at `at`, with what it has there.
fn only_on(at: &At, side: Side, shape: bool, value: String) -> Difference {
    Difference::OnlyOn { at: at.text(), side, shape, value }
}

/// What one side holds at one position of `shape`'s merged structure:
/// the kinds seen there (null is not a kind), the merged keys of every
/// object seen there and the merged items of every array.
#[derive(Default)]
struct Seen {
    boolean: bool,
    number: bool,
    string: bool,
    /// Every key seen in any object here, in the order first seen.
    object: Option<jaq_json::Map<Val, Seen>>,
    array: Option<Box<Seen>>,
}

impl Seen {
    fn add(&mut self, value: &Val) {
        match value {
            Val::Null => {}
            Val::Bool(_) => self.boolean = true,
            Val::Num(_) => self.number = true,
            Val::BStr(_) | Val::TStr(_) => self.string = true,
            Val::Arr(items) => {
                let merged = self.array.get_or_insert_default();
                for item in items.iter() {
                    merged.add(item);
                }
            }
            Val::Obj(map) => {
                let keys = self.object.get_or_insert_default();
                for (key, value) in map.iter() {
                    keys.entry(key.clone()).or_default().add(value);
                }
            }
        }
    }

    /// The kinds seen, in the order they are named.
    fn kinds(&self) -> [bool; 5] {
        [self.boolean, self.number, self.string, self.object.is_some(), self.array.is_some()]
    }

    /// `string`, `number or string`.
    fn kind_names(&self) -> String {
        const NAMES: [&str; 5] = ["boolean", "number", "string", "object", "array"];
        let seen = NAMES.iter().zip(self.kinds()).filter(|(_, seen)| *seen);
        seen.map(|(name, _)| *name).collect::<Vec<_>>().join(" or ")
    }

    /// What a key holds, as [`Seen::kind_names`] gives it: `null` when it
    /// held only nulls, which are no kind.
    fn key_kinds(&self) -> String {
        if self.no_kind() { "null".to_string() } else { self.kind_names() }
    }

    /// Only nulls, or nothing (an empty array's items): matches anything.
    fn no_kind(&self) -> bool {
        self.kinds() == [false; 5]
    }
}

/// `shape` (spec §8.2): the two documents have the same structure. An
/// array is the merged shape of its items, and a stream's values merge
/// the same way; a position compares the kinds seen there, unless either
/// side saw only nulls, and an object the keys seen in any of its merged
/// items. An array's items are written `[]` in a path (`.items[].email`).
pub(crate) fn shape(a: &JqDocument, b: &JqDocument, found: &mut Found) {
    let merged = |doc: &JqDocument| {
        let mut seen = Seen::default();
        for value in doc.0.iter() {
            seen.add(value);
        }
        seen
    };
    shape_seen(&merged(a), &merged(b), &mut At { prefix: "", path: String::new() }, found);
}

fn shape_seen(a: &Seen, b: &Seen, at: &mut At, found: &mut Found) {
    if !a.no_kind() && !b.no_kind() && a.kinds() != b.kinds() {
        add(found, || Difference::Kinds { at: at.text(), a: a.kind_names(), b: b.kind_names() });
    }
    if let (Some(x), Some(y)) = (&a.object, &b.object) {
        for (key, sa) in x.iter() {
            let len = at.path.len();
            push_key(&mut at.path, &key_text(key));
            match y.get(key) {
                Some(sb) => shape_seen(sa, sb, at, found),
                None => add(found, || only_on(at, Side::A, true, sa.key_kinds())),
            }
            at.path.truncate(len);
        }
        for (key, sb) in y.iter().filter(|(key, _)| !x.contains_key(*key)) {
            let len = at.path.len();
            push_key(&mut at.path, &key_text(key));
            add(found, || only_on(at, Side::B, true, sb.key_kinds()));
            at.path.truncate(len);
        }
    }
    if let (Some(x), Some(y)) = (&a.array, &b.array) {
        let len = at.path.len();
        push_bracket(&mut at.path, "");
        shape_seen(x, y, at, found);
        at.path.truncate(len);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compare::Difference::{Kinds, Length, OnlyOn, Value};
    use crate::compare::{Difference, Found, Side};

    fn doc(text: &str) -> JqDocument {
        JqDocument::parse(text).expect("fixture is JSON")
    }

    /// What `f` finds between `a` and `b`: the differences kept and the
    /// count of the rest.
    fn found(
        a: &str,
        b: &str,
        f: fn(&JqDocument, &JqDocument, &mut Found),
    ) -> (Vec<Difference>, usize) {
        timed(a, b, f).0
    }

    /// As [`found`], and how long `f` took. The clock starts once both
    /// bodies are parsed: a debug build takes over a second to read the
    /// big fixtures, a hundred times what comparing them takes.
    fn timed(
        a: &str,
        b: &str,
        f: fn(&JqDocument, &JqDocument, &mut Found),
    ) -> ((Vec<Difference>, usize), std::time::Duration) {
        let (a, b) = (doc(a), doc(b));
        let mut found = Found::default();
        let started = std::time::Instant::now();
        f(&a, &b, &mut found);
        let took = started.elapsed();
        ((found.kept, found.more), took)
    }

    fn value(at: &str, a: &str, b: &str) -> Difference {
        Value { at: at.into(), a: a.into(), b: b.into() }
    }

    fn length(at: &str, a: usize, b: usize) -> Difference {
        Length { at: at.into(), a, b, extra: vec![] }
    }

    /// Compare details spec (D6): the longer side's extra items, as many as
    /// asked for, an array's or a stream's.
    #[test]
    fn a_length_has_the_extra_items_asked_for() {
        let extras = |a: &str, b: &str, extras: usize| {
            let mut found = Found { extras, ..Found::default() };
            exact(&doc(a), &doc(b), &mut found);
            match found.kept.swap_remove(0) {
                Length { extra, .. } => extra,
                other => panic!("{other:?}"),
            }
        };
        let (short, long) = (r#"{"i":[1]}"#, r#"{"i":[1,{"a": 2.50},3,4]}"#);
        assert_eq!(extras(short, long, 2), [r#"{"a":2.50}"#, "3"]);
        assert_eq!(extras(long, short, usize::MAX), [r#"{"a":2.50}"#, "3", "4"]);
        assert_eq!(extras(long, short, 0), [""; 0]);
        assert_eq!(extras("1", "1 2 3", 3), ["2", "3"]);
    }

    /// Compare details spec (D13): a secret is masked in the value it is
    /// in, before JSON escaping hides it, in strings, numbers and keys. A
    /// value that differs only there still differs.
    #[test]
    fn values_are_masked_before_they_are_escaped() {
        let mask = |text: &str| text.replace(r#"p"a\ss"#, "***").replace("90210", "***");
        let mut found = Found { mask: Masks::new(&mask, &[]), extras: 3, ..Found::default() };
        exact(
            &doc(r#"{"v":"a p\"a\\ss","n":90210,"o":{"p\"a\\ss":[1.50,null,"é\n"]},"l":[]}"#),
            &doc(r#"{"v":"b","n":1,"l":["p\"a\\ss"]}"#),
            &mut found,
        );
        let only = OnlyOn {
            at: ".o".into(),
            side: Side::A,
            shape: false,
            value: r#"{"***":[1.50,null,"é\n"]}"#.into(),
        };
        let list = Length { at: ".l".into(), a: 0, b: 1, extra: vec![r#""***""#.into()] };
        assert_eq!(
            found.kept,
            [value(".v", r#""a ***""#, r#""b""#), value(".n", "***", "1"), only, list]
        );
    }

    /// Compare details spec (D13): a secret that is JSON is one mask where
    /// it is echoed as an array or object, however it is spaced or ordered,
    /// and the parts where two of them differ are masked too. What counts
    /// as different, and words the secret shares with the rest, stay.
    #[test]
    fn a_secret_that_is_json_is_masked_whole() {
        let secrets = [
            json_secret("{\n  \"id\": \"svc\",\n  \"key\": \"abcd\"\n}").unwrap(),
            json_secret(r#"["one","two"]"#).unwrap(),
        ];
        let text = |text: &str| text.to_string();
        let texts = |a: &str, b: &str| {
            let mask = Masks::new(&text, &secrets);
            let mut found = Found { mask, extras: 3, ..Found::default() };
            exact(&doc(a), &doc(b), &mut found);
            found.kept
        };
        let only = OnlyOn {
            at: ".o".into(),
            side: Side::A,
            shape: false,
            value: format!(r#"{{"c":{SECRET_MASK}}}"#),
        };
        assert_eq!(
            texts(r#"{"o":{"c":{"key":"abcd","id":"svc"}},"n":"svc"}"#, r#"{"n":"x"}"#),
            [only, value(".n", r#""svc""#, r#""x""#)]
        );
        assert_eq!(
            texts(
                r#"{"c":{"id":"svc","key":"abcd"},"l":["one","two"],"n":1}"#,
                r#"{"c":{"id":"svc","key":"wxyz","more":{"k":1}},"l":["one"],"n":2}"#
            ),
            [
                value(".c.key", SECRET_MASK, SECRET_MASK),
                OnlyOn {
                    at: ".c.more".into(),
                    side: Side::B,
                    shape: false,
                    value: SECRET_MASK.into()
                },
                Length { at: ".l".into(), a: 2, b: 1, extra: vec![SECRET_MASK.into()] },
                value(".n", "1", "2"),
            ]
        );
        for no in ["svc-key", "1234", r#""word""#, "[   ]", "{  }", "[1] [2]"] {
            assert!(json_secret(no).is_none(), "{no}");
        }
    }

    #[test]
    fn exact_equal_values_find_nothing() {
        for (a, b) in [
            (r#"{"a":1,"b":2}"#, r#"{"b":2,"a":1}"#),
            (r#"{"a": [1, 2]}"#, "{\n  \"a\":[1,2]\n}"),
            ("1", "1.0"),
            (r#"{"n":1}"#, r#"{"n":1.0}"#),
        ] {
            assert_eq!(found(a, b, exact), (vec![], 0), "{a} vs {b}");
        }
    }

    #[test]
    fn exact_names_the_first_place_and_goes_on() {
        let (kept, more) = found(
            r#"{"items":[{"e":"x"},{"e":"y"}],"n":1}"#,
            r#"{"items":[{"e":"x"},{"e":"z"}],"n":2}"#,
            exact,
        );
        assert_eq!(kept, [value(".items[1].e", "\"y\"", "\"z\""), value(".n", "1", "2")]);
        assert_eq!(more, 0);
    }

    #[test]
    fn exact_keys_and_lengths() {
        let (kept, _) = found(r#"{"a":1}"#, r#"{"a":1,"total":2}"#, exact);
        let only = |side, value: &str| OnlyOn {
            at: ".total".into(),
            side,
            shape: false,
            value: value.into(),
        };
        assert_eq!(kept, [only(Side::B, "2")]);
        let (kept, _) = found(r#"{"a":1,"total":{"n":[2]}}"#, r#"{"a":1}"#, exact);
        assert_eq!(kept, [only(Side::A, r#"{"n":[2]}"#)]);
        let (kept, _) = found(r#"{"items":[1,2,3]}"#, r#"{"items":[1,2]}"#, exact);
        assert_eq!(kept, [length(".items", 3, 2)]);
        // The items both have are compared too.
        let (kept, _) = found(r#"{"items":[1,5,3]}"#, r#"{"items":[1,2]}"#, exact);
        assert_eq!(kept, [length(".items", 3, 2), value(".items[1]", "5", "2")]);
        // A value of another kind is a value difference.
        let (kept, _) = found(r#"{"a":[1]}"#, r#"{"a":{"b":1}}"#, exact);
        assert_eq!(kept, [value(".a", "[1]", r#"{"b":1}"#)]);
        assert_eq!(found("1", "2", exact).0, [value(".", "1", "2")]);
    }

    #[test]
    fn exact_streams_compare_in_order() {
        let (kept, _) = found("{\"a\":1}\n{\"a\":2}\n", "{\"a\":1}\n{\"a\":2}\n{\"a\":3}\n", exact);
        assert_eq!(kept, [length("", 2, 3)]);
        let (kept, _) = found("{\"a\":1}\n{\"a\":2}\n", "{\"a\":1}\n{\"a\":5}\n", exact);
        assert_eq!(kept, [value("value 2: .a", "2", "5")]);
    }

    #[test]
    fn shape_ignores_values_lengths_and_nulls() {
        for (a, b) in [
            (r#"{"items":[{"id":1}]}"#, r#"{"items":[{"id":7},{"id":9}]}"#),
            (r#"{"next":null}"#, r#"{"next":"abc"}"#),
            (r#"{"items":[]}"#, r#"{"items":[{"a":1}]}"#),
            (r#"{"items":[{"a":1},{"a":1,"b":2}]}"#, r#"{"items":[{"a":1,"b":2}]}"#),
            (r#"{"items":[{"e":null},{"e":"x"}]}"#, r#"{"items":[{"e":"y"}]}"#),
        ] {
            assert_eq!(found(a, b, shape), (vec![], 0), "{a} vs {b}");
            assert_eq!(found(b, a, shape), (vec![], 0), "{b} vs {a}");
        }
    }

    #[test]
    fn shape_kinds_and_missing_keys_differ() {
        let kinds = |at: &str, a: &str, b: &str| Kinds { at: at.into(), a: a.into(), b: b.into() };
        assert_eq!(
            found(r#"{"id":"a"}"#, r#"{"id":1}"#, shape).0,
            [kinds(".id", "string", "number")]
        );
        assert_eq!(
            found(r#"{"items":[{"id":"a"}]}"#, r#"{"items":[{"id":1},{"id":"b"}]}"#, shape).0,
            [kinds(".items[].id", "string", "number or string")]
        );
        assert_eq!(
            found(r#"{"items":[{"email":"x"}]}"#, r#"{"items":[{}]}"#, shape).0,
            [OnlyOn {
                at: ".items[].email".into(),
                side: Side::A,
                shape: true,
                value: "string".into()
            }]
        );
        // The kinds the side has there, `null` for only nulls.
        let only_b = |at: &str, value: &str| OnlyOn {
            at: at.into(),
            side: Side::B,
            shape: true,
            value: value.into(),
        };
        assert_eq!(
            found("[{}]", r#"[{"e":1},{"e":"x"}]"#, shape).0,
            [only_b(".[].e", "number or string")]
        );
        assert_eq!(found("{}", r#"{"e":null}"#, shape).0, [only_b(".e", "null")]);
        // Every kind, in its order.
        assert_eq!(
            found(r#"[[1], {}, "s", 2, true]"#, "[1]", shape).0,
            [kinds(".[]", "boolean or number or string or object or array", "number")]
        );
    }

    #[test]
    fn shape_merges_a_streams_values() {
        assert_eq!(
            found("{\"a\":1}\n{\"a\":2,\"b\":\"x\"}", r#"{"a":3,"b":"y"}"#, shape),
            (vec![], 0)
        );
    }

    /// Review Focus 1: two huge bodies that differ everywhere finish in
    /// bounded time and keep only the first differences.
    #[test]
    fn a_wide_difference_is_capped() {
        let array = |plus: usize| {
            let items: Vec<String> =
                (0..10_000).map(|n| format!(r#"{{"i":{}}}"#, n + plus)).collect();
            format!("[{}]", items.join(","))
        };
        let (a, b) = (array(0), array(1));
        let ((kept, more), took) = timed(&a, &b, exact);
        assert!(took < std::time::Duration::from_secs(2), "{took:?}");
        assert_eq!(kept.len(), 100);
        assert_eq!(more, 9900);
        assert_eq!(kept[0], value(".[0].i", "0", "1"));
    }

    /// Keys only one side has are capped the same way: past the cap their
    /// values are counted, never written out.
    #[test]
    fn keys_on_one_side_are_capped() {
        let array = |key: &str| {
            let big = format!("[{}]", vec!["1"; 200].join(","));
            let items: Vec<String> = (0..10_000).map(|_| format!(r#"{{"{key}":{big}}}"#)).collect();
            format!("[{}]", items.join(","))
        };
        let (a, b) = (array("x"), array("y"));
        let ((kept, more), took) = timed(&a, &b, exact);
        assert!(took < std::time::Duration::from_secs(2), "{took:?}");
        assert_eq!((kept.len(), more), (100, 19_900));
        assert!(
            matches!(&kept[1], OnlyOn { side: Side::B, value, .. } if value.starts_with("[1,"))
        );
    }
}
