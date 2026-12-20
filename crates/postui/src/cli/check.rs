//! `postui check`: every project file parsed and validated, then every
//! request's variables resolved against one environment (spec 2026-10-28
//! §4). It is what an agent runs after editing the TOML by hand, so each
//! finding names its file. Errors are what is wrong in the files: one that
//! won't parse or validate, an invalid name, a `{{name}}` nothing declares,
//! a URL using a value that holds a `{{token}}` (spec 2026-10-30 D1).
//! Everything else is a warning, a missing selection or secret among them
//! (both live in `.postui/`, which a fresh clone doesn't have), and any
//! value written in the files that holds a `{{token}}` (D2).

use super::mask::MASK_MIN_CHARS;
use super::out::{count, fields, rel, table};
use super::read::{displayed, open, pick_env};
use super::{CliError, Global, target};
use indexmap::IndexMap;
use postui_core::model::Compare;
use postui_core::prepare::{self, PrepareError, UnresolvedCause};
use postui_core::project::{self, Project, Skipped};
use postui_core::storage;
use postui_core::varmodel::OptionDecl;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// The status a report with an error ends the run with.
const FOUND_ERRORS: u8 = 1;

/// `postui check`.
#[derive(Serialize)]
pub struct CheckReport {
    ok: bool,
    /// The environment the requests were resolved against.
    environment: Option<String>,
    errors: Vec<Finding>,
    warnings: Vec<Finding>,
    /// What the text's paths are relative to; the JSON's are absolute.
    #[serde(skip)]
    root: PathBuf,
}

/// One thing `check` found, and the file it is in (`None` when it is about
/// no one file).
#[derive(Serialize)]
pub struct Finding {
    file: Option<PathBuf>,
    message: String,
}

impl Finding {
    fn at(file: PathBuf, message: impl Into<String>) -> Self {
        Finding { file: Some(file), message: message.into() }
    }

    fn general(message: String) -> Self {
        Finding { file: None, message }
    }
}

