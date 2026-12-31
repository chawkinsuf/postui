//! What can be done with a run's failures once it is over (triage spec
//! 2026-12-30 §5): copied as text, and sent again.

mod copy;

use super::{Rerun, Which};
use crate::cli::Global;
use crate::cli::mask::Mask;
use crate::cli::run::{RunOpts, Settings};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

/// What it takes to send some of a run's requests again, as the run sent
/// them.
pub(super) struct Again {
    pub settings: Settings,
    /// As typed: `--env` and the `--select`s may name less than the run
    /// stood on, which `settings` has whole.
    pub opts: RunOpts,
    pub jobs: usize,
    /// `--error-lines`, when given.
    pub error_lines: Option<usize>,
    /// Whether its live view is colored.
    #[cfg_attr(test, expect(dead_code, reason = "a resend's live view reads it, task 6"))]
    pub color: bool,
}

impl Again {
    /// The run's options, with the environment and the picks it started
    /// with (triage spec K6).
    pub(super) fn opts(&self) -> RunOpts {
        let Settings { env, selects, .. } = self.settings.clone();
        RunOpts { env, selects, ..self.opts.clone() }
    }

    /// The run's project, by its absolute path.
    pub(super) fn global(&self) -> Global {
        Global { project: Some(self.settings.root.to_string_lossy().into_owned()), json: false }
    }

    /// The command that runs `slugs` again from anywhere, for an agent
    /// (triage spec C2): `--plain`, so it never waits for a key; no `-o` and
    /// no `--show-secrets`, so it neither writes over the user's report nor
    /// prints a secret. One that the project has now, or that `mask`, the
    /// run's, hides, is left to the shell. `None` when that run couldn't
    /// start.
    pub(super) fn command(&self, slugs: &[String], mask: &Mask) -> Option<String> {
        let rerun = Rerun {
            g: &self.global(),
            which: &Which { space: None, names: slugs.to_vec() },
            opts: &RunOpts { show_secrets: false, ..self.opts() },
            compare: None,
            jobs: self.jobs,
            output: None,
            plain: true,
            error_lines: self.error_lines,
        };
        let program = program(std::env::args_os().next(), std::env::current_exe());
        rerun.command_hiding(&program, mask)
    }
}

/// What starts postui from any directory, given what it was `called` as and
/// its own file, `exe`: `postui` for a bare name, which the shell found on
/// `PATH`, else the file, since a relative path means nothing elsewhere.
fn program(called: Option<OsString>, exe: io::Result<PathBuf>) -> String {
    let by_path = |name: OsString| Path::new(&name).components().count() > 1;
    let exe = exe.ok().filter(|_| called.is_some_and(by_path));
    exe.and_then(|exe| exe.into_os_string().into_string().ok())
        .unwrap_or_else(|| "postui".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_starts_from_anywhere() {
        let exe = || Ok(PathBuf::from("/opt/postui/bin/postui"));
        let called = |name: &str| program(Some(name.into()), exe());
        assert_eq!(called("postui"), "postui");
        assert_eq!(called("./postui"), "/opt/postui/bin/postui");
        assert_eq!(called("target/debug/postui"), "/opt/postui/bin/postui");
        assert_eq!(called("/opt/postui/bin/postui"), "/opt/postui/bin/postui");
        assert_eq!(program(None, exe()), "postui");
        let unknown = Err(io::Error::other("gone"));
        assert_eq!(program(Some("./postui".into()), unknown), "postui");
    }
}
