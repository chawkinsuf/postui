//! A compare run's comparison of two responses to one request (#346 spec,
//! §8 and §10): what differs between side A's response and side B's, and
//! [`detail`], what `--details` prints of it under a row.

mod detail;

pub use detail::{Detail, DetailLine, LineKind, View};

use std::time::Duration;

use crate::checks;
use crate::jq::{self, JqDocument};
use crate::model::Compare;

/// How closely the two responses must agree (spec §8): `exact` compares
/// the status, the headers and the body's values, `shape` the status, the
/// media type and the body's structure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Strictness {
    Exact,
    Shape,
}

impl Strictness {
    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "exact" => Some(Strictness::Exact),
            "shape" => Some(Strictness::Shape),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Strictness::Exact => "exact",
            Strictness::Shape => "shape",
        }
    }
}

/// One side's response, as far as a comparison reads it.
pub struct Response<'a> {
    pub status: u16,
    /// In the order received; a name may come more than once. A value is
    /// the bytes that arrived, compared as bytes and shown lossily.
    pub headers: &'a [(String, Vec<u8>)],
    pub body: &'a [u8],
}

/// The project's and the request's lists added together.
#[derive(Debug, Clone, Default)]
pub struct Skips {
    /// Header names left out beside [`ALWAYS_SKIPPED`], in any case.
    pub headers: Vec<String>,
    /// jq paths removed from both bodies before they are compared.
    pub paths: Vec<String>,
}

impl Skips {
    /// `project.toml`'s `[compare]` then the request's; an entry in both
    /// reads once.
    pub fn of(project: &Compare, request: &Compare) -> Skips {
        let joined = |a: &[String], b: &[String]| {
            let mut all = a.to_vec();
            all.extend(b.iter().filter(|e| !a.contains(e)).cloned());
            all
        };
        Skips {
            headers: joined(&project.skip_headers, &request.skip_headers),
            paths: joined(&project.skip, &request.skip),
        }
    }

    fn skips_header(&self, name: &str) -> bool {
        ALWAYS_SKIPPED.iter().any(|s| s.eq_ignore_ascii_case(name))
            || self.headers.iter().any(|s| s.eq_ignore_ascii_case(name))
    }
}

/// Headers never compared: they differ between any two sends, and
/// `content-length` follows the body, which is compared itself (spec §8.1).
pub const ALWAYS_SKIPPED: [&str; 3] = ["date", "age", "content-length"];

/// What differs between two responses: the first [`MAX_DIFFERENCES`]
/// differences and the count of the rest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Comparison {
    pub differences: Vec<Difference>,
    pub more: usize,
    /// Of `more`, the headers; the rest are the body's.
    pub more_headers: usize,
}

impl Comparison {
    /// The status and headers in `head`, then what the bodies differ in.
    fn of(head: Found, body: Found) -> Comparison {
        let headers = head.kept.len() + head.more;
        let total = headers + body.kept.len() + body.more;
        let mut differences = head.kept;
        differences.extend(body.kept);
        differences.truncate(MAX_DIFFERENCES);
        Comparison {
            more: total - differences.len(),
            // The status is the first of them, so what is past the cap is
            // headers.
            more_headers: headers.saturating_sub(MAX_DIFFERENCES),
            differences,
        }
    }

    pub fn is_match(&self) -> bool {
        self.differences.is_empty() && self.more == 0
    }
}

/// Compares side A's response `a` with side B's `b` (spec §8). Times are
/// never compared. The differences come in this order: the status, the
/// headers (in `a`'s order, then those only `b` has), then the skip
/// entries that failed, or else the body's. Status codes of two classes
/// ([`status_ends_it`]) are the only difference given. Removing the skip
/// paths is bound by `limit` on each side. Beside the comparison, what
/// `view` asks to be written of it; the comparison is the same whatever it
/// asks.
pub fn compare(
    strictness: Strictness,
    a: &Response,
    b: &Response,
    skips: &Skips,
    limit: Duration,
    view: &View,
) -> (Comparison, Vec<DetailLine>) {
    let mask = view.mask;
    // The status isn't one of the headers the limit counts.
    let cap = view.detail.head_cap().saturating_add(1);
    let mut head = Found { cap, mask, ..Found::default() };
    if a.status != b.status {
        head.push(Difference::Status { a: a.status, b: b.status });
    }
    let (cap, extras) = (view.detail.body_cap(), view.detail.extras());
    let mut found = Found { cap, extras, mask, ..Found::default() };
    let mut json = None;
    if !status_ends_it(a.status, b.status) {
        match strictness {
            Strictness::Exact => exact_headers(a, b, skips, &mut head),
            Strictness::Shape => media_type(a, b, skips, &mut head),
        }
        if view.detail == Detail::Summary {
            // Nothing but the comparison reads them.
            found.cap = MAX_DIFFERENCES.saturating_sub(head.kept.len());
        }
        json = body(strictness, a.body, b.body, skips, limit, &mut found);
    }
    let bodies = detail::Bodies { sent: [a.body, b.body], json };
    let lines = detail::lines(view, &head, &found, &bodies, detail::DIFF_TIME);
    (Comparison::of(head, found), lines)
}

/// Whether two status codes start with a different digit (task #364). One
/// response is then the answer and the other an error, say, so their headers
/// and bodies would differ nearly everywhere and are not compared.
fn status_ends_it(a: u16, b: u16) -> bool {
    a / 100 != b / 100
}

/// One side's headers by lower-case name, each with its values in order,
/// the names in the order first seen.
fn by_name(headers: &[(String, Vec<u8>)]) -> Vec<(String, Vec<&[u8]>)> {
    let mut named: Vec<(String, Vec<&[u8]>)> = Vec::new();
    for (name, value) in headers {
        let name = name.to_ascii_lowercase();
        match named.iter_mut().find(|(n, _)| *n == name) {
            Some((_, values)) => values.push(value),
            None => named.push((name, vec![value])),
        }
    }
    named
}

