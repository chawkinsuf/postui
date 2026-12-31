//! What a failed row shows of its response's body (triage spec 2026-12-30
//! §4): [`error_text`] makes the body lines that are safe to print, once,
//! and [`wrapped`] and [`plain`] cut them for the terminal and for plain
//! text. A body can be one line of many megabytes, so a cut reads no further
//! than what it shows.

use super::paint::printable;
use crate::cli::mask::Mask;
use crate::ui::{graphemes, take_cells};
use serde::de::IgnoredAny;

/// How many rows of a body the live view shows, unless `--error-lines` says.
pub(super) const LIVE_LINES: usize = 3;
/// How many lines of a body plain text shows, and how many characters over
/// all of them, unless `--error-lines` says. The JSON always goes by these.
pub(super) const PLAIN_LINES: usize = 10;
pub(super) const PLAIN_CHARS: usize = 1_000;

/// `body` as lines to show, masked and printable, whole: `(empty body)`,
/// `(not text)`, JSON as one line, other text less its blank lines. The
/// mask goes on before the text is changed in any other way, so no cut or
/// join of the lines leaves part of a secret.
pub(super) fn error_text(body: &[u8], mask: &Mask) -> Vec<String> {
    let text = match readable(body) {
        Ok(text) => text,
        Err(says) => return vec![says.to_string()],
    };
    // Asked of the body as it came: a masked number is not JSON.
    let json = is_json(text);
    let text = mask.apply(text);
    let lines = text.split(['\n', '\r']).filter(|line| !line.trim().is_empty());
    // A tab is mostly an indent; as a space it still reads as one.
    let shown = |line: &str| printable(&line.replace('\t', " "));
    if json {
        vec![shown(&lines.map(str::trim).collect::<Vec<_>>().join(" "))]
    } else {
        lines.map(shown).collect()
    }
}

/// `body` as the text it is, or what to say in its place when there is none
/// to read (triage spec E4).
pub(super) fn readable(body: &[u8]) -> Result<&str, &'static str> {
    match std::str::from_utf8(body) {
        // A NUL is UTF-8, but no text has one.
        Ok(text) if text.contains('\0') => Err("(not text)"),
        Ok(text) if text.trim().is_empty() => Err("(empty body)"),
        Ok(text) => Ok(text),
        Err(_) => Err("(not text)"),
    }
}

/// Whether `text` is one JSON object or array.
fn is_json(text: &str) -> bool {
    text.trim_start().starts_with(['{', '[']) && serde_json::from_str::<IgnoredAny>(text).is_ok()
}

/// `text` as rows of at most `cols` columns, at most `lines` of them (0: all),
/// a cut ending in `…`. Reads no further than one row past the last it gives.
pub(super) fn wrapped(text: &[String], lines: usize, cols: usize) -> Vec<String> {
    let most = if lines == 0 { usize::MAX } else { lines };
    let mut rows = text.iter().flat_map(|line| rows_of(line, cols));
    let mut shown: Vec<String> = rows.by_ref().take(most).map(str::to_string).collect();
    if rows.next().is_some()
        && let Some(last) = shown.last_mut()
    {
        *last = format!("{}…", take_cells(last, cols.saturating_sub(1)));
    }
    shown
}

/// `line` in rows of at most `cols` columns, each made as it is asked for.
fn rows_of(line: &str, cols: usize) -> impl Iterator<Item = &str> {
    let mut rest = Some(line);
    std::iter::from_fn(move || {
        let line = rest.take()?;
        let row = first_row(line, cols);
        let left = &line[row.len()..];
        rest = (!left.is_empty()).then_some(left);
        Some(row)
    })
}

/// The start of `line` that fits a row of `cols` columns. A character wider
/// than that still gets the row, so a line always comes to its end.
pub(super) fn first_row(line: &str, cols: usize) -> &str {
    let row = take_cells(line, cols);
    if row.is_empty() { graphemes(line).next().map_or("", |(_, first, _)| first) } else { row }
}