/// Checks the project: a project that won't open is one error on the file
/// that refused it; otherwise every name postui passes over (in
/// `project.toml`, or a file or directory's), every environment, every
/// request file, and every request's variables against
/// `env` (as `vars` picks it). Only a project that isn't one, or an `env`
/// that doesn't exist, is the error rather than a report.
pub fn check(g: &Global, env: Option<&str>) -> Result<CheckReport, CliError> {
    let root = target::resolve(g.project.as_deref())?;
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let (mut project, opened_warnings) = match open(&root) {
        Ok(opened) => opened,
        Err(e) => {
            errors.push(Finding { file: e.file, message: e.message });
            return Ok(CheckReport::new(root, None, errors, warnings));
        }
    };

    // Each name postui passes over is an error on where it is written; the
    // open's warning for it, and the walk's for the files in a skipped
    // directory, would only say it again. A hidden directory's files are
    // passed over without a word, as the directory is.
    let skipped = project.skipped();
    for s in &skipped {
        errors.push(Finding::at(root.join(s.rel()), skipped_message(s)));
    }
    let said = |w: &String| skipped.iter().any(|s| s.warning().as_ref() == Some(w));
    warnings.extend(opened_warnings.into_iter().filter(|w| !said(w)).map(Finding::general));
    let passed_over = |dir: &str| {
        project::is_hidden(dir) || skipped.contains(&Skipped::SpaceDir(dir.to_string()))
    };
    for w in project.listing_warnings() {
        if !w.space_dir().is_some_and(passed_over) {
            let file = w.file.as_ref().map(|f| root.join(f));
            warnings.push(Finding { file, message: w.message.clone() });
        }
    }
    // A folder whose directory name is invalid is shown but never changed,
    // as a request file of such a name is (spec 2026-11-03 create folders);
    // an empty one would otherwise go unsaid. Each is named once, where
    // its own name is invalid.
    for f in project.folders() {
        if !f.own_name_is_valid() {
            errors.push(Finding::at(
                storage::requests_dir(&root).join(&f.path),
                "not a valid folder name (a-z 0-9 - _); postui can't change this folder",
            ));
        }
    }
    errors.extend(skips_not_compiling(&root.join("project.toml"), &project.meta().compare));

    // D2: a value is used as written, so one holding a `{{name}}` is warned
    // of on the file it is written in (spec 2026-10-30, amended after review
    // round 3). `secrets.toml` is the user's, and isn't looked at.
    let model = project.variables();
    let defaults = model.vars.iter().filter_map(|(n, v)| Some((n.clone(), v.default.as_deref()?)));
    warnings.extend(values_holding_tokens(
        &root.join("variables.toml"),
        defaults.chain(option_values(&model.options)),
    ));
    for slug in project.environments().to_vec() {
        let file = project::environment_path(&root, &slug);
        match project.load_environment(&slug) {
            Ok(data) => {
                let values = data.values.iter().map(|(n, v)| (n.clone(), v.as_str()));
                warnings.extend(values_holding_tokens(
                    &file,
                    values.chain(option_values(&data.options)),
                ));
            }
            Err(e) => errors.push(Finding::at(file, reason(e))),
        }
    }

    // A secret too short to mask would show in run and suite output, in
    // whichever environment they run: every environment's is checked, even
    // when the environment asked for fails to load. Only names
    // `variables.toml` declares secret count: an entry it doesn't is never
    // used.
    let model = project.variables();
    for (env_slug, secrets) in project.secrets() {
        for (name, value) in secrets {
            let declared_secret = model.vars.get(name).is_some_and(|v| v.secret);
            // An empty value can't leak, so it isn't warned of.
            if declared_secret && !value.is_empty() && value.chars().count() < MASK_MIN_CHARS {
                warnings.push(Finding::at(
                    root.join(project::SECRETS_TOML),
                    format!(
                        "secret {name} of environment {env_slug} is shorter than \
                         {MASK_MIN_CHARS} characters, so run and suite output can't mask it"
                    ),
                ));
            }
        }
    }

    let mut parsed = Vec::new();
    for space in project.spaces().to_vec() {
        for slug in displayed(&project, &space) {
            let broken =
                project.requests().iter().find(|l| l.slug == slug).and_then(|l| l.broken.clone());
            match broken {
                Some(error) => errors.push(Finding::at(storage::request_path(&root, &slug), error)),
                None => parsed.push(slug),
            }
        }
    }

    let environment = match pick_env(&mut project, env) {
        Ok(slug) => slug,
        // The environment asked for doesn't load; its file's error is
        // already found, and there is nothing to resolve against.
        Err(e) if e.file.is_some() => {
            if !errors.iter().any(|f| f.file == e.file) {
                errors.push(Finding { file: e.file, message: e.message });
            }
            return Ok(CheckReport::new(root, None, errors, warnings));
        }
        Err(e) => return Err(e),
    };
    let ctx = project.prepare_context();
    for slug in parsed {
        let file = storage::request_path(&root, &slug);
        let req = match project.read_request(&slug) {
            Ok(req) => req,
            Err(e) => {
                errors.push(Finding::at(file, reason(e)));
                continue;
            }
        };
        // A filter that doesn't compile still reads, so the TUI opens the
        // request; here it is an error (suite checks spec R5).
        for filter in &req.checks.jq {
            if let Err(e) = postui_core::jq::check(filter) {
                errors.push(Finding::at(
                    file.clone(),
                    format!("[checks] jq filter {filter:?} doesn't compile: {e}"),
                ));
            }
        }
        errors.extend(skips_not_compiling(&file, &req.compare));
        // A disabled row is never used, as `prepare` skips it, and a secret's
        // value is opaque data, never looked into (as `prepare` doesn't). A
        // row the URL uses gets the request's error below too: the two
        // checks are apart by design (the value's warning wherever it is
        // written, the URL's refusal at send time), so each says its own
        // thing.
        let model = project.variables();
        let secret = |name: &str| model.vars.get(name).is_some_and(|v| v.secret);
        let values = req.variables.iter().filter(|(name, e)| e.enabled && !secret(name));
        warnings.extend(values_holding_tokens(
            &file,
            values.map(|(name, e)| (name.clone(), e.value.as_str())),
        ));
        let causes = match prepare::prepare(&req, &ctx) {
            Ok(_) => continue,
            // The URL would go out with a value's braces in it (D1). It is
            // asked first, so the request's other findings (a misspelt name,
            // a missing secret) show once it is fixed: a cost the amendment
            // names, taken so a missing secret can't hide this error.
            Err(e @ PrepareError::ValueHoldsVariable { .. }) => {
                errors.push(Finding::at(file, e.to_string()));
                continue;
            }
            Err(PrepareError::Unresolved(causes)) => causes,
        };
        let (undeclared, rest): (BTreeMap<_, _>, BTreeMap<_, _>) =
            causes.into_iter().partition(|(name, cause)| {
                *cause == UnresolvedCause::Undefined && !declared(&project, name)
            });
        // A name only a disabled request variable gives is switched off,
        // not misspelled.
        let (off, undeclared): (BTreeMap<_, _>, BTreeMap<_, _>) = undeclared
            .into_iter()
            .partition(|(name, _)| req.variables.get(name).is_some_and(|e| !e.enabled));
        if !off.is_empty() {
            let names: Vec<String> = off.keys().map(|n| format!("{{{{{n}}}}}")).collect();
            let verb = if names.len() == 1 { "is" } else { "are" };
            errors.push(Finding::at(
                file.clone(),
                format!("{} {verb} disabled in the request's [variables]", names.join(", ")),
            ));
        }
        if !undeclared.is_empty() {
            let names: Vec<String> = undeclared.keys().map(|n| format!("{{{{{n}}}}}")).collect();
            errors.push(Finding::at(file.clone(), format!("{} not declared", names.join(", "))));
        }
        if !rest.is_empty() {
            warnings.push(Finding::at(file, PrepareError::Unresolved(rest).to_string()));
        }
    }
    Ok(CheckReport::new(root, environment, errors, warnings))
}