/// `exact` (spec §8.1): every header not skipped, its name without case,
/// its values as a list in order.
fn exact_headers(a: &Response, b: &Response, skips: &Skips, found: &mut Found) {
    let (a, b) = (by_name(a.headers), by_name(b.headers));
    let names = a
        .iter()
        .map(|(n, _)| n)
        .chain(b.iter().map(|(n, _)| n).filter(|n| values_of(&a, n).is_none()));
    for name in names.filter(|n| !skips.skips_header(n)) {
        let (va, vb) = (values_of(&a, name), values_of(&b, name));
        if va != vb {
            let joined = |v: Option<&[&[u8]]>| v.map(|v| shown(&v.join(&b", "[..])));
            found.push(Difference::Header { name: name.clone(), a: joined(va), b: joined(vb) });
        }
    }
}

/// The values of header `name` in [`by_name`]'s list.
fn values_of<'n>(named: &'n [(String, Vec<&[u8]>)], name: &str) -> Option<&'n [&'n [u8]]> {
    named.iter().find(|(n, _)| n == name).map(|(_, values)| values.as_slice())
}

/// A header value as text, for a difference line only: lossy UTF-8.
fn shown(value: &[u8]) -> String {
    String::from_utf8_lossy(value).into_owned()
}

/// `shape` (spec §8.2): only `content-type`'s media type, without its
/// parameters or case.
fn media_type(a: &Response, b: &Response, skips: &Skips, found: &mut Found) {
    const NAME: &str = "content-type";
    if skips.skips_header(NAME) {
        return;
    }
    let media = |r: &Response| {
        let types: Vec<Vec<u8>> = r
            .headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case(NAME))
            .map(|(_, v)| {
                let media = v.split(|&b| b == b';').next().unwrap_or_default();
                media.trim_ascii().to_ascii_lowercase()
            })
            .collect();
        (!types.is_empty()).then(|| types.join(&b", "[..]))
    };
    let (ma, mb) = (media(a), media(b));
    if ma != mb {
        let (a, b) = (ma.as_deref().map(shown), mb.as_deref().map(shown));
        found.push(Difference::Header { name: NAME.into(), a, b });
    }
}

/// The bodies (spec §8.1, §8.2, §8.3). A skip entry that doesn't compile,
/// or a removal stopped at `limit`, fails the comparison in place of the
/// body's differences. Two JSON bodies compared `exact` are returned as they
/// were compared, for a diff of them.
fn body(
    strictness: Strictness,
    a: &[u8],
    b: &[u8],
    skips: &Skips,
    limit: Duration,
    found: &mut Found,
) -> Option<(JqDocument, JqDocument)> {
    let mut compiles = true;
    for entry in &skips.paths {
        if let Err(e) = jq::skip_compiles(entry) {
            compiles = false;
            found.push(Difference::Skip {
                entry: entry.clone(),
                message: e.message(),
                stopped_ms: None,
            });
        }
    }
    if !compiles {
        return None;
    }
    // JSON is UTF-8: a body that isn't is compared as bytes, never read
    // lossily, which would make two different bytes the same U+FFFD.
    let json = |body: &[u8]| JqDocument::parse(std::str::from_utf8(body).ok()?).ok();
    match (json(a), json(b)) {
        (Some(da), Some(db)) => {
            let removed = jq::without(&da, &skips.paths, limit)
                .and_then(|da| Ok((da, jq::without(&db, &skips.paths, limit)?)));
            match (removed, strictness) {
                (Err(e), _) => found.push(Difference::Skip {
                    entry: String::new(),
                    message: e.message(),
                    stopped_ms: e.stopped_at().map(checks::millis),
                }),
                (Ok((da, db)), Strictness::Exact) => {
                    jq::diff::exact(&da, &db, found);
                    return Some((da, db));
                }
                (Ok((da, db)), Strictness::Shape) => jq::diff::shape(&da, &db, found),
            }
        }
        (Some(_), None) if strictness == Strictness::Exact => {
            found.push(Difference::JsonOnOne { json: Side::A })
        }
        (None, Some(_)) if strictness == Strictness::Exact => {
            found.push(Difference::JsonOnOne { json: Side::B })
        }
        (None, None) if strictness == Strictness::Exact && a != b => {
            found.push(match (std::str::from_utf8(a), std::str::from_utf8(b)) {
                (Ok(a), Ok(b)) => Difference::Text { line: first_differing_line(a, b) },
                _ => Difference::Bytes { a: a.len(), b: b.len() },
            })
        }
        _ => {}
    }
    None
}

/// The first line (1-based) where two texts that differ part: a line one
/// side lacks counts, so `a\nb` and `a\nb\n` part at line 3.
fn first_differing_line(a: &str, b: &str) -> usize {
    let (mut la, mut lb) = (a.split('\n'), b.split('\n'));
    let mut line = 1;
    while la.next() == lb.next() {
        line += 1;
    }
    line
}

/// `bytes` as the suite shows a size: `512 B`, `1.2 KB`, `123 KB`,
/// `14 MB`, in at most 6 columns under 1000 MB. Each unit gives way to the
/// next at 1000 of it, so `1000 KB` is `1.0 MB`.
pub fn short_size(bytes: usize) -> String {
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    for unit in ["KB", "MB"] {
        match three_digits(value, unit) {
            Some(text) => return text,
            None => value /= 1024.0,
        }
    }
    three_digits(value, "GB").unwrap_or_else(|| format!("{} GB", value.round() as u64))
}

/// `value` in `unit` in at most three digits: one decimal under 10 (`2.3`),
/// whole from 10 (`12`, `123`). `None` from 1000 on, where the next unit
/// takes over.
fn three_digits(value: f64, unit: &str) -> Option<String> {
    let tenths = (value * 10.0).round() as u64;
    if tenths < 100 {
        return Some(format!("{}.{} {unit}", tenths / 10, tenths % 10));
    }
    let whole = value.round() as u64;
    (whole < 1000).then(|| format!("{whole} {unit}"))
}

