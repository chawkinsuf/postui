//! The command a `suite -i` run prints over its results, to run the same
//! thing again without the form (task #359; suite last settings spec §6),
//! and the one a copy of a run's failures ends with, to run those again
//! (triage spec 2026-12-30 C2). It names every setting the run has, the
//! form's rows and the flags typed, so it needs neither the kept picks nor
//! the selections the app has saved; a setting at the command line's own
//! default is left out. It is one line whatever the values hold, quoted for
//! a POSIX shell.

use super::compare::{self, CompareOpts, DETAILS_LIMIT, Details, Speed};
use super::{Columns, Which, set_up};
use crate::cli::mask::Mask;
use crate::cli::names::Target;
use crate::cli::run::RunOpts;
use crate::cli::{DEFAULT_TIMEOUT, Global};
use postui_core::compare::Strictness;
use std::path::Path;

/// A run's settings, once the form has given its own.
pub(in crate::cli) struct Rerun<'a> {
    pub g: &'a Global,
    pub which: &'a Which,
    /// Side A's, in a compare run.
    pub opts: &'a RunOpts,
    pub compare: Option<&'a CompareOpts>,
    pub jobs: usize,
    pub output: Option<&'a Path>,
    pub plain: bool,
    /// `--inspect`, which a compare run refuses.
    pub inspect: bool,
    /// `--error-lines`, when given. A compare run has no error bodies, and
    /// refuses it.
    pub error_lines: Option<usize>,
    /// `--columns`, which a compare run refuses too.
    pub columns: Columns,
}

/// Whether a text is not to be printed: a `NAME=VALUE`'s value, given with
/// its name, or any other.
type Hide<'a> = &'a dyn Fn(Option<&str>, &str) -> bool;

