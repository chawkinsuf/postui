//! `postui suite` under a shell with job control, on a terminal of its own:
//! however the run stops or ends, the shell has the terminal as it was
//! (triage spec 2026-12-30, T12).

#[allow(dead_code)]
mod common;

use common::*;
use rustix::process::{Signal, kill_process_group};
use rustix::termios::{LocalModes, tcgetattr, tcgetpgrp};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::ptr::null_mut;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Runs its arguments, says what status that left it with, and waits for a
/// line. Then it does so for `fg`.
const SHELL: &str = "ulimit -c 0; set -m; \"$@\"; echo \"[left $?]\"; read go; \
                     fg; echo \"[left $?]\"; read go";

/// A shell on its own terminal, running a suite of one request that is never
/// answered.
struct Session {
    shell: Child,
    /// The terminal's side of it, and the programs'.
    screen: File,
    tty: File,
    shown: Arc<Mutex<Vec<u8>>>,
    before: LocalModes,
    _home: Home,
    _server: Server,
}

impl Session {
    /// With the run on its way. `first` is a command the shell does before.
    fn start(first: &str) -> Session {
        let (home, server) = (Home::new(), Server::start());
        let root = home.project("api", "Api");
        let request = format!("method = \"GET\"\nurl = \"{}/hang\"\n", server.base());
        std::fs::create_dir_all(root.join("requests/main")).unwrap();
        std::fs::write(root.join("requests/main/a.toml"), request).unwrap();

        let (mut screen, mut tty) = (0, 0);
        // SAFETY: it writes the two numbers; no name, modes or size is given.
        // The last two are `*const` on Linux and `*mut` on macOS.
        let opened =
            unsafe { libc::openpty(&mut screen, &mut tty, null_mut(), null_mut(), null_mut()) };
        assert_eq!(opened, 0);
        // SAFETY: both were just opened, and nothing else has them.
        let (screen, tty) = unsafe { (File::from_raw_fd(screen), File::from_raw_fd(tty)) };

        let suite = home.command(&root, &["suite"]);
        let mut shell = Command::new("sh");
        shell.args(["-c", &format!("{first}\n{SHELL}"), "sh"]);
        shell.arg(suite.get_program()).args(suite.get_args()).current_dir(&root);
        shell.envs(suite.get_envs().filter_map(|(name, value)| Some((name, value?))));
        shell.env("TERM", "xterm");
        let fd = tty.as_raw_fd();
        // SAFETY: `login_tty` makes only system calls.
        unsafe {
            shell.pre_exec(move || match libc::login_tty(libc::dup(fd)) {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            });
        }
        let before = modes(&tty);
        let shell = shell.spawn().unwrap();
        let shown = Arc::new(Mutex::new(Vec::new()));
        let (mut from, to) = (screen.try_clone().unwrap(), shown.clone());
        std::thread::spawn(move || {
            let mut bytes = [0; 4096];
            while let Ok(n @ 1..) = from.read(&mut bytes) {
                to.lock().unwrap().extend(&bytes[..n]);
            }
        });
        let session = Session { shell, screen, tty, shown, before, _home: home, _server: server };
        session.wait("the run", |s| s.shown().contains("0 of 1"));
        assert_ne!(modes(&session.tty), session.before, "what is typed is echoed");
        session
    }

    fn shown(&self) -> String {
        String::from_utf8_lossy(&self.shown.lock().unwrap()).into_owned()
    }

    fn wait(&self, what: &str, there: impl Fn(&Session) -> bool) {
        let began = Instant::now();
        while !there(self) {
            assert!(began.elapsed() < Duration::from_secs(20), "{what}: {}", self.shown());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn type_in(&mut self, keys: &[u8]) {
        self.screen.write_all(keys).unwrap();
    }

    /// Sends `signal` to the run.
    fn send(&self, signal: Signal) {
        kill_process_group(tcgetpgrp(&self.screen).unwrap(), signal).unwrap();
    }

    /// Waits until the shell goes on after `signal` stopped or ended the run,
    /// the terminal as it was.
    fn left_by(&self, signal: Signal) {
        let left = format!("[left {}]", 128 + signal.as_raw());
        self.wait(&left, |s| s.shown().contains(&left));
        assert_eq!(modes(&self.tty), self.before, "{signal:?}");
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // The run, if it is still there, is hung up on with the terminal.
        let _ = self.shell.kill();
        let _ = self.shell.wait();
    }
}

/// Whether `tty` echoes, and has line editing.
fn modes(tty: &File) -> LocalModes {
    tcgetattr(tty).unwrap().local_modes & (LocalModes::ECHO | LocalModes::ICANON)
}

#[test]
fn a_stopped_run_gives_the_terminal_back_until_it_goes_on() {
    let mut session = Session::start("");
    session.type_in(b"\x1a");
    session.left_by(Signal::TSTP);
    // `fg`.
    session.type_in(b"\n");
    session.wait("quiet again", |s| modes(&s.tty) != s.before);
    session.type_in(b"\x03");
    session.left_by(Signal::INT);
}

#[test]
fn a_killed_run_gives_the_terminal_back() {
    for signal in [Signal::TERM, Signal::HUP, Signal::QUIT] {
        let session = Session::start("");
        session.send(signal);
        session.left_by(signal);
    }
}

/// A script that runs postui stops at once, and the shell has the terminal
/// before postui gives it back.
#[test]
fn a_stopped_script_gives_the_terminal_back_until_it_goes_on() {
    let mut session = Session::start("set -- sh -c '\"$@\"; exit $?' sh \"$@\"");
    session.type_in(b"\x1a");
    session.wait("the shell", |s| s.shown().contains("[left "));
    session.wait("as it was", |s| modes(&s.tty) == s.before);
    // `fg`.
    session.type_in(b"\n");
    session.wait("quiet again", |s| modes(&s.tty) != s.before);
}

/// `nohup` and the like start a program with a signal ignored.
#[test]
fn a_signal_ignored_from_the_start_stays_ignored() {
    let mut session = Session::start("trap '' HUP");
    session.send(Signal::HUP);
    session.type_in(b"\x03");
    session.left_by(Signal::INT);
}
