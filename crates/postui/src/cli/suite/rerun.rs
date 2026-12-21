//! The command a `suite -i` run prints over its results, to run the same
//! thing again without the form (task #359; suite last settings spec §6).
//! It names every setting the run has, the form's rows and the flags typed
//! beside `-i`, so it needs neither the kept picks nor the selections the
//! app has saved; a setting at the command line's own default is left out.
//! It is one line whatever the values hold, quoted for a POSIX shell.

use super::compare::{CompareOpts, Speed};
use crate::cli::mask::Mask;
use crate::cli::run::{RunOpts, session};
use crate::cli::{DEFAULT_TIMEOUT, Global};
use postui_core::compare::Strictness;
use std::path::Path;

/// A run's settings, once the form has given its own.
pub(in crate::cli) struct Rerun<'a> {
    pub g: &'a Global,
    pub space: Option<&'a str>,
    /// Side A's, in a compare run.
    pub opts: &'a RunOpts,
    pub compare: Option<&'a CompareOpts>,
    pub jobs: usize,
    pub output: Option<&'a Path>,
    pub plain: bool,
}

/// Whether a text is not to be printed: a `NAME=VALUE`'s value, given with
/// its name, or any other.
type Hide<'a> = &'a dyn Fn(Option<&str>, &str) -> bool;

