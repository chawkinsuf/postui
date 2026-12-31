//! A run's hold on the terminal, so that a resend can draw over the table
//! that the run printed (triage spec 2026-12-30, T11, T12). Where that table
//! is on the screen only the terminal knows. So postui keeps the terminal to
//! itself for as long as the table may be drawn over, notices when something
//! else had it, and asks it where the cursor is.

use crate::theme::osc::{QUERY_DEADLINE, RawStdin, drain_until_da1_fence};
use futures::future::FutureExt;
use rustix::process::getpgrp;
use rustix::termios::{LocalModes, OptionalActions, Termios, tcgetattr, tcgetpgrp, tcsetattr};
use std::io::{Write, stdin};
use std::time::Instant;
use tokio::signal::unix::{Signal, SignalKind, signal};

/// The terminal kept to postui, from [`Hold::take`] until it is dropped:
/// what is typed isn't echoed, and an Enter or a Ctrl+R moves nothing. Ctrl+C
/// and Ctrl+Z are signals still. Raw mode can come and go meanwhile.
pub(in crate::cli) struct Hold {
    /// The terminal's modes before, while they are changed.
    before: Option<Termios>,
    /// A new size, after which the terminal may have laid its lines out
    /// again; and going on after a stop, in which the shell had the terminal.
    signals: Vec<Signal>,
    /// Something else had the terminal since [`Hold::place`] was last asked.
    lent: bool,
}

impl Hold {
    /// From now on, which must be in the runtime.
    pub(in crate::cli) fn take() -> Hold {
        let mut hold = Hold::listen();
        hold.quiet();
        hold
    }

    /// Without a change to the terminal's modes. A signal it can't listen for
    /// goes unnoticed.
    fn listen() -> Hold {
        let resumed = SignalKind::from_raw(rustix::process::Signal::CONT.as_raw());
        let kinds = [SignalKind::window_change(), resumed];
        let signals = kinds.into_iter().filter_map(|kind| signal(kind).ok()).collect();
        Hold { before: None, signals, lent: false }
    }

    /// Lets something else have the terminal, as it was before.
    pub(super) fn lend(&mut self) {
        self.lent = true;
        self.give_back();
    }

    /// How many lines of the screen are over the cursor's, when nothing but
    /// postui had the terminal since this was last asked, or since the start.
    /// `None` too when the terminal doesn't say, or draws `…` in two columns:
    /// the lines were counted with one. It is held again from here on. The
    /// cursor is on an empty line, and stays there. What was typed until the
    /// terminal answered is dropped.
    pub(super) fn place(&mut self, out: &mut impl Write) -> Option<usize> {
        // Not held after a `lend`, nor after a stop if the shell put its own
        // modes back.
        self.quiet();
        if self.was_lent() {
            return None;
        }
        out.write_all("\r…\x1b[6n\r\x1b[2K".as_bytes()).ok()?;
        let deadline = Instant::now() + QUERY_DEADLINE;
        lines_over(&drain_until_da1_fence(out, &mut RawStdin, deadline))
    }

    /// Whether something else had the terminal since this was last asked.
    fn was_lent(&mut self) -> bool {
        for signal in &mut self.signals {
            while signal.recv().now_or_never().flatten().is_some() {
                self.lent = true;
            }
        }
        std::mem::take(&mut self.lent)
    }

    /// Has the terminal echo nothing that is typed. It stays as it is while
    /// it is another job's, the shell's say, and so isn't postui's alone.
    fn quiet(&mut self) {
        let Some(modes) = is_ours().then(|| tcgetattr(stdin()).ok()).flatten() else {
            self.lent = true;
            return;
        };
        let Some(quiet) = quieted(&modes) else { return };
        match tcsetattr(stdin(), OptionalActions::Now, &quiet) {
            Ok(()) => self.before = Some(modes),
            Err(_) => self.lent = true,
        }
    }

    fn give_back(&mut self) {
        // A job in the background that sets the modes is stopped for it.
        if let Some(before) = self.before.take().filter(|_| is_ours()) {
            let _ = tcsetattr(stdin(), OptionalActions::Now, &before);
        }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.give_back();
    }
}

/// Whether postui is the job that the terminal is for now.
fn is_ours() -> bool {
    tcgetpgrp(stdin()).is_ok_and(|group| group == getpgrp())
}

/// `modes` with nothing typed shown, and no line editing, which would show
/// something of its own. `None` when they are so already.
fn quieted(modes: &Termios) -> Option<Termios> {
    let shows = LocalModes::ECHO | LocalModes::ECHONL | LocalModes::ICANON;
    let mut quiet = modes.clone();
    quiet.local_modes.remove(shows);
    modes.local_modes.intersects(shows).then_some(quiet)
}

/// The lines over the cursor's, by `said`: the terminal's last report of the
/// cursor's line and column, both from 1, after an `…` in the first column.
fn lines_over(said: &[u8]) -> Option<usize> {
    let said = String::from_utf8_lossy(said);
    let report = |code: &str| {
        let (line, col) = code.strip_prefix('[')?.strip_suffix('R')?.split_once(';')?;
        Some((line.parse::<usize>().ok()?, col.parse::<usize>().ok()?))
    };
    let (line, col) = said.split('\x1b').filter_map(report).next_back()?;
    (col == 2).then(|| line.saturating_sub(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::process::{Signal as Sent, getpid, kill_process};
    use std::time::Duration;

    /// Triage spec T12: a new size counts even if the size is the old one
    /// again, and so does a stop, each until it was asked about.
    #[tokio::test]
    async fn a_signal_is_noticed_once() {
        let mut hold = Hold::listen();
        assert!(!hold.was_lent());
        for sent in [Sent::WINCH, Sent::CONT] {
            kill_process(getpid(), sent).unwrap();
            let began = Instant::now();
            while !hold.was_lent() {
                assert!(began.elapsed() < Duration::from_secs(20), "{sent:?}");
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            assert!(!hold.was_lent(), "{sent:?}");
        }
        hold.lend();
        assert!(hold.was_lent() && !hold.was_lent());
    }

    /// Triage spec T11: the last report before the end of the answer counts,
    /// whatever was typed before it.
    #[test]
    fn the_terminal_says_how_many_lines_are_over_the_cursor() {
        let said = |text: &str| lines_over(text.as_bytes());
        assert_eq!(said("\x1b[7;2R\x1b[?62;22c"), Some(6));
        assert_eq!(said("\x1b[1;2R\x1b[?6c"), Some(0));
        assert_eq!(said("rr\x1b[1;5Rr\x1b[24;2R\x1b[?6c"), Some(23));
        // An `…` two columns wide; no report; no answer.
        assert_eq!(said("\x1b[7;3R\x1b[?6c"), None);
        assert_eq!(said("r\x1b[?6c"), None);
        assert_eq!(said(""), None);
    }
}
