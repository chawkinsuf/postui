//! `postui <command>`: the project's contents on the command line, for
//! scripts and agents (spec 2026-10-28 §4). The first argument picks the
//! command (`config::parse_cli` routes it here); [`parse`] reads the rest,
//! [`run`] runs it and prints its report as text, or as one JSON document
//! with `--json` (R17). Read commands open the project read-only, so they
//! write nothing (R16).

mod check;
mod checks;
mod edit;
pub mod mask;
mod names;
pub mod out;
mod read;
mod run;
mod skill;
mod suite;
pub mod target;

use crate::app::start_at::StartAt;
use mask::Mask;
use postui_core::compare::Strictness;
use std::ffi::{OsStr, OsString};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::ExitCode;
use std::time::Duration;

pub use run::{Filter, RunOpts, Shown};
pub use suite::compare::{CompareOpts, DETAILS_LIMIT, Details, Speed};
pub use suite::{Columns, Which};

/// The `--timeout` a send gets when none is given.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// The options every project command takes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Global {
    /// `-p`: a directory, or a registered project's name; `None` is the
    /// current directory.
    pub project: Option<String>,
    /// `--json`: print one JSON document instead of text.
    pub json: bool,
}

/// A parsed command line, one variant per command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Projects {
        json: bool,
    },
    Show(Global),
    Requests {
        g: Global,
        space: Option<String>,
    },
    Vars {
        g: Global,
        env: Option<String>,
        show_secrets: bool,
        /// `vars <name>`: one variable or selector in full.
        name: Option<String>,
    },
    Check {
        g: Global,
        env: Option<String>,
    },
    Init {
        dir: PathBuf,
        name: Option<String>,
        json: bool,
    },
    Run {
        g: Global,
        request: String,
        opts: RunOpts,
        filter: Option<Filter>,
        output: Option<PathBuf>,
        dry_run: bool,
        shown: Shown,
    },
    Suite {
        g: Global,
        /// `--space` and the names: with neither, every request. Boxed, as
        /// `compare` is, for clippy's `large_enum_variant`.
        which: Box<Which>,
        /// Side A's, in a compare run.
        opts: RunOpts,
        /// `--against`/`--compare`: a compare run, its side B and what its
        /// rows show. Boxed: a second side's options would make every
        /// `Command` twice the size.
        compare: Option<Box<CompareOpts>>,
        output: Option<PathBuf>,
        /// `-j/--jobs`: how many requests are in flight at once (on each
        /// side, in a compare run); 1 unless given.
        jobs: usize,
        /// `--plain`: the plain text even at a terminal.
        plain: bool,
        /// `--inspect`: every result can be looked at after the run, not
        /// only the failures. Never with `--plain`, `--json` or `compare`.
        inspect: bool,
        /// `--error-lines`: how many lines of an error body go under a
        /// failed row, 0 for all of them; `None` when not given.
        error_lines: Option<usize>,
        /// `--columns`: which columns a run of one side shows.
        columns: Columns,
        /// `-i/--interactive`: pick the environment, space, selector options
        /// and jobs first.
        interactive: bool,
        /// Whether `--jobs` and `--compare` were typed, which `jobs` and
        /// `compare` above no longer say: `-i` starts what wasn't typed
        /// from its last run.
        typed: suite::Typed,
    },
    EditBegin {
        g: Global,
        note: Option<String>,
    },
    EditEnd {
        g: Global,
        force: bool,
    },
    EditStatus(Global),
    SkillInstall {
        /// `--project`: into the current directory, not the user's home.
        into_project: bool,
        force: bool,
        json: bool,
    },
    SkillShow,
}

/// What [`parse`] makes of a command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    Run(Command),
    /// `help <cmd>` or `<cmd> --help`: this usage text goes to stdout.
    Help(&'static str),
}

/// The first arguments that are commands rather than a directory to open
/// (R18: a directory of that name opens as `postui ./show`).
pub const SUBCOMMANDS: &[&str] = &[
    "projects", "show", "requests", "vars", "check", "init", "run", "suite", "edit", "skill",
    "help",
];

/// Why a command could not give its report: the error envelope's
/// `error` and, when it is about one file, `file`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    pub message: String,
    pub file: Option<PathBuf>,
    /// A refusal (`edit begin` over a flag already up): the command did
    /// what it should, and the answer is no, so the run ends with 1 rather
    /// than an error's 2.
    pub refused: bool,
}

impl CliError {
    /// An error about no one file.
    pub fn new(message: impl Into<String>) -> Self {
        CliError { message: message.into(), file: None, refused: false }
    }

    /// An error about `file`.
    pub fn at(message: impl Into<String>, file: PathBuf) -> Self {
        CliError { message: message.into(), file: Some(file), refused: false }
    }

    /// A refusal about `file`.
    pub fn refusal(message: impl Into<String>, file: PathBuf) -> Self {
        CliError { refused: true, ..CliError::at(message, file) }
    }
}

/// The `-p` lines every project command's usage carries.
macro_rules! project_flag {
    () => {
        "  -p, --project <dir|name>  the project: a directory, or a registered
                            project's name (default: the current directory)
"
    };
}

/// The `--json` line every command's usage carries.
macro_rules! json_flag {
    () => {
        "  --json                    print one JSON document instead of text
"
    };
}

const PROJECTS_USAGE: &str = concat!(
    "\
usage: postui projects [--json]

The projects postui knows: each one's name, root, and whether the root is
still there; and the config directory they are listed in.

",
    json_flag!()
);

const SHOW_USAGE: &str = concat!(
    "\
usage: postui show [-p <dir|name>] [--json]

The project's name, root and files, its environments and spaces, and the
warnings opening it gave. Paths are relative to the root.

",
    project_flag!(),
    json_flag!()
);

const REQUESTS_USAGE: &str = concat!(
    "\
usage: postui requests [-p <dir|name>] [--space <space>] [--json]

The project's requests as the sidebar groups them: spaces, folders and
requests, each with what to type for it on the right. --json has each
one's slug, method, URL as written, name and file.

",
    project_flag!(),
    "  --space <space>           only this space's requests, by slug or name
",
    json_flag!()
);

const VARS_USAGE: &str = concat!(
    "\
usage: postui vars [<name>] [-p <dir|name>] [--env <env>] [--show-secrets] [--json]

Every variable's value in an environment and where it comes from, and
every selector with its options' names and the one selected. With <name>,
that one variable or selector in full: a selector's options with their
values, and the file they are in. A secret's value is masked, but not
where another variable or an option holds it.

",
    project_flag!(),
    "  --env <env>               the environment, by slug or name (default: the
                            one postui has open, else the first)
  --show-secrets            print secrets' values
",
    json_flag!()
);

const CHECK_USAGE: &str = concat!(
    "\
usage: postui check [-p <dir|name>] [--env <env>] [--json]

Parses and validates every project file, then resolves every request's
variables against an environment. Exits 1 when it finds an error.

",
    project_flag!(),
    "  --env <env>               the environment, by slug or name (default: the
                            one postui has open, else the first)
",
    json_flag!()
);

const INIT_USAGE: &str = concat!(
    "\
usage: postui init <dir> [--name <name>] [--json]

Starts a project in <dir> with the fewest files one needs. Never
overwrites a file.

  --name <name>             the project's name (default: the directory's)
",
    json_flag!()
);

const RUN_USAGE: &str = concat!(
    "\
usage: postui run <request> [-p <dir|name>] [--env <env>] [--select <sel>=<opt>]...
                   [--var <name>=<value>]... [--jq <filter> | --view[=<name>]]
                   [-o <file>] [-i | -v] [--timeout <secs>] [--dry-run]
                   [--show-secrets] [--json]

Sends one request and prints the response body, as curl does, but as text
(-o writes its exact bytes, or with a filter the text, masked); -i adds the
status and headers, -v the whole
run. A status of 400 or more, a failed check, errors and warnings go to
stderr. <request> is a request's path as `postui requests` lists it, or its
display name; a name that matches more than one is an error. The request's
[checks] (status, time limits, jq filters) are evaluated; a status check
replaces the 400 rule. Nothing is written to the project. Each secret's
exact value is masked in what is printed of the request and the response; one
that is encoded, put in lowercase, changed by the server or a jq filter, or
shorter than 4 characters may not be. Exits 1 for a status of 400 or more, a
failed check, when the request can't be prepared or sent, or when the jq
filter fails.

",
    project_flag!(),
    "  --env <env>               the environment, by slug or name (default: the
                            one postui has open, else the first)
  --select <sel>=<opt>      pick an option of a selector for this run only;
                            can be given more than once
  --var <name>=<value>      give a variable this value for this run only,
                            over every other source; can be given more than
                            once
  --jq <filter>             print the filter's results instead of the body
  --view[=<name>]           filter with the request's own jq filter (the one
                            its response pane applies), or its view <name>
  -o, --output <file>       write the body to <file>, as it came; with --jq or
                            --view, as text with secrets masked, and the
                            results still print
  -i, --include             print the status and response headers first
  -v, --verbose             print the whole run: the request sent, the
                            status, timings and headers, then the body (or
                            the jq results) and the checks
  --timeout <secs>          give up if the response hasn't started after this
                            long (connect, upload and redirects included),
                            or the body stalls this long between reads
                            (default: 30; 0: never)
  --dry-run                 print the request that would be sent; send nothing
  --show-secrets            print secrets' values
",
    json_flag!()
);

