//! The open project: one object that owns every read and write of the
//! project's files, holds the parsed documents, and records its own undo
//! journal. See docs/superpowers/specs/2026-09-05-project-file-access-design.md.
//!
//! `meta` holds the pure helpers over `ProjectMeta`, slugs and display
//! names that the rest of the module builds on; it touches no files.

mod edit_flag;
mod environments;
mod local;
mod meta;
mod migration;
mod project_toml;
mod spaces;
mod suite_picks;
mod undo;
mod varedit_ops;
mod variables;
pub use edit_flag::{EditFlag, ProjectLock, ago, rfc3339};
pub use meta::*;
pub use requests::{HeldDrift, ListingWarning, TreeItem};
pub use suite_picks::{SuitePicks, SuiteSide};
pub use undo::Undone;
pub use varedit_ops::{VarEdit, pasted_option_name};

use crate::disk::{Disk, DiskError, RelPath, Stamp, Ticket};
use crate::journal::{Entry, EntryId, EntryMeta, Journal, Op};
use crate::migrate::MigrationOutcome;
use crate::storage::RequestListing;
use crate::varmodel::{self, EnvData, Resolved, VarModel};
use indexmap::IndexMap;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub type Warning = String;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Disk(#[from] DiskError),
    #[error("{file}: {error}")]
    Parse { file: String, error: String },
    #[error("invalid name: {0}")]
    BadName(String),
    #[error("cannot delete the last space")]
    LastSpace,
    #[error("cannot delete the last environment")]
    LastEnvironment,
    #[error("already exists: {0}")]
    AlreadyExists(String),
    #[error("not found: {0}")]
    NotFound(String),
    /// The state on disk doesn't allow the change, in words for the user:
    /// an undo or redo whose target no longer looks as expected, a folder
    /// move onto a name already on disk that shows no folder, or a
    /// reorder in a directory with no `project.toml`.
    #[error("{0}")]
    Conflict(String),
    /// A variable edit refused by `varedit` or validation (never carries
    /// a secret value).
    #[error("{0}")]
    Edit(String),
    #[error("no migration is pending")]
    NothingPending,
}

impl From<meta::ProjectError> for Error {
    fn from(e: meta::ProjectError) -> Self {
        match e {
            meta::ProjectError::BadName(n) => Error::BadName(n),
            meta::ProjectError::LastSpace => Error::LastSpace,
            meta::ProjectError::AlreadyExists(n) => Error::AlreadyExists(n),
            meta::ProjectError::NotFound(n) => Error::NotFound(n),
            other => Error::Edit(other.to_string()),
        }
    }
}

/// Why a project refused to open: a file the app would later write back
/// exists but could not be read or parsed. Opening anyway would mean
/// running on defaults and writing them over the user's file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenError {
    pub root: PathBuf,
    /// Relative to `root`. Empty when the failure names no single file
    /// (`Project::init`'s seeding, which creates several) — the `Display`
    /// then omits it rather than emitting a bare `": "`.
    pub file: String,
    pub error: String,
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.file.is_empty() {
            write!(f, "{}", self.error)
        } else {
            write!(f, "{}: {}", self.file, self.error)
        }
    }
}

/// The per-project, machine-owned state from `state.toml`, plus
/// the pane sizes from `layout.toml`. Data only; `Project`
/// persists it (Task 6).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Local {
    pub active_space: String,
    pub space_open: IndexMap<String, String>,
    pub expanded: BTreeSet<String>,
    pub selections: IndexMap<String, IndexMap<String, String>>,
    pub shared_selections: IndexMap<String, String>,
    /// The pane sizes, as `layout.toml` holds them. They live in that
    /// unjournaled file, so undo never restores them (spec P3a, P3b).
    pub layout: LayoutState,
    /// The request the editor has open, as last told to the project.
    pub open_request: Option<String>,
}

impl std::fmt::Debug for Project {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Project").field("root", &self.root()).finish_non_exhaustive()
    }
}

pub struct Project {
    disk: Disk,
    meta: ProjectMeta,
    model: VarModel,
    environments: Vec<String>,
    active_env: Option<String>,
    env_data: EnvData,
    secrets: IndexMap<String, IndexMap<String, String>>,
    resolved: Resolved,
    spaces: Vec<String>,
    /// `project.toml` entries that are not valid space names, joined;
    /// re-derived by every `refresh_spaces`.
    spaces_warning: Option<String>,
    /// `project.toml` entries that are not valid environment names,
    /// joined; re-derived by every `refresh_environments`.
    environments_warning: Option<String>,
    listing: Vec<RequestListing>,
    /// Every folder (spec 2026-11-03 create folders F1), walked with
    /// `listing`.
    folder_listing: Vec<crate::storage::FolderListing>,
    listing_warnings: Vec<ListingWarning>,
    /// Requests loaded on demand, held while open (Task 7).
    open_requests: IndexMap<String, Held>,
    local: Local,
    journal: Journal,
    /// The ops of the transaction in progress; `None` outside one.
    recording: Option<Vec<Op>>,
    pending_migration: Option<MigrationOutcome>,
    migration_declined: bool,
    /// Set by `invalidate_stamps`; forces the next `poll` to reload even
    /// though no watched stamp actually differs.
    force_reload: bool,
}

/// A request held open in the editor, plus the stamp its file had when the
/// editor's buffer was last seeded from disk (by `open_request` or
/// `save_request`). `held_request_drift` compares that seed stamp against a
/// fresh one to tell whether the file moved outside the app since.
///
/// The stamp is mtime + length ([`Stamp`]), deliberately cheap: one stat,
/// no read. The cost is two known blind spots. On a coarse-mtime
/// filesystem (HFS+, exFAT, some network mounts), or when `mtime` is
/// unavailable, an outside write of the same length in the same tick as
/// our own open or save is invisible — that save overwrites it silently.
/// The other way round, a byte-identical rewrite (a git checkout, a
/// formatter, `touch`) raises a "changed outside the app" confirm with
/// nothing behind it. A content hash kept beside the stamp would close
/// both; it is deliberately deferred — the extra confirm is harmless, and
/// the missed write needs a same-length edit inside one mtime tick.
pub(crate) struct Held {
    req: crate::model::HttpRequest,
    stamp: Stamp,
}

/// A snapshot of every in-memory document `Project` holds, for restoring
/// memory when a transaction's disk ops must be rolled back. See
/// [`Project::snapshot`] / [`Project::restore`].
struct Memory {
    meta: ProjectMeta,
    model: VarModel,
    environments: Vec<String>,
    active_env: Option<String>,
    env_data: EnvData,
    secrets: IndexMap<String, IndexMap<String, String>>,
    resolved: Resolved,
    spaces: Vec<String>,
    spaces_warning: Option<String>,
    environments_warning: Option<String>,
    local: Local,
    /// Slugs held in `open_requests` with their seed stamp (bodies are
    /// re-read by `reload_held_requests`, not snapshotted here).
    open_request_stamps: Vec<(String, Stamp)>,
}

pub(crate) const PROJECT_TOML: &str = "project.toml";
pub(crate) const VARIABLES_TOML: &str = "variables.toml";
pub(crate) const ENVIRONMENTS_DIR: &str = "environments";
pub(crate) const REQUESTS_DIR: &str = "requests";
/// A path in the local folder, `local_path!("x")` = `".postui/x"`: the
/// folder's name is written once, here, and every path below is built
/// from it, so the code, the messages and the tests follow a rename.
macro_rules! local_path {
    () => {
        ".postui"
    };
    ($file:literal) => {
        concat!(local_path!(), "/", $file)
    };
}

/// The local folder: the user's own files (state, layout, secrets and the
/// trash), never shared. Named for postui rather than something generic
/// like `.local`, so a project in a repository root can't meet a folder
/// another tool made: one without its `.gitignore` is postui's own,
/// opted in to git on purpose (task #143). Nothing reads an older build's
/// `.local/`: this is the first release (the user, 2026-10-26: "There is
/// no migration needed. We are working on the first release.").
pub const LOCAL_DIR: &str = local_path!();
pub const STATE_TOML: &str = local_path!("state.toml");
pub const LAYOUT_TOML: &str = local_path!("layout.toml");
pub const SECRETS_TOML: &str = local_path!("secrets.toml");
/// Where `Disk::trash` puts deleted files until the project next opens.
pub const TRASH_DIR: &str = local_path!("trash");
/// The edit flag and the lock a TUI holds on the project it has open
/// (`edit_flag.rs`).
pub const EDITING_TOML: &str = local_path!("editing.toml");
pub const TUI_LOCK: &str = local_path!("tui.lock");
/// What `postui suite -i` last ran with (`suite_picks.rs`).
pub const SUITE_TOML: &str = local_path!("suite.toml");

pub(crate) fn rel(s: &str) -> Result<RelPath, Error> {
    Ok(RelPath::new(s)?)
}

pub(crate) fn request_rel(slug: &str) -> Result<RelPath, Error> {
    crate::storage::validate_slug(slug).map_err(|e| Error::BadName(e.to_string()))?;
    rel(&format!("{REQUESTS_DIR}/{slug}.toml"))
}

pub(crate) fn space_rel(space: &str) -> Result<RelPath, Error> {
    if !meta::valid_space_name(space) {
        return Err(Error::BadName(space.to_string()));
    }
    rel(&format!("{REQUESTS_DIR}/{space}"))
}

pub(crate) fn env_rel(env: &str) -> Result<RelPath, Error> {
    if env.contains('/') || crate::storage::validate_slug(env).is_err() {
        return Err(Error::BadName(env.to_string()));
    }
    rel(&format!("{ENVIRONMENTS_DIR}/{env}.toml"))
}

/// Whether a file or directory's `name` is hidden (it starts with `.`: an
/// editor's lock file, macOS's `._` twin, a dot-dir). postui passes over
/// it like an invalid name, but it is no one's mistake, so it is never
/// [`Skipped`].
pub fn is_hidden(name: &str) -> bool {
    name.starts_with('.')
}

/// A name postui leaves out because it can't be a space's or an
/// environment's (a-z 0-9 - _), as the listing that skips it found it. A
/// hidden file or directory ([`is_hidden`]) is not one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Skipped {
    /// An entry of `project.toml`'s `spaces`.
    ListedSpace(String),
    /// An entry of `project.toml`'s `environments`.
    ListedEnvironment(String),
    /// A file under `environments/`, by its file name.
    EnvironmentFile(String),
    /// A directory under `requests/`, by its name.
    SpaceDir(String),
}

impl Skipped {
    /// The file it is in (a listed name), or the file or directory it is,
    /// relative to the root.
    pub fn rel(&self) -> String {
        match self {
            Skipped::ListedSpace(_) | Skipped::ListedEnvironment(_) => PROJECT_TOML.to_string(),
            Skipped::EnvironmentFile(file) => format!("{ENVIRONMENTS_DIR}/{file}"),
            Skipped::SpaceDir(dir) => format!("{REQUESTS_DIR}/{dir}"),
        }
    }

    /// The warning opening the project gives for it: one for a listed
    /// name; none for a file or directory, which are passed over quietly.
    pub fn warning(&self) -> Option<Warning> {
        let (name, kind) = match self {
            Skipped::ListedSpace(name) => (name, "space"),
            Skipped::ListedEnvironment(name) => (name, "environment"),
            Skipped::EnvironmentFile(_) | Skipped::SpaceDir(_) => return None,
        };
        Some(format!(
            "project.toml lists {name:?}, which is not a valid {kind} name ({kind} names are a-z 0-9 - _)"
        ))
    }
}

/// The `list_spaces` warnings as one line, or `None` when there are
/// none: what `spaces_warning` reports.
fn join_warnings(warnings: &[Warning]) -> Option<String> {
    (!warnings.is_empty()).then(|| warnings.join("; "))
}

fn parse_err(file: &str) -> impl Fn(&dyn std::fmt::Display) -> Error + '_ {
    move |e| Error::Parse { file: file.to_string(), error: e.to_string() }
}

/// The request file's TOML `text` with its root `name` key set to `name`
/// (`None` removes it), every other byte as it is. A name that replaces
/// another takes the old value's place; a new key goes first (after a
/// leading byte order mark), where a request's save puts it, on a line
/// ending in `\n`; a removed key takes its own line with it, but for a
/// comment after the value, which stays on that line.
///
/// The value written is toml_edit's quoting of the name, so a name that
/// was hand-quoted another way (`'Ping'`) comes back as `"Ping"`: the same
/// name in other quotes.
fn toml_with_name(text: &str, name: Option<&str>) -> Result<String, toml_edit::TomlError> {
    let doc = toml_edit::Document::parse(text)?;
    let new = name.map(|n| toml_edit::Value::from(n).to_string());
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let bom = &text[..text.len() - body.len()];
    let Some((key, value)) = doc.as_table().get_key_value("name") else {
        return Ok(match new {
            Some(v) => format!("{bom}name = {v}\n{body}"),
            None => text.to_string(),
        });
    };
    let key = key.span().expect("a parsed document has spans");
    let value = value.span().expect("a parsed document has spans");
    Ok(match new {
        Some(v) => format!("{}{v}{}", &text[..value.start], &text[value.end..]),
        None => {
            let start = text[..key.start].rfind('\n').map_or(bom.len(), |i| i + 1);
            let line_end = text[value.end..].find('\n').map_or(text.len(), |i| value.end + i + 1);
            let rest = &text[value.end..line_end];
            let end =
                if rest.trim().is_empty() { line_end } else { line_end - rest.trim_start().len() };
            format!("{}{}", &text[..start], &text[end..])
        }
    })
}

impl Project {
    pub fn is_project(root: &Path) -> bool {
        root.join(PROJECT_TOML).is_file()
    }

    /// The `Disk` for a project rooted at `root`: every one that writes is
    /// built here, so the rules for the project's own files hold whichever
    /// path writes them.
    fn disk_for(root: PathBuf) -> Disk {
        let mut disk = Disk::new(root);
        // The one file whose mode is not the umask's business: secrets
        // land owner-only however the project directory is shared.
        disk.mark_private(RelPath::new(SECRETS_TOML).expect("constant path"));
        // The local folder keeps itself out of git, wherever the project
        // sits (a repository root whose own `.gitignore` never mentions
        // it): the write that creates it puts a `.gitignore` of `*` in it
        // (task #143).
        disk.ignore_when_created(RelPath::new(LOCAL_DIR).expect("constant path"));
        // Deletes move into the local folder's trash, so undo is a rename
        // back; it is emptied when the project opens.
        disk.trash_in(RelPath::new(TRASH_DIR).expect("constant path"));
        disk
    }

