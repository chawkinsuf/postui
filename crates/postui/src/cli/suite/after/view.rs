//! The results view (triage spec 2026-12-30 §5, V1 to V6): the failures in a
//! list, or with `--inspect` every request (I4), and beside it all there is
//! to know of the selected one. [`View`] says what an event asks for and
//! draws itself on a ratatui frame; the terminal is its caller's.

use super::failures::Failures;
use super::key_line;
use crate::cli::mask::Mask;
use crate::cli::out::count;
use crate::cli::run::status_line;
use crate::cli::suite::excerpt::{first_row, readable};
use crate::cli::suite::paint::{
    self, NAME_CAP, SPINNER, STATUS_COL, Seg, Tone, clip, fit, plain, sgr, status_tone, toned,
};
use crate::cli::suite::{Item, printable};
use crate::http::header_text;
use crate::ui::cells;
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use postui_core::prepare::{SECRET_MASK, SentHeader};
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use std::collections::HashMap;

/// From this many columns on the list is beside the detail, else above it
/// (triage spec V6).
const BESIDE: u16 = 80;
/// What a list row has before the name: the marker, whether it passed, its
/// status, and the gaps.
const BEFORE_NAME: usize = 3 + STATUS_COL + 2;
/// How many rows the wheel scrolls at a time.
const WHEEL: usize = 3;

/// What an event asks of the view's caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Did {
    Nothing,
    Redraw,
    /// To the line of keys.
    Back,
    /// Out of postui.
    Quit,
    /// To copy the selected request.
    Copy,
    /// To send the selected request again.
    Resend,
    /// To open the selected request in the app.
    Open,
}

/// The keys on the bottom line, what each does, and what a click on it asks.
const KEYS: [(&str, &str, Did); 5] = [
    ("↑↓", "select", Did::Nothing),
    ("c", "copy", Did::Copy),
    ("r", "resend", Did::Resend),
    ("o", "open in postui", Did::Open),
    ("esc", "back", Did::Back),
];

/// A line of the detail, printable, and its tone.
pub(super) struct Row {
    text: String,
    tone: Option<Tone>,
}

impl Row {
    /// `text`, a tab in it as four spaces: it is mostly an indent.
    fn new(text: &str, tone: Option<Tone>) -> Row {
        Row { text: printable(&text.replace('\t', "    ")), tone }
    }
}

/// The right side's lines for one request, in V2's order. `mask`, the run's,
/// hides what it does in all of it; headers that were sent are in their own
/// masked form unless `show_secrets`.
pub(super) fn detail(item: &Item, mask: &Mask, show_secrets: bool) -> Vec<Row> {
    let result = item.shown(mask);
    let line = |text: &str, tone| Row::new(&mask.apply(text), tone);
    let mut rows = Vec::new();
    if let Some((method, url)) = result.method.zip(result.url.as_ref()) {
        rows.push(line(&format!("{} {url}", method.as_str()), Some(Tone::Bold)));
    }
    if let Some(status) = result.status {
        let took = result.elapsed_ms.map(paint::time);
        let parts = [Some(status_line(status)), took, result.size.map(paint::size)];
        let parts: Vec<String> = parts.into_iter().flatten().collect();
        rows.push(line(&parts.join(" · "), Some(status_tone(status, &result.checks))));
    }
    let why = if result.status.is_none() { Tone::NotSent } else { Tone::Bad };
    rows.extend(result.under().iter().map(|text| line(text, Some(why))));

    let Some(exchange) = &item.exchange else { return rows };
    let mut section = |name: &str, under: Vec<Row>| {
        if !under.is_empty() {
            rows.extend([Row::new("", None), Row::new(name, Some(Tone::Bold))]);
            rows.extend(under);
        }
    };
    if let Some(response) = &exchange.response {
        section("Response", body(&response.bytes, mask));
        let headers = response.headers.iter();
        let headers = headers.map(|(n, value)| line(&format!("{n}: {}", header_text(value)), None));
        section("Response headers", headers.collect());
    }
    let sent = |h: &SentHeader| {
        let (name, value) =
            if show_secrets { (&h.name, &h.value) } else { (&h.display_name, &h.display) };
        line(&format!("{name}: {value}"), None)
    };
    section("Request headers", exchange.sent_headers.iter().map(sent).collect());
    if let Some(sent) = &exchange.request_body {
        section("Request body", body(sent.as_bytes(), mask));
    }
    rows
}

/// A body's lines, masked: JSON indented, other text as it is.
fn body(bytes: &[u8], mask: &Mask) -> Vec<Row> {
    let text = match readable(bytes) {
        Ok(text) => mask.apply(text),
        Err(says) => return vec![Row::new(says, Some(Tone::Dim))],
    };
    let text = indented(&text, mask).unwrap_or(text);
    let lines = text.trim_end_matches(['\r', '\n']).split('\n');
    lines.map(|line| Row::new(line.strip_suffix('\r').unwrap_or(line), None)).collect()
}

/// `text`, already masked, indented, if it is a JSON object or array but for
/// what the mask took from it. Reading it undoes the escapes in its strings,
/// so a secret one of them hid from `mask` is masked in what was read. The
/// text is masked before it is read as well, since a secret that is JSON
/// itself is no longer one value then.
fn indented(text: &str, mask: &Mask) -> Option<String> {
    if !text.trim_start().starts_with(['{', '[']) {
        return None;
    }
    let pretty = |text: &str| {
        let value = serde_json::from_str(text).ok()?;
        serde_json::to_string_pretty(&mask.apply_json(value)).ok()
    };
    pretty(text).or_else(|| {
        let quoted = pretty(&bare_masks_quoted(text)?)?;
        let (open, close) = (format!("\"{QUOTED}"), format!("{QUOTED}\""));
        Some(quoted.replace(&open, "").replace(&close, ""))
    })
}

/// Stands inside the quotes [`bare_masks_quoted`] adds, to find them again.
/// Unicode keeps it out of text.
const QUOTED: char = '\u{fdd0}';