const SUITE_USAGE: &str = concat!(
    "\
usage: postui suite [<name>...] [--space <space>]
                    [-p <dir|name>] [--env <env>]
                    [--against <env>] [--compare exact|shape]
                    [--details none|summary|list|diff] [--details-limit <n>]
                    [--select <sel>=<opt>]... [--var <name>=<value>]...
                    [--select-a …]... [--select-b …]...
                    [--var-a …]... [--var-b …]...
                    [--speed factor|diff|both|none]
                    [-j <n>] [-i] [--inspect] [--plain] [--error-lines <n>]
                    [--columns <list>]
                    [-o <file>] [--timeout <secs>] [--show-secrets] [--json]

Sends every request of the project (of one space, or only what is named) in
sidebar order, one at a time unless --jobs asks for more, and prints each
one's status and time, then the summed times of those that passed, the
counts, and how long the run took.

<name> is a request, a folder or a space, by its path as `postui requests`
lists it (a folder's can end in /) or by its display name. A folder sends
every request in it and in its folders. A request named twice is sent once.
When a name matches nothing, or more than one thing, nothing is sent.

A request that can't be read or prepared is reported and the suite goes on.
A request fails on a status of 400 or more, or on its [checks] (status, time
limits, jq filters; a status check replaces the 400 rule). When its status is
what failed, the start of the response body is under it. Nothing is written
to the project, except that -i keeps its picks for the next -i. Each
secret's exact value is masked in the report and in a copy; one that is
encoded, put in lowercase, changed by the server or a jq check, or shorter
than 4 characters may not be. Exits 1 when any request failed.

At a terminal a run with failures ends with keys to look at them, copy them
or send them again, and waits for one; the status is 0 once nothing fails.
Sending them again prints a new table of the whole run and writes -o's file
again. The results can open a request in postui, which then saves the
environment and options the run used as its own. --plain and --json never
wait.

With --against or --compare it is a compare run: every request is sent on
two sides, A (--env) and B (--against, else A's environment), and fails
when the two responses differ as well. --jobs counts the requests in flight
on each side. A row that differs says how much (status, 1 header, 5 fields)
and has what differs under it (--details). To check only the requests that
failed again, name them:

  postui suite main/users/list main/users/get --env v1 --against v2

",
    project_flag!(),
    "  --space <space>           only this space's requests, by slug or name; a
                            <name> is looked up in it
  --env <env>               the environment, by slug or name (default: the
                            one postui has open, else the first)
  --select <sel>=<opt>      pick an option of a selector for this run only;
                            can be given more than once
  --var <name>=<value>      give a variable this value for this run only,
                            over every other source; can be given more than
                            once
  --against <env>           a compare run, side B in this environment
  --compare exact|shape     a compare run; the responses must match exactly
                            (status, headers and body; the default), or in
                            shape (status, media type and the body's
                            structure)
  --details none|summary|list|diff
                            what a compare run prints under each row: nothing
                            (a line a request); which check failed, why a
                            side has no response, and the first header and
                            first place in the body that differ (summary, the
                            default); every place that differs with both
                            values (list); or that for the headers and a line
                            diff of the bodies, their keys sorted (diff; not
                            with --compare shape). --json ignores it
  --details-limit <n>       how many differences --details list prints for a
                            request, or lines diff does (default: 100), and
                            how many headers; 0: all of them, and no value
                            or line cut short
  --select-a, --select-b <sel>=<opt>
                            as --select, on side A or side B only
  --var-a, --var-b <name>=<value>
                            as --var, on side A or side B only
  --speed factor|diff|both|none
                            how a compare run shows side B's time against
                            side A's, on each row and in the totals: as a
                            factor (2.89× slower; the default), a difference
                            (+231 ms), both, or not at all. Only shown: a
                            time never fails a request
  -j, --jobs <n>            send up to <n> requests at once (default: 1);
                            requests that depend on each other may race
  -i, --interactive         pick the environment, space, selector options
                            and jobs first (needs a terminal); its Compare
                            row makes it a compare run, with an environment
                            and options for each side and a row for
                            --details. It starts from what the last -i run
                            used, kept in .postui/suite.toml; an option
                            given here wins over that, and what is named
                            here is what is sent. The run then starts with
                            the command that does the same again without -i
  --inspect                 look through every result after the run, those of
                            requests that passed too: the keys always show,
                            and the run waits for one even when nothing
                            failed. Keeps every response in memory until
                            postui quits. Needs a terminal; not with --plain,
                            --json or a compare run
  --plain                   plain text even at a terminal, and no keys after
                            a run with failures
  --error-lines <n>         how many lines of the response body to show under
                            a request whose status failed (default: 3 at a
                            terminal; in plain text 10, and at most 1,000
                            characters); 0: all of it. --json ignores it, and
                            a compare run doesn't take it
  --columns <list>          the columns to show beside each request's status
                            and name: method, time, size and url, with commas
                            between, or all, or none (default:
                            method,time,size). --json ignores it, and a
                            compare run doesn't take it
  -o, --output <file>       also write the report to <file>: the plain text,
                            or the JSON with --json
  --timeout <secs>          give up on a request if its response hasn't
                            started after this long (connect, upload and
                            redirects included), or the body stalls this
                            long between reads (default: 30; 0: never)
  --show-secrets            print secrets' values
",
    json_flag!(),
    "
exclusions from a compare run:
  A [compare] table lists them. It can go in project.toml, for every
  request, and in a request file, for that one; the two lists add together.
  There is no flag for it and no row in -i.

    [compare]
    skip_headers = [\"x-request-id\", \"etag\"]
    skip = ['.timestamp', '.items[].id']

  skip_headers  headers not to compare, beside date, age and
                content-length, which never are
  skip          jq paths removed from both JSON bodies before they are
                compared
"
);

const EDIT_USAGE: &str = "\
usage: postui edit begin|end|status [options]

An agent's edit of a project's files: edit begin before changing the TOML,
edit end after. An edit needs the project closed in postui; while one is in
progress postui won't open the project, and shows \"Updates in progress\"
until it ends. postui help edit <begin|end|status> gives each one's options.
";

const EDIT_BEGIN_USAGE: &str = concat!(
    "\
usage: postui edit begin [-p <dir|name>] [--note <text>] [--json]

Starts an edit of the project's files. Refuses when an edit is already in
progress, and while postui has the project open (ask the user to switch to
another project or quit postui, then retry). Exits 1 when it refuses.

",
    project_flag!(),
    "  --note <text>             what the edit is for; postui shows it
",
    json_flag!()
);

const EDIT_END_USAGE: &str = concat!(
    "\
usage: postui edit end [-p <dir|name>] [--force] [--json]

Checks the project as postui check does and, when it finds no error, ends
the edit, and postui can open the project again. Exits 1 when check finds
an error (the edit stays in progress, unless --force), or when no edit is in
progress (the user overrode it in postui).

",
    project_flag!(),
    "  --force                   end the edit even when check finds errors, or
                            its flag won't parse: for one the user confirms
                            is no longer running
",
    json_flag!()
);

const EDIT_STATUS_USAGE: &str = concat!(
    "\
usage: postui edit status [-p <dir|name>] [--json]

Whether an edit is in progress (since when, and its note), and whether
postui has the project open.

",
    project_flag!(),
    json_flag!()
);

const SKILL_USAGE: &str = "\
usage: postui skill install|show [options]

The Claude Code skill that teaches an agent postui's commands and project
files. postui help skill <install|show> gives each one's options.
";

const SKILL_INSTALL_USAGE: &str = concat!(
    "\
usage: postui skill install [--user | --project] [--force] [--json]

Installs the skill for Claude Code. A file already there that differs is
left alone and listed, and the run exits 1, unless --force.

  --user                    into ~/.claude/skills/postui (the default)
  --project                 into ./.claude/skills/postui, for this directory
  --force                   replace files that differ
",
    json_flag!()
);

const SKILL_SHOW_USAGE: &str = "\
usage: postui skill show

Prints the skill's SKILL.md.
";

/// A command spelled in two words (`edit begin`): the first, the second
/// words it takes, and the usage `help <first>` prints.
struct Group {
    name: &'static str,
    verbs: &'static [&'static str],
    usage: &'static str,
}

const GROUPS: [Group; 2] = [
    Group { name: "edit", verbs: &["begin", "end", "status"], usage: EDIT_USAGE },
    Group { name: "skill", verbs: &["install", "show"], usage: SKILL_USAGE },
];

fn group(name: &str) -> Option<&'static Group> {
    GROUPS.iter().find(|g| g.name == name)
}

/// One command: its name (two words for a [`Group`]'s), the options it
/// takes (by their long spelling; `-p` is `--project`, `-o` is
/// `--output`), what positional argument it takes, and its usage.
struct Spec {
    name: &'static str,
    flags: &'static [&'static str],
    positional: Option<Positional>,
    usage: &'static str,
}

/// A command's positional argument.
#[derive(Clone, Copy, PartialEq)]
enum Positional {
    /// `init`'s directory (`~` expands).
    Dir,
    /// `run`'s request, by path or display name.
    Request,
    /// `suite`'s requests, folders and spaces, as many as given.
    Requests,
    /// `vars`' variable or selector name.
    Name,
}

impl Positional {
    /// The noun the user reads.
    fn noun(self) -> &'static str {
        match self {
            Positional::Dir => "directory",
            Positional::Request | Positional::Requests => "request",
            Positional::Name => "name",
        }
    }
}

#[rustfmt::skip]
const SPECS: [Spec; 13] = [
    Spec { name: "projects", flags: &["--json"],                                                                                                                                                positional: None,                      usage: PROJECTS_USAGE },
    Spec { name: "show",     flags: &["--project", "--json"],                                                                                                                                   positional: None,                      usage: SHOW_USAGE },
    Spec { name: "requests", flags: &["--project", "--json", "--space"],                                                                                                                        positional: None,                      usage: REQUESTS_USAGE },
    Spec { name: "vars",     flags: &["--project", "--json", "--env", "--show-secrets"],                                                                                                        positional: Some(Positional::Name),    usage: VARS_USAGE },
    Spec { name: "check",    flags: &["--project", "--json", "--env"],                                                                                                                          positional: None,                      usage: CHECK_USAGE },
    Spec { name: "init",     flags: &["--json", "--name"],                                                                                                                                      positional: Some(Positional::Dir),     usage: INIT_USAGE },
    Spec { name: "run",      flags: &["--project", "--json", "--env", "--select", "--var", "--show-secrets", "--timeout", "--jq", "--view", "--output", "--dry-run", "--include", "--verbose"], positional: Some(Positional::Request), usage: RUN_USAGE },
    Spec { name: "suite",    flags: &["--project", "--json", "--space", "--env", "--select", "--var", "--show-secrets", "--timeout", "--output", "--jobs", "--interactive", "--plain",
                                      "--against", "--compare", "--select-a", "--select-b", "--var-a", "--var-b", "--speed", "--details",
                                      "--details-limit", "--error-lines", "--inspect", "--columns"],                                                                                            positional: Some(Positional::Requests), usage: SUITE_USAGE },
    Spec { name: "edit begin",  flags: &["--project", "--json", "--note"],                                                                                                                      positional: None,                      usage: EDIT_BEGIN_USAGE },
    Spec { name: "edit end",    flags: &["--project", "--json", "--force"],                                                                                                                     positional: None,                      usage: EDIT_END_USAGE },
    Spec { name: "edit status", flags: &["--project", "--json"],                                                                                                                                positional: None,                      usage: EDIT_STATUS_USAGE },
    // `--project` is a switch here (into this directory), not `-p`'s project.
    Spec { name: "skill install", flags: &["--user", "--project", "--force", "--json"],                                                                                                         positional: None,                      usage: SKILL_INSTALL_USAGE },
    Spec { name: "skill show",    flags: &[],                                                                                                                                                   positional: None,                      usage: SKILL_SHOW_USAGE },
];

fn spec(name: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|s| s.name == name)
}

/// The usage a mistake on `name`'s line is told with: the command's own, a
/// group's for its first word alone, or the general one for `help` (whose
/// mistake is naming no command).
pub fn usage(name: &str) -> &'static str {
    usage_named(name).unwrap_or(crate::config::USAGE)
}

/// The usage of a command (`edit begin`) or a group (`edit`) by its name.
fn usage_named(name: &str) -> Option<&'static str> {
    spec(name).map(|s| s.usage).or_else(|| group(name).map(|g| g.usage))
}

/// [`usage`] for a whole command line: a group's first two words name its
/// command, when the second is one of its verbs.
pub fn usage_of(args: &[OsString]) -> &'static str {
    let words: Vec<String> = args.iter().take(2).map(|a| a.to_string_lossy().into()).collect();
    match words.as_slice() {
        [first, verb, ..] if group(first).is_some_and(|g| g.verbs.contains(&verb.as_str())) => {
            usage(&format!("{first} {verb}"))
        }
        [first, ..] => usage(first),
        [] => crate::config::USAGE,
    }
}