    /// The name to show for a project that is *not* open — the Projects
    /// chooser's row labels. Reads `<root>/project.toml` through a
    /// throwaway [`Disk`] (`peek`: no stamp recorded, nothing written)
    /// and parses it with the same deserialiser [`Self::open`] uses. A
    /// missing, unreadable or unparsable file falls back to the default
    /// meta, so a broken project still lists under its directory name
    /// rather than dropping out of the chooser — and, unlike `open`, this
    /// never refuses: it only ever labels a row.
    pub fn peek_display_name(root: &Path) -> String {
        // A plain `Disk`, not `disk_for`'s: a peek writes nothing and
        // trashes nothing, so none of the project's write rules can apply.
        let disk = Disk::new(root.to_path_buf());
        let meta = RelPath::new(PROJECT_TOML)
            .ok()
            .and_then(|rel| disk.peek(&rel).ok())
            .flatten()
            .and_then(|text| toml::from_str::<ProjectMeta>(&text).ok())
            .unwrap_or_default();
        meta::display_name(root, &meta)
    }

    pub fn root(&self) -> &Path {
        self.disk.root()
    }

    pub fn display_name(&self) -> String {
        meta::display_name(self.root(), &self.meta)
    }

    /// The `name` the project shows, when it has one ([`meta::given_name`]).
    pub fn given_name(&self) -> Option<&str> {
        meta::given_name(&self.meta)
    }

    /// The name the project shows with no `name` set ([`meta::folder_name`]).
    pub fn folder_name(&self) -> String {
        meta::folder_name(self.root())
    }

    pub fn meta(&self) -> &ProjectMeta {
        &self.meta
    }

    pub fn variables(&self) -> &VarModel {
        &self.model
    }

    pub fn environments(&self) -> &[String] {
        &self.environments
    }

    pub fn active_env(&self) -> Option<&str> {
        self.active_env.as_deref()
    }

    pub fn env_data(&self) -> &EnvData {
        &self.env_data
    }

    pub fn secrets(&self) -> &IndexMap<String, IndexMap<String, String>> {
        &self.secrets
    }

    pub fn resolved(&self) -> &Resolved {
        &self.resolved
    }

    pub fn spaces(&self) -> &[String] {
        &self.spaces
    }

    /// `project.toml` entries that are not valid space names, joined; the
    /// app toasts it once per change.
    pub fn spaces_warning(&self) -> Option<&str> {
        self.spaces_warning.as_deref()
    }

    /// `project.toml` entries that are not valid environment names,
    /// joined; the app toasts it once per change.
    pub fn environments_warning(&self) -> Option<&str> {
        self.environments_warning.as_deref()
    }

    pub fn space_name(&self, slug: &str) -> String {
        meta::space_display(&self.meta, slug)
    }

    pub fn env_name(&self, slug: &str) -> String {
        meta::env_display(&self.meta, slug)
    }

    pub fn env_tls(&self) -> Option<TlsPolicy> {
        self.active_env.as_deref().and_then(|slug| meta::env_tls(&self.meta, slug))
    }

    pub fn prepare_context(&self) -> crate::prepare::PrepareContext {
        crate::prepare::PrepareContext {
            vars: self.resolved.values.clone(),
            default_headers: self.meta.default_headers.clone(),
            meta: self.resolved.meta.clone(),
            tls_override: self.env_tls(),
        }
    }

    pub fn local(&self) -> &Local {
        &self.local
    }

    pub fn journal_len(&self) -> usize {
        self.journal.len()
    }

    pub fn can_undo(&self) -> bool {
        self.journal.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.journal.can_redo()
    }

    /// The entry `undo` would replay next: its id and label.
    pub fn last_entry(&self) -> Option<(EntryId, &str)> {
        self.journal.peek_undo().map(|e| (e.id, e.label.as_str()))
    }

    /// The entry `redo` would replay next.
    pub fn next_redo(&self) -> Option<EntryId> {
        self.journal.peek_redo().map(|e| e.id)
    }

    /// The key selections and secrets are stored under for the active
    /// environment: the empty string when none is active.
    pub(crate) fn env_key(&self) -> String {
        self.active_env.clone().unwrap_or_default()
    }

    /// Recomputes `resolved` from the model, the active env's data, its
    /// selections (shared picks win) and its secrets.
    pub(crate) fn refresh_resolved(&mut self) {
        let key = self.env_key();
        let empty = IndexMap::new();
        let mut selections = self.local.selections.get(&key).cloned().unwrap_or_default();
        for (name, option) in &self.local.shared_selections {
            selections.insert(name.clone(), option.clone());
        }
        let secrets = self.secrets.get(&key).unwrap_or(&empty);
        self.resolved = varmodel::resolve_env(&self.model, &self.env_data, &selections, secrets);
    }

    // ----- transaction and the journaled primitives -----

    /// A snapshot of every in-memory document, taken before the outermost
    /// transaction runs so a failed transaction can restore memory to
    /// match the disk ops its rollback already reversed.
    fn snapshot(&self) -> Memory {
        Memory {
            meta: self.meta.clone(),
            model: self.model.clone(),
            environments: self.environments.clone(),
            active_env: self.active_env.clone(),
            env_data: self.env_data.clone(),
            secrets: self.secrets.clone(),
            resolved: self.resolved.clone(),
            spaces: self.spaces.clone(),
            spaces_warning: self.spaces_warning.clone(),
            environments_warning: self.environments_warning.clone(),
            local: self.local.clone(),
            open_request_stamps: self
                .open_requests
                .iter()
                .map(|(k, h)| (k.clone(), h.stamp))
                .collect(),
        }
    }

    fn restore(&mut self, m: Memory) {
        self.meta = m.meta;
        self.model = m.model;
        self.environments = m.environments;
        self.active_env = m.active_env;
        self.env_data = m.env_data;
        self.secrets = m.secrets;
        self.resolved = m.resolved;
        self.spaces = m.spaces;
        self.spaces_warning = m.spaces_warning;
        self.environments_warning = m.environments_warning;
        self.local = m.local;
        self.open_requests = m
            .open_request_stamps
            .into_iter()
            .map(|(k, stamp)| (k, Held { req: crate::model::HttpRequest::default(), stamp }))
            .collect();
    }

    /// Re-reads every key of `open_requests` from disk. Extracted so both
    /// `reload_all` and a failed transaction's rollback can use it: the
    /// listing and every held request are not part of [`Memory`] (they can
    /// be large), so both are re-derived from disk instead of snapshotted.
    ///
    /// An entry is NEVER dropped, whatever the re-read finds: a file that
    /// vanished or no longer parses keeps its last-good body and, above
    /// all, its seed stamp — that stamp is what
    /// [`Project::held_request_drift`] compares, and dropping the entry
    /// would make the drift check answer "clean" for exactly the two cases
    /// it exists for, for the rest of the session.
    pub(crate) fn reload_held_requests(&mut self) {
        let held: Vec<String> = self.open_requests.keys().cloned().collect();
        for slug in held {
            // Only the body is refreshed; the seed stamp taken by
            // `open_request`/`save_request` stays, because the editor's own
            // buffer was not re-seeded by this reload — the file is still
            // "moved since the editor last saw it".
            if let Ok(Some(text)) = request_rel(&slug).and_then(|p| Ok(self.disk.read(&p)?))
                && let Ok(req) = crate::model::HttpRequest::from_toml_str(&text)
            {
                self.open_requests[&slug].req = req;
            }
        }
    }

    /// Runs `f` as one undo entry. Every primitive `f` calls records its
    /// inverse; on `Ok` the ops become one journal entry labelled `label`
    /// (carrying `merge` when given, for a keyboard-reorder burst); on
    /// `Err` the ops done so far are reversed (best effort), the
    /// in-memory documents are restored to their pre-transaction
    /// snapshot, and nothing is recorded. Nested calls join the outer
    /// transaction (no snapshot, no separate entry).
    fn run_transaction<T>(
        &mut self,
        label: &str,
        meta: EntryMeta,
        merge: Option<crate::journal::MergeKey>,
        f: impl FnOnce(&mut Project) -> Result<T, Error>,
    ) -> Result<T, Error> {
        if self.recording.is_some() {
            return f(self);
        }
        // `state.toml` is rewritten outside the journal on every UI
        // change (`persist_local`), so a journaled op below must never
        // record the file as *absent*: its undo would delete the file (and
        // with it the pre-op local memory), and the app's next unjournaled
        // `persist_local` would put it back where the redo's preflight
        // expects nothing (`Conflict("... already exists")`). Materialise
        // it from the pre-op memory first, so any `persist_local_journaled`
        // below records real `before` bytes instead of `None`. A write
        // failure here is ignored rather than aborting the transaction:
        // whatever op below actually needs the write (if any) will hit the
        // same failure through its own journaled write and roll the
        // transaction back the normal way; this call has nothing else to
        // report that the real write wouldn't.
        if let Ok(path) = rel(STATE_TOML)
            && !self.disk.exists(&path)
        {
            let _ = self.persist_local();
        }
        let snapshot = self.snapshot();
        self.recording = Some(Vec::new());
        let result = f(self);
        let ops = self.recording.take().unwrap_or_default();
        match result {
            Ok(v) => {
                if !ops.is_empty() {
                    self.journal.push(Entry {
                        id: EntryId(0),
                        label: label.to_string(),
                        ops,
                        meta,
                        merge: merge.map(|k| (k, std::time::Instant::now())),
                    });
                }
                Ok(v)
            }
            Err(e) => {
                // Best-effort rollback: if any reversal itself fails, disk
                // and the about-to-be-restored memory snapshot may now
                // disagree with each other. Force the next `poll` to
                // re-sync memory from whatever disk actually holds rather
                // than let it silently drift.
                let mut reversal_failed = false;
                for op in ops.iter().rev() {
                    if self.apply_inverse_unrecorded(op).is_err() {
                        reversal_failed = true;
                    }
                }
                self.restore(snapshot);
                // The listing and every held request are not part of the
                // snapshot (they can be large); re-derive them from disk,
                // which the rollback above has already put back to its
                // pre-transaction state.
                self.relist();
                self.reload_held_requests();
                // A write under `environments/` and its reversal change the
                // directory's stamp; listing it records the new one (#289).
                self.refresh_environments();
                if reversal_failed {
                    self.force_reload = true;
                }
                Err(e)
            }
        }
    }

    /// Runs `f` as one undo entry. See [`Self::run_transaction`].
    pub(crate) fn transaction<T>(
        &mut self,
        label: &str,
        meta: EntryMeta,
        f: impl FnOnce(&mut Project) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.run_transaction(label, meta, None, f)
    }

    /// `transaction` for a keyboard reorder: the entry carries a merge key
    /// so a burst folds into one step.
    pub(crate) fn transaction_merging<T>(
        &mut self,
        label: &str,
        key: crate::journal::MergeKey,
        f: impl FnOnce(&mut Project) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.run_transaction(label, EntryMeta::default(), Some(key), f)
    }

    pub(super) fn record(&mut self, op: Op) {
        if let Some(r) = &mut self.recording {
            r.push(op);
        }
    }

    /// Reverses one op without recording anything (rollback of a failed
    /// transaction). Task 11's `apply_inverse` is the recording twin.
    fn apply_inverse_unrecorded(&mut self, op: &Op) -> Result<(), Error> {
        match op {
            Op::Renamed { from, to } => {
                self.disk.rename(to, from)?;
            }
            Op::Created { path } => {
                if self.disk.is_dir(path) {
                    self.disk.remove_dir_all(path)?
                } else {
                    self.disk.remove(path)?
                }
            }
            Op::Trashed { ticket } => self.disk.restore(ticket)?,
            Op::Restored { ticket } => self.disk.retrash(ticket)?,
            Op::Text { path, before, .. } => match before {
                Some(t) => self.disk.write(path, t)?,
                None => self.disk.remove(path)?,
            },
            // An op a replay recorded holds the step's names (`apply_inverse`
            // in undo.rs), so its rollback sets the step's name, not one
            // the file was given since.
            Op::Named { path, before, .. } => {
                self.set_name(path, before.as_deref())?;
            }
        }
        Ok(())
    }

    /// Sets `name` in the request file at `path` (`None` removes the key),
    /// the rest of its text as it is ([`toml_with_name`]), writing only
    /// when the name differs. Answers the name it replaced when it wrote,
    /// and `None` when it did not: the file is absent, does not parse as a
    /// request (left as it is), or already holds `name`. Records nothing:
    /// the caller records [`Op::Named`].
    pub(crate) fn set_name(
        &mut self,
        path: &RelPath,
        name: Option<&str>,
    ) -> Result<Option<Option<String>>, Error> {
        let Some(text) = self.disk.read(path)? else { return Ok(None) };
        let Ok(req) = crate::model::HttpRequest::from_toml_str(&text) else { return Ok(None) };
        if req.name.as_deref() == name {
            return Ok(None);
        }
        let Ok(after) = toml_with_name(&text, name) else { return Ok(None) };
        self.disk.write(path, &after)?;
        Ok(Some(req.name))
    }

    /// Reads the current text (for the op's `before`) and writes `after`
    /// (`None` removes). The only way a document's text changes.
    ///
    /// Outside a transaction no entry holds the write, so the journal
    /// follows it ([`Journal::follow`]): an undo or redo compares the file
    /// with the text its entry left (`preflight`, #283), and this write is
    /// the app's own.
    pub(crate) fn fs_write_text(
        &mut self,
        path: &RelPath,
        after: Option<&str>,
    ) -> Result<(), Error> {
        let before = self.disk.read(path)?;
        if before.as_deref() == after {
            return Ok(());
        }
        match after {
            Some(t) => {
                if before.is_none() {
                    self.fs_make_parents(path)?;
                }
                self.disk.write(path, t)?
            }
            None => self.disk.remove(path)?,
        }
        let op = Op::Text { path: path.clone(), before, after: after.map(str::to_string) };
        if self.recording.is_none() {
            self.journal.follow(&op);
        }
        self.record(op);
        Ok(())
    }

    pub(crate) fn fs_rename(&mut self, from: &RelPath, to: &RelPath) -> Result<(), Error> {
        self.fs_make_parents(to)?;
        self.disk.rename(from, to)?;
        self.record(Op::Renamed { from: from.clone(), to: to.clone() });
        Ok(())
    }