impl Difference {
    /// `status`, `header`, `body`, `shape` or `skip`: what [`under_lines`]
    /// groups by.
    pub fn kind(&self) -> &'static str {
        match self {
            Difference::Status { .. } => "status",
            Difference::Header { .. } => "header",
            Difference::OnlyOn { shape: true, .. } | Difference::Kinds { .. } => "shape",
            Difference::Skip { .. } => "skip",
            Difference::Value { .. }
            | Difference::OnlyOn { shape: false, .. }
            | Difference::Length { .. }
            | Difference::Text { .. }
            | Difference::Bytes { .. }
            | Difference::JsonOnOne { .. } => "body",
        }
    }

    /// The §10 line. `labels` are the two side labels; `shown` masks a value,
    /// which is then cut as a failed check's text is (`checks::brief`).
    /// Everything the responses or the files gave (names, values, paths,
    /// entries, jq's messages) goes through both.
    pub fn line(&self, labels: [&str; 2], shown: &dyn Fn(&str) -> String) -> String {
        let v = |text: &str| checks::brief(&shown(text));
        let label = |side: Side| match side {
            Side::A => labels[0],
            Side::B => labels[1],
        };
        match self {
            Difference::Status { a, b } => {
                let rest =
                    if status_ends_it(*a, *b) { ", headers and body not compared" } else { "" };
                format!("status differs: {a} vs {b}{rest}")
            }
            Difference::Header { name, a: Some(a), b: Some(b) } => {
                format!("header {} differs: {} vs {}", v(name), v(a), v(b))
            }
            Difference::Header { name, a, .. } => {
                let side = if a.is_some() { Side::A } else { Side::B };
                format!("header {} only on {}", v(name), label(side))
            }
            Difference::Value { at, .. } => format!("body differs at {}", v(at)),
            Difference::OnlyOn { at, side, shape, .. } => {
                let what = if *shape { "shape" } else { "body" };
                format!("{what} differs at {}: only on {}", v(at), label(*side))
            }
            Difference::Length { at, a, b, .. } if at.is_empty() => {
                format!("body differs: {a} values vs {b}")
            }
            Difference::Length { at, a, b, .. } => {
                format!("body differs at {}: {a} items vs {b}", v(at))
            }
            Difference::Kinds { at, a, b } => format!("shape differs at {}: {a} vs {b}", v(at)),
            Difference::Text { line } => format!("body differs from line {line}"),
            Difference::Bytes { a, b } => {
                format!("body differs ({} vs {})", short_size(*a), short_size(*b))
            }
            Difference::JsonOnOne { json } => {
                let other = if *json == Side::A { Side::B } else { Side::A };
                format!("body differs: JSON on {}, not on {}", label(*json), label(other))
            }
            Difference::Skip { stopped_ms: Some(ms), .. } => {
                format!("compare: skip stopped at the {ms} ms limit")
            }
            Difference::Skip { entry, message, stopped_ms: None } => {
                format!("compare: skip '{}' doesn't compile: {}", v(entry), v(message))
            }
        }
    }
}

/// What goes under a row: the status line, the first header line and the
/// first body, shape or skip line, each with ` (and N more)` when its kind has more.
/// The body's differences past the cap, when none of the body's was kept,
/// count with the last line given, the headers'.
pub fn under_lines(
    c: &Comparison,
    labels: [&str; 2],
    shown: &dyn Fn(&str) -> String,
) -> Vec<String> {
    let line = |(first, more): (&Difference, usize)| {
        let line = first.line(labels, shown);
        if more > 0 { format!("{line} (and {more} more)") } else { line }
    };
    let (mut firsts, unkept) = firsts(c);
    if let Some((_, more)) = firsts.last_mut() {
        *more += unkept;
    }
    firsts.into_iter().map(line).collect()
}

/// The first difference of each group `c` has (the status, the headers,
/// then the body, shape or skip ones) and how many more of the group there
/// are, the ones past the cap included. Then the count past the cap of a
/// group none of whose differences was kept: the body's, when the headers
/// filled the cap.
fn firsts(c: &Comparison) -> (Vec<(&Difference, usize)>, usize) {
    let groups: [(&[&str], usize); 3] = [
        (&["status"], 0),
        (&["header"], c.more_headers),
        (&["body", "shape", "skip"], c.more.saturating_sub(c.more_headers)),
    ];
    let mut firsts = Vec::new();
    let mut unkept = 0;
    for (kinds, past) in groups {
        let mut of_kind = c.differences.iter().filter(|d| kinds.contains(&d.kind()));
        match of_kind.next() {
            Some(first) => firsts.push((first, of_kind.count() + past)),
            None => unkept += past,
        }
    }
    (firsts, unkept)
}

/// How much differs, for the row (task #353): `status`, `N header(s)`, then
/// `N field(s)`, or `body` for a body not compared field by field, or
/// `N skip error(s)`, joined with `, `. The counts are [`under_lines`]': a
/// line and its `(and N more)`, except that the body's differences past
/// the cap, when none of the body's was kept, are a last `N more` and not
/// headers. Empty for a match. Nothing in it comes from a response.
pub fn summary(c: &Comparison) -> String {
    let counted = |n: usize, what: &str| {
        if n == 1 { format!("1 {what}") } else { format!("{n} {what}s") }
    };
    let part = |(first, more): (&Difference, usize)| match first {
        Difference::Status { .. } => "status".to_string(),
        Difference::Header { .. } => counted(1 + more, "header"),
        Difference::Skip { .. } => match more {
            0 => "skip error".to_string(),
            more => counted(1 + more, "skip error"),
        },
        Difference::Text { .. } | Difference::Bytes { .. } | Difference::JsonOnOne { .. } => {
            "body".to_string()
        }
        // A stream's count of values and nothing else: no field to name.
        Difference::Length { at, .. } if at.is_empty() && more == 0 => "body".to_string(),
        Difference::Value { .. }
        | Difference::OnlyOn { .. }
        | Difference::Length { .. }
        | Difference::Kinds { .. } => counted(1 + more, "field"),
    };
    let (firsts, unkept) = firsts(c);
    let mut parts: Vec<String> = firsts.into_iter().map(part).collect();
    if unkept > 0 {
        parts.push(format!("{unkept} more"));
    }
    parts.join(", ")
}

/// One of a compare run's two sides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    A,
    B,
}

/// The most differences a [`Comparison`] holds; the rest are only counted
/// ([`Found`]), so two huge bodies that differ everywhere cost no more
/// than this many lines of text, unless a list asks for more of them.
pub const MAX_DIFFERENCES: usize = 100;

