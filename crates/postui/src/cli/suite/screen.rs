//! A terminal for tests: it does what the live view's codes say, wraps and
//! scrolls, and keeps what scrolled off, so a test can compare all that a
//! user could scroll back to and copy.

use crate::ui::cells;

pub(super) struct Screen {
    cols: usize,
    rows: usize,
    /// Every line there is, those that scrolled off first. A character of
    /// two columns has a NUL after it.
    lines: Vec<Vec<char>>,
    /// The line at the top of the screen.
    top: usize,
    /// The cursor's line, of `lines`, and column. A column of `cols` is
    /// after a line that is full: the next character wraps.
    line: usize,
    col: usize,
}

impl Screen {
    pub(super) fn new(cols: u16, rows: u16) -> Screen {
        let (cols, rows) = (usize::from(cols), usize::from(rows));
        Screen { cols, rows, lines: vec![Vec::new()], top: 0, line: 0, col: 0 }
    }

    /// The screen after `out` was written to it.
    pub(super) fn after(cols: u16, rows: u16, out: &[u8]) -> Screen {
        let mut screen = Screen::new(cols, rows);
        screen.write(std::str::from_utf8(out).unwrap());
        screen
    }

    /// Writes `text`. A line feed goes to the first column too, as in cooked
    /// mode. A code the live view has no use for fails the test.
    pub(super) fn write(&mut self, text: &str) {
        let mut rest = text;
        while let Some(c) = rest.chars().next() {
            rest = &rest[c.len_utf8()..];
            match c {
                '\r' => self.col = 0,
                '\n' => self.feed(),
                '\x1b' => {
                    let code = rest.strip_prefix('[').expect("a CSI code");
                    let end = code.find(|c: char| c.is_ascii_alphabetic()).expect("its end");
                    self.code(&code[..end], &code[end..=end]);
                    rest = &code[end + 1..];
                }
                c => self.put(c),
            }
        }
    }

    fn code(&mut self, number: &str, code: &str) {
        let by = || number.parse::<usize>().unwrap();
        match code {
            "F" => (self.line, self.col) = (self.line.saturating_sub(by()).max(self.top), 0),
            "E" => {
                let last = self.top + self.rows - 1;
                (self.line, self.col) = ((self.line + by()).min(last), 0);
                self.reach();
            }
            "K" if number == "2" => self.lines[self.line].clear(),
            "m" => {}
            "h" | "l" if number == "?25" => {}
            _ => panic!("code {number}{code}"),
        }
    }

    /// Has the cursor's line among `lines`.
    fn reach(&mut self) {
        while self.lines.len() <= self.line {
            self.lines.push(Vec::new());
        }
    }

    /// To the start of the next line, the screen scrolling when there is
    /// none.
    fn feed(&mut self) {
        (self.line, self.col) = (self.line + 1, 0);
        self.reach();
        self.top = self.top.max((self.line + 1).saturating_sub(self.rows));
    }

    fn put(&mut self, c: char) {
        let width = cells(c.encode_utf8(&mut [0; 4]));
        if self.col + width > self.cols {
            self.feed();
        }
        let line = &mut self.lines[self.line];
        while line.len() < self.col + width {
            line.push(' ');
        }
        if width > 0 {
            line[self.col] = c;
            line[self.col + 1..self.col + width].fill('\0');
        }
        self.col += width;
    }

    /// Every line, without the spaces at its end, up to the cursor's.
    pub(super) fn text(&self) -> Vec<String> {
        let shown = |line: &Vec<char>| {
            line.iter().filter(|c| **c != '\0').collect::<String>().trim_end().to_string()
        };
        assert!(self.lines[self.line + 1..].iter().all(|line| shown(line).is_empty()));
        self.lines[..self.line].iter().map(shown).collect()
    }

    /// How many lines are on the screen, the cursor's the last.
    pub(super) fn on_screen(&self) -> usize {
        self.line + 1 - self.top
    }
}

#[test]
fn it_wraps_and_scrolls_and_keeps_what_scrolled_off() {
    let mut screen = Screen::new(4, 3);
    screen.write("one\r\nabcd\r\nabcdef\r\n");
    assert_eq!(screen.text(), ["one", "abcd", "abcd", "ef"]);
    assert_eq!((screen.top, screen.on_screen()), (2, 3));
    // No further up than the screen's top line.
    screen.write("\x1b[9F\x1b[2Kx\x1b[1E\x1b[2K\x1b[1mé名名\x1b[0m\n");
    assert_eq!(screen.text(), ["one", "abcd", "x", "é名", "名"]);
}