/// Parses a command line that starts at the command's name (one of
/// [`SUBCOMMANDS`]). `--help`/`-h` anywhere on an otherwise valid line, or
/// `help <cmd>`, asks for that command's usage; a mistake (an unknown
/// option, a value missing or given twice) is the `Err`, and it wins over
/// a help flag, as in `config::parse_cli`. Option values must be UTF-8;
/// `init`'s directory is kept as the OS gave it.
pub fn parse(args: &[OsString]) -> Result<Parsed, String> {
    let Some((name, rest)) = args.split_first() else {
        return Err("no command given".into());
    };
    let is_help = |a: &&OsString| *a == "--help" || *a == "-h";
    let wants_help = rest.iter().any(|a| is_help(&a));
    let rest: Vec<&OsString> = rest.iter().filter(|a| !is_help(a)).collect();
    let name = name.to_string_lossy();
    if name == "help" {
        let words: Vec<_> = rest.iter().map(|a| a.to_string_lossy()).collect();
        let (cmd, extra) = match words.as_slice() {
            [] => return Ok(Parsed::Help(crate::config::USAGE)),
            // A group's verb, never an option after the group's name.
            [first, verb, extra @ ..] if group(first).is_some() && !verb.starts_with('-') => {
                (format!("{first} {verb}"), extra.first())
            }
            [cmd, extra @ ..] => (cmd.to_string(), extra.first()),
        };
        if let Some(extra) = extra {
            return Err(format!("unexpected argument '{extra}'"));
        }
        return usage_named(&cmd).map(Parsed::Help).ok_or(format!("no command '{cmd}'"));
    }
    // A group's command is its first two words.
    let (name, rest) = match group(&name) {
        None => (name.into_owned(), rest.as_slice()),
        Some(g) => match rest.split_first() {
            Some((verb, rest)) if !verb.to_string_lossy().starts_with('-') => {
                (format!("{name} {}", verb.to_string_lossy()), rest)
            }
            _ if wants_help => return Ok(Parsed::Help(g.usage)),
            _ => return Err(format!("{name} needs one of: {}", g.verbs.join(", "))),
        },
    };
    let spec = spec(&name).ok_or(format!("no command '{name}'"))?;
    let options = scan(spec, rest)?;
    if wants_help {
        return Ok(Parsed::Help(spec.usage));
    }
    // Only `run` and `suite` take these options, and only `suite` a compare
    // run's; the rest ignore the value.
    let (opts, compare) = sides(&options, run_opts(&options)?)?;
    let columns = columns(options.columns.as_deref(), compare.is_some())?;
    let inspect = inspect(&options, compare.is_some())?;
    let g = Global { project: options.project, json: options.json };
    let positional = |what: &str| {
        options.positional.first().cloned().ok_or(format!("{} needs a {what}", spec.name))
    };
    Ok(Parsed::Run(match spec.name {
        "projects" => Command::Projects { json: g.json },
        "show" => Command::Show(g),
        "requests" => Command::Requests { g, space: options.space },
        "vars" => Command::Vars {
            g,
            env: options.env,
            show_secrets: options.show_secrets,
            name: options.positional.first().map(|name| utf8(name)).transpose()?,
        },
        "check" => Command::Check { g, env: options.env },
        "init" => Command::Init {
            dir: PathBuf::from(positional("directory")?),
            name: options.name,
            json: g.json,
        },
        "suite" => Command::Suite {
            g,
            which: Box::new(Which {
                space: options.space,
                names: options
                    .positional
                    .iter()
                    .map(|name| utf8(name))
                    .collect::<Result<_, _>>()?,
            }),
            opts,
            error_lines: error_lines(options.error_lines.as_deref(), compare.is_some())?,
            columns: columns.unwrap_or_default(),
            inspect,
            compare,
            output: options.output.map(PathBuf::from),
            jobs: jobs(options.jobs.as_deref())?,
            plain: options.plain,
            interactive: options.interactive,
            typed: suite::Typed {
                jobs: options.jobs.is_some(),
                compare: options.compare.is_some(),
                speed: options.speed.is_some(),
                details: options.details.is_some(),
                columns,
                inspect: (!options.plain && !options.json).then_some(options.inspect),
                error_lines: options.error_lines.is_some(),
            },
        },
        "edit begin" => Command::EditBegin { g, note: options.note },
        "edit end" => Command::EditEnd { g, force: options.force },
        "edit status" => Command::EditStatus(g),
        "skill install" => {
            if options.user && options.into_project {
                return Err("--user and --project name two places; give one".into());
            }
            Command::SkillInstall {
                into_project: options.into_project,
                force: options.force,
                json: g.json,
            }
        }
        "skill show" => Command::SkillShow,
        _ => {
            let request = utf8(&positional("request")?)?;
            let output = options.output.map(PathBuf::from);
            if options.dry_run && output.is_some() {
                return Err("-o needs a send; it can't go with --dry-run".into());
            }
            if options.dry_run && options.jq.is_some() {
                return Err("--jq needs a send; it can't go with --dry-run".into());
            }
            if options.dry_run && options.view.is_some() {
                return Err("--view needs a send; it can't go with --dry-run".into());
            }
            if g.json && (options.include || options.verbose) {
                return Err("--json prints the whole run; -i and -v are for the text".into());
            }
            let filter = match (options.jq, options.view) {
                (Some(_), Some(_)) => {
                    return Err("--view and --jq both pick a filter; give one".into());
                }
                (Some(jq), None) => Some(Filter::Jq(jq)),
                (None, Some(view)) => Some(Filter::View(view)),
                (None, None) => None,
            };
            // `-v` shows everything `-i` does.
            let shown = match (options.verbose, options.include) {
                (true, _) => Shown::Verbose,
                (false, true) => Shown::Include,
                (false, false) => Shown::Body,
            };
            Command::Run { g, request, opts, filter, output, dry_run: options.dry_run, shown }
        }
    }))
}

/// A name as `run`, `suite` and `vars` take it.
fn utf8(name: &OsStr) -> Result<String, String> {
    name.to_str().map(str::to_string).ok_or("the name is not UTF-8".to_string())
}

/// The options `run` and `suite` share, with `--timeout` read: whole
/// seconds, `0` for none, 30 when not given.
fn run_opts(o: &Options) -> Result<RunOpts, String> {
    let timeout = match o.timeout.as_deref() {
        None => Some(DEFAULT_TIMEOUT),
        Some(secs) => match secs.parse::<u64>() {
            Ok(0) => None,
            Ok(n) => Some(Duration::from_secs(n)),
            Err(_) => {
                return Err(format!("--timeout takes a whole number of seconds, not '{secs}'"));
            }
        },
    };
    Ok(RunOpts {
        env: o.env.clone(),
        selects: o.selects.clone(),
        vars: o.vars.clone(),
        show_secrets: o.show_secrets,
        timeout,
    })
}

/// Side A's options and, for a compare run (one given `--against` or
/// `--compare`), the run's strictness and side B (suite compare spec §4).
/// `opts` are `--select` and `--var`, which set both sides; each side adds
/// its own `-a` or `-b` ones, and sends as side A does. Side B's environment
/// is `--against`, else side A's.
fn sides(o: &Options, opts: RunOpts) -> Result<(RunOpts, Option<Box<CompareOpts>>), String> {
    let one_side = [
        ("--select-a", &o.selects_a),
        ("--select-b", &o.selects_b),
        ("--var-a", &o.vars_a),
        ("--var-b", &o.vars_b),
    ];
    if o.against.is_none() && o.compare.is_none() {
        // `--speed` and the `--details` flags are about a compare run's
        // rows; an ordinary run has no such rows (task #353, T9).
        let given = one_side.iter().find(|(_, given)| !given.is_empty()).map(|(flag, _)| *flag);
        let given = given.or(o.speed.is_some().then_some("--speed"));
        let given = given.or(o.details.is_some().then_some("--details"));
        return match given.or(o.details_limit.is_some().then_some("--details-limit")) {
            Some(flag) => Err(format!("{flag} needs a compare run: give --against or --compare")),
            None => Ok((opts, None)),
        };
    }
    let strictness = match o.compare.as_deref() {
        None => Strictness::Exact,
        Some(word) => Strictness::parse(word)
            .ok_or_else(|| format!("--compare takes exact or shape, not '{word}'"))?,
    };
    let speed = match o.speed.as_deref() {
        None => Speed::default(),
        Some(word) => Speed::parse(word)
            .ok_or_else(|| format!("--speed takes factor, diff, both or none, not '{word}'"))?,
    };
    let details = match o.details.as_deref() {
        None => Details::default(),
        Some(word) => Details::parse(word)
            .ok_or_else(|| format!("--details takes none, summary, list or diff, not '{word}'"))?,
    };
    if details.with(strictness) != details {
        return Err("--details diff needs --compare exact; with shape, use --details list".into());
    }
    let details_limit = match o.details_limit.as_deref() {
        None => DETAILS_LIMIT,
        // The `-i` form can still end at a `--details` it applies to (#370,
        // D6a).
        Some(_) if !details.limited() && !o.interactive => {
            return Err("--details-limit needs --details list or diff".into());
        }
        Some(n) => n.parse().map_err(|_| {
            format!("--details-limit takes a whole number, 0 for no limit, not '{n}'")
        })?,
    };
    let side = |label: &str, selects: &[(String, String)], vars: &[(String, String)]| {
        Ok::<_, String>(RunOpts {
            selects: joined(&opts.selects, selects, "--select", label)?,
            vars: joined(&opts.vars, vars, "--var", label)?,
            ..opts.clone()
        })
    };
    let a = side("A", &o.selects_a, &o.vars_a)?;
    let mut b = side("B", &o.selects_b, &o.vars_b)?;
    b.env = o.against.clone().or_else(|| opts.env.clone());
    let mut one_side_vars: Vec<String> = Vec::new();
    for (name, _) in o.vars_a.iter().chain(&o.vars_b) {
        if !one_side_vars.contains(name) {
            one_side_vars.push(name.clone());
        }
    }
    let (against, selects_b) = (o.against.clone(), o.selects_b.clone());
    let compare = CompareOpts {
        strictness,
        b,
        one_side_vars,
        against,
        selects_b,
        speed,
        details,
        details_limit,
    };
    Ok((a, Some(Box::new(compare))))
}

/// `both` (what `--select` or `--var` gave) then `one`, a side's own: a
/// name given in both is given twice for that side.
fn joined(
    both: &[(String, String)],
    one: &[(String, String)],
    flag: &str,
    side: &str,
) -> Result<Vec<(String, String)>, String> {
    let mut all = both.to_vec();
    for (name, value) in one {
        if all.iter().any(|(given, _)| given == name) {
            return Err(format!("{flag} {name} is given twice for side {side}"));
        }
        all.push((name.clone(), value.clone()));
    }
    Ok(all)
}

/// `--jobs`, read: a whole number of 1 or more, 1 when not given (spec
/// 2026-11-13 §6).
fn jobs(given: Option<&str>) -> Result<usize, String> {
    match given {
        None => Ok(1),
        Some(n) => match n.parse::<usize>() {
            Ok(jobs) if jobs >= 1 => Ok(jobs),
            _ => Err(format!("--jobs takes a whole number of 1 or more, not '{n}'")),
        },
    }
}

/// `--error-lines`, read: a whole number, `None` when not given. A `compare`
/// run shows no error bodies, so there it is a mistake (triage spec E7).
fn error_lines(given: Option<&str>, compare: bool) -> Result<Option<usize>, String> {
    let Some(n) = given else { return Ok(None) };
    if compare {
        let wrong = "--error-lines is for a run of one side; a compare run has --details";
        return Err(wrong.into());
    }
    n.parse().map(Some).map_err(|_| {
        format!("--error-lines takes a whole number, 0 for the whole error, not '{n}'")
    })
}

/// `--columns`, read; `None` when not given. A `compare` run has columns of
/// its own, so there it is a mistake (task #379).
fn columns(given: Option<&str>, compare: bool) -> Result<Option<Columns>, String> {
    let Some(list) = given else { return Ok(None) };
    if compare {
        return Err("--columns is for a run of one side, not a compare run".into());
    }
    let wrong = || format!("--columns takes method, time, size, url, all or none, not '{list}'");
    Columns::parse(list).map(Some).ok_or_else(wrong)
}

/// `--inspect`, read. It waits for a key, so it is a mistake beside what
/// never does (triage spec I9).
fn inspect(options: &Options, compare: bool) -> Result<bool, String> {
    let no_keys = [("--plain", options.plain), ("--json", options.json)];
    match no_keys.iter().find(|(_, given)| *given) {
        _ if !options.inspect => Ok(false),
        _ if compare => Err("--inspect is for a run of one side, not a compare run".into()),
        Some((flag, _)) => Err(format!("--inspect waits for a key, and {flag} never does")),
        None => Ok(true),
    }
}