impl Rerun<'_> {
    /// The command, starting with `program` (how postui was called). `None`
    /// when the run can't start: it is set up here as the run sets itself
    /// up, and the run says why in the command's place. Every printed secret
    /// is masked unless `--show-secrets`, and a `--var` can give one, so the
    /// mask of that set-up says which texts to hide.
    pub(in crate::cli) fn command(&self, program: &str) -> Option<String> {
        self.command_hiding(program, &Mask::none())
    }

    /// [`Self::command`] for a run already made, whose mask was `ran`: it
    /// hides what either mask does, as a secret's value may have changed
    /// since. Each text is judged before it is quoted, which could change a
    /// secret in it.
    pub(super) fn command_hiding(&self, program: &str, ran: &Mask) -> Option<String> {
        let (s, chosen) = match self.compare {
            Some(compare) => {
                let ([a, _], chosen) =
                    compare::set_up(self.g, self.which, self.opts, compare).ok()?;
                (a, chosen)
            }
            None => set_up(self.g, self.which, self.opts).ok()?,
        };
        // Full slugs, which name the same things whatever is added to the
        // project later (triage spec N8).
        let names = chosen.targets.iter().map(Target::typed).collect();
        let which = Which { space: chosen.space, names };
        // By declaration as well: the mask passes over a secret too short to
        // mask. Both sides read the one `variables.toml`.
        let vars = &s.project.variables().vars;
        let secret = |name: &str| vars.get(name).is_some_and(|v| v.secret);
        let mask = Mask::both(&s.mask, ran);
        Some(self.line(program, &which, &|name, text| {
            !self.opts.show_secrets
                && !text.is_empty()
                && (name.is_some_and(secret) || mask.apply(text) != text)
        }))
    }

    /// The command, naming what `which` does, with the texts `hide` picks
    /// out left to the shell ([`Words::text`]).
    fn line(&self, program: &str, which: &Which, hide: Hide) -> String {
        let mut words = Words { words: Vec::new(), variables: Vec::new(), hide };
        let program = words.text(None, program, "program");
        words.words.extend([program, "suite".to_string()]);
        for name in &which.names {
            let name = words.text(None, name, "request");
            words.words.push(name);
        }
        if let Some(project) = &self.g.project {
            words.value("-p", project, "project");
        }
        if let Some(space) = &which.space {
            words.value("--space", space, "space");
        }
        if let Some(env) = &self.opts.env {
            words.value("--env", env, "env");
        }
        if let Some(compare) = self.compare {
            // `--against` alone makes it a compare run, and an exact one.
            let against = compare.b.env.as_ref().filter(|env| Some(*env) != self.opts.env.as_ref());
            if let Some(env) = against {
                words.value("--against", env, "against");
            }
            if against.is_none() || compare.strictness != Strictness::Exact {
                words.plain("--compare", compare.strictness.as_str());
            }
        }
        // A pick both sides have is one `--select`. A variable is `--var`
        // unless a one-side flag gave it, even one that gave both sides the
        // same value: the run's header names those.
        let (a, b) = (self.opts, self.compare.map(|c| &c.b));
        let one_side = |name: &String| self.compare.is_some_and(|c| c.one_side_vars.contains(name));
        let shared = |select: &(String, String)| b.is_none_or(|b| b.selects.contains(select));
        for select in &a.selects {
            words.pair("--select", if shared(select) { "" } else { "a" }, select);
        }
        for select in b.iter().flat_map(|b| &b.selects).filter(|s| !a.selects.contains(s)) {
            words.pair("--select", "b", select);
        }
        for var in &a.vars {
            words.pair("--var", if one_side(&var.0) { "a" } else { "" }, var);
        }
        for var in b.iter().flat_map(|b| &b.vars).filter(|(name, _)| one_side(name)) {
            words.pair("--var", "b", var);
        }
        if self.jobs != 1 {
            words.plain("--jobs", &self.jobs.to_string());
        }
        if let Some(speed) = self.compare.map(|c| c.speed).filter(|s| *s != Speed::default()) {
            words.plain("--speed", speed.as_str());
        }
        if let Some(d) = self.compare.map(|c| c.details).filter(|d| *d != Details::default()) {
            words.plain("--details", d.as_str());
        }
        let limit = self.compare.filter(|c| c.details.limited()).map(|c| c.details_limit);
        if let Some(limit) = limit.filter(|n| *n != DETAILS_LIMIT) {
            words.plain("--details-limit", &limit.to_string());
        }
        if let Some(lines) = self.error_lines.filter(|_| self.compare.is_none()) {
            words.plain("--error-lines", &lines.to_string());
        }
        if self.compare.is_none() && self.columns != Columns::default() {
            words.plain("--columns", &self.columns.to_string());
        }
        if a.timeout != Some(DEFAULT_TIMEOUT) {
            words.plain("--timeout", &a.timeout.map_or(0, |t| t.as_secs()).to_string());
        }
        if let Some(output) = self.output {
            words.value("--output", &output.to_string_lossy(), "output");
        }
        let switches = [
            ("--inspect", self.inspect),
            ("--plain", self.plain),
            ("--show-secrets", a.show_secrets),
            ("--json", self.g.json),
        ];
        let on = switches.iter().filter(|(_, on)| *on).map(|(name, _)| name.to_string());
        words.words.extend(on);
        words.words.join(" ")
    }
}

/// The command's words as they are put together.
struct Words<'a> {
    words: Vec<String>,
    /// The shell variables the words so far read.
    variables: Vec<String>,
    hide: Hide<'a>,
}

impl Words<'_> {
    /// `flag` and a value of postui's own, a number or a keyword.
    fn plain(&mut self, flag: &str, value: &str) {
        self.words.extend([flag.to_string(), value.to_string()]);
    }

    /// `flag` and `value`, which `variable` stands for when hidden.
    fn value(&mut self, flag: &str, value: &str, variable: &str) {
        let value = self.text(None, value, variable);
        self.words.extend([flag.to_string(), value]);
    }

    /// `flag`, or its `-a` or `-b` when `side` is one, and `NAME=VALUE`. A
    /// hidden value's variable is called after the name and the side.
    fn pair(&mut self, flag: &str, side: &str, (name, value): &(String, String)) {
        let flag = if side.is_empty() { flag.to_string() } else { format!("{flag}-{side}") };
        let called = if (self.hide)(None, name) { "value" } else { name };
        let variable =
            if side.is_empty() { called.to_string() } else { format!("{called}_{side}") };
        let shown = self.text(None, name, "name");
        let value = self.text(Some(name), value, &variable);
        self.words.extend([flag, format!("{shown}={value}")]);
    }

    /// `text`, the value of `name` if it has one, quoted. One `hide` picks
    /// out is `"${postui_variable:?}"` instead: pasted, the shell puts in its
    /// variable of that name, and refuses to run the command while there is
    /// none, where a masked value would be sent as if it were the secret.
    /// The prefix keeps a secret called `USER` or `PATH` from reading the
    /// shell's own variable, which is always set. Each hidden text reads one
    /// of its own: `postui_token`, `postui_token_2`.
    fn text(&mut self, name: Option<&str>, text: &str, variable: &str) -> String {
        if !(self.hide)(name, text) {
            return quote(text);
        }
        // A shell variable's name has letters, digits and `_`.
        let word = |c: char| if c.is_ascii_alphanumeric() { c } else { '_' };
        let base: String = "postui_".chars().chain(variable.chars().map(word)).collect();
        let mut variable = base.clone();
        let mut n = 1;
        while self.variables.contains(&variable) {
            n += 1;
            variable = format!("{base}_{n}");
        }
        let word = format!("\"${{{variable}:?}}\"");
        self.variables.push(variable);
        word
    }
}