/// `text` with quotes around each value outside a string that has the mask
/// in it, such as a masked number, so that it can be read as JSON. `None`
/// when there is none.
fn bare_masks_quoted(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let (mut rest, mut any) = (text, false);
    while !rest.is_empty() {
        let around = |c: char| c.is_whitespace() || "{}[],:\"".contains(c);
        let (value, after) = rest.split_at(rest.find(around).unwrap_or(rest.len()));
        if value.contains(SECRET_MASK) {
            any = true;
            out.extend(['"', QUOTED]);
            out.push_str(value);
            out.extend([QUOTED, '"']);
        } else {
            out.push_str(value);
        }
        // Then a whole string, or the one character.
        let len = match after.strip_prefix('"') {
            Some(string) => 1 + string_end(string),
            None => after.chars().next().map_or(0, char::len_utf8),
        };
        out.push_str(&after[..len]);
        rest = &after[len..];
    }
    any.then_some(out)
}

/// Where the string `text` starts inside of ends, its closing quote
/// included.
fn string_end(text: &str) -> usize {
    let mut escaped = false;
    let closes = |c: char| {
        let closes = c == '"' && !escaped;
        escaped = c == '\\' && !escaped;
        closes
    };
    text.find(closes).map_or(text.len(), |at| at + 1)
}

/// A request's rows, made once, and where each row on the screen starts in
/// them. A line can be many megabytes long, so it is broken only as far as
/// has been looked at.
struct Prepared {
    rows: Vec<Row>,
    /// The width `starts` is for.
    cols: usize,
    /// The row and the byte in it that each row on the screen starts at.
    starts: Vec<(usize, usize)>,
    /// Where the one after the last of `starts` does; `None` at the end.
    next: Option<(usize, usize)>,
}

impl Prepared {
    fn new(rows: Vec<Row>) -> Prepared {
        Prepared { rows, cols: 0, starts: Vec::new(), next: None }
    }

    /// The part of its row that shows from `start` on.
    fn shown(&self, (row, byte): (usize, usize)) -> &str {
        first_row(&self.rows[row].text[byte..], self.cols)
    }

    /// Finds where one more row on the screen starts, unless there is none.
    fn step(&mut self) -> bool {
        let Some(start) = self.next else { return false };
        self.starts.push(start);
        let (row, byte) = start;
        let end = byte + self.shown(start).len();
        self.next = if end < self.rows[row].text.len() {
            Some((row, end))
        } else {
            (row + 1 < self.rows.len()).then_some((row + 1, 0))
        };
        true
    }

    /// Breaks the rows to `cols` as far as the page of `height` at `scroll`
    /// needs. Gives where that page is: no lower than the last one, and with
    /// what was at its top still there when the width is a new one.
    fn lay(&mut self, mut scroll: usize, cols: usize, height: usize) -> usize {
        if self.cols != cols {
            let top = self.starts.get(scroll).copied();
            (self.cols, self.next) = (cols, (!self.rows.is_empty()).then_some((0, 0)));
            self.starts.clear();
            if let Some(top) = top {
                while self.next.is_some_and(|next| next <= top) {
                    self.step();
                }
                scroll = self.starts.len().saturating_sub(1);
            }
        }
        while self.starts.len() < scroll + height && self.step() {}
        scroll.min(self.starts.len().saturating_sub(height))
    }
}

/// Where the last draw put what the mouse can point at.
#[derive(Default)]
struct Areas {
    /// The list's rows, and the item in the first of them.
    list: Rect,
    first: usize,
    /// The bottom line's keys.
    keys: Vec<(Rect, Did)>,
    /// How many rows the detail has.
    page: usize,
}

/// The items as they are looked at: which one, how far down, and which is
/// being sent again.
pub(super) struct View {
    selected: usize,
    /// The row on the screen, of all the selected one's, at the top.
    scroll: usize,
    show_secrets: bool,
    /// The item on its way, and its spinner's frame.
    sending: Option<(usize, usize)>,
    /// The rows of each item that has been selected.
    prepared: HashMap<usize, Prepared>,
    areas: Areas,
}

impl View {
    /// With item `row` selected. `show_secrets` is the run's.
    pub(super) fn new(row: usize, show_secrets: bool) -> View {
        View {
            selected: row,
            scroll: 0,
            show_secrets,
            sending: None,
            prepared: HashMap::new(),
            areas: Areas::default(),
        }
    }

    pub(super) fn selected(&self) -> usize {
        self.selected
    }

    /// Item `at` is on its way, or with `None` none is any more.
    pub(super) fn resending(&mut self, at: Option<usize>) {
        self.sending = at.map(|at| (at, 0));
    }

    /// Moves the spinner on.
    pub(super) fn tick(&mut self) {
        if let Some((_, frame)) = &mut self.sending {
            *frame += 1;
        }
    }

    /// Item `at` has a new result.
    pub(super) fn landed(&mut self, at: usize) {
        self.sending = None;
        if at == self.selected {
            self.scroll = 0;
        }
        self.forget();
    }

    /// Throws every prepared row away: a result or the mask has changed.
    pub(super) fn forget(&mut self) {
        self.prepared.clear();
    }

    fn select(&mut self, at: usize) {
        if at != self.selected {
            (self.selected, self.scroll) = (at, 0);
        }
    }