/// Every option a command line can carry, before the command picks its own.
#[derive(Default)]
struct Options {
    project: Option<String>,
    json: bool,
    space: Option<String>,
    env: Option<String>,
    show_secrets: bool,
    name: Option<String>,
    /// The command's positional arguments, as the OS gave them (`init`'s
    /// directory, `run`'s request, `vars`' name): one at most, but for
    /// `suite`'s requests.
    positional: Vec<OsString>,
    selects: Vec<(String, String)>,
    vars: Vec<(String, String)>,
    /// `--select-a` … `--var-b`: one side's, as given; [`sides`] checks
    /// each against `--select` and `--var`.
    selects_a: Vec<(String, String)>,
    selects_b: Vec<(String, String)>,
    vars_a: Vec<(String, String)>,
    vars_b: Vec<(String, String)>,
    against: Option<String>,
    compare: Option<String>,
    speed: Option<String>,
    details: Option<String>,
    details_limit: Option<String>,
    jq: Option<String>,
    /// `--view` (`Some(None)`) or `--view=NAME`.
    view: Option<Option<String>>,
    output: Option<String>,
    timeout: Option<String>,
    dry_run: bool,
    include: bool,
    verbose: bool,
    note: Option<String>,
    force: bool,
    user: bool,
    into_project: bool,
    jobs: Option<String>,
    error_lines: Option<String>,
    columns: Option<String>,
    plain: bool,
    inspect: bool,
    interactive: bool,
}

/// Reads `args` (help flags already out) against what `spec` takes.
/// A value comes as the next argument or after `=` (`--space=main`).
fn scan(spec: &Spec, args: &[&OsString]) -> Result<Options, String> {
    let mut o = Options::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let text = arg.to_string_lossy();
        if !text.starts_with('-') {
            let Some(what) = spec.positional else {
                return Err(format!("unexpected argument '{text}'"));
            };
            if what != Positional::Requests && !o.positional.is_empty() {
                return Err(format!("one {} at most; '{text}' is a second", what.noun()));
            }
            o.positional.push(match arg.to_str() {
                Some(s) if what == Positional::Dir => {
                    crate::config::expand_tilde(s).into_os_string()
                }
                _ => (*arg).clone(),
            });
            continue;
        }
        let (spelled, inline) = match text.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value)),
            _ => (&*text, None),
        };
        let flag = match spelled {
            // `skill install`'s `--project` is a place, not a project `-p`
            // could name.
            "-p" if spec.name != "skill install" => "--project",
            "-o" => "--output",
            // `suite`'s `-i` opens its picker; every other's is `run`'s
            // `--include` (spec 2026-11-13 §8).
            "-i" if spec.name == "suite" => "--interactive",
            "-i" => "--include",
            "-j" => "--jobs",
            "-v" => "--verbose",
            other => other,
        };
        if !spec.flags.contains(&flag) {
            return Err(format!("unknown option '{text}'"));
        }
        // A name only after `=`, so the request after a bare `--view`
        // is never read as one (as `--keydump[=BITS]`).
        if flag == "--view" {
            if o.view.is_some() {
                return Err("--view is given twice".into());
            }
            if inline == Some("") {
                return Err("--view= needs a view's name".into());
            }
            if inline.is_some() && arg.to_str().is_none() {
                return Err("--view's value is not UTF-8".into());
            }
            o.view = Some(inline.map(str::to_string));
            continue;
        }
        let switch = match flag {
            "--json" => Some(&mut o.json),
            "--show-secrets" => Some(&mut o.show_secrets),
            "--dry-run" => Some(&mut o.dry_run),
            "--include" => Some(&mut o.include),
            "--verbose" => Some(&mut o.verbose),
            "--force" => Some(&mut o.force),
            "--user" => Some(&mut o.user),
            "--plain" => Some(&mut o.plain),
            "--inspect" => Some(&mut o.inspect),
            "--interactive" => Some(&mut o.interactive),
            // `skill install`'s place, where every other command's is a
            // project to name.
            "--project" if spec.name == "skill install" => Some(&mut o.into_project),
            _ => None,
        };
        if let Some(on) = switch {
            if inline.is_some() {
                return Err(format!("{flag} takes no value"));
            }
            if *on {
                return Err(format!("{flag} is given twice"));
            }
            *on = true;
            continue;
        }
        let value = match inline {
            Some(_) if arg.to_str().is_none() => None,
            Some(value) => Some(value.to_string()),
            None => {
                let next = args.next().ok_or(format!("{spelled} needs a value"))?;
                next.to_str().map(str::to_string)
            }
        }
        .ok_or(format!("{spelled}'s value is not UTF-8"))?;
        let slot = match flag {
            // The options that repeat, once per selector or variable (a
            // side's own once per side: `sides` checks those).
            "--select" | "--select-a" | "--select-b" => {
                let (name, option) = value
                    .split_once('=')
                    .ok_or_else(|| format!("{flag} takes SELECTOR=OPTION, not '{value}'"))?;
                let given = match flag {
                    "--select" => &mut o.selects,
                    "--select-a" => &mut o.selects_a,
                    _ => &mut o.selects_b,
                };
                if flag == "--select" && given.iter().any(|(s, _)| s == name) {
                    return Err(format!("--select {name} is given twice"));
                }
                given.push((name.to_string(), option.to_string()));
                continue;
            }
            "--var" | "--var-a" | "--var-b" => {
                let (name, var_value) = value
                    .split_once('=')
                    .ok_or_else(|| format!("{flag} takes NAME=VALUE, not '{value}'"))?;
                if !postui_core::vars::is_valid_var_name(name) {
                    return Err(format!(
                        "{flag}: '{name}' is not a variable name (letters, digits, _ and -)"
                    ));
                }
                let given = match flag {
                    "--var" => &mut o.vars,
                    "--var-a" => &mut o.vars_a,
                    _ => &mut o.vars_b,
                };
                if flag == "--var" && given.iter().any(|(n, _)| n == name) {
                    return Err(format!("--var {name} is given twice"));
                }
                given.push((name.to_string(), var_value.to_string()));
                continue;
            }
            "--project" => &mut o.project,
            "--against" => &mut o.against,
            "--compare" => &mut o.compare,
            "--speed" => &mut o.speed,
            "--details" => &mut o.details,
            "--details-limit" => &mut o.details_limit,
            "--space" => &mut o.space,
            "--env" => &mut o.env,
            "--jq" => &mut o.jq,
            "--output" => &mut o.output,
            "--timeout" => &mut o.timeout,
            "--note" => &mut o.note,
            "--jobs" => &mut o.jobs,
            "--error-lines" => &mut o.error_lines,
            "--columns" => &mut o.columns,
            _ => &mut o.name,
        };
        if slot.is_some() {
            return Err(format!("{spelled} is given twice"));
        }
        *slot = Some(value);
    }
    Ok(o)
}

/// Runs the app until the user quits it, on a terminal nothing else is
/// using, and gives the terminal back.
pub type OpenApp = fn(StartAt) -> Pin<Box<dyn Future<Output = Result<(), AppError>>>>;

/// Why the app is over without the user quitting it.
#[derive(Debug)]
pub enum AppError {
    /// It never showed.
    NotOpened(anyhow::Error),
    /// It ran, and an error ended it.
    Stopped(anyhow::Error),
}

impl AppError {
    pub fn into_cause(self) -> anyhow::Error {
        match self {
            AppError::NotOpened(e) | AppError::Stopped(e) => e,
        }
    }
}

/// What a command needs of the program it runs in.
pub struct Host {
    pub open_app: OpenApp,
}

/// Runs `cmd`, printing its report (or the error envelope), and gives the
/// status to exit with: 0 on success, 1 when `check` finds an error or a
/// `run` fails, 2 on an error.
pub async fn run(cmd: Command, host: Host) -> ExitCode {
    match cmd {
        Command::Projects { json } => finish(read::projects(), json, read::ProjectsReport::text),
        Command::Show(g) => finish(read::show(&g), g.json, read::ShowReport::text),
        Command::Requests { g, space } => {
            finish(read::requests(&g, space.as_deref()), g.json, read::RequestsReport::text)
        }
        Command::Vars { g, env, show_secrets, name: None } => {
            finish(read::vars(&g, env.as_deref(), show_secrets), g.json, read::VarsReport::text)
        }
        Command::Vars { g, env, show_secrets, name: Some(name) } => finish(
            read::var(&g, env.as_deref(), show_secrets, &name),
            g.json,
            read::VarReport::text,
        ),
        Command::Check { g, env } => match check::check(&g, env.as_deref()) {
            Ok(report) => {
                out::emit(&report, g.json, check::CheckReport::text).unwrap_or(report.status())
            }
            Err(e) => out::fail(&e, g.json),
        },
        Command::Init { dir, name, json } => {
            finish(read::init(&dir, name.as_deref()), json, read::InitReport::text)
        }
        Command::Run { g, request, opts, filter, output, dry_run, shown } => {
            match run::run(&g, &request, &opts, filter.as_ref(), output.as_deref(), dry_run).await {
                Ok(report) => sent_status(report.print(g.json, shown), report.status()),
                Err(e) => out::fail(&e, g.json),
            }
        }
        Command::Suite {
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
            interactive,
            typed,
        } => {
            use std::io::IsTerminal;
            // Lossy: a value that isn't UTF-8 is still set, and isn't `dumb`.
            let env = |name: &str| std::env::var_os(name).map(|v| v.to_string_lossy().into_owned());
            let term = env("TERM");
            let stdout_tty = std::io::stdout().is_terminal();
            if !suite::can_pick(std::io::stdin().is_terminal(), stdout_tty, term.as_deref()) {
                let refused = if interactive {
                    Some("-i needs a terminal to pick in")
                } else {
                    inspect.then_some("--inspect needs a terminal to show the results in")
                };
                if let Some(refused) = refused {
                    return out::fail_usage(refused, g.json, SUITE_USAGE);
                }
            }
            let no_color = env("NO_COLOR");
            // The picks replace what the command line gave, both sides' and
            // whether it is a compare run, and the run goes on from there as
            // if they had been given on it (spec §7; suite compare spec §13).
            let (which, opts, jobs, compare, columns, inspect) = if interactive {
                let color = no_color.as_deref().is_none_or(str::is_empty);
                let given = compare.as_deref();
                match suite::pick(&g, &which, &opts, given, jobs, typed, color).await {
                    Ok(suite::Picked::Run { which, opts, jobs, compare, columns, inspect }) => {
                        (which, opts, jobs, compare, columns, inspect)
                    }
                    Ok(suite::Picked::Cancelled(code)) => return ExitCode::from(code),
                    Err(e) => return out::fail(&e, g.json),
                }
            } else {
                (*which, opts, jobs, compare, columns, inspect)
            };
            let mode = suite::mode(g.json, plain, stdout_tty, term.as_deref(), no_color.as_deref());
            if interactive {
                let (output, compare) = (output.as_deref(), compare.as_deref());
                let rerun = suite::Rerun {
                    g: &g,
                    which: &which,
                    opts: &opts,
                    compare,
                    jobs,
                    output,
                    plain,
                    inspect,
                    error_lines,
                    columns,
                };
                print_rerun(&rerun);
            }
            if let Some(compare) = &compare {
                if let suite::Mode::Live { color } = mode {
                    let output = output.as_deref();
                    return live_compare(&g, &which, &opts, compare, output, jobs, color).await;
                }
                let watch = &mut suite::QuietCompare;
                let cancel = std::future::pending();
                return match suite::compare_suite(&g, &which, &opts, compare, jobs, watch, cancel)
                    .await
                {
                    Ok((report, mask)) => print_report(report, &mask, g.json, output.as_deref()),
                    Err(e) => out::fail(&e, g.json),
                };
            }
            if let suite::Mode::Live { color } = mode {
                let output = output.as_deref();
                return live_suite(
                    &g,
                    &which,
                    &opts,
                    output,
                    jobs,
                    inspect,
                    error_lines,
                    columns,
                    color,
                    &host,
                )
                .await;
            }
            // JSON, or the plain text: printed once at the end, as before
            // the live view (spec 2026-11-13 §4).
            let (watch, cancel) = (&mut suite::Quiet, std::future::pending());
            let keep = suite::Keep::Nothing;
            match suite::suite(&g, &which, &opts, jobs, keep, watch, cancel).await {
                Ok(suite::Finished { mut report, mask, .. }) => {
                    report.set_error_lines(error_lines);
                    report.set_columns(columns);
                    print_report(report, &mask, g.json, output.as_deref())
                }
                Err(e) => out::fail(&e, g.json),
            }
        }
        Command::EditBegin { g, note } => {
            finish(edit::begin(&g, note.as_deref()), g.json, edit::BeginReport::text)
        }
        Command::EditEnd { g, force } => match edit::end(&g, force) {
            Ok(report) => {
                out::emit(&report, g.json, edit::EndReport::text).unwrap_or(report.status())
            }
            Err(e) => out::fail(&e, g.json),
        },
        Command::EditStatus(g) => finish(edit::status(&g), g.json, edit::StatusReport::text),
        Command::SkillInstall { into_project, force, json } => {
            match skill::install(into_project, force) {
                Ok(report) => {
                    out::emit(&report, json, skill::InstallReport::text).unwrap_or(report.status())
                }
                Err(e) => out::fail(&e, json),
            }
        }
        Command::SkillShow => {
            crate::cli_out::print_out(skill::FILES[0].1).unwrap_or(ExitCode::SUCCESS)
        }
    }
}