/// `text` as one shell word: as it is when nothing in it means anything to
/// a shell, else in single quotes. One with a control character is in
/// `$'…'`, which bash and zsh read, with each of those escaped: raw, a
/// newline would break the line and an escape would reach the terminal.
fn quote(text: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "_-./:@%+,".contains(c);
    if !text.is_empty() && text.chars().all(safe) {
        return text.to_string();
    }
    if !text.chars().any(char::is_control) {
        return format!("'{}'", text.replace('\'', r"'\''"));
    }
    let mut out = String::from("$'");
    for c in text.chars() {
        match c {
            '\\' | '\'' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let mut bytes = [0; 4];
                // Three octal digits a byte: never read on into what follows.
                for byte in c.encode_utf8(&mut bytes).bytes() {
                    out.push_str(&format!("\\{byte:03o}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// `line`, run by `shell` with `vars` set, through the real command line:
/// the words the shell makes of it, parsed. The first word is dropped, as
/// `main` drops the program's name. For the picker's tests too.
#[cfg(test)]
pub(super) fn pasted(shell: &str, line: &str, vars: &[(&str, &str)]) -> crate::cli::Command {
    use std::ffi::OsString;
    let script = format!("again() {{ printf '%s\\0' \"$@\"; }}\nagain {line}");
    let out = std::process::Command::new(shell)
        .args(["-c", &script])
        .envs(vars.iter().copied())
        .output()
        .unwrap();
    assert!(out.status.success(), "{line}: {out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    let words: Vec<OsString> = text.split_terminator('\0').skip(1).map(OsString::from).collect();
    match crate::cli::parse(&words) {
        Ok(crate::cli::Parsed::Run(command)) => command,
        other => panic!("{line}: {other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Command, Parsed, parse};
    use std::ffi::OsString;

    fn command(args: &[&str]) -> Command {
        let args: Vec<OsString> =
            std::iter::once("suite").chain(args.iter().copied()).map(OsString::from).collect();
        match parse(&args) {
            Ok(Parsed::Run(command)) => command,
            other => panic!("{args:?}: {other:?}"),
        }
    }

    /// The line for `command`'s settings, with `hide`.
    fn line_of(command: &Command, hide: Hide) -> String {
        let Command::Suite {
            g,
            which,
            opts,
            compare,
            output,
            jobs,
            plain,
            inspect,
            error_lines,
            columns,
            interactive: _,
            typed: _,
        } = command
        else {
            panic!("{command:?}")
        };
        let rerun = Rerun {
            g,
            which,
            opts,
            compare: compare.as_deref(),
            jobs: *jobs,
            output: output.as_deref(),
            plain: *plain,
            inspect: *inspect,
            error_lines: *error_lines,
            columns: *columns,
        };
        rerun.line("postui", which, hide)
    }

    fn line(args: &[&str]) -> String {
        line_of(&command(args), &|_, _| false)
    }

    /// What a run is sent with: everything but the facts only the form
    /// reads (`typed`, `against`, `selects_b`, `interactive`), the picks and
    /// variables in any order.
    fn settings(command: &Command) -> String {
        let Command::Suite {
            g,
            which,
            opts,
            compare,
            output,
            jobs,
            plain,
            inspect,
            error_lines,
            columns,
            interactive: _,
            typed: _,
        } = command
        else {
            panic!("{command:?}")
        };
        let switches = (plain, inspect);
        let sorted = |opts: &RunOpts| {
            let mut opts = opts.clone();
            opts.selects.sort();
            opts.vars.sort();
            opts
        };
        let compare = compare.as_ref().map(|c| {
            let mut names = c.one_side_vars.clone();
            names.sort();
            let limit = c.details.limited().then_some(c.details_limit);
            (c.strictness, sorted(&c.b), names, c.speed, c.details, limit)
        });
        let shown = (error_lines, columns);
        format!("{:#?}", (g, which, sorted(opts), compare, output, jobs, switches, shown))
    }

    /// Each command line's own run, whatever it was typed as, is the run
    /// its line gives, through a shell and the command line's own parser.
    #[test]
    fn the_line_parses_back_to_the_same_run() {
        let lines: &[&[&str]] = &[
            &[],
            &["-p", "my api", "--space", "admin", "--env", "dev", "-j", "4"],
            &["--select", "region=eu west", "--select", "tier=a=b", "--var", "note=it's $HOME"],
            &["--var", "url=http://x?a=1&b=*", "--var", "empty=", "--var", "home=~/x"],
            &["--var", "s=`id` \"$(id)\" \\ !x #y ; {a,b} <z> | w", "--var", "n=名前"],
            &["--timeout", "0", "--plain", "--show-secrets", "-o", "out dir/r.txt"],
            &["--timeout", "5", "--json"],
            &["--inspect", "--show-secrets", "-j", "2"],
            &["-i", "--error-lines", "0", "--env", "dev"],
            &["--error-lines", "3"],
            &["--columns", "all"],
            &["--columns", "url, time"],
            &["-i", "--columns", "none"],
            &["main/b", "main/users/get", "main/b", "--env", "dev"],
            &["--space", "Back office", "Get invoice", "users/", "--env", "dev"],
            &["main/b", "--env", "v1", "--against", "v2", "--jobs", "2"],
            &["--env", "v1", "--against", "v2"],
            &["--env", "v1", "--against", "v1"],
            &["--compare", "exact"],
            &["--compare", "shape", "--details", "none", "--speed", "none"],
            &["--env", "v1", "--against", "v2", "--compare", "shape", "--speed", "both"],
            &["--compare", "shape", "--details", "list", "--details-limit", "0"],
            &["-i", "--compare", "shape", "--details", "none", "--details-limit", "7"],
            &[
                "--against",
                "v2",
                "--select",
                "a=1",
                "--select-a",
                "r=e",
                "--select-b",
                "r=w",
                "--select-b",
                "only=b",
                "--var",
                "k=v",
                "--var-a",
                "m=x",
                "--var-b",
                "m=x",
                "--var-b",
                "n=y",
            ],
        ];
        for args in lines {
            let typed = command(args);
            let line = line_of(&typed, &|_, _| false);
            let again = pasted("sh", &line, &[]);
            assert_eq!(settings(&again), settings(&typed), "{line}");
            assert!(matches!(again, Command::Suite { interactive: false, .. }), "{line}");
        }
    }

    /// The defaults are left out, `-i` too; what is there is as short as
    /// it goes and unquoted where nothing needs it.
    #[test]
    fn the_line_leaves_out_the_defaults() {
        assert_eq!(line(&["-i"]), "postui suite");
        assert_eq!(
            line(&["-i", "--env", "v1", "--against", "v2", "--compare", "exact", "-j", "1"]),
            "postui suite --env v1 --against v2"
        );
        assert_eq!(
            line(&["--space", "admin", "--env", "dev", "--select", "region=eu west", "-j", "3"]),
            "postui suite --space admin --env dev --select region='eu west' --jobs 3"
        );
        assert_eq!(
            line(&["-i", "--env", "v1", "main/b", "--against", "v2", "main/a"]),
            "postui suite main/b main/a --env v1 --against v2"
        );
        // One environment: `--compare` is what makes it a compare run.
        assert_eq!(
            line(&["--compare=exact", "--select-a=r=e", "--select-b=r=w", "--details=none"]),
            "postui suite --compare exact --select-a r=e --select-b r=w --details none"
        );
        assert_eq!(
            line(&["--compare", "exact", "--details", "summary"]),
            "postui suite --compare exact"
        );
        // #370 (D14): the limit only off 100, and only where it applies.
        let limit = |details: &str, limit: &str| {
            line(&["-i", "--compare=exact", "--details", details, "--details-limit", limit])
        };
        assert_eq!(limit("list", "100"), "postui suite --compare exact --details list");
        assert_eq!(
            limit("list", "5"),
            "postui suite --compare exact --details list --details-limit 5"
        );
        assert_eq!(
            limit("diff", "0"),
            "postui suite --compare exact --details diff --details-limit 0"
        );
        assert_eq!(limit("summary", "5"), "postui suite --compare exact");
        assert_eq!(line(&["-i", "--error-lines", "3"]), "postui suite --error-lines 3");
        assert_eq!(line(&["-i", "--columns", "size,method,time"]), "postui suite");
        assert_eq!(line(&["-i", "--columns", "url,time"]), "postui suite --columns time,url");
        assert_eq!(line(&["-i", "--inspect"]), "postui suite --inspect");
    }

    /// Triage spec E7, #379: `--error-lines` and `--columns` typed beside `-i`
    /// are left out when the form turned the run into a compare run, which
    /// refuses them.
    #[test]
    fn a_compare_runs_line_has_no_error_lines_or_columns() {
        let typed = command(&["--compare", "exact"]);
        let Command::Suite { g, which, opts, compare, .. } = &typed else { panic!() };
        let rerun = Rerun {
            g,
            which,
            opts,
            compare: compare.as_deref(),
            jobs: 1,
            output: None,
            plain: false,
            inspect: false,
            error_lines: Some(5),
            columns: Columns::ALL,
        };
        let line = rerun.line("postui", which, &|_, _| false);
        assert_eq!(line, "postui suite --compare exact");
    }

    /// A value with a newline, an escape or another control character stays
    /// on the one line, and none of it reaches the terminal raw.
    #[test]
    fn control_characters_are_escaped_on_one_line() {
        let value = "a\nb\tc\u{1b}[31m7\u{85}8 it's \\n";
        let typed = command(&["--var", &format!("body={value}")]);
        let line = line_of(&typed, &|_, _| false);
        assert!(!line.contains(char::is_control), "{line:?}");
        assert_eq!(settings(&pasted("bash", &line, &[])), settings(&typed), "{line}");
    }

    /// A hidden value is left to the shell: pasted without it, the command
    /// does not run; with it set, it is the same run.
    #[test]
    fn a_hidden_value_is_asked_of_the_shell() {
        let typed = command(&["--var", "api-key=s3cret", "--var", "2fa=s3cret", "--var", "m=1"]);
        let line = line_of(&typed, &|_, value| value == "s3cret");
        assert_eq!(
            line,
            "postui suite --var api-key=\"${postui_api_key:?}\" --var 2fa=\"${postui_2fa:?}\" \
             --var m=1"
        );
        let vars = [("postui_api_key", "s3cret"), ("postui_2fa", "s3cret")];
        assert_eq!(settings(&pasted("sh", &line, &vars)), settings(&typed));
        assert!(refused(&line), "{line}");
    }

    /// Whether `sh`, with none of the line's variables set, refuses `line`.
    fn refused(line: &str) -> bool {
        let out = std::process::Command::new("sh")
            .args(["-c", &format!("again() {{ echo ran; }}\nagain {line}")])
            .env("USER", "login")
            .output()
            .unwrap();
        !out.status.success() && out.stdout.is_empty()
    }

    /// A secret called as a variable every shell has set is still asked for:
    /// the shell's own value is not sent in its place.
    #[test]
    fn a_hidden_value_never_reads_the_shells_own_variable() {
        for name in ["USER", "PATH", "HOME", "PWD"] {
            let typed = command(&["--var", &format!("{name}=s3cret")]);
            let line = line_of(&typed, &|_, value| value == "s3cret");
            assert!(refused(&line), "{line}");
            let vars = [(&*format!("postui_{name}"), "s3cret")];
            assert_eq!(settings(&pasted("sh", &line, &vars)), settings(&typed));
        }
    }

    /// Each hidden text has a shell variable of its own: the two sides'
    /// values of one name, names a shell writes the same, and a name that
    /// is another's with its side.
    #[test]
    fn hidden_values_never_share_a_shell_variable() {
        let typed = command(&[
            "--env",
            "v1",
            "--against",
            "v2",
            "--select-a",
            "who=S1",
            "--select-b",
            "who=S2",
            "--var",
            "api-key=S3",
            "--var",
            "api_key=S4",
            "--var",
            "token_a=S5",
            "--var-a",
            "token=S6",
            "--var-b",
            "token=S7",
        ]);
        let line = line_of(&typed, &|_, text| text.starts_with('S'));
        assert_eq!(
            line,
            "postui suite --env v1 --against v2 --select-a who=\"${postui_who_a:?}\" \
             --select-b who=\"${postui_who_b:?}\" --var api-key=\"${postui_api_key:?}\" \
             --var api_key=\"${postui_api_key_2:?}\" --var token_a=\"${postui_token_a:?}\" \
             --var-a token=\"${postui_token_a_2:?}\" --var-b token=\"${postui_token_b:?}\""
        );
        let vars = [
            ("postui_who_a", "S1"),
            ("postui_who_b", "S2"),
            ("postui_api_key", "S3"),
            ("postui_api_key_2", "S4"),
            ("postui_token_a", "S5"),
            ("postui_token_a_2", "S6"),
            ("postui_token_b", "S7"),
        ];
        assert_eq!(settings(&pasted("sh", &line, &vars)), settings(&typed));
    }

    /// A secret in any other text on the line is hidden the same way, and a
    /// name that holds one doesn't name the variable.
    #[test]
    fn a_secret_in_any_text_is_hidden() {
        let typed = command(&[
            "-p",
            "/s3/p",
            "--space",
            "s3",
            "--env",
            "s3a",
            "--against",
            "s3b",
            "--select",
            "s3c=x",
            "--var",
            "s3d=s3",
            "-o",
            "out/s3.txt",
        ]);
        let Command::Suite { g, which, opts, compare, output, jobs, plain, .. } = &typed else {
            panic!()
        };
        let rerun = Rerun {
            g,
            which,
            opts,
            compare: compare.as_deref(),
            jobs: *jobs,
            output: output.as_deref(),
            plain: *plain,
            inspect: false,
            error_lines: None,
            columns: Columns::default(),
        };
        let line = rerun.line("/s3/postui", which, &|_, text| text.contains("s3"));
        assert!(!line.contains("s3"), "{line}");
        let vars = [
            ("postui_program", "/s3/postui"),
            ("postui_project", "/s3/p"),
            ("postui_space", "s3"),
            ("postui_env", "s3a"),
            ("postui_against", "s3b"),
            ("postui_name", "s3c"),
            ("postui_name_2", "s3d"),
            ("postui_value", "s3"),
            ("postui_output", "out/s3.txt"),
        ];
        assert_eq!(settings(&pasted("sh", &line, &vars)), settings(&typed), "{line}");
    }

    /// In a project: a `--var` or `--var-b` for a declared secret is hidden
    /// however short, as is a text holding a secret either side's
    /// environment has; `--show-secrets` prints them.
    #[test]
    fn secrets_are_hidden_unless_shown() {
        let dir = tempfile::tempdir().unwrap();
        let put = |rel: &str, text: &str| {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        put("project.toml", "name = \"T\"\nspaces = [\"main\"]\nenvironments = [\"v1\", \"v2\"]\n");
        put("variables.toml", "[pin]\nsecret = true\n\n[token]\nsecret = true\n\n[auth]\n");
        put("environments/v1.toml", "");
        put("environments/v2.toml", "");
        put(".postui/secrets.toml", "[v2]\ntoken = \"hunter22\"\n");
        let root = dir.path().to_str().unwrap();
        let shown = |more: &[&str]| {
            let args = ["-p", root, "--env", "v1", "--against", "v2"];
            let args = [&args[..], more, &["--var", "auth=Bearer hunter22"]].concat();
            let Command::Suite { g, opts, compare, .. } = command(&args) else { panic!() };
            let rerun = Rerun {
                g: &g,
                which: &Which::default(),
                opts: &opts,
                compare: compare.as_deref(),
                jobs: 1,
                output: Some(Path::new("out/hunter22.txt")),
                plain: false,
                inspect: false,
                error_lines: None,
                columns: Columns::default(),
            };
            rerun.command("postui").unwrap()
        };
        let line = shown(&["--var", "pin=12"]);
        let ends = "--var pin=\"${postui_pin:?}\" --var auth=\"${postui_auth:?}\" \
                    --output \"${postui_output:?}\"";
        assert!(line.ends_with(ends), "{line}");
        let line = shown(&["--var-b", "pin=12"]);
        assert!(line.contains(" --var-b pin=\"${postui_pin_b:?}\" "), "{line}");
        let line = shown(&["--var", "pin=12", "--show-secrets"]);
        let ends = "--var pin=12 --var auth='Bearer hunter22' --output out/hunter22.txt \
                    --show-secrets";
        assert!(line.ends_with(ends), "{line}");
    }

    /// Triage spec N8: what was named is on the line by its full slug, a
    /// folder with its `/` and the space by its slug, in an ordinary run and
    /// a compare run.
    #[test]
    fn the_command_names_full_slugs() {
        let dir = tempfile::tempdir().unwrap();
        let put = |rel: &str, text: &str| {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        put(
            "project.toml",
            "spaces = [\"main\", \"admin\"]\n\n[space.admin]\nname = \"Back office\"\n",
        );
        put("variables.toml", "");
        for space in ["main", "admin"] {
            let get = "name = \"Get user\"\nmethod = \"GET\"\nurl = \"http://x\"\n";
            put(&format!("requests/{space}/users/get.toml"), get);
        }
        let root = dir.path().to_str().unwrap();
        let shown = |args: &[&str]| {
            let args = [&["-p", root], args].concat();
            let Command::Suite { g, which, opts, compare, .. } = command(&args) else { panic!() };
            let rerun = Rerun {
                g: &g,
                which: &which,
                opts: &opts,
                compare: compare.as_deref(),
                jobs: 1,
                output: None,
                plain: false,
                inspect: false,
                error_lines: None,
                columns: Columns::default(),
            };
            rerun.command("postui").unwrap().replace(&format!(" -p {root}"), "")
        };
        for compare in [&[][..], &["--compare", "exact"]] {
            let shown = |args: &[&str]| shown(&[args, compare].concat());
            let ends = compare.iter().map(|word| format!(" {word}")).collect::<String>();
            assert_eq!(
                shown(&["--space", "Back office", "Get user", "users"]),
                format!("postui suite admin/users/get admin/users/ --space admin{ends}")
            );
            assert_eq!(
                shown(&["Back office", "main/users/"]),
                format!("postui suite admin main/users/{ends}")
            );
            assert_eq!(
                shown(&["--space", "back office"]),
                format!("postui suite --space admin{ends}")
            );
        }
    }

    /// A run that can't start gives no line, whichever side or check stops
    /// it and with `--show-secrets` or without: the run's error stands alone.
    #[test]
    fn no_line_for_a_run_that_cannot_start() {
        let dir = tempfile::tempdir().unwrap();
        let put = |rel: &str, text: &str| {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        put(
            "project.toml",
            "name = \"T\"\nspaces = [\"main\"]\nenvironments = [\"v1\", \"bad\"]\n",
        );
        put("variables.toml", "[token]\n");
        put("environments/v1.toml", "");
        put("environments/bad.toml", "nope = [");
        let root = dir.path().to_str().unwrap();
        let shown = |args: &[&str]| {
            let args = [&["-p", root], args].concat();
            let Command::Suite { g, which, opts, compare, .. } = command(&args) else { panic!() };
            let rerun = Rerun {
                g: &g,
                which: &which,
                opts: &opts,
                compare: compare.as_deref(),
                jobs: 1,
                output: None,
                plain: false,
                inspect: false,
                error_lines: None,
                columns: Columns::default(),
            };
            rerun.command("postui")
        };
        let stopped: &[&[&str]] = &[
            &["--env", "bad"],
            &["--env", "v1", "--against", "bad"],
            &["--env", "v1", "--var", "tokne=x"],
            &["--env", "v1", "--compare", "exact", "--var-a", "tokne=x"],
            &["--env", "v1", "--compare", "exact", "--var-b", "tokne=x"],
            &["--env", "v1", "--space", "gone"],
            &["--env", "v1", "--compare", "exact", "--space", "gone"],
            &["--env", "v1", "main/gone"],
            &["--env", "v1", "--compare", "exact", "main/gone"],
        ];
        for args in stopped {
            assert_eq!(shown(args), None, "{args:?}");
            assert_eq!(shown(&[args, &["--show-secrets"][..]].concat()), None, "{args:?}");
        }
        assert!(shown(&["--env", "v1", "--var", "token=x"]).is_some());
        assert!(shown(&["--env", "v1", "--compare", "exact", "--var-b", "token=x"]).is_some());
    }
}