    /// Takes `event` in, and says what is left for the caller to do.
    pub(super) fn event(&mut self, event: &Event, failures: &Failures) -> Did {
        let count = failures.items().len();
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => self.key(*key, count),
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollDown => self.scroll_to(self.scroll + WHEEL),
                MouseEventKind::ScrollUp => self.scroll_to(self.scroll.saturating_sub(WHEEL)),
                MouseEventKind::Down(MouseButton::Left) => {
                    self.click((mouse.column, mouse.row).into(), count)
                }
                _ => Did::Nothing,
            },
            Event::Resize(..) => Did::Redraw,
            _ => Did::Nothing,
        }
    }

    /// Triage spec V3 to V5. Any other key takes a note off the bottom line.
    fn key(&mut self, key: KeyEvent, count: usize) -> Did {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            return if key.code == KeyCode::Char('c') { Did::Quit } else { Did::Redraw };
        }
        // One row of the last page stays in sight.
        let page = self.areas.page.saturating_sub(1).max(1);
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.select(self.selected.saturating_sub(1)),
            KeyCode::Down | KeyCode::Char('j') => {
                self.select((self.selected + 1).min(count.saturating_sub(1)));
            }
            KeyCode::PageUp => return self.scroll_to(self.scroll.saturating_sub(page)),
            KeyCode::PageDown => return self.scroll_to(self.scroll + page),
            KeyCode::Char('c') => return Did::Copy,
            KeyCode::Char('r') => return Did::Resend,
            KeyCode::Char('o') => return Did::Open,
            KeyCode::Esc | KeyCode::Char('q') => return Did::Back,
            _ => {}
        }
        Did::Redraw
    }

    /// The next draw stops it at the last page.
    fn scroll_to(&mut self, scroll: usize) -> Did {
        self.scroll = scroll;
        Did::Redraw
    }

    /// One that hits nothing takes a note off the bottom line, as a key that
    /// does nothing.
    fn click(&mut self, at: ratatui::layout::Position, count: usize) -> Did {
        if self.areas.list.contains(at) {
            let item = self.areas.first + usize::from(at.y - self.areas.list.y);
            if item < count {
                self.select(item);
                return Did::Redraw;
            }
        }
        let key = self.areas.keys.iter().find(|(area, _)| area.contains(at));
        key.map_or(Did::Redraw, |(_, did)| *did)
    }

    /// Draws the whole of it. Everything passes `mask`, the run's, and holds
    /// no control character; `color` is false under `NO_COLOR`.
    pub(super) fn draw(
        &mut self,
        frame: &mut Frame,
        failures: &Failures,
        mask: &Mask,
        color: bool,
    ) {
        let area = frame.area();
        let first = self.areas.first;
        self.areas = Areas::default();
        if area.is_empty() {
            return;
        }
        let buf = frame.buffer_mut();
        let paper = &mut Paper { buf, color };
        let main = Rect { height: area.height - 1, ..area };
        self.draw_keys(paper, Rect { y: main.bottom(), height: 1, ..area }, failures);

        let items = failures.items();
        let names: Vec<String> =
            items.iter().map(|item| printable(&mask.apply(&item.name))).collect();
        let head = heading(failures);
        let at = split(main, &head, &names);
        paper.line(at.head, 0, vec![plain(" "), toned(head, Tone::Bold)]);
        for y in 0..at.rule.height {
            paper.line(at.rule, y, vec![toned(at.ruled.as_str(), Tone::Dim)]);
        }

        // The rows of the list the last draw had, moved as far as it takes
        // to have the selected one in them.
        let rows = usize::from(at.list.height);
        let last = items.len().saturating_sub(rows);
        let first = first.min(self.selected).max((self.selected + 1).saturating_sub(rows));
        let first = first.min(last);
        for (y, item) in (0..at.list.height).zip(first..items.len()) {
            paper.line(at.list, y, self.list_row(item, &items[item], &names[item]));
        }
        (self.areas.list, self.areas.first) = (at.list, first);

        self.areas.page = usize::from(at.detail.height);
        let Some(item) = items.get(self.selected) else { return };
        let show_secrets = self.show_secrets;
        let new = || Prepared::new(detail(item, mask, show_secrets));
        let prepared = self.prepared.entry(self.selected).or_insert_with(new);
        self.scroll = prepared.lay(self.scroll, at.detail.width.into(), at.detail.height.into());
        for (y, start) in (0..at.detail.height).zip(&prepared.starts[self.scroll..]) {
            let tone = prepared.rows[start.0].tone;
            paper.line(at.detail, y, vec![Seg::new(prepared.shown(*start), tone, 0)]);
        }
    }

    /// The bottom line: a note, or the keys and where they are.
    fn draw_keys(&mut self, paper: &mut Paper, area: Rect, failures: &Failures) {
        // As wide as `back`, so nothing moves.
        let stops = self.sending.is_some();
        let keys = KEYS.map(|(key, what, did)| match did {
            Did::Back if stops => (key, "stop"),
            _ => (key, what),
        });
        let note = failures.note.as_deref();
        let mut line = vec![plain(" ")];
        line.extend(key_line(note, &keys, usize::from(area.width) - 1));
        paper.line(area, 0, line);
        if note.is_some() {
            return;
        }
        let mut x = area.x.saturating_add(1);
        for ((key, what), (.., did)) in keys.iter().zip(KEYS) {
            let width = (cells(key) + 1 + cells(what)) as u16;
            let at = Rect { x, y: area.y, width, height: 1 };
            self.areas.keys.push((at.intersection(area), did));
            x = x.saturating_add(width + 3);
        }
    }

    /// Item `at`'s row: the marker, `✓` once it passed, the status, or in
    /// its place the spinner or a `!` when nothing came back, and the name.
    /// Each has its own columns, so a change moves nothing.
    fn list_row(&self, at: usize, item: &Item, name: &str) -> Vec<Seg> {
        let result = &item.result;
        let passed = result.passed();
        let spinner = self.sending.filter(|(sending, _)| *sending == at);
        let (status, tone) = match (spinner, result.status) {
            (Some((_, frame)), _) => {
                (format!("{:^STATUS_COL$}", SPINNER[frame % SPINNER.len()]), Tone::Spin)
            }
            (None, None) => (format!("{:^STATUS_COL$}", "!"), Tone::NotSent),
            (None, Some(status)) => {
                (format!("{status:>STATUS_COL$}"), if passed { Tone::Ok } else { Tone::Bad })
            }
        };
        let selected = at == self.selected;
        vec![
            toned(if selected { "▌" } else { " " }, Tone::Bold),
            toned(if passed && spinner.is_none() { "✓" } else { " " }, Tone::Ok),
            plain(" "),
            toned(status, tone),
            plain("  "),
            Seg::new(clip(name, NAME_CAP), selected.then_some(Tone::Bold), 1),
        ]
    }
}