/// The command that runs the same thing again, over a `-i` run's results
/// (task #359): alone on its line and never cut, so a line picked up whole
/// is the command; a terminal wraps a long one. It starts with what postui
/// was called as, which a path not on `PATH` needs. With `--json` it goes to
/// stderr, stdout being the JSON's.
fn print_rerun(rerun: &suite::Rerun) {
    let called = std::env::args_os().next().and_then(|name| name.into_string().ok());
    let program = called.filter(|name| !name.is_empty()).unwrap_or_else(|| "postui".to_string());
    let Some(command) = rerun.command(&program) else { return };
    if rerun.g.json {
        crate::cli_out::print_err(&format!("{command}\n"));
    } else {
        // A stdout that can't be written is the report's to say.
        let _ = crate::cli_out::print_out(&format!("{command}\n\n"));
    }
}

/// A finished suite's report, an ordinary run's or a compare run's, as the
/// JSON (`json`) or the plain text: written to `output` when given, then
/// printed. `mask` masks a failed write's message.
fn print_report<R: suite::Reported>(
    mut report: R,
    mask: &Mask,
    json: bool,
    output: Option<&Path>,
) -> ExitCode {
    // The file is named (made absolute once) before rendering, so the
    // report in it and on stdout are the same bytes.
    let file = output.map(run::absolute);
    if let Some(Ok(path)) = &file {
        report.set_output_file(path.clone());
    }
    let mut printed = match out::render(&report, json, R::text) {
        Ok(printed) => printed,
        Err(e) => return out::fail(&e, json),
    };
    // Written before printing, so stdout can say whether it worked. The
    // requests are sent, so a failed write is a warning on the one report,
    // not an error envelope.
    if let Some(Err(e)) =
        file.map(|path| path.and_then(|p| run::write_output(&p, printed.as_bytes())))
    {
        report.note_write_failure(mask.apply(&e.message));
        printed = match out::render(&report, json, R::text) {
            Ok(printed) => printed,
            Err(e) => return out::fail(&e, json),
        };
    }
    sent_status(crate::cli_out::print_out(&printed), report.status())
}

/// `postui suite` at a terminal: the live view on stdout while the run goes,
/// Ctrl+C cancelling it, and `-o` given the plain text once it is over (spec
/// 2026-11-13 §4, §5). An error before the run starts is printed as any
/// command's; the view has printed nothing by then. After a run with
/// failures come the keys for them, when stdin is a terminal too, and the
/// status is theirs (triage spec 2026-12-30 K1, K5); with `inspect` after
/// every run (I2).
#[allow(clippy::too_many_arguments)]
async fn live_suite(
    g: &Global,
    which: &Which,
    opts: &RunOpts,
    output: Option<&std::path::Path>,
    jobs: usize,
    inspect: bool,
    error_lines: Option<usize>,
    columns: Columns,
    color: bool,
    host: &Host,
) -> ExitCode {
    let out = std::io::stdout();
    let mut live = suite::Live::new(out, color, terminal_size(), error_lines, columns);
    let cancel = ctrl_c_cancels().await;
    let keep = suite::keeps(std::io::IsTerminal::is_terminal(&std::io::stdin()), inspect);
    let run = suite::suite(g, which, opts, jobs, keep, &mut live, cancel).await;
    let mut done = match run {
        Ok(done) => done,
        Err(e) => return out::fail(&e, g.json),
    };
    done.report.set_error_lines(error_lines);
    done.report.set_columns(columns);
    let note = live_output(&mut done.report, &done.mask, output);
    live.finish(&done.report, note);
    // It holds every result, error bodies and all, and the keys can show for
    // as long as the user likes.
    drop(live);
    if !suite::follows(keep, &done.report) {
        return live_status(&done.report);
    }
    let (settings, opts) = (done.settings.clone(), opts.clone());
    let output = output.map(Path::to_path_buf);
    let again = suite::Again { settings, opts, jobs, error_lines, columns, output, color, keep };
    suite::follow(done, again, host).await
}

/// `postui suite` comparing two sides at a terminal: the compare live view
/// on stdout while the run goes, Ctrl+C cancelling it and `-o` given the
/// plain text once it is over, as [`live_suite`] (suite compare spec
/// 2026-12-20 §11).
async fn live_compare(
    g: &Global,
    which: &Which,
    opts: &RunOpts,
    compare: &CompareOpts,
    output: Option<&std::path::Path>,
    jobs: usize,
    color: bool,
) -> ExitCode {
    let mut live = suite::CompareLive::new(std::io::stdout(), color, terminal_size());
    let cancel = ctrl_c_cancels().await;
    let run = suite::compare_suite(g, which, opts, compare, jobs, &mut live, cancel).await;
    let (mut report, mask) = match run {
        Ok(done) => done,
        Err(e) => return out::fail(&e, g.json),
    };
    let note = live_output(&mut report, &mask, output);
    live.finish(&report, note);
    live_status(&report)
}

/// The terminal's (columns, rows), read when the live view redraws; 80×24
/// if the terminal can't say: the size of the view, not the run.
fn terminal_size() -> Box<dyn Fn() -> (u16, u16)> {
    Box::new(|| known_size(crossterm::terminal::size()))
}

/// `size`, or 80×24 when it isn't known: a pseudo-terminal nobody has sized
/// gives 0 columns or rows.
fn known_size(size: std::io::Result<(u16, u16)>) -> (u16, u16) {
    size.ok().filter(|&(cols, rows)| cols > 0 && rows > 0).unwrap_or((80, 24))
}