/// `text` for plain text, unwrapped: at most `lines` lines, or all of them
/// for 0; when not given, [`PLAIN_LINES`] and [`PLAIN_CHARS`]. A cut ends in
/// `…`, which the limits don't count.
pub(super) fn plain(text: &[String], lines: Option<usize>) -> Vec<String> {
    let (most, mut room) = match lines {
        None => (PLAIN_LINES, PLAIN_CHARS),
        Some(0) => (usize::MAX, usize::MAX),
        Some(n) => (n, usize::MAX),
    };
    let mut shown: Vec<String> = Vec::new();
    let mut cut = text.len() > most;
    for line in text.iter().take(most) {
        if room == 0 {
            cut = true;
            break;
        }
        if let Some((end, _)) = line.char_indices().nth(room) {
            shown.push(line[..end].to_string());
            cut = true;
            break;
        }
        room -= line.chars().count();
        shown.push(line.clone());
    }
    if cut && let Some(last) = shown.last_mut() {
        last.push('…');
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::cells;
    use postui_core::prepare::SECRET_MASK;
    use std::time::{Duration, Instant};

    fn text(body: impl AsRef<[u8]>) -> Vec<String> {
        error_text(body.as_ref(), &Mask::none())
    }

    fn lines(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|line| line.to_string()).collect()
    }

    /// E3: JSON goes on one line, its keys in the order they came.
    #[test]
    fn json_is_one_line() {
        assert_eq!(text("{\n  \"a\": 1,\n  \"b\": \"x\"\n}"), [r#"{ "a": 1, "b": "x" }"#]);
        assert_eq!(text("\r\n[\r\n\t1,\r\n\r\n\t2\r\n]\r\n"), ["[ 1, 2 ]"]);
        assert_eq!(text(r#"{"b":1,"a":2}"#), [r#"{"b":1,"a":2}"#]);
        // Several values, or something cut short, is text.
        assert_eq!(text("{\"a\":1}\n{\"a\":2}\n"), [r#"{"a":1}"#, r#"{"a":2}"#]);
        assert_eq!(text("{\n  \"a\":"), ["{", "  \"a\":"]);
    }

    /// E3: other text keeps its lines and their indent, less the blank ones.
    #[test]
    fn other_text_keeps_its_lines() {
        assert_eq!(text("<html>\n\n<body>\r\n"), ["<html>", "<body>"]);
        assert_eq!(text("Error: x\n    at f\n \t \n"), ["Error: x", "    at f"]);
    }

    /// E4.
    #[test]
    fn a_body_with_nothing_to_show_says_so() {
        assert_eq!(text(""), ["(empty body)"]);
        assert_eq!(text(" \n"), ["(empty body)"]);
        assert_eq!(text(b"\x00\x01"), ["(not text)"]);
        assert_eq!(text(b"caf\xe9"), ["(not text)"]);
    }

    /// E5: no control character comes out. A tab is a space, as a stack
    /// trace's indent.
    #[test]
    fn control_characters_are_not_printed() {
        assert_eq!(text("a\x1b[31mb\x07"), ["a?[31mb?"]);
        assert_eq!(text("Error\n\tat f"), ["Error", " at f"]);
        let all: String = (1u8..=127).map(char::from).chain('\u{80}'..='\u{9f}').collect();
        assert!(!text(&all).concat().contains(char::is_control));
    }

    /// E5: the mask goes on before any cut, so a secret across one leaves no
    /// part of itself.
    #[test]
    fn a_secret_across_the_cut_is_masked_whole() {
        let mask = Mask::new(["hunter2secret".to_string()]);
        let shown = error_text(b"the password was hunter2secret, sorry", &mask);
        assert_eq!(shown, [format!("the password was {SECRET_MASK}, sorry")]);
        let cut = wrapped(&shown, 1, 20);
        assert_eq!(cut, ["the password was ●●…"]);
        // Also where it stands over a line break, or is a JSON number.
        let mask = Mask::new(["one\ntwo".to_string(), "123456".to_string()]);
        assert_eq!(error_text(b"a one\ntwo b", &mask), [format!("a {SECRET_MASK} b")]);
        let json = error_text(b"{\n\"pin\": 123456\n}", &mask);
        assert_eq!(json, [format!("{{ \"pin\": {SECRET_MASK} }}")]);
    }

    #[test]
    fn wrapped_cuts_to_rows_and_columns() {
        let text = lines(&["abcdefghij"]);
        assert_eq!(wrapped(&text, 2, 4), ["abcd", "efg…"]);
        assert_eq!(wrapped(&text, 3, 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrapped(&text, 0, 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrapped(&text, 1, 10), ["abcdefghij"]);
        // Each line starts a row; a cut between two lines is marked too.
        let two = lines(&["abcde", "fg"]);
        assert_eq!(wrapped(&two, 0, 4), ["abcd", "e", "fg"]);
        assert_eq!(wrapped(&two, 2, 4), ["abcd", "e…"]);
        // A two-column character goes to the next row whole.
        let wide = lines(&["a名前b"]);
        assert_eq!(wrapped(&wide, 0, 4), ["a名", "前b"]);
        assert_eq!(wrapped(&wide, 1, 4), ["a名…"]);
        assert_eq!(wrapped(&wide, 1, 3), ["a…"]);
        // No room at all still ends.
        assert_eq!(wrapped(&wide, 0, 0), ["a", "名", "前", "b"]);
        for cols in 2..12 {
            for lines in 0..5 {
                let rows = wrapped(&wide, lines, cols);
                assert!(rows.iter().all(|row| cells(row) <= cols), "{lines} {cols}: {rows:?}");
            }
        }
    }

    /// Only what is shown is laid out: a body of one very long line costs
    /// what a short one does.
    #[test]
    fn a_huge_line_wraps_at_once() {
        let text = vec!["x名".repeat(5_000_000)];
        assert_eq!(text[0].len(), 20_000_000);
        let began = Instant::now();
        assert_eq!(wrapped(&text, 3, 80).len(), 3);
        assert_eq!(plain(&text, None)[0].chars().count(), PLAIN_CHARS + 1);
        assert!(began.elapsed() < Duration::from_secs(1), "{:?}", began.elapsed());
    }

    /// E3, E7: ten lines and 1,000 characters unless a number of lines is
    /// given, which then is the only limit; 0 is everything.
    #[test]
    fn plain_cuts_to_lines_and_characters() {
        let twelve: Vec<String> = (1..=12).map(|n| format!("line {n}")).collect();
        let cut = plain(&twelve, None);
        assert_eq!(cut.len(), PLAIN_LINES);
        assert_eq!((cut[8].as_str(), cut[9].as_str()), ("line 9", "line 10…"));
        assert_eq!(plain(&twelve, Some(0)), twelve);
        assert_eq!(plain(&twelve, Some(12)), twelve);
        assert_eq!(plain(&twelve, Some(1)), ["line 1…"]);
        assert_eq!(plain(&twelve[..1], Some(1)), ["line 1"]);
        assert_eq!(plain(&twelve[..10], None), twelve[..10]);

        // Characters, not bytes, over all the lines together.
        let long = vec!["é".repeat(600), "é".repeat(400), "z".to_string()];
        assert_eq!(plain(&long[..2], None), long[..2]);
        assert_eq!(plain(&long, None), [long[0].clone(), format!("{}…", long[1])]);
        let long = vec!["é".repeat(600), "é".repeat(401)];
        assert_eq!(plain(&long, None), [long[0].clone(), format!("{}…", "é".repeat(400))]);
        assert_eq!(plain(&long, Some(2)), long);
    }
}