    /// Makes each directory above `path` that is missing, outside in, each
    /// journaled, before an op writes at `path`. `Disk` makes missing
    /// parents itself (its backstop for `.postui/` and the trash), and a
    /// parent made there is one undo never hears of: a space listed in
    /// `project.toml` whose directory git didn't keep, made by a create
    /// or a move into it, stayed after undo (spec 2026-11-03 create
    /// folders F5, the user's "undo restores exactly"). Every journaled
    /// write goes through here, so no op has to know which parents it
    /// makes.
    ///
    /// Only below `requests/`: the spaces and folders are what an op makes
    /// there. Everything else stays with `Disk`'s backstop as before, above
    /// all `.postui/` (the lock, the trash, secrets and state), which an
    /// undo must never take back (spec §3: "directories the journal must
    /// not own"; review round 7).
    fn fs_make_parents(&mut self, path: &RelPath) -> Result<(), Error> {
        let full = path.as_str().to_string();
        if !full.starts_with(&format!("{REQUESTS_DIR}/")) {
            return Ok(());
        }
        // `requests/` itself is left to `Disk` too: only the spaces and
        // folders below it are an op's to make and take back.
        for (i, _) in full.match_indices('/').skip(1) {
            let dir = rel(&full[..i])?;
            if !self.disk.is_dir(&dir) {
                self.disk.create_dir(&dir)?;
                self.record(Op::Created { path: dir });
            }
        }
        Ok(())
    }

    /// Creates a directory that did not exist. Records nothing when it
    /// already did (nothing to undo).
    pub(crate) fn fs_create_dir(&mut self, path: &RelPath) -> Result<(), Error> {
        if self.disk.is_dir(path) {
            return Ok(());
        }
        self.fs_make_parents(path)?;
        self.disk.create_dir(path)?;
        self.record(Op::Created { path: path.clone() });
        Ok(())
    }

    /// Creates a file that must not exist (`AlreadyExists` otherwise).
    pub(crate) fn fs_create_file(&mut self, path: &RelPath, text: &str) -> Result<(), Error> {
        self.fs_make_parents(path)?;
        self.disk.write_new(path, text)?;
        self.record(Op::Created { path: path.clone() });
        Ok(())
    }

    pub(crate) fn fs_trash(&mut self, path: &RelPath) -> Result<Ticket, Error> {
        let t = self.disk.trash(path)?;
        self.record(Op::Trashed { ticket: t.clone() });
        Ok(t)
    }

    pub(crate) fn fs_restore(&mut self, t: &Ticket) -> Result<(), Error> {
        self.disk.restore(t)?;
        self.record(Op::Restored { ticket: t.clone() });
        Ok(())
    }

    pub(crate) fn fs_retrash(&mut self, t: &Ticket) -> Result<(), Error> {
        self.disk.retrash(t)?;
        self.record(Op::Trashed { ticket: t.clone() });
        Ok(())
    }

    /// Rewrites `project.toml` through `f`, preserving comments and
    /// everything `f` does not touch, journaled as a text op, and reloads
    /// `meta`. A `project.toml` that will not parse is an error, never an
    /// empty document. When `f` leaves the printed document as it was, the
    /// file is not written, so an edit that changes nothing leaves the
    /// file's bytes as they were and makes no `project.toml` where there
    /// was none.
    pub(crate) fn edit_project_toml(
        &mut self,
        f: impl FnOnce(&mut toml_edit::DocumentMut),
    ) -> Result<(), Error> {
        let path = rel(PROJECT_TOML)?;
        let text = self.disk.read(&path)?.unwrap_or_default();
        let mut doc: toml_edit::DocumentMut =
            text.parse().map_err(|e: toml_edit::TomlError| parse_err(PROJECT_TOML)(&e))?;
        // The printed document, not the text read: printing can differ
        // from that text (a byte-order mark, CRLF, no final newline).
        let before = doc.to_string();
        f(&mut doc);
        let new_text = doc.to_string();
        // Validate before writing: a rejected edit must leave the file and
        // `self.meta` untouched, not a document `ProjectMeta` can't parse.
        let parsed: ProjectMeta =
            toml::from_str(&new_text).map_err(|e| parse_err(PROJECT_TOML)(&e))?;
        if new_text != before {
            self.fs_write_text(&path, Some(&new_text))?;
        }
        self.meta = parsed;
        Ok(())
    }

    /// The files `changed_on_disk` checks by stamp: `project.toml`,
    /// `variables.toml`, `environments/` and the active env file. The
    /// spaces under `requests/` are compared, not stamped
    /// ([`Self::changed_on_disk`]). `Disk::list` still records a stamp for
    /// `requests/`, as for every directory it lists; nothing reads it.
    fn watched(&self) -> Vec<RelPath> {
        let mut out = vec![
            RelPath::new(PROJECT_TOML).expect("constant"),
            RelPath::new(VARIABLES_TOML).expect("constant"),
            RelPath::new(ENVIRONMENTS_DIR).expect("constant"),
        ];
        if let Some(env) = &self.active_env
            && let Ok(p) = env_rel(env)
        {
            out.push(p);
        }
        out
    }

    /// Records the watched files' stamps (what `open`'s reads did for
    /// the ones it read; directories need an explicit list).
    fn stamp_watched(&mut self) {
        for path in self.watched() {
            if self.disk.is_dir(&path) {
                let _ = self.disk.list(&path);
            } else {
                let _ = self.disk.read(&path);
            }
        }
    }

    /// Forces the next `poll` to reload.
    pub fn invalidate_stamps(&mut self) {
        self.disk.forget_stamps();
        // A cleared table compares as "unchanged"; mark one watched path
        // as never seen by recording a stamp that cannot match.
        self.force_reload = true;
    }

    /// Whether the next `poll` will re-read: a watched file changed on
    /// disk since it was last read, the spaces `requests/` gives now
    /// differ from the ones shown, or `invalidate_stamps` forced it.
    ///
    /// The spaces are compared rather than stamped because a stamp of
    /// `requests/` cannot tell the app's own changes there (a request
    /// op's space directory, a rollback) from an outside one (#262). The
    /// cost: the directory of a space `project.toml` lists, made, removed
    /// or replaced by hand (a checkout, a pull), changes no space, so its
    /// requests wait for the next relist, as a request file added or
    /// removed by hand inside a space does.
    pub fn changed_on_disk(&self) -> bool {
        self.force_reload
            || self.watched().iter().any(|p| self.disk.changed(p))
            || self.spaces_differ()
    }

    /// Whether listing the spaces now gives other spaces, or another
    /// spaces warning, than `self.spaces` and `self.spaces_warning`.
    fn spaces_differ(&self) -> bool {
        let (spaces, warnings) = Self::list_spaces(&self.disk, &self.meta);
        spaces != self.spaces || join_warnings(&warnings) != self.spaces_warning
    }

    /// The on-demand reload: silent, mtime-gated, keeps what fails to
    /// parse. Returns whether anything was re-read.
    pub fn poll(&mut self) -> (bool, Vec<Warning>) {
        if !self.changed_on_disk() {
            return (false, Vec::new());
        }
        self.force_reload = false;
        let warnings = self.reload_documents();
        self.relist();
        // An outside edit to a request the editor holds open must reach
        // the editor too, not just the listing.
        self.reload_held_requests();
        (true, warnings)
    }

    /// Re-reads meta, variables, environments, spaces, secrets and the
    /// active env. A file that fails to parse keeps its previous value
    /// with a warning. Selections are pruned; stamps re-recorded.
    fn reload_documents(&mut self) -> Vec<Warning> {
        let mut warnings = Vec::new();
        match self.disk.read(&RelPath::new(PROJECT_TOML).expect("constant")) {
            Ok(text) => match toml::from_str::<ProjectMeta>(&text.unwrap_or_default()) {
                Ok(meta) => self.meta = meta,
                Err(e) => warnings.push(format!("could not read project.toml: {e}")),
            },
            Err(e) => warnings.push(format!("could not read project.toml: {e}")),
        }
        let (legacy_vars, pending, w) = migration::probe(&mut self.disk);
        warnings.extend(w);
        self.pending_migration = if self.migration_declined { None } else { pending };
        if legacy_vars {
            self.model = VarModel::default();
            self.env_data = EnvData::default();
        } else {
            match self.disk.read(&RelPath::new(VARIABLES_TOML).expect("constant")) {
                Ok(text) => match varmodel::parse_variables(&text.unwrap_or_default()) {
                    Ok(model) => self.model = model,
                    Err(e) => warnings.push(format!("could not read variables.toml: {e}")),
                },
                Err(e) => warnings.push(format!("could not read variables.toml: {e}")),
            }
        }
        self.refresh_environments();
        if let Some(w) = self.refresh_spaces() {
            warnings.push(w);
        }
        match self.disk.read(&RelPath::new(SECRETS_TOML).expect("constant")) {
            Ok(text) => match toml::from_str(&text.unwrap_or_default()) {
                Ok(secrets) => self.secrets = secrets,
                Err(e) => warnings.push(format!("could not read secrets: {e}")),
            },
            Err(e) => warnings.push(format!("could not read secrets: {e}")),
        }
        if let Some(env) = self.active_env.clone() {
            if !self.environments.contains(&env) {
                warnings.push(format!("active environment {env:?} no longer exists"));
                self.active_env = None;
                self.env_data = EnvData::default();
            } else if !legacy_vars {
                match self.load_environment(&env) {
                    Ok(data) => self.env_data = data,
                    Err(e) => warnings.push(format!("could not load environment {env:?}: {e}")),
                }
            }
        }
        // `reload_documents` runs inside `replay`'s recording window, so
        // this is the one remaining *unrecorded* `state.toml` write in
        // that window: `prune_stale_selections` persists through
        // `persist_local`, not `persist_local_journaled`. Tolerated
        // because it writes only when a reload actually pruned a stale
        // selection — a selector or option that vanished from the model
        // or the environment — which no undo/redo of a journaled op
        // produces on its own. The redo-preflight defect that made
        // `apply_meta_active_env` journal its write (an unrecorded write
        // leaves `state.toml` present where the opposite entry's
        // preflight expects it absent) needs the file to be *created*
        // here; pruning only ever rewrites a `state.toml` that the
        // selection it is pruning already put on disk. Journal it if that
        // ever stops holding.
        warnings.extend(self.prune_stale_selections(legacy_vars));
        self.stamp_watched();
        self.refresh_resolved();
        warnings
    }

    /// After an undo or redo: everything, including the listing, the
    /// local state and every held request. `state.toml` is read
    /// into `self.local` first — before `reload_documents` — so that its
    /// `refresh_spaces` (which repairs a now-stale `active_space`) and
    /// `prune_stale_selections` (which may persist) run against the
    /// entry's own restored local state rather than overwriting it. The
    /// restored `environment` is applied last, once `reload_documents`
    /// has refreshed the environment list it must be checked against.
    pub(crate) fn reload_all(&mut self) -> Vec<Warning> {
        let mut warnings = Vec::new();
        // `None` = the read/parse failed, leave `active_env` untouched;
        // `Some(env)` = what `state.toml` said it should be.
        let mut restored_environment: Option<Option<String>> = None;
        match self.disk.read(&RelPath::new(STATE_TOML).expect("constant")) {
            Ok(text) => match toml::from_str::<LocalState>(&text.unwrap_or_default()) {
                Ok(state) => {
                    self.local.open_request = state.open_request;
                    self.local.expanded = state.expanded.into_iter().collect();
                    self.local.selections = state.selections;
                    self.local.shared_selections = state.shared_selections;
                    self.local.space_open = state.space_open;
                    if let Some(space) = state.space {
                        self.local.active_space = space;
                    }
                    restored_environment = Some(state.environment);
                }
                Err(e) => warnings.push(format!("could not read {STATE_TOML}: {e}")),
            },
            Err(e) => warnings.push(format!("could not read {STATE_TOML}: {e}")),
        }
        warnings.extend(self.reload_documents());
        if let Some(env) = restored_environment {
            match env {
                Some(name) if self.environments.contains(&name) => {
                    if self.active_env.as_deref() != Some(name.as_str())
                        && let Err(e) = self.load_active_env(&name)
                    {
                        warnings.push(format!("could not load environment {name:?}: {e}"));
                    }
                }
                Some(name) => {
                    warnings.push(format!("restored environment {name:?} no longer exists"))
                }
                // `state.toml` never distinguishes "explicitly no
                // environment" from "this field was never written" (its
                // default): a project that has never persisted local
                // state at all reads back `None` here even though an
                // environment is legitimately active (picked by `open`'s
                // own first-environment fallback). Clearing on `None`
                // would destroy that. Leave `active_env` as whatever
                // `reload_documents` already validated; a transition this
                // entry actually made is instead restored precisely by
                // `apply_meta_active_env`, from the entry's own record.
                None => {}
            }
        }
        self.relist();
        self.reload_held_requests();
        self.refresh_resolved();
        warnings
    }
}

impl Project {
    fn read_doc<T: Default>(
        disk: &mut Disk,
        file: &str,
        parse: impl FnOnce(&str) -> Result<T, String>,
    ) -> Result<T, OpenError> {
        let root = disk.root().to_path_buf();
        let fatal = |error: String| OpenError { root: root.clone(), file: file.to_string(), error };
        let path = RelPath::new(file).map_err(|e| fatal(e.to_string()))?;
        match disk.read(&path).map_err(|e| fatal(e.to_string()))? {
            None => Ok(T::default()),
            Some(text) => parse(&text).map_err(fatal),
        }
    }

    /// The environment slugs that have a file under `environments/`,
    /// alphabetically. A missing directory is empty; one that fails to
    /// list is an error, never an empty list — `open` would otherwise
    /// take it for "no environments" and create a `default` the user
    /// never asked for.
    fn environment_files(disk: &mut Disk) -> Result<Vec<String>, DiskError> {
        Ok(Self::scan_environment_files(disk)?.0)
    }

    /// [`environment_files`](Self::environment_files), and the `.toml`
    /// files it skips for their names, alphabetically.
    fn scan_environment_files(disk: &mut Disk) -> Result<(Vec<String>, Vec<Skipped>), DiskError> {
        let dir = RelPath::new(ENVIRONMENTS_DIR)?;
        let mut out = Vec::new();
        let mut skipped = Vec::new();
        for e in disk.list(&dir)?.into_iter().filter(|e| !e.is_dir) {
            match e.name.strip_suffix(".toml") {
                Some(stem) if meta::valid_env_name(stem) => out.push(stem.to_string()),
                Some(_) if !is_hidden(&e.name) => skipped.push(e.name),
                _ => {}
            }
        }
        out.sort();
        skipped.sort();
        Ok((out, skipped.into_iter().map(Skipped::EnvironmentFile).collect()))
    }