/// What cancels a live run: Ctrl+C (spec 2026-11-13 §5.4). Polled once
/// now, so its handler is set before the view hides the cursor: from here a
/// Ctrl+C ends the run, not the process. Without a handler nothing cancels
/// the run, rather than its being cancelled at once.
async fn ctrl_c_cancels() -> impl std::future::Future<Output = ()> {
    let mut ctrl_c = Box::pin(tokio::signal::ctrl_c());
    let first = futures::poll!(ctrl_c.as_mut());
    async move {
        let pressed = match first {
            std::task::Poll::Ready(pressed) => pressed,
            std::task::Poll::Pending => ctrl_c.await,
        };
        if pressed.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// A live run's `-o`: the plain report written to `output` once the run, or
/// a resend after it, is over, and what the finish says of it. `mask` masks a
/// failed write's message.
fn live_output<R: suite::Reported>(
    report: &mut R,
    mask: &Mask,
    output: Option<&std::path::Path>,
) -> suite::FileNote {
    match output {
        None => suite::FileNote::None,
        // A cancelled run writes nothing; a file there from an earlier run
        // stays as it was (spec §5.4).
        Some(file) if report.cancelled() => {
            suite::FileNote::Cancelled(run::absolute(file).unwrap_or_else(|_| file.to_path_buf()))
        }
        // The plain report, as the plain path would write it. The requests
        // are sent, so a failed write is a warning, as there.
        Some(file) => {
            let written = run::absolute(file).and_then(|path| {
                report.set_output_file(path.clone());
                run::write_output(&path, report.text().as_bytes()).map(|()| path)
            });
            match written {
                Ok(path) => suite::FileNote::Written(path),
                Err(e) => {
                    report.note_write_failure(mask.apply(&e.message));
                    suite::FileNote::None
                }
            }
        }
    }
}

/// The status a live run ends with: 130 when Ctrl+C cancelled it, as a
/// shell gives a command it interrupted, else the report's.
fn live_status<R: suite::Reported>(report: &R) -> ExitCode {
    if report.cancelled() { ExitCode::from(suite::INTERRUPTED) } else { report.status() }
}

/// The status a `run` or `suite` ends with, given what printing its report
/// gave (`None` when it all went out) and the report's own `status`. A
/// reader that stopped (a closed pipe, which printing calls a success)
/// doesn't make a failed run succeed; printing that failed otherwise wins.
fn sent_status(printed: Option<ExitCode>, status: ExitCode) -> ExitCode {
    match printed {
        Some(code) if code != ExitCode::SUCCESS => code,
        _ => status,
    }
}

/// Prints a command's report, or its error.
fn finish<T: serde::Serialize>(
    result: Result<T, CliError>,
    json: bool,
    render_text: impl FnOnce(&T) -> String,
) -> ExitCode {
    match result {
        Ok(report) => out::emit(&report, json, render_text).unwrap_or(ExitCode::SUCCESS),
        Err(e) => out::fail(&e, json),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str]) -> Result<Parsed, String> {
        parse(&args.iter().map(OsString::from).collect::<Vec<_>>())
    }

    fn command(args: &[&str]) -> Command {
        match parsed(args) {
            Ok(Parsed::Run(c)) => c,
            other => panic!("{args:?} parsed as {other:?}"),
        }
    }

    fn help(args: &[&str]) -> &'static str {
        match parsed(args) {
            Ok(Parsed::Help(t)) => t,
            other => panic!("{args:?} parsed as {other:?}"),
        }
    }

    #[test]
    fn show_takes_the_project_and_json() {
        assert_eq!(
            command(&["show", "-p", "x", "--json"]),
            Command::Show(Global { project: Some("x".into()), json: true })
        );
        assert_eq!(
            command(&["show", "--project=x"]),
            Command::Show(Global { project: Some("x".into()), json: false })
        );
    }

    /// R17: `--text` is gone; text is what a command prints unasked.
    #[test]
    fn text_is_the_default_and_takes_no_flag() {
        assert_eq!(parsed(&["show", "--text"]).unwrap_err(), "unknown option '--text'");
    }

    #[test]
    fn requests_takes_a_space() {
        assert_eq!(
            command(&["requests", "--space", "main"]),
            Command::Requests {
                g: Global { project: None, json: false },
                space: Some("main".into())
            }
        );
    }

    #[test]
    fn vars_check_and_init_take_their_options() {
        assert_eq!(
            command(&["vars", "--env", "dev", "--show-secrets"]),
            Command::Vars {
                g: Global::default(),
                env: Some("dev".into()),
                show_secrets: true,
                name: None
            }
        );
        assert_eq!(
            command(&["vars", "user", "--json"]),
            Command::Vars {
                g: Global { project: None, json: true },
                env: None,
                show_secrets: false,
                name: Some("user".into())
            }
        );
        assert_eq!(
            command(&["check", "--env=dev", "-p", "api"]),
            Command::Check {
                g: Global { project: Some("api".into()), json: false },
                env: Some("dev".into())
            }
        );
        assert_eq!(
            command(&["init", "kit", "--name", "Kit"]),
            Command::Init { dir: PathBuf::from("kit"), name: Some("Kit".into()), json: false }
        );
        assert_eq!(command(&["projects"]), Command::Projects { json: false });
    }

    #[test]
    fn a_selector_is_selected_once() {
        let err = |args: &[&str]| parsed(args).unwrap_err();
        assert_eq!(
            err(&["run", "a", "--select", "user=bob", "--select", "user=alice"]),
            "--select user is given twice"
        );
        assert_eq!(
            err(&["suite", "--select", "user=bob", "--select", "user=bob"]),
            "--select user is given twice"
        );
    }

    #[test]
    fn run_takes_a_request_and_its_options() {
        assert_eq!(
            command(&[
                "run",
                "main/a",
                "--env",
                "dev",
                "--select",
                "user=bob",
                "--select",
                "org=x",
                "--timeout",
                "0",
                "--dry-run"
            ]),
            Command::Run {
                g: Global::default(),
                request: "main/a".into(),
                opts: RunOpts {
                    env: Some("dev".into()),
                    selects: vec![("user".into(), "bob".into()), ("org".into(), "x".into())],
                    vars: vec![],
                    show_secrets: false,
                    timeout: None,
                },
                filter: None,
                output: None,
                dry_run: true,
                shown: Shown::Body,
            }
        );
        assert_eq!(
            command(&[
                "run",
                "a",
                "-p",
                "api",
                "--jq",
                ".id",
                "-o",
                "out.bin",
                "--show-secrets",
                "--timeout=5",
                "--json"
            ]),
            Command::Run {
                g: Global { project: Some("api".into()), json: true },
                request: "a".into(),
                opts: RunOpts {
                    env: None,
                    selects: vec![],
                    vars: vec![],
                    show_secrets: true,
                    timeout: Some(Duration::from_secs(5)),
                },
                filter: Some(Filter::Jq(".id".into())),
                output: Some(PathBuf::from("out.bin")),
                dry_run: false,
                shown: Shown::Body,
            }
        );
    }

    fn run_parts(args: &[&str]) -> (RunOpts, Option<Filter>, Shown) {
        match command(args) {
            Command::Run { opts, filter, shown, .. } => (opts, filter, shown),
            other => panic!("{other:?}"),
        }
    }

    /// D3: bare `--view` is the pane's filter, and a name comes only after
    /// `=`, so a slug after `--view` stays the request.
    #[test]
    fn view_takes_a_name_only_after_equals() {
        assert_eq!(run_parts(&["run", "a", "--view"]).1, Some(Filter::View(None)));
        assert_eq!(
            run_parts(&["run", "a", "--view=fast"]).1,
            Some(Filter::View(Some("fast".into())))
        );
        match command(&["run", "--view", "main/a"]) {
            Command::Run { request, filter, .. } => {
                assert_eq!((request.as_str(), filter), ("main/a", Some(Filter::View(None))));
            }
            other => panic!("{other:?}"),
        }
        let err = |args: &[&str]| parsed(args).unwrap_err();
        assert_eq!(err(&["run", "a", "--view", "--view"]), "--view is given twice");
        assert_eq!(
            err(&["run", "a", "--view", "--jq", ".id"]),
            "--view and --jq both pick a filter; give one"
        );
        assert!(err(&["run", "a", "--view", "--dry-run"]).contains("--view needs a send"));
        assert_eq!(err(&["run", "a", "--view="]), "--view= needs a view's name");
    }

    /// D4: `--var NAME=VALUE`, once per name, on `run` and `suite`.
    #[test]
    fn var_takes_a_name_and_value_once_per_name() {
        let pairs = |v: &[(&str, &str)]| -> Vec<(String, String)> {
            v.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect()
        };
        assert_eq!(
            run_parts(&["run", "a", "--var", "model=gemma", "--var=url=http://x?a=b"]).0.vars,
            pairs(&[("model", "gemma"), ("url", "http://x?a=b")])
        );
        match command(&["suite", "--var", "model="]) {
            Command::Suite { opts, .. } => assert_eq!(opts.vars, pairs(&[("model", "")])),
            other => panic!("{other:?}"),
        }
        let err = |args: &[&str]| parsed(args).unwrap_err();
        assert_eq!(err(&["run", "a", "--var", "model"]), "--var takes NAME=VALUE, not 'model'");
        assert_eq!(err(&["run", "a", "--var", "m=1", "--var", "m=2"]), "--var m is given twice");
        assert_eq!(
            err(&["run", "a", "--var", "a b=1"]),
            "--var: 'a b' is not a variable name (letters, digits, _ and -)"
        );
        assert_eq!(err(&["show", "--var", "a=1"]), "unknown option '--var'");
    }

    /// D5: the body alone unless `-i` or `-v` asks for more; `-v` holds
    /// everything `-i` shows.
    #[test]
    fn run_shows_the_body_unless_asked_for_more() {
        assert_eq!(run_parts(&["run", "a"]).2, Shown::Body);
        assert_eq!(run_parts(&["run", "a", "-i"]).2, Shown::Include);
        assert_eq!(run_parts(&["run", "a", "--include"]).2, Shown::Include);
        assert_eq!(run_parts(&["run", "a", "-v"]).2, Shown::Verbose);
        assert_eq!(run_parts(&["run", "a", "--verbose", "-i"]).2, Shown::Verbose);
        // Spec 2026-11-13 §8: on `suite`, `-i` is `--interactive`, not an
        // unknown option.
        assert!(matches!(command(&["suite", "-i"]), Command::Suite { interactive: true, .. }));
        let err = |args: &[&str]| parsed(args).unwrap_err();
        assert!(err(&["run", "a", "-v", "--json"]).contains("--json prints the whole run"));
        assert!(err(&["run", "a", "-i", "--json"]).contains("--json prints the whole run"));
        // A dry run prints the whole report already; -i and -v ask for no
        // more, so neither is refused.
        assert_eq!(run_parts(&["run", "a", "-v", "--dry-run"]).2, Shown::Verbose);
        assert_eq!(run_parts(&["run", "a", "-i", "--dry-run"]).2, Shown::Include);
    }

    /// Spec 2026-11-13 §6, §8: `-j/--jobs`, `-i/--interactive` and `--plain`
    /// are `suite`'s; one at a time, plain-if-not-a-terminal and no picker
    /// unless asked.
    #[test]
    fn suite_takes_jobs_interactive_and_plain() {
        let suite_parts = |args: &[&str]| match command(args) {
            Command::Suite { jobs, plain, interactive, .. } => (jobs, plain, interactive),
            other => panic!("{other:?}"),
        };
        assert_eq!(suite_parts(&["suite"]), (1, false, false));
        assert_eq!(suite_parts(&["suite", "-j", "4"]).0, 4);
        assert_eq!(suite_parts(&["suite", "--jobs=4"]).0, 4);
        assert_eq!(suite_parts(&["suite", "-i"]), (1, false, true));
        assert_eq!(suite_parts(&["suite", "--interactive"]), (1, false, true));
        assert_eq!(suite_parts(&["suite", "--plain"]), (1, true, false));
        let err = |args: &[&str]| parsed(args).unwrap_err();
        assert_eq!(err(&["suite", "-j", "0"]), "--jobs takes a whole number of 1 or more, not '0'");
        assert_eq!(
            err(&["suite", "--jobs", "x"]),
            "--jobs takes a whole number of 1 or more, not 'x'"
        );
        assert_eq!(err(&["suite", "--jobs"]), "--jobs needs a value");
        assert_eq!(err(&["run", "a", "--jobs", "2"]), "unknown option '--jobs'");
        assert_eq!(err(&["run", "a", "--plain"]), "unknown option '--plain'");
        assert_eq!(err(&["show", "-i"]), "unknown option '-i'");
        // `run`'s `-i` is still `--include`.
        assert_eq!(run_parts(&["run", "a", "-i"]).2, Shown::Include);
    }

    /// Task #366, triage spec N2: `suite` takes any number of names, anywhere
    /// on the line, with `--space` or without.
    #[test]
    fn suite_takes_names_and_a_space() {
        let which = |args: &[&str]| match command(args) {
            Command::Suite { which, .. } => *which,
            other => panic!("{other:?}"),
        };
        let picks = |space: Option<&str>, names: &[&str]| Which {
            space: space.map(str::to_string),
            names: names.iter().map(|name| name.to_string()).collect(),
        };
        assert_eq!(which(&["suite"]), picks(None, &[]));
        assert_eq!(which(&["suite", "--space", "admin"]), picks(Some("admin"), &[]));
        assert_eq!(
            which(&["suite", "main/b", "--env", "v1", "main/a", "-i", "--against", "v2"]),
            picks(None, &["main/b", "main/a"])
        );
        assert_eq!(
            which(&["suite", "users/", "--space", "main", "Get user"]),
            picks(Some("main"), &["users/", "Get user"])
        );
        // An empty name (an unset shell variable in quotes) is a name, not
        // the whole project.
        assert_eq!(which(&["suite", ""]), picks(None, &[""]));
    }

    /// Suite last settings spec L3: `--jobs` and `--compare` come already
    /// defaulted, so the parse says whether each was typed; `-i` starts the
    /// ones that weren't from the last run.
    #[test]
    fn suite_says_whether_jobs_and_compare_were_typed() {
        let typed = |args: &[&str]| match command(args) {
            Command::Suite { typed, .. } => (typed.jobs, typed.compare),
            other => panic!("{other:?}"),
        };
        assert_eq!(typed(&["suite", "-i"]), (false, false));
        assert_eq!(typed(&["suite", "-i", "-j", "1"]), (true, false));
        assert_eq!(typed(&["suite", "-i", "--compare", "exact"]), (false, true));
        // `--against` makes a compare run and types no strictness.
        assert_eq!(typed(&["suite", "-i", "--against", "v2", "--jobs=3"]), (true, false));
    }

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect()
    }

    /// A `suite` line's side A and compare run.
    fn compare_parts(args: &[&str]) -> (RunOpts, Option<Box<CompareOpts>>) {
        match command(args) {
            Command::Suite { opts, compare, .. } => (opts, compare),
            other => panic!("{other:?}"),
        }
    }

    /// Suite compare spec §4: `--select`/`--var` set both sides, the `-a`
    /// and `-b` ones one side; side B's environment is `--against`.
    #[test]
    fn suite_compare_flags_build_both_sides() {
        let (a, compare) = compare_parts(&[
            "suite",
            "--env",
            "v1",
            "--against",
            "v2",
            "--select",
            "a=1",
            "--select-b",
            "r=w",
            "--var",
            "k=v",
            "--var-a",
            "m=x",
        ]);
        let compare = compare.expect("a compare run");
        assert_eq!(a.env.as_deref(), Some("v1"));
        assert_eq!(a.selects, pairs(&[("a", "1")]));
        assert_eq!(a.vars, pairs(&[("k", "v"), ("m", "x")]));
        assert_eq!(compare.b.env.as_deref(), Some("v2"));
        assert_eq!(compare.b.selects, pairs(&[("a", "1"), ("r", "w")]));
        assert_eq!(compare.b.vars, pairs(&[("k", "v")]));
        assert_eq!(compare.strictness, Strictness::Exact);
        assert_eq!(compare.one_side_vars, ["m"]);
        // The facts the `-i` picker needs, as given.
        assert_eq!(compare.against.as_deref(), Some("v2"));
        assert_eq!(compare.selects_b, pairs(&[("r", "w")]));
        // Side B sends as side A does.
        assert_eq!((compare.b.show_secrets, compare.b.timeout), (a.show_secrets, a.timeout));
        let (a, compare) =
            compare_parts(&["suite", "--against", "v2", "--show-secrets", "--timeout", "5"]);
        let b = compare.unwrap().b;
        assert_eq!((b.show_secrets, b.timeout), (true, Some(Duration::from_secs(5))));
        assert_eq!((a.show_secrets, a.timeout), (true, Some(Duration::from_secs(5))));
    }

    /// `--compare` alone compares side A's environment with itself.
    #[test]
    fn compare_alone_uses_side_as_environment() {
        let (a, compare) = compare_parts(&["suite", "--env", "dev", "--compare", "shape"]);
        let compare = compare.expect("a compare run");
        assert_eq!(a.env.as_deref(), Some("dev"));
        assert_eq!(compare.b.env.as_deref(), Some("dev"));
        assert_eq!(compare.against, None);
        assert_eq!(compare.strictness, Strictness::Shape);
        // `--env x --against x` still gave `--against`.
        let same = compare_parts(&["suite", "--env", "dev", "--against", "dev"]).1.unwrap();
        assert_eq!(same.against.as_deref(), Some("dev"));
        assert_eq!(
            compare_parts(&["suite", "--compare=exact"]).1.unwrap().strictness,
            Strictness::Exact
        );
    }

    /// #370 (D1, D2): `--details` picks what goes under a compare run's
    /// rows, `summary` when not given; on an ordinary run it is a mistake,
    /// as a one-side flag is. `--brief`, which it replaced, is unknown.
    #[test]
    fn suite_details_flag() {
        let details = |args: &[&str]| compare_parts(args).1.expect("a compare run").details;
        assert_eq!(details(&["suite", "--against", "v2"]), Details::Summary);
        for (word, want) in [
            ("none", Details::None),
            ("summary", Details::Summary),
            ("list", Details::List),
            ("diff", Details::Diff),
        ] {
            assert_eq!(details(&["suite", "--against", "v2", "--details", word]), want);
            let inline = format!("--details={word}");
            assert_eq!(details(&["suite", &inline, "--compare", "exact"]), want);
            // The JSON has no lines under its rows: taken and ignored (D7).
            assert_eq!(details(&["suite", "--against", "v2", &inline, "--json"]), want);
        }
        let err = |args: &[&str]| parsed(args).unwrap_err();
        let needs = "--details needs a compare run: give --against or --compare";
        assert_eq!(err(&["suite", "--details", "none"]), needs);
        assert_eq!(err(&["suite", "-i", "--details", "none"]), needs);
        assert_eq!(
            err(&["suite", "--against", "v2", "--details", "all"]),
            "--details takes none, summary, list or diff, not 'all'"
        );
        // D11: `shape` has no values to diff.
        assert_eq!(details(&["suite", "--compare=shape", "--details=list"]), Details::List);
        let shape = "--details diff needs --compare exact; with shape, use --details list";
        assert_eq!(err(&["suite", "--compare", "shape", "--details", "diff"]), shape);
        assert_eq!(err(&["suite", "-i", "--compare", "shape", "--details", "diff"]), shape);
        assert_eq!(err(&["suite", "--against", "v2", "--details"]), "--details needs a value");
        assert_eq!(
            err(&["suite", "--against", "v2", "--details", "none", "--details", "none"]),
            "--details is given twice"
        );
        assert_eq!(err(&["run", "a", "--details", "none"]), "unknown option '--details'");
        assert_eq!(err(&["suite", "--against", "v2", "--brief"]), "unknown option '--brief'");
    }

    /// #370 (D5, D6, D6a): `--details-limit` is a whole number, 100 when not
    /// given, and needs a `--details` it applies to, or `-i`, whose form can
    /// end at one.
    #[test]
    fn suite_details_limit_flag() {
        let limit = |more: &[&str]| {
            let args = [&["suite", "--against", "v2"], more].concat();
            compare_parts(&args).1.expect("a compare run").details_limit
        };
        assert_eq!(limit(&[]), 100);
        assert_eq!(limit(&["--details", "list"]), 100);
        assert_eq!(limit(&["--details", "list", "--details-limit", "0"]), 0);
        assert_eq!(limit(&["--details", "diff", "--details-limit", "7"]), 7);
        assert_eq!(limit(&["--details-limit=2000", "--details=list", "--json"]), 2000);
        assert_eq!(limit(&["-i", "--details-limit", "5"]), 5);
        let err = |more: &[&str]| parsed(&[&["suite"], more].concat()).unwrap_err();
        let compare = "--details-limit needs a compare run: give --against or --compare";
        assert_eq!(err(&["--details-limit", "5"]), compare);
        assert_eq!(err(&["-i", "--details-limit", "5"]), compare);
        let list = "--details-limit needs --details list or diff";
        assert_eq!(err(&["--against", "v2", "--details-limit", "5"]), list);
        for word in ["none", "summary"] {
            assert_eq!(err(&["--against", "v2", "--details", word, "--details-limit", "5"]), list);
        }
        for n in ["-1", "all", "1.5"] {
            assert_eq!(
                err(&["--against", "v2", "--details", "list", "--details-limit", n]),
                format!("--details-limit takes a whole number, 0 for no limit, not '{n}'")
            );
        }
    }

    /// Triage spec I9: `--inspect` is refused beside what never waits for a
    /// key and for a compare run, `-i` or not. The form offers it unless the
    /// run can't have it (I10).
    #[test]
    fn suite_inspect_flag() {
        let inspect = |args: &[&str]| match command(&[&["suite"], args].concat()) {
            Command::Suite { inspect, typed, .. } => (inspect, typed.inspect),
            other => panic!("{other:?}"),
        };
        assert_eq!(inspect(&[]), (false, Some(false)));
        assert_eq!(inspect(&["--inspect"]), (true, Some(true)));
        assert_eq!(inspect(&["-i", "--inspect", "-o", "out.txt"]), (true, Some(true)));
        assert_eq!(inspect(&["-i", "--plain"]), (false, None));
        assert_eq!(inspect(&["-i", "--json"]), (false, None));
        let err = |args: &[&str]| parsed(&[&["suite", "--inspect"], args].concat()).unwrap_err();
        assert_eq!(err(&["--plain"]), "--inspect waits for a key, and --plain never does");
        assert_eq!(err(&["-i", "--json"]), "--inspect waits for a key, and --json never does");
        let compare = "--inspect is for a run of one side, not a compare run";
        assert_eq!(err(&["--compare", "exact"]), compare);
        assert_eq!(err(&["-i", "--against", "v2", "--plain"]), compare);
        assert_eq!(parsed(&["run", "a", "--inspect"]).unwrap_err(), "unknown option '--inspect'");
    }

    /// Triage spec E7: `--error-lines` is a whole number, not given unless
    /// typed, and is refused with a compare run. `--json` ignores it.
    #[test]
    fn suite_error_lines_flag() {
        let lines = |more: &[&str]| match command(&[&["suite"], more].concat()) {
            Command::Suite { error_lines, typed, .. } => {
                assert_eq!(typed.error_lines, error_lines.is_some());
                error_lines
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(lines(&[]), None);
        assert_eq!(lines(&["--error-lines", "0"]), Some(0));
        assert_eq!(lines(&["--error-lines=12", "--json"]), Some(12));
        assert_eq!(lines(&["-i", "--error-lines", "1"]), Some(1));
        let err = |more: &[&str]| parsed(&[&["suite"], more].concat()).unwrap_err();
        for n in ["x", "-1", "1.5"] {
            assert_eq!(
                err(&["--error-lines", n]),
                format!("--error-lines takes a whole number, 0 for the whole error, not '{n}'")
            );
        }
        assert_eq!(err(&["--error-lines"]), "--error-lines needs a value");
        let compare = "--error-lines is for a run of one side; a compare run has --details";
        assert_eq!(err(&["--compare", "exact", "--error-lines", "1"]), compare);
        assert_eq!(err(&["--against", "v2", "--error-lines", "x"]), compare);
        assert_eq!(err(&["-i", "--against", "v2", "--error-lines", "1"]), compare);
        let run = parsed(&["run", "a", "--error-lines", "1"]).unwrap_err();
        assert_eq!(run, "unknown option '--error-lines'");
    }

    /// Task #379: `--columns` is a list, `all` or `none`, all but the URL when
    /// not given, and is refused with a compare run.
    #[test]
    fn suite_columns_flag() {
        let columns = |more: &[&str]| match command(&[&["suite"], more].concat()) {
            Command::Suite { columns, typed, .. } => (columns.to_string(), typed.columns.is_some()),
            other => panic!("{other:?}"),
        };
        assert_eq!(columns(&[]), ("method,time,size".into(), false));
        assert_eq!(columns(&["--columns", "url,method"]), ("method,url".into(), true));
        assert_eq!(columns(&["--columns=method,time,size"]), ("method,time,size".into(), true));
        assert_eq!(columns(&["-i", "--columns", "all", "--json"]), ("all".into(), true));
        let err = |more: &[&str]| parsed(&[&["suite"], more].concat()).unwrap_err();
        let wrong = "--columns takes method, time, size, url, all or none, not 'time,host'";
        assert_eq!(err(&["--columns", "time,host"]), wrong);
        assert_eq!(err(&["--columns"]), "--columns needs a value");
        assert_eq!(err(&["--columns", "url", "--columns", "url"]), "--columns is given twice");
        let compare = "--columns is for a run of one side, not a compare run";
        assert_eq!(err(&["--compare", "exact", "--columns", "url"]), compare);
        assert_eq!(err(&["-i", "--against", "v2", "--columns", "url"]), compare);
        assert_eq!(
            parsed(&["run", "a", "--columns", "url"]).unwrap_err(),
            "unknown option '--columns'"
        );
    }

    #[test]
    fn no_compare_flag_is_no_compare() {
        let (a, compare) = compare_parts(&["suite", "--env", "dev"]);
        assert_eq!(compare, None);
        assert_eq!(a.env.as_deref(), Some("dev"));
    }

    /// Suite compare spec §4's mistakes, each in words.
    #[test]
    fn suite_compare_mistakes_say_what_is_wrong() {
        let err = |args: &[&str]| parsed(args).unwrap_err();
        assert_eq!(
            err(&["suite", "--compare", "loose"]),
            "--compare takes exact or shape, not 'loose'"
        );
        assert_eq!(err(&["suite", "--compare"]), "--compare needs a value");
        for flag in ["--select-a", "--select-b", "--var-a", "--var-b"] {
            assert_eq!(
                err(&["suite", flag, "x=1"]),
                format!("{flag} needs a compare run: give --against or --compare")
            );
        }
        assert_eq!(
            err(&["suite", "--against", "v2", "--select", "r=e", "--select-a", "r=w"]),
            "--select r is given twice for side A"
        );
        assert_eq!(
            err(&["suite", "--against", "v2", "--select-a", "r=w", "--select", "r=e"]),
            "--select r is given twice for side A"
        );
        assert_eq!(
            err(&["suite", "--against", "v2", "--var-b", "m=1", "--var-b", "m=2"]),
            "--var m is given twice for side B"
        );
        assert_eq!(
            err(&["suite", "--against", "v2", "--select-b", "r"]),
            "--select-b takes SELECTOR=OPTION, not 'r'"
        );
        assert_eq!(
            err(&["suite", "--against", "v2", "--var-a", "a b=1"]),
            "--var-a: 'a b' is not a variable name (letters, digits, _ and -)"
        );
        assert_eq!(err(&["suite", "--against", "a", "--against", "b"]), "--against is given twice");
        // A compare run's jobs are read as an ordinary run's: never 0.
        assert_eq!(
            err(&["suite", "--against", "v2", "-j", "0"]),
            "--jobs takes a whole number of 1 or more, not '0'"
        );
        for flag in ["--against", "--compare", "--select-a", "--select-b", "--var-a", "--var-b"] {
            assert_eq!(err(&["run", "a", flag, "x"]), format!("unknown option '{flag}'"));
        }
    }

    /// #355 (R5, R6): `--speed` picks what a compare run shows of the two
    /// times, `factor` when not given; it needs a compare run.
    #[test]
    fn suite_speed_flag() {
        let speed = |args: &[&str]| compare_parts(args).1.expect("a compare run").speed;
        assert_eq!(speed(&["suite", "--against", "v2"]), Speed::Factor);
        for (word, want) in [
            ("factor", Speed::Factor),
            ("diff", Speed::Diff),
            ("both", Speed::Both),
            ("none", Speed::Off),
        ] {
            assert_eq!(speed(&["suite", "--against", "v2", "--speed", word]), want);
            assert_eq!(speed(&["suite", "--compare", "shape", &format!("--speed={word}")]), want);
        }
        // With `--json`, which ignores it.
        assert_eq!(
            speed(&["suite", "--compare", "exact", "--speed", "diff", "--json"]),
            Speed::Diff
        );
        let err = |args: &[&str]| parsed(args).unwrap_err();
        assert_eq!(
            err(&["suite", "--speed", "both"]),
            "--speed needs a compare run: give --against or --compare"
        );
        assert_eq!(
            err(&["suite", "--against", "v2", "--speed", "fast"]),
            "--speed takes factor, diff, both or none, not 'fast'"
        );
        assert_eq!(
            err(&["suite", "--against", "v2", "--speed", "diff", "--speed", "both"]),
            "--speed is given twice"
        );
        assert_eq!(err(&["suite", "--against", "v2", "--speed"]), "--speed needs a value");
        assert_eq!(err(&["run", "a", "--speed", "diff"]), "unknown option '--speed'");
    }

    #[test]
    fn run_sends_with_a_thirty_second_timeout_by_default() {
        match command(&["run", "a"]) {
            Command::Run { opts, .. } => assert_eq!(opts.timeout, Some(Duration::from_secs(30))),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_terminal_without_a_size_is_80_by_24() {
        assert_eq!(known_size(Ok((120, 50))), (120, 50));
        for size in [Ok((0, 0)), Ok((0, 50)), Ok((120, 0)), Err(std::io::Error::other("no"))] {
            assert_eq!(known_size(size), (80, 24));
        }
    }

    /// A closed stdout doesn't turn a failed run into a success; a write
    /// error otherwise is the status, and a full print keeps the run's.
    #[test]
    fn a_failed_run_keeps_its_status_whatever_printing_gave() {
        let failed = ExitCode::from(1);
        let closed_pipe = Some(ExitCode::SUCCESS);
        assert_eq!(sent_status(closed_pipe, failed), failed);
        assert_eq!(sent_status(closed_pipe, ExitCode::SUCCESS), ExitCode::SUCCESS);
        assert_eq!(sent_status(None, failed), failed);
        assert_eq!(sent_status(Some(ExitCode::from(2)), ExitCode::SUCCESS), ExitCode::from(2));
    }

    #[test]
    fn run_mistakes_say_what_is_wrong() {
        let err = |args: &[&str]| parsed(args).unwrap_err();
        assert_eq!(err(&["run"]), "run needs a request");
        assert_eq!(err(&["run", "a", "b"]), "one request at most; 'b' is a second");
        assert!(err(&["run", "a", "--timeout", "soon"]).contains("--timeout"));
        assert!(err(&["run", "a", "--timeout", "-1"]).contains("--timeout"));
        assert!(err(&["run", "a", "-o", "out.bin", "--dry-run"]).contains("-o needs a send"));
        assert!(err(&["run", "a", "--jq", ".id", "--dry-run"]).contains("--jq needs a send"));
        assert_eq!(err(&["run", "a", "--env", "x", "--env", "y"]), "--env is given twice");
        assert_eq!(err(&["run", "a", "--space", "x"]), "unknown option '--space'");
        assert_eq!(err(&["show", "--select", "a=b"]), "unknown option '--select'");
    }

    #[test]
    fn an_unknown_option_is_named() {
        let err = parsed(&["show", "--bogus"]).unwrap_err();
        assert!(err.contains("--bogus"), "{err}");
    }

    /// Each mistake says what is wrong, and a help flag doesn't hide it.
    #[test]
    fn mistakes_say_what_is_wrong() {
        let err = |args: &[&str]| parsed(args).unwrap_err();
        assert_eq!(err(&["projects", "--space", "x"]), "unknown option '--space'");
        assert_eq!(err(&["show", "-p"]), "-p needs a value");
        assert_eq!(err(&["show", "-p", "a", "--project", "b"]), "--project is given twice");
        assert_eq!(err(&["show", "--json", "--json"]), "--json is given twice");
        assert_eq!(err(&["show", "--json=yes"]), "--json takes no value");
        assert_eq!(err(&["show", "api"]), "unexpected argument 'api'");
        assert_eq!(err(&["vars", "a", "b"]), "one name at most; 'b' is a second");
        assert_eq!(err(&["init"]), "init needs a directory");
        assert_eq!(err(&["init", "a", "b"]), "one directory at most; 'b' is a second");
        assert_eq!(err(&["show", "--bogus", "-h"]), "unknown option '--bogus'");
        assert_eq!(err(&["help", "bogus"]), "no command 'bogus'");
        assert_eq!(err(&["help", "edit", "--json"]), "unexpected argument '--json'");
    }

    #[test]
    fn help_is_the_commands_usage() {
        assert!(help(&["help", "vars"]).starts_with("usage: postui vars"));
        assert!(help(&["vars", "-h"]).starts_with("usage: postui vars"));
        // A command's help needs none of its required arguments.
        assert!(help(&["init", "--help"]).starts_with("usage: postui init"));
        assert_eq!(help(&["help"]), crate::config::USAGE);
    }

    /// #349: the suite's help has a section on what a compare run leaves
    /// out. It says where the skip lists go and names the headers that are
    /// never compared.
    #[test]
    fn suite_help_says_where_the_skip_lists_go() {
        let usage = help(&["suite", "--help"]);
        assert!(usage.contains("\n\nexclusions from a compare run:\n"), "{usage}");
        let text = usage.split_whitespace().collect::<Vec<_>>().join(" ");
        for part in ["[compare]", "project.toml", "request file", "skip_headers = [", "skip = ["] {
            assert!(text.contains(part), "{part}: {text}");
        }
        let [a, b, c] = postui_core::compare::ALWAYS_SKIPPED;
        assert!(text.contains(&format!("{a}, {b} and {c}")), "{text}");
    }

    /// Every command but `help` has a usage, and only those do; a group's
    /// commands are its first word's.
    #[test]
    fn every_command_has_a_usage() {
        let mut first: Vec<&str> =
            SPECS.iter().map(|s| s.name.split(' ').next().unwrap()).collect();
        first.dedup();
        assert_eq!(first, SUBCOMMANDS[..SUBCOMMANDS.len() - 1]);
        for spec in &SPECS {
            let line = spec.usage.lines().next().unwrap();
            let named = format!("usage: postui {}", spec.name);
            assert!(line == named || line.starts_with(&format!("{named} ")), "{line}");
        }
        for g in &GROUPS {
            for verb in g.verbs {
                assert!(spec(&format!("{} {verb}", g.name)).is_some(), "{} {verb}", g.name);
            }
        }
    }

    #[test]
    fn edit_takes_its_verb_and_options() {
        assert_eq!(
            command(&["edit", "begin", "--note", "add orders", "-p", "api"]),
            Command::EditBegin {
                g: Global { project: Some("api".into()), json: false },
                note: Some("add orders".into()),
            }
        );
        assert_eq!(parsed(&["edit", "begin", "--force"]).unwrap_err(), "unknown option '--force'");
        assert_eq!(
            command(&["edit", "end", "--json"]),
            Command::EditEnd { g: Global { project: None, json: true }, force: false }
        );
        assert_eq!(command(&["edit", "status"]), Command::EditStatus(Global::default()));
        let err = |args: &[&str]| parsed(args).unwrap_err();
        assert_eq!(err(&["edit"]), "edit needs one of: begin, end, status");
        assert_eq!(err(&["edit", "--json"]), "edit needs one of: begin, end, status");
        assert_eq!(err(&["edit", "start"]), "no command 'edit start'");
        assert_eq!(err(&["edit", "status", "--note", "x"]), "unknown option '--note'");
        assert_eq!(err(&["edit", "end", "--force", "--force"]), "--force is given twice");
    }

    /// `skill install`'s `--project` is a place, not `-p`'s project.
    #[test]
    fn skill_takes_its_verb_and_place() {
        assert_eq!(
            command(&["skill", "install"]),
            Command::SkillInstall { into_project: false, force: false, json: false }
        );
        assert_eq!(
            command(&["skill", "install", "--project", "--force", "--json"]),
            Command::SkillInstall { into_project: true, force: true, json: true }
        );
        assert_eq!(command(&["skill", "install", "--user"]), command(&["skill", "install"]));
        assert_eq!(command(&["skill", "show"]), Command::SkillShow);
        let err = |args: &[&str]| parsed(args).unwrap_err();
        assert_eq!(
            err(&["skill", "install", "--user", "--project"]),
            "--user and --project name two places; give one"
        );
        assert_eq!(err(&["skill", "install", "--project", "x"]), "unexpected argument 'x'");
        assert_eq!(err(&["skill", "install", "-p"]), "unknown option '-p'");
        assert_eq!(err(&["skill", "show", "--json"]), "unknown option '--json'");
        assert_eq!(err(&["skill"]), "skill needs one of: install, show");
        assert!(help(&["help", "skill", "install"]).starts_with("usage: postui skill install "));
    }

    #[test]
    fn edit_help_is_the_groups_or_the_verbs() {
        assert!(help(&["edit", "--help"]).starts_with("usage: postui edit begin|end|status"));
        assert!(help(&["help", "edit"]).starts_with("usage: postui edit begin|end|status"));
        assert!(help(&["help", "edit", "end"]).starts_with("usage: postui edit end "));
        assert!(help(&["edit", "begin", "-h"]).starts_with("usage: postui edit begin "));
        assert_eq!(parsed(&["help", "edit", "start"]).unwrap_err(), "no command 'edit start'");
        assert_eq!(parsed(&["help", "edit", "end", "x"]).unwrap_err(), "unexpected argument 'x'");
        let args = |a: &[&str]| a.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(usage_of(&args(&["edit", "end", "--bogus"])), EDIT_END_USAGE);
        assert_eq!(usage_of(&args(&["edit", "start"])), EDIT_USAGE);
        assert_eq!(usage_of(&args(&["show", "x"])), SHOW_USAGE);
    }
}
