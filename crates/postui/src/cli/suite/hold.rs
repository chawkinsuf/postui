//! A run's hold on the terminal, so that a resend can draw over the table
//! that the run printed (triage spec 2026-12-30, T11, T12). Where that table
//! is on the screen only the terminal knows. So postui keeps the terminal to
//! itself for as long as the table may be drawn over, notices when something
//! else had it, and asks it where the cursor is.

use crate::theme::osc::{QUERY_DEADLINE, RawStdin, drain_until_da1_fence};
use futures::future::FutureExt;
use rustix::process::{Signal, getpgrp};
use rustix::termios::{LocalModes, OptionalActions, Termios, tcgetattr, tcgetpgrp, tcsetattr};
use std::io::{Write, stdin};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;
use tokio::signal::unix::{self as tokio_signal, SignalKind};

/// The terminal kept to postui, from [`Hold::take`] until it is dropped:
/// what is typed isn't echoed, and an Enter or a Ctrl+R moves nothing. Ctrl+C
/// and Ctrl+Z are signals still. Raw mode can come and go meanwhile.
pub(in crate::cli) struct Hold {
    modes: Arc<Mutex<Modes>>,
    /// A new size, after which the terminal may have laid its lines out
    /// again; and going on after a stop, in which the shell had the terminal.
    signals: Vec<tokio_signal::Signal>,
    /// Something else had the terminal since [`Hold::place`] was last asked.
    lent: bool,
}

/// The terminal's modes before postui changed them, while they are changed.
#[derive(Default)]
struct Modes(Option<Termios>);

impl Modes {
    /// Those it has now, while it is postui's. A job in the background is
    /// stopped if it sets them.
    fn now() -> Option<Termios> {
        is_ours().then(|| tcgetattr(stdin()).ok()).flatten()
    }

    /// Gives the terminal the modes `to`, and says whether it did.
    fn change(&mut self, to: &Termios) -> bool {
        let Some(before) = Modes::now() else { return false };
        let changed = tcsetattr(stdin(), OptionalActions::Now, to).is_ok();
        if changed {
            self.0 = Some(before);
        }
        changed
    }

    /// Gives the terminal its modes back, and returns those it had. A shell
    /// that already has the terminal, as when the script that runs postui
    /// stopped first, may have set its own: those stay.
    fn give_back(&mut self) -> Option<Termios> {
        let before = self.0.take()?;
        let now = tcgetattr(stdin()).ok()?;
        let left_quiet = quieted(&before).is_some_and(|quiet| same(&quiet, &now));
        if !is_ours() && !left_quiet {
            return None;
        }
        unstopped(|| tcsetattr(stdin(), OptionalActions::Now, &before)).ok()?;
        Some(now)
    }

    /// Has `signal` stop or end postui, the terminal as it was before. If
    /// postui goes on after that, the terminal is as it is now again, unless
    /// postui goes on in the background.
    fn stand_aside(&mut self, signal: Signal) {
        let held = self.give_back();
        by_default(signal);
        if let Some(held) = held {
            self.change(&held);
        }
    }
}

impl Hold {
    /// From now on, which must be in the runtime.
    pub(in crate::cli) fn take() -> Hold {
        let mut hold = Hold::listen();
        for signal in [Signal::TSTP, Signal::TERM, Signal::HUP, Signal::QUIT] {
            hold.stand_aside_for(signal);
        }
        hold.quiet();
        hold
    }

    /// Without a change to the terminal's modes. A signal it can't listen for
    /// goes unnoticed.
    fn listen() -> Hold {
        let kinds = [SignalKind::window_change(), kind(Signal::CONT)];
        let signals = kinds.into_iter().filter_map(|kind| tokio_signal::signal(kind).ok());
        Hold { modes: Arc::default(), signals: signals.collect(), lent: false }
    }