    /// `meta.environments` first (invalid names skipped, duplicates
    /// dropped, names with no file skipped), then the unlisted files
    /// alphabetically. No array means the plain alphabetical listing.
    fn list_environments(
        disk: &mut Disk,
        meta: &ProjectMeta,
    ) -> Result<(Vec<String>, Vec<Warning>), DiskError> {
        let (out, skipped) = Self::scan_environments(disk, meta)?;
        Ok((out, skipped.iter().filter_map(Skipped::warning).collect()))
    }

    /// [`list_environments`](Self::list_environments), with what it skips
    /// for its name: the listed names (each once), then the files.
    fn scan_environments(
        disk: &mut Disk,
        meta: &ProjectMeta,
    ) -> Result<(Vec<String>, Vec<Skipped>), DiskError> {
        let (files, skipped_files) = Self::scan_environment_files(disk)?;
        let mut out: Vec<String> = Vec::new();
        let mut skipped: Vec<Skipped> = Vec::new();
        for name in &meta.environments {
            if !meta::valid_env_name(name) {
                let entry = Skipped::ListedEnvironment(name.clone());
                if !skipped.contains(&entry) {
                    skipped.push(entry);
                }
                continue;
            }
            if files.contains(name) && !out.contains(name) {
                out.push(name.clone());
            }
        }
        for name in files {
            if !out.contains(&name) {
                out.push(name);
            }
        }
        skipped.extend(skipped_files);
        Ok((out, skipped))
    }

    /// `meta.spaces` first (invalid names skipped, duplicates dropped),
    /// then unlisted directories under `requests/`, alphabetically.
    fn list_spaces(disk: &Disk, meta: &ProjectMeta) -> (Vec<String>, Vec<Warning>) {
        let (out, skipped, list_failed) = Self::scan_spaces(disk, meta);
        let mut warnings: Vec<Warning> = skipped.iter().filter_map(Skipped::warning).collect();
        warnings.extend(list_failed);
        (out, warnings)
    }

    /// [`list_spaces`](Self::list_spaces), with what it skips for its name
    /// (the listed names, each once, then the directories, alphabetically)
    /// and the warning a `requests/` that won't list gives.
    fn scan_spaces(
        disk: &Disk,
        meta: &ProjectMeta,
    ) -> (Vec<String>, Vec<Skipped>, Option<Warning>) {
        let mut out: Vec<String> = Vec::new();
        let mut skipped: Vec<Skipped> = Vec::new();
        for name in &meta.spaces {
            if !meta::valid_space_name(name) {
                let entry = Skipped::ListedSpace(name.clone());
                if !skipped.contains(&entry) {
                    skipped.push(entry);
                }
                continue;
            }
            if !out.contains(name) {
                out.push(name.clone());
            }
        }
        let mut unlisted = Vec::new();
        let mut bad_dirs = Vec::new();
        let mut list_failed = None;
        if let Ok(dir) = RelPath::new(REQUESTS_DIR) {
            match disk.peek_list(&dir) {
                Ok(entries) => {
                    for e in entries.into_iter().filter(|e| e.is_dir) {
                        if !meta::valid_space_name(&e.name) {
                            if !is_hidden(&e.name) {
                                bad_dirs.push(e.name);
                            }
                        } else if !out.contains(&e.name) {
                            unlisted.push(e.name);
                        }
                    }
                }
                Err(e) => list_failed = Some(format!("could not list {REQUESTS_DIR}/: {e}")),
            }
        }
        unlisted.sort();
        out.extend(unlisted);
        bad_dirs.sort();
        skipped.extend(bad_dirs.into_iter().map(Skipped::SpaceDir));
        (out, skipped, list_failed)
    }

    /// What this project's files name that postui leaves out for its name:
    /// names `project.toml` lists, then environment files, then space
    /// directories. Read from disk now, by the listings `open` uses.
    pub fn skipped(&mut self) -> Vec<Skipped> {
        let (_, spaces, _) = Self::scan_spaces(&self.disk, &self.meta);
        let (listed_spaces, dirs): (Vec<Skipped>, Vec<Skipped>) =
            spaces.into_iter().partition(|s| matches!(s, Skipped::ListedSpace(_)));
        let (listed_envs, files): (Vec<Skipped>, Vec<Skipped>) =
            Self::scan_environments(&mut self.disk, &self.meta)
                .map(|(_, skipped)| skipped)
                .unwrap_or_default()
                .into_iter()
                .partition(|s| matches!(s, Skipped::ListedEnvironment(_)));
        [listed_spaces, listed_envs, files, dirs].concat()
    }

    /// Opens `root`. A missing file is its default; a file that exists but
    /// can't be read or parsed refuses the open naming it. Anything else
    /// off (a stale saved space, a selection that no longer resolves)
    /// degrades into a warning.
    pub fn open(root: PathBuf) -> Result<(Project, Vec<Warning>), OpenError> {
        Self::open_with(root, false)
    }

    /// [`open`](Self::open) for a command that must never write: the
    /// `Disk` refuses every write, the trash is left alone, a project with
    /// no environments is reported (`no environments`) rather than given
    /// one, and a pending variables migration refuses the open (it is the
    /// TUI's to offer). Setters that persist best effort fail silently.
    pub fn open_read_only(root: PathBuf) -> Result<(Project, Vec<Warning>), OpenError> {
        Self::open_with(root, true)
    }

    fn open_with(root: PathBuf, read_only: bool) -> Result<(Project, Vec<Warning>), OpenError> {
        if root.as_os_str().is_empty() {
            // An empty root is "no project", never the process's cwd:
            // `"".join("project.toml")` is `./project.toml`, which the
            // loaders would happily read (and write back to).
            return Err(OpenError {
                root,
                file: PROJECT_TOML.to_string(),
                error: "no project root given (an empty root would read the current directory)"
                    .to_string(),
            });
        }
        let mut disk = Self::disk_for(root);
        if read_only {
            disk.set_read_only();
        }
        let mut warnings = Vec::new();

        let meta: ProjectMeta = Self::read_doc(&mut disk, PROJECT_TOML, |t| {
            toml::from_str(t).map_err(|e| e.to_string())
        })?;
        if !read_only && let Err(e) = disk.empty_trash() {
            warnings.push(format!("could not empty {TRASH_DIR}: {e}"));
        }
        let (spaces, space_warnings) = Self::list_spaces(&disk, &meta);
        let spaces_warning = join_warnings(&space_warnings);
        warnings.extend(space_warnings);

        let (legacy_vars, pending_migration, migration_warnings) = migration::probe(&mut disk);
        warnings.extend(migration_warnings);
        if read_only && pending_migration.is_some() {
            return Err(OpenError {
                root: disk.root().to_path_buf(),
                file: VARIABLES_TOML.to_string(),
                error: "variables use the old format; open it in postui once to migrate it"
                    .to_string(),
            });
        }
        let model = if legacy_vars {
            VarModel::default()
        } else {
            Self::read_doc(&mut disk, VARIABLES_TOML, |t| {
                varmodel::parse_variables(t).map_err(|e| e.to_string())
            })?
        };

        let list_failed = {
            let root = disk.root().to_path_buf();
            move |e: DiskError| OpenError {
                root: root.clone(),
                file: ENVIRONMENTS_DIR.to_string(),
                error: e.to_string(),
            }
        };
        let (mut environments, env_warnings) =
            Self::list_environments(&mut disk, &meta).map_err(&list_failed)?;
        let environments_warning = join_warnings(&env_warnings);
        warnings.extend(env_warnings);
        if read_only {
            if environments.is_empty() && !legacy_vars {
                warnings.push("no environments".to_string());
            }
        } else if environments.is_empty() && !legacy_vars && Self::is_project(disk.root()) {
            let path = RelPath::new(format!("{ENVIRONMENTS_DIR}/{DEFAULT_ENVIRONMENT}.toml"))
                .expect("constant path");
            match disk.write_new(
                &path,
                "# environments/default.toml: values for this project's variables\n",
            ) {
                Ok(()) => {
                    warnings.push(format!(
                        "no environments — created environments/{DEFAULT_ENVIRONMENT}.toml"
                    ));
                    environments =
                        Self::list_environments(&mut disk, &meta).map_err(&list_failed)?.0;
                }
                Err(e) => warnings.push(format!("could not create the default environment: {e}")),
            }
        }

        let state: LocalState = Self::read_doc(&mut disk, STATE_TOML, |t| {
            toml::from_str(t).map_err(|e| e.to_string())
        })?;
        let layout: LayoutState = Self::read_doc(&mut disk, LAYOUT_TOML, |t| {
            toml::from_str(t).map_err(|e| e.to_string())
        })?;
        let secrets: IndexMap<String, IndexMap<String, String>> =
            Self::read_doc(&mut disk, SECRETS_TOML, |t| {
                toml::from_str(t).map_err(|e| e.to_string())
            })?;

        let first_space = spaces.first().cloned().unwrap_or_else(|| DEFAULT_SPACE.to_string());
        let open_request_space = state
            .open_request
            .as_deref()
            .and_then(crate::storage::space_of)
            .map(str::to_string)
            .filter(|s| spaces.contains(s));
        let active_space = match state.space.clone() {
            Some(s) if spaces.contains(&s) => s,
            Some(s) => {
                warnings.push(format!("saved space {s:?} no longer exists"));
                open_request_space.clone().unwrap_or_else(|| first_space.clone())
            }
            None => open_request_space.clone().unwrap_or_else(|| first_space.clone()),
        };
        let open_request = match state.open_request.clone() {
            Some(r) if crate::storage::space_of(&r) == Some(active_space.as_str()) => Some(r),
            _ => state.space_open.get(&active_space).cloned(),
        };

        let mut active_env = None;
        let mut env_data = EnvData::default();
        let wanted = match state.environment.clone() {
            Some(env) if !environments.contains(&env) => {
                warnings.push(format!("saved environment {env:?} no longer exists"));
                environments.first().cloned()
            }
            Some(env) => Some(env),
            None => environments.first().cloned(),
        };
        if let Some(env) = wanted {
            if legacy_vars {
                active_env = Some(env);
            } else {
                let file = format!("{ENVIRONMENTS_DIR}/{env}.toml");
                let data: EnvData = Self::read_doc(&mut disk, &file, |t| {
                    varmodel::parse_environment(t).map_err(|e| e.to_string())
                })?;
                match varmodel::validate_env(&model, &data) {
                    Ok(()) => {
                        env_data = data;
                        active_env = Some(env);
                    }
                    Err(e) => warnings.push(format!("could not load environment {env:?}: {e}")),
                }
            }
        }

        let (listing, folder_listing, listing_warnings) = requests::list(&mut disk);

        let mut project = Project {
            disk,
            meta,
            model,
            environments,
            active_env,
            env_data,
            secrets,
            resolved: Resolved::default(),
            spaces,
            spaces_warning,
            environments_warning,
            listing,
            folder_listing,
            listing_warnings,
            open_requests: IndexMap::new(),
            local: Local {
                active_space,
                space_open: state.space_open,
                expanded: state.expanded.into_iter().collect(),
                selections: state.selections,
                shared_selections: state.shared_selections,
                layout,
                open_request,
            },
            journal: Journal::new(),
            recording: None,
            pending_migration,
            migration_declined: false,
            force_reload: false,
        };
        warnings.extend(project.prune_stale_selections(legacy_vars));
        project.stamp_watched();
        project.refresh_resolved();
        Ok((project, warnings))
    }