/// What stands over the list: how many fail, and with every request in it, of
/// how many (triage spec I5), as wide whichever of them fail.
fn heading(failures: &Failures) -> String {
    let failing = failures.still_failing().len();
    if !failures.all {
        return count(failing, "failure");
    }
    let all = failures.items().len().to_string();
    format!("{failing:>width$} of {all} failed", width = all.len())
}

/// Where the parts of the view go, above the bottom line.
struct Split {
    /// The [`heading`].
    head: Rect,
    list: Rect,
    /// The line between the list and the detail, and what a row of it is.
    rule: Rect,
    ruled: String,
    detail: Rect,
}

/// The parts of `main`, the list as wide as `head` and `names` need, or as
/// high as `names` do, up to a third of it.
fn split(main: Rect, head: &str, names: &[String]) -> Split {
    // Kept inside: a part that doesn't fit is empty.
    let part = |x: u16, y: u16, width: u16, height: u16| {
        Rect { x: main.x + x, y: main.y + y, width, height }.intersection(main)
    };
    let (cols, rows) = (main.width, main.height);
    if cols >= BESIDE {
        let name = names.iter().map(|name| cells(name)).max().unwrap_or(0).min(NAME_CAP);
        let wide = (BEFORE_NAME + name + 1).max(cells(head) + 2);
        let list = (wide as u16).max(16).min(cols / 3);
        Split {
            head: part(0, 0, list, 1),
            list: part(0, 2, list, rows.saturating_sub(2)),
            rule: part(list, 0, 1, rows),
            ruled: "│".to_string(),
            detail: part(list + 2, 0, cols - list - 2, rows),
        }
    } else {
        let most = usize::from(rows / 3).max(1);
        let list = names.len().min(most) as u16;
        Split {
            head: part(0, 0, cols, 1),
            list: part(0, 1, cols, list),
            rule: part(0, 1 + list, cols, 1),
            ruled: "─".repeat(cols.into()),
            detail: part(1, 2 + list, cols - 1, rows.saturating_sub(2 + list)),
        }
    }
}

/// What is drawn on, in color or not.
struct Paper<'a> {
    buf: &'a mut Buffer,
    color: bool,
}

impl Paper<'_> {
    /// Draws `segs` on row `y` of `area`, cut to it.
    fn line(&mut self, area: Rect, y: u16, mut segs: Vec<Seg>) {
        if y >= area.height {
            return;
        }
        fit(&mut segs, area.width.into());
        let mut x = area.x;
        for seg in &segs {
            let style = seg.tone.filter(|_| self.color).map(style).unwrap_or_default();
            (x, _) = self.buf.set_stringn(x, area.y + y, seg.text(), area.width.into(), style);
        }
    }
}