/// An error on `file` for each `[compare]` skip entry in it that doesn't
/// compile. Such an entry still reads, as a `[checks]` jq filter that
/// doesn't compile does (compare spec §8.3).
fn skips_not_compiling(file: &Path, compare: &Compare) -> Vec<Finding> {
    let broken = |entry: &String| {
        let e = postui_core::jq::skip_compiles(entry).err()?;
        Some(Finding::at(
            file.to_path_buf(),
            format!("[compare] skip {entry:?} doesn't compile: {e}"),
        ))
    };
    compare.skip.iter().filter_map(broken).collect()
}

/// A warning on `file` for each of `values` (a name, and the value written
/// for it) that holds a `{{name}}`: postui uses a value as written, so its
/// braces would be sent (D2).
fn values_holding_tokens<'a>(
    file: &Path,
    values: impl Iterator<Item = (String, &'a str)>,
) -> Vec<Finding> {
    values
        .filter_map(|(name, value)| {
            let token = postui_core::vars::find_tokens(value).into_iter().next()?.name;
            Some(Finding::at(
                file.to_path_buf(),
                format!(
                    "{name}'s value holds {{{{{token}}}}}, and postui doesn't fill in variables \
                     inside a value"
                ),
            ))
        })
        .collect()
}

/// Each field value of every option in `options` (selector → option →
/// option), named `field (option O of S)`.
fn option_values(
    options: &IndexMap<String, IndexMap<String, OptionDecl>>,
) -> impl Iterator<Item = (String, &str)> {
    options.iter().flat_map(|(selector, options)| {
        options.iter().flat_map(move |(option, decl)| {
            decl.values.iter().map(move |(field, value)| {
                (format!("{field} (option {option} of {selector})"), value.as_str())
            })
        })
    })
}

/// What is wrong with a name postui passes over.
fn skipped_message(s: &Skipped) -> String {
    match s {
        Skipped::ListedSpace(name) => format!("{name:?} is not a valid space name (a-z 0-9 - _)"),
        Skipped::ListedEnvironment(name) => {
            format!("{name:?} is not a valid environment name (a-z 0-9 - _)")
        }
        Skipped::EnvironmentFile(_) => {
            "not a valid environment name (a-z 0-9 - _); postui ignores this file".to_string()
        }
        Skipped::SpaceDir(_) => {
            "not a valid space name (a-z 0-9 - _); postui ignores this directory".to_string()
        }
    }
}

/// Whether `variables.toml` declares `name`, as a variable or a selector's
/// field. An unresolved name it declares lacks a value; one it doesn't is
/// likely a typo.
pub(super) fn declared(project: &Project, name: &str) -> bool {
    let model = project.variables();
    model.vars.contains_key(name)
        || model.selectors.values().any(|s| s.fields.iter().any(|f| f == name))
}

/// What is wrong with a file, without the relative path the finding's
/// `file` already gives.
pub(super) fn reason(e: project::Error) -> String {
    match e {
        project::Error::Parse { error, .. } => error,
        other => other.to_string(),
    }
}

impl CheckReport {
    fn new(
        root: PathBuf,
        environment: Option<String>,
        errors: Vec<Finding>,
        warnings: Vec<Finding>,
    ) -> Self {
        CheckReport { ok: errors.is_empty(), environment, errors, warnings, root }
    }

    /// 1 when an error was found, else 0.
    pub fn status(&self) -> ExitCode {
        if self.ok { ExitCode::SUCCESS } else { ExitCode::from(FOUND_ERRORS) }
    }

    /// The root, each finding as `file: message` (compiler style, the file
    /// relative to the root), then a verdict.
    pub fn text(&self) -> String {
        let mut out = fields(&[
            ("root", self.root.display().to_string()),
            ("environment", self.environment.clone().unwrap_or_else(|| "(none)".to_string())),
        ]);
        for (heading, findings) in [("errors", &self.errors), ("warnings", &self.warnings)] {
            if findings.is_empty() {
                continue;
            }
            let rows: Vec<Vec<String>> = findings
                .iter()
                .map(|f| match &f.file {
                    Some(file) => vec![format!("{}: {}", rel(&self.root, file), f.message)],
                    None => vec![f.message.clone()],
                })
                .collect();
            out.push_str(&format!("\n{heading}\n"));
            out.push_str(&table(&rows));
        }
        let verdict = match (self.errors.len(), self.warnings.len()) {
            (0, 0) => "ok".to_string(),
            (0, w) => format!("ok, {}", count(w, "warning")),
            (e, w) => format!("{}, {}", count(e, "error"), count(w, "warning")),
        };
        out.push_str(&format!("\n{verdict}\n"));
        out
    }
}