    /// Makes `root` a project (directories, `default` environment, a
    /// `project.toml` with `name`, empty `variables.toml`),
    /// never overwriting anything present, then opens it.
    pub fn init(root: &Path, name: Option<&str>) -> Result<(Project, Vec<Warning>), OpenError> {
        let mut disk = Self::disk_for(root.to_path_buf());
        // What `meta::init_project` wrote, through `Disk`: the two
        // directories, a `default` environment when the project has none
        // that `environment_files` recognises, and the two seed files —
        // each created only if absent, never rewritten.
        let seed = |disk: &mut Disk| -> Result<(), DiskError> {
            disk.create_dir(&RelPath::new(REQUESTS_DIR)?)?;
            disk.create_dir(&RelPath::new(ENVIRONMENTS_DIR)?)?;
            if Self::environment_files(disk)?.is_empty() {
                match disk.write_new(
                    &RelPath::new(format!("{ENVIRONMENTS_DIR}/{DEFAULT_ENVIRONMENT}.toml"))?,
                    "# environments/default.toml: values for this project's variables\n",
                ) {
                    Ok(()) | Err(DiskError::AlreadyExists(_)) => {}
                    Err(e) => return Err(e),
                }
            }
            let project_toml = match name {
                Some(n) => {
                    let mut doc = toml_edit::DocumentMut::new();
                    doc["name"] = toml_edit::value(n);
                    doc.to_string()
                }
                None => "# project.toml: optional `name`, optional [default_headers]\n".to_string(),
            };
            // No `.gitignore` here: the local folder carries its own (task
            // #143), and one in the project folder would keep ignoring it
            // after a user deleted that one to commit it (the user: "if
            // the user wants to remove the .gitignore and commit, we
            // should let them").
            for (file, text) in [
                (PROJECT_TOML, project_toml.as_str()),
                (VARIABLES_TOML, "# Declare variables: [name] with optional description/default\n"),
            ] {
                match disk.write_new(&RelPath::new(file)?, text) {
                    Ok(()) | Err(DiskError::AlreadyExists(_)) => {}
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        };
        seed(&mut disk).map_err(|e| OpenError {
            root: root.to_path_buf(),
            file: String::new(),
            error: e.to_string(),
        })?;
        drop(disk);
        // A fresh project has `main` on disk but not in the list yet.
        let (mut project, mut warnings) = Project::open(root.to_path_buf())?;
        if project.meta.spaces.is_empty() {
            let spaces = project.spaces.clone();
            let spaces = if spaces.is_empty() { vec![DEFAULT_SPACE.to_string()] } else { spaces };
            let seeded = (|| -> Result<(), Error> {
                project.fs_create_dir(&space_rel(&spaces[0])?)?;
                project.edit_project_toml(|doc| {
                    doc["spaces"] = toml_edit::value(meta::slug_array(&spaces));
                })
            })();
            match seeded {
                Ok(()) => {
                    let (spaces, w) = Self::list_spaces(&project.disk, &project.meta);
                    project.spaces = spaces;
                    project.spaces_warning = join_warnings(&w);
                    warnings.extend(w);
                    project.journal.clear();
                }
                Err(e) => warnings.push(format!("could not record the first space: {e}")),
            }
        }
        Ok((project, warnings))
    }

    /// What `storage::ensure_project` did on every open: `requests/`
    /// exists; a project with no spaces gets `requests/main` and, when it
    /// has a `project.toml`, a `spaces` list. A bare directory never
    /// gains a `project.toml` behind the user's back. Not journaled.
    pub fn ensure_spaces(&mut self) -> Result<(), Error> {
        self.disk.create_dir(&rel(REQUESTS_DIR)?)?;
        if self.spaces.is_empty() {
            self.disk.create_dir(&space_rel(DEFAULT_SPACE)?)?;
        }
        if Self::is_project(self.disk.root()) && self.meta.spaces.is_empty() {
            let spaces = if self.spaces.is_empty() {
                vec![DEFAULT_SPACE.to_string()]
            } else {
                self.spaces.clone()
            };
            let path = rel(PROJECT_TOML)?;
            let text = self.disk.read(&path)?.unwrap_or_default();
            let mut doc: toml_edit::DocumentMut =
                text.parse().map_err(|e: toml_edit::TomlError| parse_err(PROJECT_TOML)(&e))?;
            doc["spaces"] = toml_edit::value(meta::slug_array(&spaces));
            let new_text = doc.to_string();
            // Validate before writing, as `edit_project_toml` does.
            let parsed: ProjectMeta =
                toml::from_str(&new_text).map_err(|e| parse_err(PROJECT_TOML)(&e))?;
            self.disk.write(&path, &new_text)?;
            self.meta = parsed;
        }
        // A vanished active space is repaired here as it is in `poll`;
        // the warning is `spaces_warning`'s job, not this one's.
        let _ = self.refresh_spaces();
        Ok(())
    }

    /// Drops selections naming options that no longer exist (told once,
    /// as today), persisting the pruned state. Never prunes while the
    /// variables are legacy and unparsed.
    fn prune_stale_selections(&mut self, legacy_vars: bool) -> Vec<Warning> {
        if legacy_vars {
            return Vec::new();
        }
        let mut warnings = Vec::new();
        if let Some(env) = self.active_env.clone() {
            let sel = self.local.selections.entry(env.clone()).or_default();
            let stale: Vec<String> = sel
                .iter()
                .filter(|(selector, option)| {
                    !(self.model.selectors.contains_key(selector.as_str())
                        && varmodel::selector_options(&self.env_data, selector)
                            .is_some_and(|o| o.contains_key(option.as_str())))
                })
                .map(|(n, _)| n.clone())
                .collect();
            for name in stale {
                sel.shift_remove(&name);
                warnings.push(format!(
                    "selection for `{name}` no longer exists in env `{env}` \u{2014} cleared"
                ));
            }
        }
        let stale: Vec<String> = self
            .local
            .shared_selections
            .iter()
            .filter(|(selector, option)| {
                !(self.model.selectors.get(selector.as_str()).is_some_and(|d| d.shared)
                    && self
                        .model
                        .options
                        .get(selector.as_str())
                        .is_some_and(|o| o.contains_key(option.as_str())))
            })
            .map(|(n, _)| n.clone())
            .collect();
        for name in stale {
            self.local.shared_selections.shift_remove(&name);
            warnings.push(format!("selection for `{name}` no longer exists \u{2014} cleared"));
        }
        if !warnings.is_empty() {
            let _ = self.persist_local();
        }
        warnings
    }
}

mod requests;

#[cfg(test)]
mod tests {
    use super::*;

    /// A project with two spaces, one request each, two environments, a
    /// variable, and nothing local. Every later task's tests start here.
    pub(crate) fn fixture() -> (tempfile::TempDir, Project) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("requests/main")).unwrap();
        std::fs::create_dir_all(root.join("requests/auth")).unwrap();
        std::fs::create_dir_all(root.join("environments")).unwrap();
        std::fs::write(
            root.join("project.toml"),
            "name = \"Demo\"\nspaces = [\"main\", \"auth\"]\n\n[space.auth]\nname = \"Auth\"\n\n[environment.dev]\nname = \"Dev\"\n",
        )
        .unwrap();
        std::fs::write(root.join("variables.toml"), "[host]\ndefault = \"localhost\"\n").unwrap();
        std::fs::write(root.join("environments/dev.toml"), "host = \"dev.local\"\n").unwrap();
        std::fs::write(root.join("environments/qa.toml"), "").unwrap();
        std::fs::write(
            root.join("requests/main/ping.toml"),
            "name = \"Ping\"\nmethod = \"GET\"\nurl = \"https://{{host}}/ping\"\n",
        )
        .unwrap();
        std::fs::write(
            root.join("requests/auth/login.toml"),
            "name = \"Login\"\nmethod = \"POST\"\nurl = \"https://{{host}}/login\"\n",
        )
        .unwrap();
        let (project, warnings) = Project::open(root.to_path_buf()).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        (dir, project)
    }

    pub(crate) fn read(dir: &tempfile::TempDir, rel: &str) -> Option<String> {
        std::fs::read_to_string(dir.path().join(rel)).ok()
    }

    /// Every path under `requests/` with its bytes (`None` for a
    /// directory): what an exact undo must give back.
    pub(crate) fn requests_tree(
        dir: &tempfile::TempDir,
    ) -> std::collections::BTreeMap<String, Option<Vec<u8>>> {
        fn walk(
            base: &std::path::Path,
            d: &std::path::Path,
            out: &mut std::collections::BTreeMap<String, Option<Vec<u8>>>,
        ) {
            for e in std::fs::read_dir(d).unwrap() {
                let path = e.unwrap().path();
                let key = path.strip_prefix(base).unwrap().to_string_lossy().into_owned();
                if path.is_dir() {
                    out.insert(key, None);
                    walk(base, &path, out);
                } else {
                    out.insert(key, Some(std::fs::read(&path).unwrap()));
                }
            }
        }
        let mut out = std::collections::BTreeMap::new();
        walk(dir.path(), &dir.path().join("requests"), &mut out);
        out
    }

    /// The bytes of every request file in the project folder, sorted: a
    /// non-dot file with a `requests` directory above it, the trash's
    /// copies included.
    pub(crate) fn request_files(dir: &tempfile::TempDir) -> Vec<Vec<u8>> {
        fn walk(d: &std::path::Path, under_requests: bool, out: &mut Vec<Vec<u8>>) {
            for e in std::fs::read_dir(d).unwrap() {
                let e = e.unwrap();
                let (path, name) = (e.path(), e.file_name());
                if path.is_dir() {
                    walk(&path, under_requests || name == "requests", out);
                } else if under_requests && !name.to_string_lossy().starts_with('.') {
                    out.push(std::fs::read(&path).unwrap());
                }
            }
        }
        let mut out = Vec::new();
        walk(dir.path(), false, &mut out);
        out.sort();
        out
    }

    /// Asserts that each of `before`'s request files is still somewhere in
    /// the project folder with the same bytes, copy for copy.
    pub(crate) fn assert_none_lost(dir: &tempfile::TempDir, before: &[Vec<u8>]) {
        let mut now = request_files(dir);
        for file in before {
            let at = now.iter().position(|f| f == file);
            let text = String::from_utf8_lossy(file);
            now.remove(at.unwrap_or_else(|| panic!("a request file is gone: {text:?}")));
        }
    }

    /// Pane sizes with both set: the split token and the sidebar width.
    pub(crate) fn sizes(split: &str, width: u16) -> LayoutState {
        LayoutState { main_split: Some(split.into()), sidebar_width: Some(width) }
    }

    #[test]
    fn open_loads_every_document_and_lands_in_the_first_environment() {
        let (_d, p) = fixture();
        assert_eq!(p.display_name(), "Demo");
        assert_eq!(p.spaces(), ["main", "auth"]);
        assert_eq!(p.space_name("auth"), "Auth");
        assert_eq!(p.environments(), ["dev", "qa"]);
        assert_eq!(p.active_env(), Some("dev"));
        assert_eq!(p.env_name("dev"), "Dev");
        assert_eq!(p.resolved().values.get("host").map(String::as_str), Some("dev.local"));
        assert_eq!(p.local().active_space, "main");
    }