/// One thing that differs between the two responses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Difference {
    Status {
        a: u16,
        b: u16,
    },
    /// `name` lower-case; a header sent more than once is its values
    /// joined with `, `. `None` on the side that lacks it.
    Header {
        name: String,
        a: Option<String>,
        b: Option<String>,
    },
    /// `exact`: two values that differ at `at`, as compact JSON text.
    Value {
        at: String,
        a: String,
        b: String,
    },
    /// A key that one side has and the other doesn't; `shape` says which
    /// comparison found it. `value` is what `side` has there: compact JSON
    /// text in `exact`, as [`Difference::Value`]'s, or the kinds seen in
    /// `shape`, as [`Difference::Kinds`]'.
    OnlyOn {
        at: String,
        side: Side,
        shape: bool,
        value: String,
    },
    /// `exact`: an array's length, or with `at` empty a stream's count of
    /// values. `extra` is what the longer side has past the shorter one's
    /// end, from its start and at most [`Found::extras`] of it.
    Length {
        at: String,
        a: usize,
        b: usize,
        extra: Vec<String>,
    },
    /// `shape`: the kinds seen at `at` on each side (`string`,
    /// `number or string`).
    Kinds {
        at: String,
        a: String,
        b: String,
    },
    /// Two bodies that aren't JSON differ from this line on (1-based).
    Text {
        line: usize,
    },
    /// Two bodies that aren't JSON differ, in these sizes.
    Bytes {
        a: usize,
        b: usize,
    },
    /// The body reads as JSON on `json` and not on the other side.
    JsonOnOne {
        json: Side,
    },
    /// A skip entry that couldn't be applied: one that doesn't compile
    /// (`entry`, jq's `message`), or with `stopped_ms` the removal stopped
    /// at that limit, which names no entry (one limit covers them all).
    Skip {
        entry: String,
        message: String,
        stopped_ms: Option<u64>,
    },
}

/// Differences as they are found: the first `cap` kept, the rest counted.
pub struct Found<'m> {
    pub kept: Vec<Difference>,
    pub more: usize,
    /// [`MAX_DIFFERENCES`], unless a list was asked for more.
    pub cap: usize,
    /// How many of a longer array's extra items a [`Difference::Length`]
    /// has.
    pub extras: usize,
    /// Masks each string, number and key of a value before it is written as
    /// JSON, where a `"` or `\` in a secret is escaped and no longer reads
    /// as it (compare details spec, D13).
    pub mask: &'m dyn Fn(&str) -> String,
}

impl Default for Found<'_> {
    fn default() -> Self {
        Found {
            kept: Vec::new(),
            more: 0,
            cap: MAX_DIFFERENCES,
            extras: 0,
            mask: &|text| text.to_string(),
        }
    }
}

impl Found<'_> {
    pub fn push(&mut self, d: Difference) {
        if self.full() {
            self.more += 1;
        } else {
            self.kept.push(d);
        }
    }

    /// Whether no more differences are kept: a caller with a costly one to
    /// build counts it instead (`more += 1`).
    pub fn full(&self) -> bool {
        self.kept.len() >= self.cap
    }
}

#[cfg(test)]
mod tests {
    use super::Difference::{
        Bytes, Header, JsonOnOne, Kinds, Length, OnlyOn, Skip, Status, Text, Value,
    };
    use super::*;

    const LIMIT: Duration = Duration::from_secs(1);

    fn resp<'a>(status: u16, headers: &'a [(String, Vec<u8>)], body: &'a str) -> Response<'a> {
        Response { status, headers, body: body.as_bytes() }
    }

    fn headers(pairs: &[(&str, &str)]) -> Vec<(String, Vec<u8>)> {
        pairs.iter().map(|(n, v)| (n.to_string(), v.as_bytes().to_vec())).collect()
    }

    /// The comparison alone, with nothing masked.
    fn compare(
        strictness: Strictness,
        a: &Response,
        b: &Response,
        skips: &Skips,
        limit: Duration,
    ) -> Comparison {
        let mask = |text: &str| text.to_string();
        let view = View { detail: Detail::Summary, labels: ["v1", "v2"], mask: &mask };
        let (comparison, lines) = super::compare(strictness, a, b, skips, limit, &view);
        assert_eq!(lines, []);
        comparison
    }

    fn diffs(strictness: Strictness, a: &Response, b: &Response, skips: &Skips) -> Vec<Difference> {
        compare(strictness, a, b, skips, LIMIT).differences
    }

    fn none() -> Skips {
        Skips::default()
    }

    fn paths(paths: &[&str]) -> Skips {
        Skips { headers: vec![], paths: paths.iter().map(|p| p.to_string()).collect() }
    }

    fn header(name: &str, a: Option<&str>, b: Option<&str>) -> Difference {
        Header { name: name.into(), a: a.map(Into::into), b: b.map(Into::into) }
    }

    /// The differences between two responses that differ only in headers.
    fn header_diffs(a: &[(&str, &str)], b: &[(&str, &str)], skips: &Skips) -> Vec<Difference> {
        let (a, b) = (headers(a), headers(b));
        diffs(Strictness::Exact, &resp(200, &a, ""), &resp(200, &b, ""), skips)
    }