/// The style [`sgr`]'s code for `tone` stands for.
fn style(tone: Tone) -> Style {
    let codes = sgr(tone).split(';').filter_map(|code| code.parse::<u8>().ok());
    codes.fold(Style::new(), |style, code| match code {
        1 => style.add_modifier(Modifier::BOLD),
        30..=37 => style.fg(Color::Indexed(code - 30)),
        90..=97 => style.fg(Color::Indexed(code - 90 + 8)),
        40..=47 => style.bg(Color::Indexed(code - 40)),
        _ => style,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::checks::{checked, judged};
    use crate::cli::suite::{Exchange, SuiteResult};
    use crate::http::{Failure, RawResponse};
    use crossterm::event::{KeyEvent, MouseEvent};
    use postui_core::model::Method;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::{Color, Modifier};
    use std::time::{Duration, Instant};

    const URL: &str = "http://127.0.0.1:8080/v1/customers/42/invoices/7";
    const BODY: &str = r#"{"error": "relation \"invoices_v2\" does not exist", "trace": "abc123"}"#;
    const KEY_LINE: &str = " ↑↓ select · c copy · r resend · o open in postui · esc back";

    fn header(name: &str, value: &str) -> SentHeader {
        SentHeader {
            name: name.into(),
            display_name: name.into(),
            value: value.into(),
            display: value.into(),
        }
    }

    /// The request `name`, answered with `status` and `body`.
    fn answered(name: &str, status: u16, body: &[u8]) -> Item {
        let response = RawResponse {
            status,
            url: URL.into(),
            headers: vec![("content-type".into(), b"application/json".to_vec())],
            sent_headers: vec![],
            bytes: body.to_vec(),
            ttfb: Duration::ZERO,
            elapsed: Duration::ZERO,
            content_type: None,
        };
        let result = SuiteResult {
            method: Some(Method::Get),
            url: Some(URL.into()),
            status: Some(status),
            elapsed_ms: Some(2),
            size: Some(body.len()),
            ..SuiteResult::blank(format!("main/{}", name.to_lowercase().replace(' ', "-")))
        };
        let exchange = Exchange {
            sent_headers: vec![header("accept", "application/json")],
            request_body: None,
            response: Some(response),
            outcomes: vec![],
        };
        Item { name: name.into(), result, exchange: Some(exchange) }
    }

    /// The request `name`, sent with a body, and nothing back.
    fn unanswered(name: &str) -> Item {
        let mut failed = answered(name, 0, b"");
        failed.result.status = None;
        failed.result.fail(Failure::NoResponse, "connection refused".into());
        let exchange = failed.exchange.as_mut().unwrap();
        (exchange.response, exchange.request_body) = (None, Some(r#"{"q":1}"#.into()));
        failed
    }

    fn three() -> Failures {
        Failures::new(vec![
            answered("Get invoice by ID", 500, BODY.as_bytes()),
            answered("List invoices", 404, b"none"),
            unanswered("Health"),
        ])
    }

    fn view() -> View {
        View::new(0, false)
    }

    /// What `view` draws on a terminal of `cols` by `rows`.
    fn buffer(view: &mut View, failures: &Failures, cols: u16, rows: u16) -> Buffer {
        buffer_with(view, failures, &Mask::none(), true, cols, rows)
    }

    fn buffer_with(
        view: &mut View,
        failures: &Failures,
        mask: &Mask,
        color: bool,
        cols: u16,
        rows: u16,
    ) -> Buffer {
        let mut term = Terminal::new(TestBackend::new(cols, rows)).unwrap();
        term.draw(|frame| view.draw(frame, failures, mask, color)).unwrap();
        term.backend().buffer().clone()
    }

    /// `buffer`'s rows as text, less the blanks at their ends.
    fn text(buffer: &Buffer) -> Vec<String> {
        let row = |y| (0..buffer.area.width).map(|x| buffer[(x, y)].symbol()).collect::<String>();
        (0..buffer.area.height).map(|y| row(y).trim_end().to_string()).collect()
    }

    fn screen(view: &mut View, failures: &Failures, cols: u16, rows: u16) -> Vec<String> {
        text(&buffer(view, failures, cols, rows))
    }

    fn key(code: KeyCode) -> Event {
        Event::Key(KeyEvent::from(code))
    }

    fn typed(c: char) -> Event {
        key(KeyCode::Char(c))
    }

    fn mouse(kind: MouseEventKind, column: u16, row: u16) -> Event {
        Event::Mouse(MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE })
    }

    fn click(column: u16, row: u16) -> Event {
        mouse(MouseEventKind::Down(MouseButton::Left), column, row)
    }

    /// The text of what [`detail`] gives, with nothing to mask.
    fn details(failed: &Item) -> Vec<String> {
        detail(failed, &Mask::none(), false).into_iter().map(|row| row.text).collect()
    }

    /// Triage spec V1, V2.
    #[test]
    fn the_list_is_beside_the_detail() {
        assert_eq!(
            screen(&mut view(), &three(), 100, 20),
            [
                " 3 failures               │ GET http://127.0.0.1:8080/v1/customers/42/invoices/7",
                "                          │ 500 Internal Server Error · 2 ms · 71 B",
                "▌  500  Get invoice by ID │",
                "   404  List invoices     │ Response",
                "    !   Health            │ {",
                "                          │   \"error\": \"relation \\\"invoices_v2\\\" does not exist\",",
                "                          │   \"trace\": \"abc123\"",
                "                          │ }",
                "                          │",
                "                          │ Response headers",
                "                          │ content-type: application/json",
                "                          │",
                "                          │ Request headers",
                "                          │ accept: application/json",
                "                          │",
                "                          │",
                "                          │",
                "                          │",
                "                          │",
                KEY_LINE,
            ]
        );
    }

    /// Triage spec V6.
    #[test]
    fn a_narrow_terminal_has_the_list_above() {
        let shown = screen(&mut view(), &three(), 70, 24);
        assert_eq!(
            shown[..8],
            [
                " 3 failures",
                "▌  500  Get invoice by ID",
                "   404  List invoices",
                "    !   Health",
                &"─".repeat(70),
                " GET http://127.0.0.1:8080/v1/customers/42/invoices/7",
                " 500 Internal Server Error · 2 ms · 71 B",
                "",
            ]
        );
        assert_eq!(shown[23], KEY_LINE);
        // The one below 80 columns, and the one at it.
        assert!(screen(&mut view(), &three(), 79, 24)[4].starts_with('─'));
        assert!(screen(&mut view(), &three(), 80, 24)[4].contains('│'));
    }

    /// Triage spec I4, I5: with every request in the list, one that passed is
    /// marked, has all a failure has beside it, and isn't in the count, which
    /// is never cut.
    #[test]
    fn every_request_is_listed_with_how_many_failed() {
        let mut failures = Failures::new(vec![
            answered("A", 200, br#"{"ok":true}"#),
            answered("B", 500, b"no"),
            answered("C", 204, b""),
        ]);
        failures.all = true;
        assert_eq!(
            screen(&mut view(), &failures, 100, 20)[..13],
            [
                &format!(" 1 of 3 failed  │ GET {URL}"),
                "                │ 200 OK · 2 ms · 11 B",
                "▌✓ 200  A       │",
                "   500  B       │ Response",
                " ✓ 204  C       │ {",
                "                │   \"ok\": true",
                "                │ }",
                "                │",
                "                │ Response headers",
                "                │ content-type: application/json",
                "                │",
                "                │ Request headers",
                "                │ accept: application/json",
            ]
        );

        let many = |failing: usize| {
            let status = |n: usize| if n < failing { 500 } else { 200 };
            let items = (0..120).map(|n| answered("A", status(n), b"")).collect();
            let mut failures = Failures::new(items);
            failures.all = true;
            screen(&mut view(), &failures, 100, 20)[0].clone()
        };
        assert!(many(2).starts_with("   2 of 120 failed │ GET"), "{}", many(2));
        assert!(many(120).starts_with(" 120 of 120 failed │ GET"), "{}", many(120));
    }

    #[test]
    fn it_draws_at_any_size() {
        for (cols, rows) in [(20, 5), (0, 0), (1, 1), (2, 2), (5, 3), (80, 1), (80, 2), (200, 3)] {
            for selected in 0..3 {
                let mut view = View::new(selected, false);
                view.resending(Some(1));
                buffer(&mut view, &three(), cols, rows);
            }
        }
        let shown = screen(&mut view(), &three(), 20, 5);
        assert_eq!(shown[1], "▌  500  Get invoice…");
        assert_eq!(shown[4], " ↑↓ select · c copy");
    }

    /// Triage spec V2, for a request nothing came back for: why, then what
    /// was sent.
    #[test]
    fn no_response_gives_the_reason_and_the_request() {
        let expected = [
            &format!("GET {URL}"),
            "connection refused",
            "",
            "Request headers",
            "accept: application/json",
            "",
            "Request body",
            "{",
            "  \"q\": 1",
            "}",
        ];
        assert_eq!(details(&unanswered("Health")), expected);
        // A file that couldn't be read has only the reason.
        let mut broken = unanswered("Health");
        (broken.result.method, broken.result.url, broken.exchange) = (None, None, None);
        broken.result.error = Some("a.toml: not TOML\nat line 1".into());
        assert_eq!(details(&broken), ["a.toml: not TOML", "at line 1"]);
    }

    #[test]
    fn a_failed_check_is_under_the_status() {
        let mut failed = answered("Health", 200, br#"{"ok":false}"#);
        failed.result.checks = checked(&[], &[".ok"], 200, r#"{"ok":false}"#);
        failed.exchange.as_mut().unwrap().outcomes = judged(&[], &[".ok"], 200, r#"{"ok":false}"#);
        let rows = details(&failed);
        assert_eq!(rows[1..4], ["200 OK · 2 ms · 12 B", "check failed: .ok gave false", ""]);
        // A 200 that failed is not marked as one that passed.
        let shown = screen(&mut view(), &Failures::new(vec![failed]), 100, 20);
        assert!(shown[2].starts_with("▌  200  Health"), "{shown:?}");
    }

    /// The body rows of a response of `bytes`, with `secrets` masked.
    fn masked_body(bytes: &str, secrets: &[&str]) -> Vec<String> {
        let mask = Mask::new(secrets.iter().map(|secret| secret.to_string()));
        body(bytes.as_bytes(), &mask).into_iter().map(|row| row.text).collect()
    }

    /// Triage spec V2: JSON is indented also when what the mask hides is
    /// outside a string, where the mask is no JSON. The mask shows as it
    /// stands, without quotes the body never had.
    #[test]
    fn json_with_a_masked_number_is_indented() {
        let bytes = r#"{"pin":123456,"a":[-99123456.5,"123456"],"b":"\\\" 123456"}"#;
        assert_eq!(
            masked_body(bytes, &["123456"]),
            [
                "{".to_string(),
                format!("  \"pin\": {SECRET_MASK},"),
                "  \"a\": [".to_string(),
                format!("    -99{SECRET_MASK}.5,"),
                format!("    \"{SECRET_MASK}\""),
                "  ],".to_string(),
                format!("  \"b\": \"\\\\\\\" {SECRET_MASK}\""),
                "}".to_string(),
            ]
        );
        // What isn't JSON with quotes there either shows as it came.
        let cut = masked_body(r#"{"pin":123456,"a":"#, &["123456"]);
        assert_eq!(cut, [format!("{{\"pin\":{SECRET_MASK},\"a\":")]);
    }

    /// A secret that is JSON itself is hidden whole: its values, taken one by
    /// one, are no secrets the mask knows. One that JSON escapes is hidden
    /// beside it.
    #[test]
    fn a_secret_that_is_json_is_not_shown() {
        let secret = r#"{"user":"robot","key":"k3y/9"}"#;
        let bytes = format!(r#"{{"creds":{secret},"path":"top\/secret","n":1}}"#);
        assert_eq!(
            masked_body(&bytes, &[secret, "top/secret"]),
            [
                "{".to_string(),
                format!("  \"creds\": {SECRET_MASK},"),
                format!("  \"path\": \"{SECRET_MASK}\","),
                "  \"n\": 1".to_string(),
                "}".to_string(),
            ]
        );
    }

    /// JSON is indented, its keys and numbers as they came. Other text keeps
    /// its lines, blank ones too; a body with nothing to read says so.
    #[test]
    fn a_body_is_laid_out_by_what_it_is() {
        let body = |bytes: &[u8]| {
            let rows = details(&answered("Health", 500, bytes));
            let start = rows.iter().position(|row| row == "Response").unwrap() + 1;
            let end = rows.iter().position(|row| row == "Response headers").unwrap() - 1;
            rows[start..end].to_vec()
        };
        assert_eq!(
            body(br#"{"z":1.50,"a":[12345678901234567890123,{}]}"#),
            [
                "{",
                "  \"z\": 1.50,",
                "  \"a\": [",
                "    12345678901234567890123,",
                "    {}",
                "  ]",
                "}"
            ]
        );
        assert_eq!(body(b"Error\r\n\tat f\r\n\r\nend\n"), ["Error", "    at f", "", "end"]);
        assert_eq!(body(b"{\"cut\": "), ["{\"cut\": "]);
        assert_eq!(body(b""), ["(empty body)"]);
        assert_eq!(body(b"\x00\xff"), ["(not text)"]);
    }

    /// Triage spec V3.
    #[test]
    fn keys_select_and_scroll() {
        let long = "line\n".repeat(50);
        let failures = Failures::new(vec![
            answered("A", 500, long.as_bytes()),
            answered("B", 500, long.as_bytes()),
        ]);
        let mut view = view();
        let press = |view: &mut View, event: Event| {
            let did = view.event(&event, &failures);
            let shown = screen(view, &failures, 100, 20);
            (did, view.selected(), view.scroll, shown)
        };
        screen(&mut view, &failures, 100, 20);
        let (did, selected, scroll, shown) = press(&mut view, key(KeyCode::PageDown));
        assert_eq!((did, selected, scroll), (Did::Redraw, 0, 18));
        assert!(shown[0].ends_with("│ line"), "{shown:?}");
        assert_eq!(press(&mut view, key(KeyCode::PageUp)).2, 0);
        assert_eq!(press(&mut view, key(KeyCode::PageUp)).2, 0);
        press(&mut view, key(KeyCode::PageDown));
        // Another row starts at the top, and the last is the last.
        let (did, selected, scroll, shown) = press(&mut view, key(KeyCode::Down));
        assert_eq!((did, selected, scroll), (Did::Redraw, 1, 0));
        assert!(shown[3].starts_with("▌  500  B"), "{shown:?}");
        press(&mut view, key(KeyCode::PageDown));
        let (_, selected, scroll, _) = press(&mut view, typed('j'));
        assert_eq!((selected, scroll), (1, 18));
        assert_eq!(press(&mut view, typed('k')).1, 0);
        assert_eq!(press(&mut view, key(KeyCode::Up)).1, 0);
        assert_eq!(press(&mut view, typed('j')).1, 1);
        // It stops with the last line at the bottom.
        for _ in 0..9 {
            press(&mut view, key(KeyCode::PageDown));
        }
        let (_, _, scroll, shown) = press(&mut view, key(KeyCode::PageDown));
        let rows = details(&failures.items()[1]).len();
        assert_eq!(scroll, rows - 19);
        assert!(shown[18].ends_with("│ accept: application/json"), "{shown:?}");
    }

    /// Triage spec V3: the wheel scrolls, a click selects a row or presses a
    /// key in the bottom line.
    #[test]
    fn the_mouse_does_what_the_keys_do() {
        let long = "line\n".repeat(50);
        let failures = Failures::new(vec![
            answered("Aname", 500, long.as_bytes()),
            answered("B", 500, long.as_bytes()),
        ]);
        for (cols, first) in [(100, 2), (70, 1)] {
            let mut view = view();
            screen(&mut view, &failures, cols, 20);
            assert_eq!(view.event(&mouse(MouseEventKind::ScrollDown, 50, 10), &failures), {
                Did::Redraw
            });
            screen(&mut view, &failures, cols, 20);
            assert_eq!(view.scroll, 3);
            view.event(&mouse(MouseEventKind::ScrollUp, 50, 10), &failures);
            assert_eq!(view.scroll, 0);

            assert_eq!(view.event(&click(3, first + 1), &failures), Did::Redraw);
            assert_eq!(view.selected(), 1);
            // Under the last row, and on the detail, is nothing to click: as
            // a key that does nothing, it takes a note off the bottom line.
            assert_eq!(view.event(&click(3, first + 2), &failures), Did::Redraw);
            assert_eq!(view.event(&click(50, 10), &failures), Did::Redraw);
            assert_eq!(view.selected(), 1);

            let at = |what: &str| cells(KEY_LINE.split(what).next().unwrap()) as u16;
            for (x, did) in [
                (at("↑↓"), Did::Nothing),
                (at("c copy"), Did::Copy),
                (at("c copy") + 5, Did::Copy),
                (at("c copy") + 7, Did::Redraw),
                (at("r resend"), Did::Resend),
                (at("o open in"), Did::Open),
                (at("o open in") + 15, Did::Open),
                (at("o open in") + 16, Did::Redraw),
                (at("esc") + 2, Did::Back),
                (at("esc") + 8, Did::Redraw),
            ] {
                assert_eq!(view.event(&click(x, 19), &failures), did, "{x}");
                assert_eq!(view.event(&click(x, 18), &failures), Did::Redraw, "{x}");
            }
            let moved = mouse(MouseEventKind::Moved, at("c copy"), 19);
            assert_eq!(view.event(&moved, &failures), Did::Nothing);
        }
    }

    /// Triage spec V3, V4, V5.
    #[test]
    fn keys_ask_for_what_the_bottom_line_says() {
        let failures = three();
        let mut view = view();
        let ctrl = |c| Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
        for (event, did) in [
            (key(KeyCode::Esc), Did::Back),
            (typed('q'), Did::Back),
            (ctrl('c'), Did::Quit),
            (typed('c'), Did::Copy),
            (typed('r'), Did::Resend),
            (typed('o'), Did::Open),
            // They take a note off the bottom line.
            (typed('x'), Did::Redraw),
            (ctrl('r'), Did::Redraw),
            (Event::Resize(80, 24), Did::Redraw),
            (Event::FocusGained, Did::Nothing),
        ] {
            assert_eq!(view.event(&event, &failures), did, "{event:?}");
        }
        assert_eq!(view.selected(), 0);
    }

    /// A list longer than the screen shows the selected row, and a click
    /// goes by what is shown.
    #[test]
    fn a_long_list_follows_the_selection() {
        let items = (0..40).map(|n| answered(&format!("R{n}"), 500, b"no")).collect();
        let failures = Failures::new(items);
        let mut view = View::new(30, false);
        let shown = screen(&mut view, &failures, 100, 20);
        assert!(shown[18].starts_with("▌  500  R30"), "{shown:?}");
        view.event(&click(3, 2), &failures);
        assert_eq!(view.selected(), 14);
        let shown = screen(&mut view, &failures, 100, 20);
        assert!(shown[2].starts_with("▌  500  R14"), "{shown:?}");
    }

    /// Triage spec V4: the row of a request on its way has the spinner where
    /// its status was; one that passes is marked and stays. Nothing else in
    /// the list or on the bottom line moves.
    #[test]
    fn a_resend_changes_only_its_row() {
        let mut failures = three();
        let mut view = view();
        let before = screen(&mut view, &failures, 100, 20);
        view.resending(Some(0));
        let sending = screen(&mut view, &failures, 100, 20);
        assert!(sending[2].starts_with("▌   ⠋   Get invoice by ID │"), "{sending:?}");
        // `esc` stops it now.
        assert_eq!(sending[19], KEY_LINE.replace("back", "stop"));
        view.tick();
        let next = screen(&mut view, &failures, 100, 20);
        assert!(next[2].starts_with("▌   ⠙   Get invoice by ID │"), "{next:?}");
        view.resending(None);
        assert_eq!(screen(&mut view, &failures, 100, 20), before);

        view.event(&key(KeyCode::PageDown), &failures);
        let mut passed = answered("Get invoice by ID", 200, b"fine");
        passed.exchange = None;
        failures.update(vec![passed]);
        view.landed(0);
        let shown = screen(&mut view, &failures, 100, 20);
        assert_eq!(view.scroll, 0);
        assert!(shown[0].starts_with(" 2 failures  "), "{shown:?}");
        assert!(shown[2].starts_with("▌✓ 200  Get invoice by ID │"), "{shown:?}");
        assert!(shown[1].ends_with("│ 200 OK · 2 ms · 4 B"), "{shown:?}");
        assert_eq!((&shown[3][..20], &shown[19]), (&before[3][..20], &before[19]));
        assert!(!shown.concat().contains("abc123"), "{shown:?}");
    }

    /// The bottom line says what a key came to, on as much of it as fits.
    #[test]
    fn a_note_takes_the_place_of_the_keys() {
        let mut failures = three();
        failures.note = Some("could not copy: \x1b[2Jno luck".into());
        let mut view = view();
        assert_eq!(screen(&mut view, &failures, 100, 20)[19], " could not copy: ?[2Jno luck");
        assert_eq!(screen(&mut view, &failures, 17, 20)[19], " could not copy:…");
        // The keys aren't there to click; the click brings them back.
        assert_eq!(view.event(&click(14, 19), &failures), Did::Redraw);
    }

    /// Review focus 4 of the plan: only the rows in sight are laid out, so a
    /// body of one 20 MB line scrolls as a short one does.
    #[test]
    fn a_huge_line_scrolls_at_once() {
        for body in [format!("x{}", "名x".repeat(5_000_000)), {
            format!("{{\"data\":\"{}\"}}", "x".repeat(20_000_000))
        }] {
            let failures = Failures::new(vec![answered("Big", 500, body.as_bytes())]);
            let mut view = view();
            let mut term = Terminal::new(TestBackend::new(100, 40)).unwrap();
            let mut draw = |view: &mut View| {
                term.draw(|frame| view.draw(frame, &failures, &Mask::none(), true)).unwrap();
            };
            // Its rows are made ready once, here.
            draw(&mut view);
            let began = Instant::now();
            for _ in 0..200 {
                view.event(&key(KeyCode::PageDown), &failures);
                draw(&mut view);
            }
            let took = began.elapsed();
            assert_eq!(view.scroll, 200 * 38);
            // No row below the 39 in sight.
            assert_eq!(view.prepared[&0].starts.len(), view.scroll + 39);
            // Under 1 s on an idle machine, and 13 s or more when each draw
            // starts from the top or makes the rows again.
            assert!(took < Duration::from_secs(10), "{took:?}");
        }
    }

    /// A resize keeps what was at the top of the detail there.
    #[test]
    fn a_resize_keeps_the_place() {
        let words: String = (0..2000).map(|n| format!("{n:05} ")).collect();
        let failures = Failures::new(vec![answered("A", 500, words.as_bytes())]);
        let mut view = view();
        screen(&mut view, &failures, 100, 20);
        for _ in 0..4 {
            view.event(&key(KeyCode::PageDown), &failures);
            screen(&mut view, &failures, 100, 20);
        }
        let top = |shown: &[String]| shown[0].split('│').nth(1).unwrap().trim().to_string();
        let before = top(&screen(&mut view, &failures, 100, 20));
        let word = before.split(' ').nth(1).unwrap();
        let after = screen(&mut view, &failures, 140, 20);
        assert!(top(&after).contains(word), "{before}\n{after:?}");
    }

    /// Review focus 5 of the plan: no control character reaches the
    /// terminal, wherever it was.
    #[test]
    fn control_characters_are_not_drawn() {
        let osc = "\x1b]52;c;aGk=\x07";
        for body in [format!("no {osc}\u{9b}31m luck"), format!("{{\"a\": \"{osc}\"}}"), {
            r#"{"a": "\u001b]52;c;aGk=\u0007\u009b31m"}"#.to_string()
        }] {
            let mut failed = answered(&format!("Name{osc}"), 500, body.as_bytes());
            failed.result.url = Some(format!("http://x/{osc}"));
            let exchange = failed.exchange.as_mut().unwrap();
            exchange.sent_headers = vec![header("x-sent", osc)];
            exchange.request_body = Some(osc.into());
            let response = exchange.response.as_mut().unwrap();
            response.headers = vec![("x-got".into(), osc.as_bytes().to_vec())];
            let failures = Failures::new(vec![failed]);
            let buffer = buffer(&mut view(), &failures, 100, 24);
            assert!(!text(&buffer).concat().contains(char::is_control));
            let shown = text(&buffer).join("\n");
            for part in ["Name?]52", "http://x/?]52", "x-sent: ?]52", "x-got: ?]52"] {
                assert!(shown.contains(part), "{part}\n{shown}");
            }
        }
    }

    /// The anti-goal: a secret is nowhere, whether as it is, escaped in a
    /// JSON string, or in a header, of a request that failed or passed.
    #[test]
    fn a_secret_is_not_shown() {
        for status in [500, 200] {
            no_secret_of(status);
        }
    }

    fn no_secret_of(status: u16) {
        let mask = Mask::new(["hunter2/secret".to_string()]);
        let body = br#"{"a": "hunter2/secret", "b": "hunter2\/secret"}"#;
        let mut failed = answered("Name hunter2/secret", status, body);
        failed.result.url = Some("http://x/?t=hunter2/secret".into());
        let exchange = failed.exchange.as_mut().unwrap();
        exchange.request_body = Some("t=hunter2/secret".into());
        let mut short = header("x-short", "abc");
        short.display = SECRET_MASK.into();
        exchange.sent_headers = vec![header("authorization", "Bearer hunter2/secret"), short];
        let response = exchange.response.as_mut().unwrap();
        response.headers = vec![("x-got".into(), b"hunter2/secret".to_vec())];
        let failures = Failures::new(vec![failed]);
        let shown = text(&buffer_with(&mut view(), &failures, &mask, true, 100, 30)).join("\n");
        assert!(!shown.contains("hunter2"), "{shown}");
        assert_eq!(shown.matches(SECRET_MASK).count(), 8, "{shown}");
        // Too short for the mask, but its own masked form hides it.
        assert!(shown.contains(&format!("x-short: {SECRET_MASK}")), "{shown}");

        // With `--show-secrets` the run's mask hides nothing.
        let mut view = View::new(0, true);
        let shown = text(&buffer(&mut view, &failures, 100, 30)).join("\n");
        assert!(shown.contains("x-short: abc") && !shown.contains(SECRET_MASK), "{shown}");
    }

    /// The colors are the rows' own ANSI ones; with `NO_COLOR` there are no
    /// styles, and the marks still tell the rows apart.
    #[test]
    fn colors_are_the_rows_own_and_none_without() {
        let failures = three();
        let colored = buffer(&mut view(), &failures, 100, 20);
        assert_eq!(colored[(3, 2)].fg, Color::Indexed(1));
        assert!(colored[(8, 2)].modifier.contains(Modifier::BOLD));
        let bare = buffer_with(&mut view(), &failures, &Mask::none(), false, 100, 20);
        assert_eq!(text(&bare), text(&colored));
        for cell in &bare.content {
            assert_eq!((cell.fg, cell.bg), (Color::Reset, Color::Reset));
            assert!(cell.modifier.is_empty());
        }
    }
}