    /// Every path under `root` with its bytes (`None` for a directory).
    fn tree(root: &Path) -> std::collections::BTreeMap<PathBuf, Option<Vec<u8>>> {
        fn walk(dir: &Path, out: &mut std::collections::BTreeMap<PathBuf, Option<Vec<u8>>>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    out.insert(path.clone(), None);
                    walk(&path, out);
                } else {
                    out.insert(path.clone(), Some(std::fs::read(&path).unwrap()));
                }
            }
        }
        let mut out = std::collections::BTreeMap::new();
        walk(root, &mut out);
        out
    }

    #[test]
    fn open_read_only_writes_nothing() {
        let (dir, p) = fixture();
        drop(p);
        std::fs::create_dir_all(dir.path().join(".postui/trash")).unwrap();
        std::fs::write(dir.path().join(".postui/trash/1"), "gone").unwrap();
        std::fs::remove_dir_all(dir.path().join("environments")).unwrap();
        let before = tree(dir.path());
        let (mut p, warnings) = Project::open_read_only(dir.path().to_path_buf()).unwrap();
        let _ = p.set_active_env(Some("dev".to_string()));
        assert_eq!(tree(dir.path()), before, "not a path or byte changed");
        assert!(p.environments().is_empty());
        assert!(warnings.iter().any(|w| w.contains("no environments")), "{warnings:?}");
    }

    #[test]
    fn open_read_only_refuses_a_pending_migration() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("environments")).unwrap();
        std::fs::write(dir.path().join("project.toml"), "").unwrap();
        std::fs::write(
            dir.path().join("variables.toml"),
            "[groups.region]\nmembers = [\"host\"]\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("environments/dev.toml"), "").unwrap();
        let before = tree(dir.path());
        let err =
            Project::open_read_only(dir.path().to_path_buf()).map(|_| ()).expect_err("refused");
        assert_eq!(err.file, "variables.toml");
        assert!(err.error.contains("open it in postui once to migrate it"), "{}", err.error);
        assert_eq!(tree(dir.path()), before);
    }

    #[test]
    fn an_empty_root_is_refused_not_the_cwd() {
        let err = Project::open(PathBuf::new()).unwrap_err();
        assert_eq!(err.file, "project.toml");
    }

    /// #310 spec L9: a bad jq limit refuses the open, as any bad value in
    /// `project.toml` does; a good one is the project's limit.
    #[test]
    fn a_bad_jq_limit_refuses_the_open_naming_project_toml() {
        let (dir, _p) = fixture();
        std::fs::write(dir.path().join("project.toml"), "jq_limit_ms = 0\n").unwrap();
        let err = Project::open(dir.path().to_path_buf()).map(|_| ()).unwrap_err();
        assert_eq!(err.file, "project.toml");
        std::fs::write(dir.path().join("project.toml"), "jq_limit_ms = 250\n").unwrap();
        let p = Project::open(dir.path().to_path_buf()).map(|(p, _)| p).unwrap();
        assert_eq!(p.meta().jq_limit(), std::time::Duration::from_millis(250));
    }

    #[test]
    fn a_file_that_will_not_parse_refuses_the_open_naming_it() {
        let (dir, _p) = fixture();
        std::fs::write(dir.path().join("variables.toml"), "[host\n").unwrap();
        let err = Project::open(dir.path().to_path_buf()).unwrap_err();
        assert_eq!(err.file, "variables.toml");
        assert_eq!(err.root, dir.path());
        std::fs::write(dir.path().join("variables.toml"), "").unwrap();
        std::fs::create_dir_all(dir.path().join(LOCAL_DIR)).unwrap();
        std::fs::write(dir.path().join(STATE_TOML), "space = 3\n").unwrap();
        let err = Project::open(dir.path().to_path_buf()).unwrap_err();
        assert_eq!(err.file, STATE_TOML);
    }

    /// An unparseable `layout.toml` refuses the open like
    /// `state.toml` does (spec P4), so it is never defaulted and then
    /// overwritten.
    #[test]
    fn an_unparseable_layout_toml_refuses_the_open_and_is_left_alone() {
        let (dir, _p) = fixture();
        std::fs::create_dir_all(dir.path().join(LOCAL_DIR)).unwrap();
        std::fs::write(dir.path().join(LAYOUT_TOML), "sidebar_width = \"wide\"\n").unwrap();
        let err = Project::open(dir.path().to_path_buf()).unwrap_err();
        assert_eq!(err.file, LAYOUT_TOML);
        assert_eq!(read(&dir, LAYOUT_TOML).as_deref(), Some("sidebar_width = \"wide\"\n"));
    }

    /// The sizes come from `layout.toml` alone (spec P3b; postui is
    /// unreleased, so no project keeps them anywhere older): a `main_split`
    /// in `state.toml` is an unknown key, and opening writes no layout file.
    #[test]
    fn the_sizes_come_from_layout_toml_only_and_open_writes_none() {
        let (dir, _p) = fixture();
        std::fs::create_dir_all(dir.path().join(LOCAL_DIR)).unwrap();
        std::fs::write(dir.path().join(STATE_TOML), "main_split = \"0.6000\"\n").unwrap();
        let (p, _w) = Project::open(dir.path().to_path_buf()).unwrap();
        assert_eq!(p.local().layout.main_split, None);
        assert!(read(&dir, LAYOUT_TOML).is_none(), "the open wrote nothing");
    }

    #[test]
    fn missing_files_are_their_defaults_and_the_trash_is_emptied() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(TRASH_DIR).join("1/requests/x")).unwrap();
        std::fs::write(dir.path().join("project.toml"), "").unwrap();
        let (p, _w) = Project::open(dir.path().to_path_buf()).unwrap();
        assert!(p.meta().name.is_none());
        assert!(p.variables().vars.is_empty());
        assert!(!dir.path().join(TRASH_DIR).exists());
    }

    /// An `environments/` that cannot be listed must not read as "no
    /// environments": that path creates `default.toml` and switches the
    /// active environment, which a transient listing failure must never do.
    #[cfg(unix)]
    #[test]
    fn an_unlistable_environments_dir_refuses_the_open_instead_of_recreating_default() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, _p) = fixture();
        let envs = dir.path().join("environments");
        std::fs::set_permissions(&envs, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = Project::open(dir.path().to_path_buf());
        std::fs::set_permissions(&envs, std::fs::Permissions::from_mode(0o755)).unwrap();
        let err = result.unwrap_err();
        assert_eq!(err.file, "environments");
        assert!(!envs.join("default.toml").exists());
    }

    #[cfg(unix)]
    #[test]
    fn an_unlistable_requests_dir_is_a_warning_not_an_empty_space_list() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, _p) = fixture();
        let requests = dir.path().join("requests");
        std::fs::set_permissions(&requests, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = Project::open(dir.path().to_path_buf());
        std::fs::set_permissions(&requests, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (_p, warnings) = result.unwrap();
        assert!(warnings.iter().any(|w| w.contains("could not list requests/")), "{warnings:?}");
    }

    #[cfg(unix)]
    #[test]
    fn the_secrets_file_is_written_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, mut p) = fixture();
        p.set_secret_for("dev", "token", "s3cret".to_string()).unwrap();
        let mode =
            std::fs::metadata(dir.path().join(SECRETS_TOML)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let public =
            std::fs::metadata(dir.path().join("project.toml")).unwrap().permissions().mode()
                & 0o777;
        assert_ne!(public, 0o600, "project.toml keeps the umask mode");
    }

    #[test]
    fn open_recreates_the_default_environment_when_none_are_left() {
        let (dir, _p) = fixture();
        std::fs::remove_file(dir.path().join("environments/dev.toml")).unwrap();
        std::fs::remove_file(dir.path().join("environments/qa.toml")).unwrap();
        let (p, warnings) = Project::open(dir.path().to_path_buf()).unwrap();
        assert_eq!(p.environments(), ["default"]);
        assert_eq!(p.active_env(), Some("default"));
        assert!(warnings.iter().any(|w| w.contains("created environments/default.toml")));
    }

    /// Ported from the app's `ProjectContext` tests
    /// (`open_loads_secrets_and_resolved_reflects_a_selection_from_state`,
    /// `shared_selection_restores_on_open`): a selection and a shared pick
    /// recorded in `state.toml` are in `resolved` the moment the
    /// project opens, and so are the secrets.
    #[test]
    fn open_restores_selections_shared_picks_and_secrets_into_resolved() {
        let (dir, _p) = fixture();
        std::fs::write(
            dir.path().join("variables.toml"),
            "[token]\nsecret = true\n\n[selectors.region]\nfields = [\"host\"]\n\n[selectors.locale]\nfields = [\"lang\"]\nshared = true\n\n[options.locale.en]\nlang = \"en\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("environments/dev.toml"),
            "[options.region.east]\nhost = \"east.local\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join(LOCAL_DIR)).unwrap();
        std::fs::write(dir.path().join(SECRETS_TOML), "[dev]\ntoken = \"s3cret\"\n").unwrap();
        std::fs::write(
            dir.path().join(STATE_TOML),
            "environment = \"dev\"\n\n[selections.dev]\nregion = \"east\"\n\n[shared_selections]\nlocale = \"en\"\n",
        )
        .unwrap();

        let (p, warnings) = Project::open(dir.path().to_path_buf()).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(p.resolved().values.get("host").map(String::as_str), Some("east.local"));
        assert_eq!(p.resolved().values.get("lang").map(String::as_str), Some("en"));
        assert_eq!(p.resolved().values.get("token").map(String::as_str), Some("s3cret"));
    }

    /// Ported from `open_warns_and_clears_a_stale_selection`,
    /// `stale_shared_selection_warns_and_clears_on_open` and
    /// `reload_warns_and_clears_a_stale_selection_when_the_option_disappears`:
    /// a selection (env-scoped or shared) naming an option that is gone is
    /// dropped, once, with a warning — at open and again at poll.
    #[test]
    fn a_stale_selection_is_cleared_with_a_warning_at_open_and_at_poll() {
        let (dir, _p) = fixture();
        std::fs::write(
            dir.path().join("variables.toml"),
            "[selectors.region]\nfields = [\"host\"]\n\n[selectors.locale]\nfields = [\"lang\"]\nshared = true\n\n[options.locale.en]\nlang = \"en\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("environments/dev.toml"),
            "[options.region.east]\nhost = \"east.local\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join(LOCAL_DIR)).unwrap();
        std::fs::write(
            dir.path().join(STATE_TOML),
            "environment = \"dev\"\n\n[selections.dev]\nregion = \"gone\"\n\n[shared_selections]\nlocale = \"nope\"\n",
        )
        .unwrap();

        let (mut p, warnings) = Project::open(dir.path().to_path_buf()).unwrap();
        assert!(
            warnings.iter().any(|w| w.contains("`region`") && w.contains("cleared")),
            "{warnings:?}"
        );
        assert!(
            warnings.iter().any(|w| w.contains("`locale`") && w.contains("cleared")),
            "{warnings:?}"
        );
        assert!(p.selections_for("dev").get("region").is_none());
        assert!(p.local().shared_selections.get("locale").is_none());
        // The pruned table is written back, so the stale pick does not
        // linger in `state.toml`.
        let state = read(&dir, STATE_TOML).unwrap();
        assert!(!state.contains("gone"), "{state}");

        // The same happens on a reload when the option disappears from a
        // file edited outside the app.
        p.set_selection_for("dev", "region", "east");
        std::fs::write(dir.path().join("environments/dev.toml"), "").unwrap();
        p.invalidate_stamps();
        let (changed, warnings) = p.poll();
        assert!(changed);
        assert!(
            warnings.iter().any(|w| w.contains("`region`") && w.contains("cleared")),
            "{warnings:?}"
        );
        assert!(p.selections_for("dev").get("region").is_none());
    }

    #[test]
    fn a_stale_saved_space_and_environment_degrade_with_warnings() {
        let (dir, _p) = fixture();
        std::fs::create_dir_all(dir.path().join(LOCAL_DIR)).unwrap();
        std::fs::write(
            dir.path().join(STATE_TOML),
            "environment = \"gone\"\nspace = \"nope\"\nopen_request = \"auth/login\"\n",
        )
        .unwrap();
        let (p, warnings) = Project::open(dir.path().to_path_buf()).unwrap();
        assert_eq!(p.active_env(), Some("dev"));
        assert_eq!(p.local().active_space, "auth", "the open request's space wins over the first");
        assert_eq!(p.local().open_request.as_deref(), Some("auth/login"));
        assert!(warnings.iter().any(|w| w.contains("saved environment")));
        assert!(warnings.iter().any(|w| w.contains("saved space")));
    }

    #[test]
    fn init_makes_a_project_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let (p, _w) = Project::init(dir.path(), Some("New")).unwrap();
        assert_eq!(p.display_name(), "New");
        assert_eq!(p.spaces(), ["main"]);
        assert_eq!(p.environments(), ["default"]);
        // No project `.gitignore`: one ignoring the local folder would
        // outlive a deleted `.gitignore` inside it (task #143).
        assert_eq!(read(&dir, ".gitignore"), None);
        // `init`'s own seeding appends the `spaces` list to the stub.
        let project_toml = read(&dir, "project.toml").unwrap();
        assert!(project_toml.contains("name = \"New\""), "{project_toml}");
        assert!(project_toml.contains("spaces = [\"main\"]"), "{project_toml}");
        assert_eq!(
            read(&dir, "variables.toml").as_deref(),
            Some("# Declare variables: [name] with optional description/default\n")
        );
        assert_eq!(
            read(&dir, "environments/default.toml").as_deref(),
            Some("# environments/default.toml: values for this project's variables\n")
        );
        std::fs::write(dir.path().join("variables.toml"), "[keep]\n").unwrap();
        let (p2, _w) = Project::init(dir.path(), Some("Other")).unwrap();
        assert_eq!(p2.display_name(), "New", "init never overwrites");
        assert!(p2.variables().vars.contains_key("keep"));
    }

    /// The three branches of the seed that the happy path does not show:
    /// no `name` writes the comment stub, an existing environment stops
    /// `default` being made, and nothing already on disk is rewritten.
    #[test]
    fn init_without_a_name_stubs_project_toml_and_keeps_an_existing_environment() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("environments")).unwrap();
        std::fs::write(dir.path().join("environments/dev.toml"), "").unwrap();
        std::fs::write(dir.path().join(".gitignore"), "mine\n").unwrap();
        let (p, _w) = Project::init(dir.path(), None).unwrap();
        assert!(p.meta().name.is_none());
        let project_toml = read(&dir, "project.toml").unwrap();
        assert!(
            project_toml.contains("# project.toml: optional `name`, optional [default_headers]"),
            "{project_toml}"
        );
        assert!(!project_toml.contains("name = "), "no name was given: {project_toml}");
        assert_eq!(p.environments(), ["dev"], "an existing environment is enough");
        assert!(!dir.path().join("environments/default.toml").exists());
        assert_eq!(read(&dir, ".gitignore").as_deref(), Some("mine\n"));
        assert!(dir.path().join("requests").is_dir());
    }

    /// Task #143: a project made in a folder whose own `.gitignore` says
    /// nothing about the local folder (a repository root) still keeps it
    /// out of git: postui puts a `.gitignore` of `*` in it when it first
    /// creates it, and leaves the repository's file alone.
    #[test]
    fn local_is_git_ignored_even_where_the_folder_has_its_own_gitignore() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".gitignore"), "target/\n").unwrap();
        let (mut p, _w) = Project::init(dir.path(), None).unwrap();
        assert!(!dir.path().join(LOCAL_DIR).exists(), "nothing local written yet");
        p.set_active_env(Some(DEFAULT_ENVIRONMENT.into()));
        assert!(dir.path().join(STATE_TOML).is_file(), "a local write happened");
        let ignore = read(&dir, &format!("{LOCAL_DIR}/.gitignore")).unwrap_or_default();
        assert!(ignore.lines().any(|l| l == "*"), "{ignore:?}");
        assert_eq!(read(&dir, ".gitignore").as_deref(), Some("target/\n"));
    }

    /// The on-disk names that users, the docs and their `.gitignore`s rely
    /// on, spelled out. Every other test goes through the constants, so
    /// this is the one that fails if the folder is renamed by accident.
    #[test]
    fn the_local_folder_paths_are_the_documented_ones() {
        assert_eq!(
            [LOCAL_DIR, STATE_TOML, LAYOUT_TOML, SECRETS_TOML, TRASH_DIR],
            [
                ".postui",
                ".postui/state.toml",
                ".postui/layout.toml",
                ".postui/secrets.toml",
                ".postui/trash"
            ]
        );
    }

    /// `environment_files` skips files that are not valid slugs, so a
    /// directory holding only those still gets the `default` environment.
    #[test]
    fn init_ignores_environment_files_that_are_not_valid_slugs() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("environments")).unwrap();
        std::fs::write(dir.path().join("environments/Bad Name.toml"), "").unwrap();
        std::fs::write(dir.path().join("environments/notes.md"), "").unwrap();
        let (p, _w) = Project::init(dir.path(), None).unwrap();
        assert_eq!(p.environments(), ["default"]);
    }

    /// The four branches of what `storage::ensure_project` did on every
    /// open, now on `Disk`.
    #[test]
    fn ensure_spaces_seeds_main_in_a_bare_dir_and_lists_dirs_in_a_project() {
        // 1. A bare directory with no spaces: `main` on disk, no project.toml.
        let dir = tempfile::tempdir().unwrap();
        let (mut p, _w) = Project::open(dir.path().to_path_buf()).unwrap();
        p.ensure_spaces().unwrap();
        assert!(dir.path().join("requests/main").is_dir());
        assert!(!dir.path().join("project.toml").exists(), "a bare dir stays bare");
        assert_eq!(p.spaces(), ["main"]);

        // 2. A bare directory that already has a space: left alone.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("requests/auth")).unwrap();
        let (mut p, _w) = Project::open(dir.path().to_path_buf()).unwrap();
        p.ensure_spaces().unwrap();
        assert!(!dir.path().join("requests/main").exists());
        assert!(!dir.path().join("project.toml").exists());
        assert_eq!(p.spaces(), ["auth"]);

        // 3. A project with an empty `spaces` and dirs on disk: listed.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), "").unwrap();
        std::fs::create_dir_all(dir.path().join("requests/auth")).unwrap();
        let (mut p, _w) = Project::open(dir.path().to_path_buf()).unwrap();
        p.ensure_spaces().unwrap();
        assert_eq!(p.meta().spaces, ["auth"]);
        assert!(!dir.path().join("requests/main").exists());
        assert!(read(&dir, "project.toml").unwrap().contains("spaces = [\"auth\"]"));

        // 4. A project with an empty `spaces` and none on disk: `main`,
        // both as a directory and in the list.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), "# keep me\n").unwrap();
        let (mut p, _w) = Project::open(dir.path().to_path_buf()).unwrap();
        p.ensure_spaces().unwrap();
        assert!(dir.path().join("requests/main").is_dir());
        assert_eq!(p.meta().spaces, ["main"]);
        assert_eq!(p.spaces(), ["main"]);
        let text = read(&dir, "project.toml").unwrap();
        assert!(text.contains("spaces = [\"main\"]") && text.contains("# keep me"), "{text}");
    }

    #[test]
    fn ensure_spaces_leaves_a_listed_project_untouched_and_is_not_journaled() {
        let (dir, mut p) = fixture();
        let before = read(&dir, "project.toml").unwrap();
        p.ensure_spaces().unwrap();
        assert_eq!(read(&dir, "project.toml").as_deref(), Some(before.as_str()));
        assert_eq!(p.spaces(), ["main", "auth"]);
        assert_eq!(p.journal_len(), 0);
    }

    #[test]
    fn list_environments_takes_the_array_order_then_unlisted_files_alphabetically() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("requests/main")).unwrap();
        std::fs::create_dir_all(dir.path().join("environments")).unwrap();
        std::fs::write(dir.path().join("project.toml"), "environments = [\"qa\", \"dev\"]\n")
            .unwrap();
        for env in ["dev", "prod", "qa"] {
            std::fs::write(dir.path().join(format!("environments/{env}.toml")), "").unwrap();
        }
        let (p, warnings) = Project::open(dir.path().to_path_buf()).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(p.environments(), ["qa", "dev", "prod"], "listed first, then the unlisted file");
        assert_eq!(p.active_env(), Some("qa"), "the array decides which one opens");
    }

    #[test]
    fn environments_warning_names_an_invalid_entry_and_a_stale_one_just_drops_out() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("requests/main")).unwrap();
        std::fs::create_dir_all(dir.path().join("environments")).unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "environments = [\"qa\", \"gone\", \"Bad Name\", \"qa\"]\n",
        )
        .unwrap();
        for env in ["dev", "qa"] {
            std::fs::write(dir.path().join(format!("environments/{env}.toml")), "").unwrap();
        }
        let (mut p, warnings) = Project::open(dir.path().to_path_buf()).unwrap();
        let w = p.environments_warning().expect("an invalid entry warns").to_string();
        assert!(w.contains("Bad Name"), "{w}");
        assert!(warnings.contains(&w), "open reports it too: {warnings:?}");
        assert_eq!(p.environments(), ["qa", "dev"], "a duplicate and a name with no file drop out");

        std::fs::write(dir.path().join("project.toml"), "environments = [\"qa\"]\n").unwrap();
        p.invalidate_stamps();
        assert!(p.poll().0);
        assert_eq!(p.environments_warning(), None);
        assert_eq!(p.environments(), ["qa", "dev"]);
    }

    #[test]
    fn a_project_toml_without_the_environments_array_still_lists_alphabetically() {
        let (_d, p) = fixture();
        assert!(p.meta().environments.is_empty());
        assert_eq!(p.environments(), ["dev", "qa"]);
    }

    #[test]
    fn spaces_warning_names_an_invalid_entry_and_clears_when_it_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), "spaces = [\"main\", \"Bad Name\"]\n")
            .unwrap();
        std::fs::create_dir_all(dir.path().join("requests/main")).unwrap();
        let (mut p, warnings) = Project::open(dir.path().to_path_buf()).unwrap();
        let w = p.spaces_warning().expect("an invalid entry warns").to_string();
        assert!(w.contains("Bad Name"), "{w}");
        assert!(warnings.contains(&w), "open reports it too: {warnings:?}");
        assert_eq!(p.spaces(), ["main"]);

        std::fs::write(dir.path().join("project.toml"), "spaces = [\"main\"]\n").unwrap();
        p.invalidate_stamps();
        assert!(p.poll().0);
        assert_eq!(p.spaces_warning(), None);
    }

    /// `skipped` names every name the listings pass over (listed names
    /// once each, files, directories), and the open's warnings for the
    /// listed ones are exactly theirs.
    #[test]
    fn skipped_names_what_the_listings_leave_out() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "spaces = [\"main\", \"Bad Space\", \"Bad Space\"]\nenvironments = [\"Bad Env\"]\n",
        )
        .unwrap();
        // Not `Main`: on a case-insensitive disk (macOS) that is `main`.
        for d in
            ["requests/main", "requests/Other", "requests/Z z", "requests/.drafts", "environments"]
        {
            std::fs::create_dir_all(dir.path().join(d)).unwrap();
        }
        for f in [
            "environments/dev.toml",
            "environments/Staging.toml",
            "environments/notes.txt",
            // Hidden: passed over, never skipped.
            "environments/.#dev.toml",
            "environments/._dev.toml",
            "requests/.drafts/x.toml",
        ] {
            std::fs::write(dir.path().join(f), "").unwrap();
        }
        std::fs::write(dir.path().join("requests/Other/x.toml"), "").unwrap();
        std::fs::write(dir.path().join("requests/loose.toml"), "").unwrap();
        let (mut p, warnings) = Project::open_read_only(dir.path().to_path_buf()).unwrap();
        let skipped = p.skipped();
        assert_eq!(
            skipped,
            [
                Skipped::ListedSpace("Bad Space".into()),
                Skipped::ListedEnvironment("Bad Env".into()),
                Skipped::EnvironmentFile("Staging.toml".into()),
                Skipped::SpaceDir("Other".into()),
                Skipped::SpaceDir("Z z".into()),
            ]
        );
        let rels: Vec<String> = skipped.iter().map(Skipped::rel).collect();
        assert_eq!(
            rels,
            [
                "project.toml",
                "project.toml",
                "environments/Staging.toml",
                "requests/Other",
                "requests/Z z"
            ]
        );
        for s in &skipped[..2] {
            assert!(warnings.contains(&s.warning().unwrap()), "{s:?} in {warnings:?}");
        }
        assert_eq!(skipped[2].warning(), None);
        assert_eq!(p.environments(), ["dev"]);
        assert_eq!(p.spaces(), ["main"]);

        let files: Vec<Option<&str>> =
            p.listing_warnings().iter().map(|w| w.file.as_deref()).collect();
        assert_eq!(
            files,
            [
                Some("requests/.drafts/x.toml"),
                Some("requests/Other/x.toml"),
                Some("requests/loose.toml")
            ]
        );
        let dirs: Vec<Option<&str>> = p.listing_warnings().iter().map(|w| w.space_dir()).collect();
        assert_eq!(dirs, [Some(".drafts"), Some("Other"), None]);
        let joined = p.listing_warning().unwrap();
        assert!(joined.contains("requests/Other/x.toml is not in a valid space"), "{joined}");
        assert!(joined.contains("; requests/loose.toml is not in a space"), "{joined}");
    }

    /// Only the directories an op makes under `requests/` are journaled:
    /// one outside it (here a new top-level directory, as `.postui/` would
    /// be) is left to `Disk`, so undo never takes it back.
    #[test]
    fn only_directories_under_requests_are_journaled_as_made() {
        let (dir, mut p) = fixture();
        let path = RelPath::new("notes/today.toml").unwrap();
        p.transaction("t", EntryMeta::default(), |p| p.fs_write_text(&path, Some("x = 1\n")))
            .unwrap();
        p.undo().unwrap().unwrap();
        assert!(!dir.path().join("notes/today.toml").exists());
        assert!(dir.path().join("notes").is_dir(), "not the journal's to take back");

        // Nor is `requests/` itself; the space below it is.
        std::fs::remove_dir_all(dir.path().join("requests")).unwrap();
        let path = RelPath::new("requests/main/x.toml").unwrap();
        p.transaction("t", EntryMeta::default(), |p| p.fs_create_file(&path, "x = 1\n")).unwrap();
        p.undo().unwrap().unwrap();
        assert!(!dir.path().join("requests/main").exists(), "the space it made goes");
        assert!(dir.path().join("requests").is_dir(), "requests/ stays");
    }

    #[test]
    fn a_transaction_that_fails_rolls_its_ops_back_and_records_nothing() {
        let (dir, mut p) = fixture();
        let path = RelPath::new("variables.toml").unwrap();
        let r: Result<(), Error> = p.transaction("t", EntryMeta::default(), |p| {
            p.fs_write_text(&path, Some("[changed]\n"))?;
            Err(Error::Conflict("boom".into()))
        });
        assert!(r.is_err());
        assert_eq!(
            read(&dir, "variables.toml").as_deref(),
            Some("[host]\ndefault = \"localhost\"\n")
        );
        assert_eq!(p.journal_len(), 0);
    }

    #[test]
    fn a_transaction_that_succeeds_records_one_entry_with_every_op() {
        let (dir, mut p) = fixture();
        p.transaction("t", EntryMeta::default(), |p| {
            p.fs_write_text(&RelPath::new("variables.toml").unwrap(), Some("[a]\n"))?;
            p.fs_rename(
                &RelPath::new("requests/main/ping.toml").unwrap(),
                &RelPath::new("requests/main/pong.toml").unwrap(),
            )?;
            Ok(())
        })
        .unwrap();
        assert_eq!(p.journal_len(), 1);
        assert!(dir.path().join("requests/main/pong.toml").is_file());
        let entry = p.journal.pop_undo().unwrap();
        assert_eq!(entry.ops.len(), 2);
        assert!(matches!(entry.ops[0], Op::Text { .. }));
        assert!(matches!(entry.ops[1], Op::Renamed { .. }));
    }

    fn bump_mtime(path: &std::path::Path) {
        // Coarse-mtime filesystems need the clock to move.
        let t = std::fs::metadata(path).unwrap().modified().unwrap()
            + std::time::Duration::from_secs(2);
        std::fs::File::open(path).unwrap().set_modified(t).unwrap();
    }

    #[test]
    fn poll_is_quiet_until_a_watched_file_changes_then_re_reads() {
        let (dir, mut p) = fixture();
        assert_eq!(p.poll(), (false, Vec::new()));
        std::fs::write(
            dir.path().join("variables.toml"),
            "[host]\ndefault = \"changed\"\n[extra]\n",
        )
        .unwrap();
        bump_mtime(&dir.path().join("variables.toml"));
        let (changed, warnings) = p.poll();
        assert!(changed && warnings.is_empty(), "{warnings:?}");
        assert!(p.variables().vars.contains_key("extra"));
        assert_eq!(p.active_env(), Some("dev"), "the active env is kept");
        assert!(!p.poll().0);
    }

    #[test]
    fn poll_relists_requests_when_a_watched_file_changes() {
        let (dir, mut p) = fixture();
        std::fs::write(
            dir.path().join("requests/main/extra.toml"),
            "name = \"Extra\"\nmethod = \"GET\"\nurl = \"u\"\n",
        )
        .unwrap();
        bump_mtime(&dir.path().join("project.toml"));
        let (changed, warnings) = p.poll();
        assert!(changed && warnings.is_empty(), "{warnings:?}");
        assert!(p.requests().iter().any(|l| l.slug == "main/extra"));
    }

    #[test]
    fn poll_re_reads_the_requests_the_editor_holds_open() {
        let (dir, mut p) = fixture();
        p.open_request("main/ping").unwrap();
        p.open_request("auth/login").unwrap();
        std::fs::write(
            dir.path().join("requests/main/ping.toml"),
            "method = \"GET\"\nurl = \"outside\"\n",
        )
        .unwrap();
        std::fs::remove_file(dir.path().join("requests/auth/login.toml")).unwrap();
        p.invalidate_stamps();
        assert!(p.poll().0);
        assert_eq!(p.held_request("main/ping").unwrap().url, "outside");
        assert!(
            p.held_request("auth/login").is_some(),
            "a vanished request keeps its entry — the seed stamp is what the \
             drift check needs, and dropping it would answer \"clean\""
        );
    }

    #[test]
    fn poll_with_a_broken_file_warns_and_keeps_the_previous_value() {
        let (dir, mut p) = fixture();
        std::fs::write(dir.path().join("variables.toml"), "[host\n").unwrap();
        bump_mtime(&dir.path().join("variables.toml"));
        let (changed, warnings) = p.poll();
        assert!(changed);
        assert!(warnings.iter().any(|w| w.contains("variables.toml")));
        assert!(p.variables().vars.contains_key("host"));
    }

    #[test]
    fn poll_notices_a_new_space_dir_and_a_deleted_active_env() {
        let (dir, mut p) = fixture();
        std::fs::create_dir_all(dir.path().join("requests/new")).unwrap();
        bump_mtime(&dir.path().join("requests"));
        assert!(p.poll().0);
        assert_eq!(p.spaces(), ["main", "auth", "new"]);
        std::fs::remove_file(dir.path().join("environments/dev.toml")).unwrap();
        bump_mtime(&dir.path().join("environments"));
        let (_, warnings) = p.poll();
        assert!(warnings.iter().any(|w| w.contains("no longer exists")));
        assert_eq!(p.active_env(), None);
    }

    /// #262: an op between a hand-made space directory and the poll
    /// leaves the new space for the poll: request ops, and the space ops
    /// that refuse or change nothing.
    #[test]
    fn an_op_before_the_poll_leaves_a_new_space_dir_for_it() {
        type ProjectOp = fn(&mut Project);
        let ops: [(&str, ProjectOp); 9] = [
            ("create", |p| {
                let req = crate::model::HttpRequest::default();
                p.create_request_in("main", "Fresh", None, req).unwrap();
            }),
            ("rename", |p| {
                p.rename_request("main/ping", "Pong").unwrap();
            }),
            ("move", |p| {
                p.move_request("main/ping", "auth").unwrap();
            }),
            ("move the top space up", |p| {
                assert!(p.move_space("main", -1).unwrap().is_none());
            }),
            ("create a taken space", |p| {
                p.create_space("Auth").unwrap_err();
            }),
            ("rename onto a taken space", |p| {
                p.rename_space("main", "Auth").unwrap_err();
            }),
            ("delete a missing space", |p| {
                p.delete_space("nope").unwrap_err();
            }),
            ("an unchanged space order", |p| {
                let order = ["main", "auth", "new"].map(String::from);
                assert!(p.set_space_order(&order).unwrap().is_none());
            }),
            ("what is skipped", |p| {
                p.skipped();
            }),
        ];
        for (what, op) in ops {
            let (dir, mut p) = fixture();
            std::fs::create_dir_all(dir.path().join("requests/new")).unwrap();
            op(&mut p);
            assert!(p.poll().0, "{what}: the poll still sees the new space");
            assert_eq!(p.spaces(), ["main", "auth", "new"], "{what}");
        }
    }

    /// #262: a space directory an op makes itself (a listed space with no
    /// directory, as git leaves an empty one), and the rollback that takes
    /// one back, change no space, so they leave the poll nothing to do.
    #[test]
    fn a_space_dir_an_op_makes_or_rolls_back_is_no_outside_change() {
        type ProjectOp = fn(&mut Project);
        let ops: [(&str, ProjectOp); 4] = [
            ("create", |p| {
                let req = crate::model::HttpRequest::default();
                p.create_request_in("auth", "Fresh", None, req).unwrap();
            }),
            ("move", |p| {
                p.move_request("main/ping", "auth").unwrap();
            }),
            ("save", |p| {
                let req = crate::model::HttpRequest::default();
                p.save_request("auth/login", &req).unwrap();
            }),
            ("rollback", |p| {
                p.transaction("make", EntryMeta::default(), |p| {
                    p.fs_create_dir(&space_rel("auth")?)?;
                    Err::<(), _>(Error::Edit("late failure".into()))
                })
                .unwrap_err();
            }),
        ];
        for (what, op) in ops {
            let (dir, mut p) = fixture();
            let requests = dir.path().join("requests");
            std::fs::remove_dir_all(requests.join("auth")).unwrap();
            p.relist();
            assert_eq!(p.spaces(), ["main", "auth"], "{what}: listed, so still a space");
            op(&mut p);
            assert_eq!(requests.join("auth").is_dir(), what != "rollback", "{what}");
            assert!(!p.changed_on_disk(), "{what}: the op's own change");
        }
    }

    /// #262: a space directory made by hand while an op runs is left for
    /// the poll, beside the op's own space directory.
    #[test]
    fn a_space_dir_made_during_an_op_is_left_for_the_poll() {
        let (dir, mut p) = fixture();
        let requests = dir.path().join("requests");
        std::fs::remove_dir_all(requests.join("auth")).unwrap();
        p.transaction("make", EntryMeta::default(), |p| {
            p.fs_create_dir(&space_rel("auth")?)?;
            std::fs::create_dir(p.disk.root().join("requests/new")).unwrap();
            p.fs_create_file(&request_rel("auth/fresh")?, "url = \"u\"\n")
        })
        .unwrap();
        assert!(p.poll().0);
        assert_eq!(p.spaces(), ["main", "auth", "new"]);
    }

    /// #262: the poll reloads when the spaces under `requests/` change: an
    /// unlisted space's directory made, renamed or removed by hand. A
    /// directory skipped for its name changes no space, so it does not
    /// reload.
    #[test]
    fn the_poll_compares_the_spaces_under_requests() {
        let (dir, mut p) = fixture();
        let requests = dir.path().join("requests");
        std::fs::create_dir(requests.join("extra")).unwrap();
        std::fs::write(requests.join("extra/hi.toml"), "method = \"GET\"\nurl = \"u\"\n").unwrap();
        assert!(p.poll().0, "a new unlisted space");
        assert!(p.requests().iter().any(|l| l.slug == "extra/hi"), "and its requests");
        std::fs::rename(requests.join("extra"), requests.join("other")).unwrap();
        assert!(p.poll().0, "an unlisted space renamed");
        assert_eq!(p.spaces(), ["main", "auth", "other"]);
        std::fs::remove_dir_all(requests.join("other")).unwrap();
        assert!(p.poll().0, "an unlisted space removed");
        assert_eq!(p.spaces(), ["main", "auth"]);
        std::fs::create_dir(requests.join("Bad Name")).unwrap();
        assert!(!p.poll().0, "a directory skipped for its name");
    }

    #[test]
    fn invalidate_stamps_forces_the_next_poll() {
        let (_d, mut p) = fixture();
        assert!(!p.poll().0);
        p.invalidate_stamps();
        assert!(p.poll().0);
    }

    #[test]
    fn reload_all_re_reads_held_requests_and_keeps_vanished_ones() {
        let (dir, mut p) = fixture();
        p.open_request("main/ping").unwrap();
        p.open_request("auth/login").unwrap();
        std::fs::write(
            dir.path().join("requests/main/ping.toml"),
            "method = \"GET\"\nurl = \"outside\"\n",
        )
        .unwrap();
        std::fs::remove_file(dir.path().join("requests/auth/login.toml")).unwrap();
        p.reload_all();
        assert_eq!(p.held_request("main/ping").unwrap().url, "outside");
        assert_eq!(
            p.held_request("auth/login").unwrap().url,
            "https://{{host}}/login",
            "the entry and its seed stamp survive; only the body is refreshed"
        );
        assert_eq!(p.held_request_drift("auth/login"), Some(HeldDrift::Vanished));
    }

    #[test]
    fn a_migration_refuses_to_run_over_a_backup_the_user_already_has() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("environments")).unwrap();
        std::fs::write(dir.path().join("project.toml"), "").unwrap();
        let legacy = "[groups.region]\nmembers = [\"host\"]\n";
        std::fs::write(dir.path().join("variables.toml"), legacy).unwrap();
        std::fs::write(dir.path().join("variables.toml.bak"), "theirs").unwrap();
        std::fs::write(dir.path().join("environments/dev.toml"), "").unwrap();
        let (mut p, _w) = Project::open(dir.path().to_path_buf()).unwrap();
        let r = p.apply_migration();
        assert!(matches!(r, Err(Error::AlreadyExists(_))), "{r:?}");
        assert_eq!(read(&dir, "variables.toml").unwrap(), legacy, "the original is untouched");
        assert_eq!(read(&dir, "variables.toml.bak").unwrap(), "theirs", "so is their backup");
        assert!(p.pending_migration().is_some(), "still offered once the .bak is moved aside");
    }

    #[test]
    fn a_legacy_project_offers_a_migration_and_applying_it_backs_up_once() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("environments")).unwrap();
        std::fs::write(dir.path().join("project.toml"), "").unwrap();
        // Stage-6 shape: a `[groups]` table `migrate::needs_migration` recognises.
        std::fs::write(
            dir.path().join("variables.toml"),
            "[groups.region]\nmembers = [\"host\"]\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("environments/dev.toml"), "").unwrap();
        let (mut p, _w) = Project::open(dir.path().to_path_buf()).unwrap();
        assert!(p.pending_migration().is_some());
        assert!(p.variables().vars.is_empty(), "legacy files stay inert");
        let notes = p.apply_migration().unwrap();
        assert!(p.pending_migration().is_none());
        assert!(dir.path().join("variables.toml.bak").is_file());
        let bak = read(&dir, "variables.toml.bak").unwrap();
        assert!(bak.contains("[groups.region]"));
        let _ = notes;
        // A second apply is refused; the .bak is untouched.
        assert!(matches!(p.apply_migration(), Err(Error::NothingPending)));
        assert_eq!(read(&dir, "variables.toml.bak").unwrap(), bak);
    }

    /// The migration is one journal entry: undo puts every rewritten file
    /// back byte-for-byte and takes the `.bak` copies it made with it.
    #[test]
    fn undo_of_a_migration_restores_the_originals_and_removes_the_baks() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("environments")).unwrap();
        std::fs::write(dir.path().join("project.toml"), "").unwrap();
        let legacy_vars = "[tier]\n[tier.options.gold]\nvalue = \"g-1\"\n";
        std::fs::write(dir.path().join("variables.toml"), legacy_vars).unwrap();
        std::fs::write(dir.path().join("environments/dev.toml"), "").unwrap();

        let (mut p, _w) = Project::open(dir.path().to_path_buf()).unwrap();
        assert!(p.pending_migration().is_some());
        p.apply_migration().unwrap();
        let migrated_vars = read(&dir, "variables.toml").unwrap();
        assert_ne!(migrated_vars, legacy_vars, "the apply rewrote variables.toml");
        assert!(dir.path().join("variables.toml.bak").is_file());
        assert_eq!(p.journal_len(), 1, "the whole migration is one entry");

        assert!(p.undo().unwrap().is_some());
        assert_eq!(
            read(&dir, "variables.toml").as_deref(),
            Some(legacy_vars),
            "undo restores the original text"
        );
        assert!(
            !dir.path().join("variables.toml.bak").exists(),
            "undo takes the backup it made with it"
        );

        assert!(p.redo().unwrap().is_some());
        assert_eq!(read(&dir, "variables.toml").unwrap(), migrated_vars);
        assert!(dir.path().join("variables.toml.bak").is_file());
    }

    /// Ported from the app's `ProjectContext` test
    /// `retrying_a_partly_applied_migration_keeps_the_original_bak`, and
    /// re-scoped now that the apply is one transaction: a failure part-way
    /// can no longer leave a *partly* applied migration behind — the
    /// rollback puts the original text back and removes the `.bak` it had
    /// already made — so the retry sees a pristine project and saves the
    /// original as its backup.
    #[test]
    fn a_failed_migration_rolls_back_and_the_retry_still_backs_up_the_original() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("environments")).unwrap();
        std::fs::write(dir.path().join("project.toml"), "").unwrap();
        // A stage-6 enumerated variable: the conversion rewrites
        // `variables.toml` first and then every environment file, so an
        // environment that cannot be written fails the apply part-way.
        let legacy_vars = "[tier]\n[tier.options.gold]\nvalue = \"g-1\"\n";
        std::fs::write(dir.path().join("variables.toml"), legacy_vars).unwrap();
        std::fs::write(dir.path().join("environments/dev.toml"), "").unwrap();
        // A directory where the env file's backup must go: the env write
        // fails after `variables.toml` has already been backed up and
        // rewritten.
        std::fs::create_dir(dir.path().join("environments/dev.toml.bak")).unwrap();

        let (mut p, _w) = Project::open(dir.path().to_path_buf()).unwrap();
        assert!(p.pending_migration().is_some());
        assert!(p.apply_migration().is_err(), "the env write must fail");

        assert_eq!(
            read(&dir, "variables.toml").as_deref(),
            Some(legacy_vars),
            "the rollback put the live file back"
        );
        assert!(
            !dir.path().join("variables.toml.bak").exists(),
            "...and removed the backup the failed attempt had made"
        );
        assert_eq!(p.journal_len(), 0, "a rolled-back apply journals nothing");

        // Clear the obstruction and retry.
        std::fs::remove_dir(dir.path().join("environments/dev.toml.bak")).unwrap();
        assert!(p.pending_migration().is_some(), "still retryable");
        p.apply_migration().unwrap();

        assert_eq!(
            read(&dir, "variables.toml.bak").as_deref(),
            Some(legacy_vars),
            "the retry must not overwrite the original with migrated text"
        );
    }

    #[test]
    fn declining_stops_the_offer_for_the_session() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("environments")).unwrap();
        std::fs::write(dir.path().join("project.toml"), "").unwrap();
        std::fs::write(
            dir.path().join("variables.toml"),
            "[groups.region]\nmembers = [\"host\"]\n",
        )
        .unwrap();
        let (mut p, _w) = Project::open(dir.path().to_path_buf()).unwrap();
        p.decline_migration();
        assert!(p.pending_migration().is_none());
        p.invalidate_stamps();
        p.poll();
        assert!(p.pending_migration().is_none());
    }

    #[test]
    fn edit_project_toml_never_writes_a_document_meta_rejects() {
        let (dir, mut p) = fixture();
        let before = read(&dir, "project.toml").unwrap();
        let r = p.edit_project_toml(|doc| doc["bogus_key"] = toml_edit::value(1));
        assert!(matches!(r, Err(Error::Parse { .. })), "{r:?}");
        assert_eq!(read(&dir, "project.toml").as_deref(), Some(before.as_str()));
        assert_eq!(p.journal_len(), 0);
    }

    #[test]
    fn a_failed_transaction_restores_the_in_memory_documents() {
        let (dir, mut p) = fixture();
        p.open_request("main/ping").unwrap();
        let path = RelPath::new("variables.toml").unwrap();
        let from = RelPath::new("requests/main/ping.toml").unwrap();
        let to = RelPath::new("requests/main/renamed.toml").unwrap();
        let r: Result<(), Error> = p.transaction("t", EntryMeta::default(), |p| {
            p.spaces.push("bogus".to_string());
            p.active_env = None;
            p.secrets
                .entry("dev".to_string())
                .or_default()
                .insert("k".to_string(), "v".to_string());
            p.fs_write_text(&path, Some("[changed]\n"))?;
            p.fs_rename(&from, &to)?;
            if let Some(req) = p.open_requests.shift_remove("main/ping") {
                p.open_requests.insert("main/renamed".to_string(), req);
            }
            Err(Error::Conflict("boom".into()))
        });
        assert!(r.is_err());
        assert_eq!(p.spaces(), ["main", "auth"]);
        assert_eq!(p.active_env(), Some("dev"));
        assert!(p.secrets().get("dev").is_none());
        assert_eq!(
            read(&dir, "variables.toml").as_deref(),
            Some("[host]\ndefault = \"localhost\"\n")
        );
        assert_eq!(p.journal_len(), 0);
        assert!(p.held_request("main/ping").is_some(), "the rename was rolled back");
        assert!(p.held_request("main/renamed").is_none());
    }

    #[test]
    fn a_failed_transaction_that_never_touched_a_held_request_reports_no_drift() {
        let (_dir, mut p) = fixture();
        p.open_request("main/ping").unwrap();
        let path = RelPath::new("variables.toml").unwrap();
        let r: Result<(), Error> = p.transaction("t", EntryMeta::default(), |p| {
            p.fs_write_text(&path, Some("[changed]\n"))?;
            Err(Error::Conflict("boom".into()))
        });
        assert!(r.is_err());
        assert_eq!(
            p.held_request_drift("main/ping"),
            None,
            "the rollback restores memory with the pre-transaction seed stamp, not a placeholder"
        );
    }

    #[test]
    fn peek_display_name_reads_an_unopened_project_and_never_writes() {
        // A named project: the declared name wins.
        let named = tempfile::tempdir().unwrap();
        std::fs::write(named.path().join("project.toml"), "name = \"Alpha\"\n").unwrap();
        assert_eq!(Project::peek_display_name(named.path()), "Alpha");

        // A bare directory (no project.toml at all): today's fallback,
        // `display_name` of the default meta — the directory's own name.
        let bare = tempfile::tempdir().unwrap();
        let bare_root = bare.path().join("my-project");
        std::fs::create_dir(&bare_root).unwrap();
        assert_eq!(Project::peek_display_name(&bare_root), "my-project");
        assert!(!bare_root.join("project.toml").exists(), "peek must not write");

        // A project.toml that does not parse: same fallback, and the
        // broken file is left exactly as it was.
        let broken = tempfile::tempdir().unwrap();
        let broken_root = broken.path().join("busted");
        std::fs::create_dir(&broken_root).unwrap();
        let toml = broken_root.join("project.toml");
        std::fs::write(&toml, "name = [unclosed\n").unwrap();
        assert_eq!(Project::peek_display_name(&broken_root), "busted");
        assert_eq!(
            std::fs::read_to_string(&toml).unwrap(),
            "name = [unclosed\n",
            "peek must leave the unparsable file untouched"
        );
    }

    #[test]
    fn open_error_naming_a_file_shows_it_before_the_reason() {
        let e = OpenError {
            root: PathBuf::from("/p"),
            file: "project.toml".into(),
            error: "expected a value".into(),
        };
        assert_eq!(e.to_string(), "project.toml: expected a value");
    }

    #[test]
    fn open_error_with_no_file_shows_the_reason_alone() {
        let e = OpenError {
            root: PathBuf::from("/p"),
            file: String::new(),
            error: "create environments: Permission denied".into(),
        };
        assert_eq!(e.to_string(), "create environments: Permission denied");
    }
}