    /// Has `signal`, which stops or ends postui, do so only once the terminal
    /// is given back: not every shell puts its modes right after a job. One
    /// that postui was started to ignore, as `nohup` does, stays ignored.
    fn stand_aside_for(&self, signal: Signal) {
        if is_ignored(signal) {
            return;
        }
        let Ok(mut sent) = tokio_signal::signal(kind(signal)) else { return };
        let modes = Arc::clone(&self.modes);
        tokio::spawn(async move {
            while sent.recv().await.is_some() {
                locked(&modes).stand_aside(signal);
            }
        });
    }

    /// Lets something else have the terminal, as it was before.
    pub(super) fn lend(&mut self) {
        self.lent = true;
        locked(&self.modes).give_back();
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

    /// Has the terminal echo nothing that is typed. While it is another job's
    /// it stays as it is, and so isn't postui's alone.
    fn quiet(&mut self) {
        let mut modes = locked(&self.modes);
        let quiet = |now: Termios| quieted(&now).is_none_or(|quiet| modes.change(&quiet));
        if !Modes::now().is_some_and(quiet) {
            self.lent = true;
        }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        locked(&self.modes).give_back();
    }
}

fn locked(modes: &Mutex<Modes>) -> MutexGuard<'_, Modes> {
    modes.lock().unwrap_or_else(PoisonError::into_inner)
}

fn kind(signal: Signal) -> SignalKind {
    SignalKind::from_raw(signal.as_raw())
}

/// Has `signal` do what it does to a program that doesn't listen for it: it
/// ends postui, or stops it, and this returns once postui goes on. Not
/// `SIGSTOP`, which would stop postui also where no shell is there to have it
/// go on.
fn by_default(signal: Signal) {
    let signal = signal.as_raw();
    // SAFETY: zeroes are a `sigaction` with no flag and an empty mask, and
    // both are there until the calls return. What is put back is what was
    // there.
    unsafe {
        let mut default: libc::sigaction = std::mem::zeroed();
        default.sa_sigaction = libc::SIG_DFL;
        let mut ours: libc::sigaction = std::mem::zeroed();
        if libc::sigaction(signal, &default, &mut ours) == 0 {
            libc::raise(signal);
            libc::sigaction(signal, &ours, std::ptr::null_mut());
        }
    }
}

fn is_ignored(signal: Signal) -> bool {
    // SAFETY: as in `by_default`; without a new action it only reads.
    unsafe {
        let mut now: libc::sigaction = std::mem::zeroed();
        libc::sigaction(signal.as_raw(), std::ptr::null(), &mut now) == 0
            && now.sa_sigaction == libc::SIG_IGN
    }
}

/// `set`, which sets the terminal's modes, without the stop that a job in the
/// background gets for it.
fn unstopped<T>(set: impl FnOnce() -> T) -> T {
    // SAFETY: zeroes are a set of signals, which `sigemptyset` makes an empty
    // one, and both are there until the calls return. Only this thread's mask
    // changes, and it is put back.
    unsafe {
        let mut stop: libc::sigset_t = std::mem::zeroed();
        let mut mask: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut stop);
        libc::sigaddset(&mut stop, libc::SIGTTOU);
        libc::pthread_sigmask(libc::SIG_BLOCK, &stop, &mut mask);
        let done = set();
        libc::pthread_sigmask(libc::SIG_SETMASK, &mask, std::ptr::null_mut());
        done
    }
}

/// Whether two of the terminal's modes are the same but for its keys.
fn same(a: &Termios, b: &Termios) -> bool {
    let modes = |t: &Termios| (t.input_modes, t.output_modes, t.control_modes, t.local_modes);
    modes(a) == modes(b)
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
    use rustix::process::{getpid, kill_process};
    use std::time::Duration;

    /// Triage spec T12: a new size counts even if the size is the old one
    /// again, and so does a stop, each until it was asked about.
    #[tokio::test]
    async fn a_signal_is_noticed_once() {
        let mut hold = Hold::listen();
        assert!(!hold.was_lent());
        for sent in [Signal::WINCH, Signal::CONT] {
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