impl Rerun<'_> {
    /// The command, starting with `program` (how postui was called). Every
    /// printed secret is masked unless `--show-secrets`, and a `--var` can
    /// give one, so each side's session says which values those are. `None`
    /// when a side can't be set up: the run says why in its place.
    pub(in crate::cli) fn command(&self, program: &str) -> Option<String> {
        if self.opts.show_secrets {
            return Some(self.line(program, &|_, _| false));
        }
        let a = session(self.g, self.opts).ok()?;
        let b = match self.compare {
            Some(compare) => Some(session(self.g, &compare.b).ok()?),
            None => None,
        };
        let mask = b.as_ref().map_or(a.mask.clone(), |b| Mask::both(&a.mask, &b.mask));
        // By declaration as well: the mask passes over a secret too short to
        // mask. Both sides read the one `variables.toml`.
        let vars = &a.project.variables().vars;
        let secret = |name: &str| vars.get(name).is_some_and(|v| v.secret);
        Some(self.line(program, &|name, text| {
            !text.is_empty() && (name.is_some_and(secret) || mask.apply(text) != text)
        }))
    }

    /// The command with the texts `hide` picks out left to the shell
    /// ([`Words::text`]).
    fn line(&self, program: &str, hide: Hide) -> String {
        let mut words = Words { words: Vec::new(), variables: Vec::new(), hide };
        let program = words.text(None, program, "postui");
        words.words.extend([program, "suite".to_string()]);
        if let Some(project) = &self.g.project {
            words.value("-p", project, "project");
        }
        if let Some(space) = self.space {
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
        if a.timeout != Some(DEFAULT_TIMEOUT) {
            words.plain("--timeout", &a.timeout.map_or(0, |t| t.as_secs()).to_string());
        }
        if let Some(output) = self.output {
            words.value("--output", &output.to_string_lossy(), "output");
        }
        let switches = [
            ("--brief", self.compare.is_some_and(|c| c.brief)),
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
    /// out is `"${variable:?}"` instead: pasted, the shell puts in its own
    /// variable of that name, and refuses to run the command while there is
    /// none, where a masked value would be sent as if it were the secret.
    /// Each hidden text reads a variable of its own: `token`, `token_2`.
    fn text(&mut self, name: Option<&str>, text: &str, variable: &str) -> String {
        if !(self.hide)(name, text) {
            return quote(text);
        }
        // A shell variable's name has letters, digits and `_`, no digit first.
        let word = |c: char| if c.is_ascii_alphanumeric() { c } else { '_' };
        let first = if variable.starts_with(|c: char| c.is_ascii_digit()) { "_" } else { "" };
        let base: String = first.chars().chain(variable.chars().map(word)).collect();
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
        let Command::Suite { g, space, opts, compare, output, jobs, plain, .. } = command else {
            panic!("{command:?}")
        };
        let rerun = Rerun {
            g,
            space: space.as_deref(),
            opts,
            compare: compare.as_deref(),
            jobs: *jobs,
            output: output.as_deref(),
            plain: *plain,
        };
        rerun.line("postui", hide)
    }

    fn line(args: &[&str]) -> String {
        line_of(&command(args), &|_, _| false)
    }

    /// What a run is sent with: everything but the facts only the form
    /// reads (`typed`, `against`, `selects_b`, `interactive`), the picks and
    /// variables in any order.
    fn settings(command: &Command) -> String {
        let Command::Suite { g, space, opts, compare, output, jobs, plain, .. } = command else {
            panic!("{command:?}")
        };
        let sorted = |opts: &RunOpts| {
            let mut opts = opts.clone();
            opts.selects.sort();
            opts.vars.sort();
            opts
        };
        let compare = compare.as_ref().map(|c| {
            let mut names = c.one_side_vars.clone();
            names.sort();
            (c.strictness, sorted(&c.b), names, c.speed, c.brief)
        });
        format!("{:#?}", (g, space, sorted(opts), compare, output, jobs, plain))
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
            &["--env", "v1", "--against", "v2"],
            &["--env", "v1", "--against", "v1"],
            &["--compare", "exact"],
            &["--compare", "shape", "--brief", "--speed", "none"],
            &["--env", "v1", "--against", "v2", "--compare", "shape", "--speed", "both"],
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
        // One environment: `--compare` is what makes it a compare run.
        assert_eq!(
            line(&["--compare", "exact", "--select-a", "r=e", "--select-b", "r=w", "--brief"]),
            "postui suite --compare exact --select-a r=e --select-b r=w --brief"
        );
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
            "postui suite --var api-key=\"${api_key:?}\" --var 2fa=\"${_2fa:?}\" --var m=1"
        );
        let vars = [("api_key", "s3cret"), ("_2fa", "s3cret")];
        assert_eq!(settings(&pasted("sh", &line, &vars)), settings(&typed));
        let unset = std::process::Command::new("sh")
            .args(["-c", &format!("again() {{ echo ran; }}\nagain {line}")])
            .env_remove("api_key")
            .output()
            .unwrap();
        assert!(!unset.status.success() && unset.stdout.is_empty(), "{unset:?}");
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
            "postui suite --env v1 --against v2 --select-a who=\"${who_a:?}\" \
             --select-b who=\"${who_b:?}\" --var api-key=\"${api_key:?}\" \
             --var api_key=\"${api_key_2:?}\" --var token_a=\"${token_a:?}\" \
             --var-a token=\"${token_a_2:?}\" --var-b token=\"${token_b:?}\""
        );
        let vars = [
            ("who_a", "S1"),
            ("who_b", "S2"),
            ("api_key", "S3"),
            ("api_key_2", "S4"),
            ("token_a", "S5"),
            ("token_a_2", "S6"),
            ("token_b", "S7"),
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
        let Command::Suite { g, space, opts, compare, output, jobs, plain, .. } = &typed else {
            panic!()
        };
        let rerun = Rerun {
            g,
            space: space.as_deref(),
            opts,
            compare: compare.as_deref(),
            jobs: *jobs,
            output: output.as_deref(),
            plain: *plain,
        };
        let line = rerun.line("/s3/postui", &|_, text| text.contains("s3"));
        assert!(!line.contains("s3"), "{line}");
        let vars = [
            ("postui", "/s3/postui"),
            ("project", "/s3/p"),
            ("space", "s3"),
            ("env", "s3a"),
            ("against", "s3b"),
            ("name", "s3c"),
            ("name_2", "s3d"),
            ("value", "s3"),
            ("output", "out/s3.txt"),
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
                space: None,
                opts: &opts,
                compare: compare.as_deref(),
                jobs: 1,
                output: Some(Path::new("out/hunter22.txt")),
                plain: false,
            };
            rerun.command("postui").unwrap()
        };
        let line = shown(&["--var", "pin=12"]);
        let ends = "--var pin=\"${pin:?}\" --var auth=\"${auth:?}\" --output \"${output:?}\"";
        assert!(line.ends_with(ends), "{line}");
        let line = shown(&["--var-b", "pin=12"]);
        assert!(line.contains(" --var-b pin=\"${pin_b:?}\" "), "{line}");
        let line = shown(&["--var", "pin=12", "--show-secrets"]);
        let ends = "--var pin=12 --var auth='Bearer hunter22' --output out/hunter22.txt \
                    --show-secrets";
        assert!(line.ends_with(ends), "{line}");
    }

    /// A side the run can't set up gives no line: the run's error stands
    /// alone.
    #[test]
    fn no_line_for_a_run_that_cannot_start() {
        let dir = tempfile::tempdir().unwrap();
        let g = Global { project: Some(dir.path().to_str().unwrap().into()), json: false };
        let Command::Suite { opts, .. } = command(&[]) else { panic!() };
        let rerun = Rerun {
            g: &g,
            space: None,
            opts: &opts,
            compare: None,
            jobs: 1,
            output: None,
            plain: false,
        };
        assert_eq!(rerun.command("postui"), None);
    }
}