    #[test]
    fn strictness_words() {
        assert_eq!(Strictness::parse("exact"), Some(Strictness::Exact));
        assert_eq!(Strictness::parse("shape"), Some(Strictness::Shape));
        assert_eq!(Strictness::parse("Exact"), None);
        assert_eq!(Strictness::Shape.as_str(), "shape");
        assert_eq!(serde_json::to_string(&Strictness::Exact).unwrap(), r#""exact""#);
    }

    #[test]
    fn exact_status_and_headers() {
        let no = headers(&[]);
        assert_eq!(
            diffs(Strictness::Exact, &resp(404, &no, ""), &resp(204, &no, ""), &none()),
            [Status { a: 404, b: 204 }]
        );
        assert_eq!(
            header_diffs(
                &[("Cache-Control", "no-store")],
                &[("cache-control", "max-age=60")],
                &none()
            ),
            [header("cache-control", Some("no-store"), Some("max-age=60"))]
        );
        assert_eq!(
            header_diffs(&[("ETag", "\"1\"")], &[], &none()),
            [header("etag", Some("\"1\""), None)]
        );
        assert_eq!(
            header_diffs(&[], &[("ETag", "\"1\"")], &none()),
            [header("etag", None, Some("\"1\""))]
        );
        assert_eq!(header_diffs(&[("X-Thing", "v")], &[("x-thing", "v")], &none()), []);
        assert_eq!(
            header_diffs(
                &[("set-cookie", "a"), ("set-cookie", "b")],
                &[("set-cookie", "b"), ("set-cookie", "a")],
                &none()
            ),
            [header("set-cookie", Some("a, b"), Some("b, a"))]
        );
        // Side A's order, then the names only B has.
        assert_eq!(
            header_diffs(&[("x-b", "1"), ("x-a", "1")], &[("x-c", "1"), ("x-a", "2")], &none()),
            [
                header("x-b", Some("1"), None),
                header("x-a", Some("1"), Some("2")),
                header("x-c", None, Some("1"))
            ]
        );
    }

    /// Task #364: status codes with different first digits are the only
    /// difference reported, the headers, the body and the skip paths unread;
    /// codes with the same first digit are compared in full.
    #[test]
    fn a_different_first_digit_stops_at_the_status() {
        let (ha, hb) = (
            headers(&[("content-type", "application/json"), ("etag", "1")]),
            headers(&[("content-type", "text/html")]),
        );
        let (user, error) = (r#"{"id":1}"#, r#"{"id":"x","error":"bad"}"#);
        for strictness in [Strictness::Exact, Strictness::Shape] {
            for (a, b) in [(200, 400), (400, 200), (404, 500), (199, 200), (302, 200)] {
                for skips in [none(), paths(&[".x["])] {
                    let (ra, rb) = (resp(a, &ha, user), resp(b, &hb, error));
                    let c = compare(strictness, &ra, &rb, &skips, LIMIT);
                    assert_eq!(c.differences, [Status { a, b }], "{strictness:?}");
                    assert_eq!((c.more, c.more_headers), (0, 0));
                    assert_eq!(summary(&c), "status");
                    assert_eq!(
                        under_lines(&c, ["v1", "v2"], &|s| s.to_string()),
                        [format!("status differs: {a} vs {b}, headers and body not compared")]
                    );
                }
            }
            for (a, b) in [(200, 201), (400, 422), (500, 599)] {
                let c =
                    compare(strictness, &resp(a, &ha, user), &resp(b, &hb, error), &none(), LIMIT);
                let headers =
                    if strictness == Strictness::Exact { "2 headers" } else { "1 header" };
                assert_eq!(summary(&c), format!("status, {headers}, 2 fields"), "{a} {b}");
                assert_eq!(
                    under_lines(&c, ["v1", "v2"], &|s| s.to_string())[0],
                    format!("status differs: {a} vs {b}")
                );
            }
        }
    }

    #[test]
    fn the_built_in_and_listed_headers_are_skipped() {
        assert_eq!(
            header_diffs(
                &[("Date", "Mon"), ("Age", "1"), ("Content-Length", "10")],
                &[("date", "Tue"), ("age", "2"), ("content-length", "12")],
                &none()
            ),
            []
        );
        let (a, b) = (&[("X-Request-Id", "1")], &[("X-Request-Id", "2")]);
        assert_eq!(header_diffs(a, b, &none()), [header("x-request-id", Some("1"), Some("2"))]);
        for listed in ["x-request-id", "X-Request-ID"] {
            let skips = Skips { headers: vec![listed.into()], paths: vec![] };
            assert_eq!(header_diffs(a, b, &skips), [], "{listed}");
        }
    }

    #[test]
    fn skips_add_project_and_request() {
        let project = Compare { skip_headers: vec!["a".into()], skip: vec![".t".into()] };
        let request = Compare { skip_headers: vec!["b".into()], skip: vec![".id".into()] };
        let skips = Skips::of(&project, &request);
        assert_eq!(skips.headers, ["a", "b"]);
        assert_eq!(skips.paths, [".t", ".id"]);
    }

    #[test]
    fn exact_json_bodies_use_the_skip_paths() {
        let no = headers(&[]);
        let (a, b) = (resp(200, &no, r#"{"t":1,"v":"x"}"#), resp(200, &no, r#"{"t":2,"v":"x"}"#));
        assert_eq!(
            diffs(Strictness::Exact, &a, &b, &none()),
            [Value { at: ".t".into(), a: "1".into(), b: "2".into() }]
        );
        assert_eq!(diffs(Strictness::Exact, &a, &b, &paths(&[".t"])), []);
    }

    #[test]
    fn exact_non_json_bodies_compare_bytes() {
        let no = headers(&[]);
        let exact = |a: &[u8], b: &[u8]| {
            let (a, b) = (
                Response { status: 200, headers: &no, body: a },
                Response { status: 200, headers: &no, body: b },
            );
            compare(Strictness::Exact, &a, &b, &none(), LIMIT).differences
        };
        assert_eq!(exact(b"a\nb\nc", b"a\nb\nd"), [Text { line: 3 }]);
        assert_eq!(exact(b"a\nb", b"a\nb\n"), [Text { line: 3 }]);
        assert_eq!(exact(b"\xff\xfe\x00", b"\xff\xfe\x00\x01"), [Bytes { a: 3, b: 4 }]);
        assert_eq!(exact(b"\xff\xfe\x00", b"\xff\xfe\x00"), []);
        assert_eq!(exact(b"<p>hi</p>", b"<p>hi</p>"), []);
        assert_eq!(exact(b"", b""), []);
    }

    /// JSON is UTF-8: Latin-1 JSON is bytes, never read lossily (where
    /// `\xe9` and `\xe8` would both be U+FFFD and match).
    #[test]
    fn a_body_that_is_not_utf8_is_not_json() {
        let no = headers(&[]);
        let (a, b) = (b"{\"n\":\"Jos\xe9\"}", b"{\"n\":\"Jos\xe8\"}");
        let side = |body: &'static [u8]| Response { status: 200, headers: &no, body };
        let (a, b) = (side(a), side(b));
        assert_eq!(diffs(Strictness::Exact, &a, &b, &none()), [Bytes { a: 12, b: 12 }]);
        assert_eq!(diffs(Strictness::Shape, &a, &b, &none()), []);
        // Against UTF-8 JSON, only the UTF-8 side is JSON.
        let utf8 = resp(200, &no, r#"{"n":"José"}"#);
        assert_eq!(diffs(Strictness::Exact, &utf8, &a, &none()), [JsonOnOne { json: Side::A }]);
    }

    /// Review Focus 2: JSON on one run and an HTML error page on the other.
    #[test]
    fn json_on_one_side() {
        let no = headers(&[]);
        let (a, b) = (resp(200, &no, r#"{"a":1}"#), resp(200, &no, "<html>502</html>"));
        assert_eq!(diffs(Strictness::Exact, &a, &b, &none()), [JsonOnOne { json: Side::A }]);
        assert_eq!(diffs(Strictness::Exact, &b, &a, &none()), [JsonOnOne { json: Side::B }]);
        assert_eq!(diffs(Strictness::Shape, &a, &b, &none()), []);
    }

    #[test]
    fn shape_compares_status_media_type_and_shape() {
        let shape = |a: &Response, b: &Response| diffs(Strictness::Shape, a, b, &none());
        let no = headers(&[]);
        assert_eq!(shape(&resp(200, &no, ""), &resp(201, &no, "")), [Status { a: 200, b: 201 }]);
        let json = headers(&[("Content-Type", "application/json")]);
        let utf8 = headers(&[("content-type", "application/json; charset=utf-8")]);
        let html = headers(&[("Content-Type", "text/html")]);
        assert_eq!(shape(&resp(200, &json, ""), &resp(200, &utf8, "")), []);
        assert_eq!(
            shape(&resp(200, &json, ""), &resp(200, &html, "")),
            [header("content-type", Some("application/json"), Some("text/html"))]
        );
        let (cache_a, cache_b) =
            (headers(&[("cache-control", "a")]), headers(&[("cache-control", "b")]));
        assert_eq!(shape(&resp(200, &cache_a, ""), &resp(200, &cache_b, "")), []);
        assert_eq!(
            shape(&resp(200, &no, r#"{"id":1}"#), &resp(200, &no, r#"{"id":"a"}"#)),
            [Kinds { at: ".id".into(), a: "number".into(), b: "string".into() }]
        );
        assert_eq!(shape(&resp(200, &no, "<p>one</p>"), &resp(200, &no, "<p>two</p>")), []);
    }

    /// A header value is compared as the bytes that arrived: Latin-1 `\xe9`
    /// and `\xe8` differ, though both show as U+FFFD.
    #[test]
    fn header_values_that_are_not_utf8_compare_as_bytes() {
        let raw = |name: &str, value: &[u8]| vec![(name.to_string(), value.to_vec())];
        let (a, b) = (raw("x-name", b"Jos\xe9"), raw("x-name", b"Jos\xe8"));
        assert_eq!(
            diffs(Strictness::Exact, &resp(200, &a, ""), &resp(200, &b, ""), &none()),
            [header("x-name", Some("Jos\u{FFFD}"), Some("Jos\u{FFFD}"))]
        );
        assert_eq!(diffs(Strictness::Exact, &resp(200, &a, ""), &resp(200, &a, ""), &none()), []);
        let (a, b) =
            (raw("content-type", b"text/caf\xe9"), raw("Content-Type", b"text/caf\xe8; q=1"));
        assert_eq!(
            diffs(Strictness::Shape, &resp(200, &a, ""), &resp(200, &b, ""), &none()),
            [header("content-type", Some("text/caf\u{FFFD}"), Some("text/caf\u{FFFD}"))]
        );
        let b = raw("Content-Type", b"TEXT/CAF\xe9 ; q=1");
        assert_eq!(diffs(Strictness::Shape, &resp(200, &a, ""), &resp(200, &b, ""), &none()), []);
    }

    #[test]
    fn a_skip_that_does_not_compile_fails_the_comparison() {
        let no = headers(&[]);
        let (a, b) = (resp(200, &no, r#"{"t":1}"#), resp(201, &no, r#"{"t":2}"#));
        let found = diffs(Strictness::Exact, &a, &b, &paths(&[".x["]));
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0], Status { a: 200, b: 201 });
        assert!(
            matches!(&found[1], Skip { entry, stopped_ms: None, .. } if entry == ".x["),
            "{found:?}"
        );
        assert!(!compare(Strictness::Exact, &a, &a, &paths(&[".x["]), LIMIT).is_match());
    }

    #[test]
    fn a_skip_stopped_at_the_limit_fails_the_comparison() {
        let no = headers(&[]);
        let a = resp(200, &no, "[1,2,3]");
        let limit = Duration::from_millis(50);
        let c = compare(Strictness::Exact, &a, &a, &paths(&[".[last(range(1e12))]"]), limit);
        assert_eq!(c.differences.len(), 1, "{c:?}");
        assert_eq!(c.differences[0].kind(), "skip");
        assert_eq!(
            c.differences[0].line(["v1", "v2"], &|s| s.to_string()),
            "compare: skip stopped at the 50 ms limit"
        );
    }

    #[test]
    fn an_sse_body_compares_its_events_json() {
        let no = headers(&[]);
        let a = "event: one\nid: 1\ndata: {\"x\":1}\n\n: a comment\ndata: [DONE]\n\n";
        let b = "event: two\nid: 7\ndata: {\"x\":1}\n\n";
        assert_eq!(diffs(Strictness::Exact, &resp(200, &no, a), &resp(200, &no, b), &none()), []);
    }

    #[test]
    fn lines_read_as_the_spec_says() {
        let plain = |s: &str| s.to_string();
        let line = |d: Difference| d.line(["v1", "v2"], &plain);
        let at = |s: &str| s.to_string();
        assert_eq!(line(Status { a: 201, b: 200 }), "status differs: 201 vs 200");
        assert_eq!(
            line(Status { a: 404, b: 204 }),
            "status differs: 404 vs 204, headers and body not compared"
        );
        assert_eq!(
            line(header("cache-control", Some("no-store"), Some("max-age=60"))),
            "header cache-control differs: no-store vs max-age=60"
        );
        assert_eq!(line(header("etag", Some("x"), None)), "header etag only on v1");
        assert_eq!(line(header("etag", None, Some("x"))), "header etag only on v2");
        assert_eq!(
            line(Value { at: at(".items[3].email"), a: "1".into(), b: "2".into() }),
            "body differs at .items[3].email"
        );
        assert_eq!(
            line(OnlyOn { at: at(".total"), side: Side::B, shape: false, value: at("7") }),
            "body differs at .total: only on v2"
        );
        assert_eq!(
            line(OnlyOn {
                at: at(".items[].email"),
                side: Side::A,
                shape: true,
                value: at("string")
            }),
            "shape differs at .items[].email: only on v1"
        );
        assert_eq!(
            line(Length { at: at(".items"), a: 5, b: 7, extra: vec![] }),
            "body differs at .items: 5 items vs 7"
        );
        assert_eq!(
            line(Length { at: String::new(), a: 5, b: 7, extra: vec![] }),
            "body differs: 5 values vs 7"
        );
        assert_eq!(
            line(Kinds { at: at(".items[].id"), a: "string".into(), b: "number".into() }),
            "shape differs at .items[].id: string vs number"
        );
        assert_eq!(line(Text { line: 12 }), "body differs from line 12");
        assert_eq!(line(Bytes { a: 1229, b: 1331 }), "body differs (1.2 KB vs 1.3 KB)");
        assert_eq!(line(JsonOnOne { json: Side::A }), "body differs: JSON on v1, not on v2");
        assert_eq!(line(JsonOnOne { json: Side::B }), "body differs: JSON on v2, not on v1");
        assert_eq!(
            line(Skip { entry: ".x[".into(), message: "unexpected end".into(), stopped_ms: None }),
            "compare: skip '.x[' doesn't compile: unexpected end"
        );
        assert_eq!(
            line(Skip { entry: String::new(), message: "stopped".into(), stopped_ms: Some(1000) }),
            "compare: skip stopped at the 1000 ms limit"
        );

        // A secret in what the response gave is masked by `shown`.
        let mask = |s: &str| s.replace("s3cret", "•••");
        let secret = Value { at: at(".s3cret"), a: "1".into(), b: "2".into() };
        assert_eq!(secret.line(["v1", "v2"], &mask), "body differs at .•••");
        let secret = header("authorization", Some("Bearer s3cret"), Some("Bearer other"));
        assert_eq!(
            secret.line(["v1", "v2"], &mask),
            "header authorization differs: Bearer ••• vs Bearer other"
        );

        // A long value is cut as a failed check's text is.
        let long = "x".repeat(200);
        let cut = line(header("x-long", Some(&long), Some("y")));
        let clipped = crate::checks::brief(&long);
        assert!(clipped.chars().count() < 200, "{clipped}");
        assert_eq!(cut, format!("header x-long differs: {clipped} vs y"));
    }

    #[test]
    fn kinds_name_the_line_they_belong_to() {
        let at = String::new;
        assert_eq!(Status { a: 1, b: 2 }.kind(), "status");
        assert_eq!(header("a", None, None).kind(), "header");
        for d in [
            Value { at: at(), a: at(), b: at() },
            OnlyOn { at: at(), side: Side::A, shape: false, value: at() },
            Length { at: at(), a: 1, b: 2, extra: vec![] },
            Text { line: 1 },
            Bytes { a: 1, b: 2 },
            JsonOnOne { json: Side::A },
        ] {
            assert_eq!(d.kind(), "body", "{d:?}");
        }
        assert_eq!(OnlyOn { at: at(), side: Side::A, shape: true, value: at() }.kind(), "shape");
        assert_eq!(Kinds { at: at(), a: at(), b: at() }.kind(), "shape");
        assert_eq!(Skip { entry: at(), message: at(), stopped_ms: None }.kind(), "skip");
    }

    #[test]
    fn under_lines_give_one_line_a_kind_with_a_count() {
        let mut differences = vec![Status { a: 200, b: 204 }];
        for name in ["x-a", "x-b", "x-c"] {
            differences.push(header(name, Some("1"), Some("2")));
        }
        for n in 0..5 {
            differences.push(Value { at: format!(".items[{n}]"), a: "1".into(), b: "2".into() });
        }
        let c = Comparison { differences, more: 2, more_headers: 0 };
        assert!(!c.is_match());
        assert_eq!(
            under_lines(&c, ["v1", "v2"], &|s| s.to_string()),
            [
                "status differs: 200 vs 204",
                "header x-a differs: 1 vs 2 (and 2 more)",
                "body differs at .items[0] (and 6 more)",
            ]
        );
        // One of a kind has no count, and a kind with none has no line.
        let c = Comparison {
            differences: vec![Kinds { at: ".a".into(), a: "string".into(), b: "number".into() }],
            more: 0,
            more_headers: 0,
        };
        assert_eq!(
            under_lines(&c, ["v1", "v2"], &|s| s.to_string()),
            ["shape differs at .a: string vs number"]
        );
        // Past the cap, the count goes on the last line given, here the
        // headers': 1 status and 99 headers kept, 21 more counted.
        let (a, b): (Vec<_>, Vec<_>) = (0..120)
            .map(|n| ((format!("x-{n}"), b"1".to_vec()), (format!("x-{n}"), b"2".to_vec())))
            .unzip();
        let c = compare(Strictness::Exact, &resp(200, &a, ""), &resp(201, &b, ""), &none(), LIMIT);
        assert_eq!((c.differences.len(), c.more), (100, 21));
        assert_eq!(
            under_lines(&c, ["v1", "v2"], &|s| s.to_string()),
            ["status differs: 200 vs 201", "header x-0 differs: 1 vs 2 (and 119 more)"]
        );
        assert!(Comparison::default().is_match());
        assert!(under_lines(&Comparison::default(), ["v1", "v2"], &|s| s.to_string()).is_empty());
    }

    /// Task #353 (T4, T7): how much differs, each kind alone.
    #[test]
    fn a_summary_names_each_kind() {
        let at = |s: &str| s.to_string();
        let one =
            |d: Difference| summary(&Comparison { differences: vec![d], ..Comparison::default() });
        assert_eq!(one(Status { a: 404, b: 204 }), "status");
        assert_eq!(one(header("etag", Some("1"), Some("2"))), "1 header");
        assert_eq!(one(header("etag", None, Some("2"))), "1 header");
        assert_eq!(one(Value { at: at(".v"), a: at("1"), b: at("2") }), "1 field");
        assert_eq!(
            one(OnlyOn { at: at(".k"), side: Side::A, shape: false, value: at("1") }),
            "1 field"
        );
        assert_eq!(one(Length { at: at(".items"), a: 5, b: 7, extra: vec![] }), "1 field");
        assert_eq!(one(Kinds { at: at(".id"), a: at("string"), b: at("number") }), "1 field");
        assert_eq!(
            one(OnlyOn { at: at(".k"), side: Side::B, shape: true, value: at("string") }),
            "1 field"
        );
        // Not compared field by field.
        assert_eq!(one(Text { line: 12 }), "body");
        assert_eq!(one(Bytes { a: 1, b: 2 }), "body");
        assert_eq!(one(JsonOnOne { json: Side::A }), "body");
        // A stream's count of values, and nothing else.
        assert_eq!(one(Length { at: String::new(), a: 2, b: 3, extra: vec![] }), "body");
        let skip = |entry: &str| Skip { entry: at(entry), message: at("bad"), stopped_ms: None };
        assert_eq!(one(skip(".x[")), "skip error");
        assert_eq!(
            one(Skip { entry: String::new(), message: at("stopped"), stopped_ms: Some(50) }),
            "skip error"
        );
        let two =
            Comparison { differences: vec![skip(".x["), skip(".y[")], ..Comparison::default() };
        assert_eq!(summary(&two), "2 skip errors");
        assert_eq!(summary(&Comparison::default()), "");
    }

    /// Task #353 (T4, T6): the kinds in the order the comparison reports
    /// them, each count the one its line under the row gives.
    #[test]
    fn a_summary_counts_as_the_lines_under_the_row_do() {
        let mut differences = vec![Status { a: 200, b: 204 }];
        for name in ["x-a", "x-b", "x-c"] {
            differences.push(header(name, Some("1"), Some("2")));
        }
        for n in 0..5 {
            differences.push(Value { at: format!(".items[{n}]"), a: "1".into(), b: "2".into() });
        }
        let c = Comparison { differences, more: 2, more_headers: 0 };
        assert_eq!(summary(&c), "status, 3 headers, 7 fields");
        assert_eq!(
            under_lines(&c, ["v1", "v2"], &|s| s.to_string())[2],
            "body differs at .items[0] (and 6 more)"
        );

        // A stream's count with values that differ: fields, the count one.
        let no = headers(&[]);
        let c = compare(
            Strictness::Exact,
            &resp(200, &no, "{\"v\":1}\n{\"v\":2}"),
            &resp(200, &no, "{\"v\":9}"),
            &none(),
            LIMIT,
        );
        assert_eq!(c.differences.len(), 2, "{c:?}");
        assert_eq!(summary(&c), "2 fields");

        // Past the cap each kind counts its own: 1 status and 99 headers
        // kept, 21 more headers counted.
        let wide = |n: usize| -> (Vec<_>, Vec<_>) {
            (0..n)
                .map(|n| ((format!("x-{n}"), b"1".to_vec()), (format!("x-{n}"), b"2".to_vec())))
                .unzip()
        };
        let (a, b) = wide(120);
        let c = compare(Strictness::Exact, &resp(200, &a, ""), &resp(201, &b, ""), &none(), LIMIT);
        assert_eq!(summary(&c), "status, 120 headers");

        // The headers fill the cap and the body differs too: none of the
        // body's is kept, so its count is a last `N more`, not headers.
        let fields = |v: u8| {
            let fields: Vec<String> = (0..50).map(|n| format!(r#""f{n}":{v}"#)).collect();
            format!("{{{}}}", fields.join(","))
        };
        let (a, b) = wide(150);
        let (ba, bb) = (fields(0), fields(1));
        let c =
            compare(Strictness::Exact, &resp(200, &a, &ba), &resp(201, &b, &bb), &none(), LIMIT);
        assert_eq!((c.differences.len(), c.more, c.more_headers), (100, 101, 51));
        assert_eq!(summary(&c), "status, 150 headers, 50 more");
        // The line under the row still takes them all, as it names no kind.
        assert_eq!(
            under_lines(&c, ["v1", "v2"], &|s| s.to_string())[1],
            "header x-0 differs: 1 vs 2 (and 199 more)"
        );

        // A body kept after the headers: the rest past the cap are its.
        let (a, b) = wide(3);
        let (ba, bb) = (fields(0), fields(1));
        let many = |body: &str| format!("[{}]", [body; 4].join(","));
        let c = compare(
            Strictness::Exact,
            &resp(200, &a, &many(&ba)),
            &resp(200, &b, &many(&bb)),
            &none(),
            LIMIT,
        );
        assert_eq!((c.more, c.more_headers), (103, 0));
        assert_eq!(summary(&c), "3 headers, 200 fields");

        // `shape`: the media type is a header, a kind a field.
        let (json, html) = (
            headers(&[("content-type", "application/json")]),
            headers(&[("content-type", "text/html")]),
        );
        let c = compare(
            Strictness::Shape,
            &resp(200, &json, r#"{"id":1,"n":"a"}"#),
            &resp(200, &html, r#"{"id":"a","n":1}"#),
            &none(),
            LIMIT,
        );
        assert_eq!(summary(&c), "1 header, 2 fields");
    }

    #[test]
    fn sizes_read_short() {
        assert_eq!(short_size(512), "512 B");
        assert_eq!(short_size(1229), "1.2 KB");
        assert_eq!(short_size(14 * 1024 * 1024), "14 MB");
    }
}
