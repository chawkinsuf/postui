//! Curl import and export flows (spec
//! `docs/superpowers/specs/2026-10-11-curl-import-export-design.md`).
//! Split from `app.rs`; every method here is `impl App`.

use super::*;
use crate::curl_import::{CreatedImport, CurlImportRun, CurlReplace, CurlVariables, PasteNotes};
use postui_core::curl::{CurlBatch, CurlError, CurlErrorKind, CurlImport};

/// The most curl commands one import takes (spec 2026-10-30
/// import-without-prompt S12): no one imports hundreds at once.
pub(super) const CURL_IMPORT_LIMIT: usize = 50;

/// The key of the no-repeat memory (`App::curl_noticed`, spec 2026-10-15
/// curl import visibility V3) and of postui's own copy
/// (`App::clipboard_written`, V4) for clipboard `text`, by line without the ends:
/// `\n` and `\r\n` endings, or a trailing newline, give the same key.
pub(super) fn curl_key(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    text.trim().lines().for_each(|line| line.hash(&mut h));
    h.finish()
}

/// Whether `parsed` is curl the import takes: past the limit it refuses
/// (S12).
fn import_takes(parsed: &Result<CurlBatch, CurlError>) -> bool {
    parsed.as_ref().is_ok_and(|b| b.commands.len() <= CURL_IMPORT_LIMIT)
}

impl App {
    /// The curl import notice (spec 2026-10-15 curl import visibility V3,
    /// V4, V10, #240): with the `curl_button` setting on, a toast with an
    /// Import button saying the clipboard holds curl the import would take,
    /// once per text. Run at launch, on a focus gain and when the setting
    /// is turned on, wherever it runs: under a dialog or the edit flag's
    /// waiting screen the notice waits for them to go
    /// ([`Self::arm_pending_toasts`]). `true` when there is a new notice.
    pub fn check_clipboard(&mut self) -> bool {
        if !self.ui_settings.curl_button {
            return false;
        }
        let text = self.clipboard.read().unwrap_or_default();
        // Only curl the import takes is ever known, so known text needs no
        // parse. Text postui copied is not news (V4, #259).
        let key = Some(curl_key(&text));
        if key == self.curl_noticed
            || key == self.clipboard_written
            || !import_takes(&postui_core::curl::parse(&text))
        {
            return false;
        }
        self.curl_noticed = key;
        let at = crate::keyroute::SpellCtx {
            profile: self.profile(),
            surface: crate::keyroute::Surface::Sidebar,
            ..Default::default()
        };
        // Spelled once, here: Paste's default key is the same in both
        // profiles, and the notice is short-lived.
        let hint =
            self.key_spelled(at, &Action::Paste).map(|key| format!("or {key} in the sidebar"));
        let message = "Clipboard holds a curl command";
        self.toasts.push_curl_notice(message, hint.unwrap_or_default(), text, &mut self.anims);
        self.arm_pending_toasts();
        true
    }

    /// A click on the curl import notice (V3, #240). Import imports the
    /// text the notice reported, as the sidebar's ctrl+v would: into the
    /// cursor row's folder (V2). On the Manage screen too, where the
    /// palette's import also runs (V10). The × takes it down.
    pub(super) fn press_curl_notice(&mut self, part: crate::components::toast::NoticePart) -> bool {
        use crate::components::toast::NoticePart;
        match part {
            NoticePart::Panel => true,
            NoticePart::Close => {
                self.toasts.take_curl_notice(&mut self.anims);
                true
            }
            NoticePart::Import => {
                let folder = self.sidebar_import_folder();
                // Its text was marked as known when the notice showed.
                self.import_with(folder, |_, reported| {
                    let text = reported.unwrap_or_default();
                    postui_core::curl::parse(&text).map_err(|e| e.to_string())
                });
                // Through `update`, as the other imports are, so the
                // dispatch tail and `sync_jq` see a request it opened.
                self.update(Action::Render)
            }
        }
    }

    /// The clipboard's curl commands, read as every import reads them (a
    /// clipboard that can't be read is empty, which holds none). Curl the
    /// import would take is marked as known, with the setting on or off:
    /// the notice never names curl an import has read.
    fn read_clipboard_curl(&mut self) -> Result<CurlBatch, CurlError> {
        let text = self.clipboard.read().unwrap_or_default();
        let parsed = postui_core::curl::parse(&text);
        if import_takes(&parsed) {
            self.curl_noticed = Some(curl_key(&text));
        }
        parsed
    }

    /// The commands of `parsed`, else a toast saying why there are none.
    fn curl_or_toast(&mut self, parsed: Result<CurlBatch, String>) -> Option<CurlBatch> {
        match parsed {
            Ok(batch) => Some(batch),
            Err(e) => {
                self.toasts.push(e, ToastKind::Error);
                None
            }
        }
    }

    /// `Action::ImportCurl` (spec §4.2 steps 1–2): clipboard → parse →
    /// dirty gate → first prompt. A failure toasts and creates nothing.
    /// A ctrl+v on the sidebar is this, into the cursor row's folder (spec
    /// 2026-10-15 curl import visibility V1, V2, V6).
    pub(super) fn import_curl(&mut self, folder: Option<String>) -> bool {
        self.import_with(folder, |app, _| app.read_clipboard_curl().map_err(|e| e.to_string()))
    }

    /// The folder a sidebar import lands in: the cursor row's (V2).
    pub(super) fn sidebar_import_folder(&self) -> Option<String> {
        self.sidebar.import_folder(&self.active_space())
    }

    /// A terminal's paste into the sidebar, which takes no text (V1, V7):
    /// its text's curl imports into the cursor row's folder. That text
    /// need not be the clipboard's (shift+Insert's PRIMARY, a paste
    /// history), so it is not marked as known and its error says "paste".
    pub(super) fn import_pasted_curl(&mut self, text: &str) -> bool {
        let folder = self.sidebar_import_folder();
        self.import_with(folder, |_, _| {
            postui_core::curl::parse(text).map_err(|e| match e.kind {
                CurlErrorKind::NotCurl => "the paste holds no curl command".to_string(),
                _ => e.to_string(),
            })
        })
    }

    /// Every import's entry: a project to land in before anything is
    /// read, then `read`'s commands, the dirty gate and the first prompt.
    /// A refusal toasts.
    ///
    /// Past the project check every import takes the curl import notice
    /// down, one whose text then holds no curl too, here and only here
    /// (spec 2026-10-15 curl import visibility
    /// V6, #240), so no Import after it brings the same curl in again,
    /// whichever way the import came: the palette, ctrl+v, a terminal's
    /// paste or the notice's own Import. `read` gets the text the notice
    /// reported, which that Import imports. A refusal after the read (an
    /// input that won't close, a cancelled unsaved-changes question)
    /// leaves it gone, a named cost: ctrl+v still imports the clipboard.
    fn import_with(
        &mut self,
        folder: Option<String>,
        read: impl FnOnce(&mut Self, Option<String>) -> Result<CurlBatch, String>,
    ) -> bool {
        if self.refuse_without_project() {
            return true;
        }
        let reported = self.toasts.take_curl_notice(&mut self.anims);
        let parsed = read(self, reported);
        if let Some(batch) = self.curl_or_toast(parsed) {
            self.start_curl_import(batch, folder);
        }
        true
    }

    /// The import's dirty gate, then its first prompt. A paste of more
    /// than [`CURL_IMPORT_LIMIT`] commands imports nothing.
    fn start_curl_import(&mut self, batch: CurlBatch, folder: Option<String>) {
        let n = batch.commands.len();
        if n > CURL_IMPORT_LIMIT {
            let msg = format!("{n} curl commands; import at most {CURL_IMPORT_LIMIT} at a time");
            return self.toasts.push(msg, ToastKind::Error);
        }
        // An input that refuses to close stops the import (#227, the #75
        // rule): an import can declare secrets (`variables.toml` and the
        // secrets file), the state a Manager input belongs to, so the
        // refused typing must not be carried across it. It stops whatever
        // the paste holds, rather than looking for secrets first: simpler,
        // and a refused input is rare. A plain open or create of a request
        // writes no variables, which is why those go on past a refusal
        // through `leaving_unsaved`'s check alone
        // (`a_refused_close_in_the_dirty_gate_check_fails_no_action`).
        // The inputs that did close stay closed, as for every
        // `close_inputs_or_stop` caller.
        if !self.close_inputs_or_stop(true) {
            return;
        }
        let run = Box::new(CurlImportRun::new(batch, folder));
        // Each create opens its request, replacing the editor: ask once,
        // up front. Discard discards there and then, so skipping every
        // prompt afterwards still leaves what the answer said. The gate
        // asks through `leaving_unsaved` like every other, so none can
        // forget the cell; its close is a no-op after the one above.
        if self.leaving_unsaved() {
            self.dirty_gate_split(
                "import",
                Action::BeginCurlImport { run: run.clone(), discard: false },
                Action::BeginCurlImport { run, discard: true },
            );
        } else {
            self.push_curl_prompt(*run);
        }
    }

    /// `Action::BeginCurlImport`: the dirty gate's answer, then the first
    /// prompt. A saved request's discard is `Action::DiscardChanges`; a
    /// scratch request has nothing to go back to, so it becomes a blank
    /// one: a fresh scratch, its body's engine state, its response and its
    /// send gone with the old text ([`Self::drop_old_scratch`]), but with
    /// the shadow kept so the discard is an undo step.
    pub(super) fn begin_curl_import(&mut self, run: CurlImportRun, discard: bool) -> bool {
        if discard {
            if self.editor.slug.is_some() {
                self.update(Action::DiscardChanges);
            } else {
                self.flush_field_session();
                self.no_coalesce = true;
                self.reseed_editor(None, postui_core::model::HttpRequest::default());
                self.editor.set_saved(None);
                self.drop_old_scratch();
                self.toasts.push(format!("Request discarded{}", self.undo_hint()), ToastKind::Info);
            }
        }
        self.push_curl_prompt(run);
        true
    }

    /// The name prompt for `run`'s current command (spec §4.2 step 3). A
    /// command that needs none (spec 2026-10-30 import-without-prompt S1)
    /// is created at once, as Enter on its prompt would, and the run goes
    /// on to the next; past the last, the summary. A create that refuses
    /// has said why, and its prompt comes up after all (S8).
    pub(super) fn push_curl_prompt(&mut self, mut run: CurlImportRun) {
        // A loop, not `advance_curl_import`: a long paste of silent creates
        // never nests.
        loop {
            let space = self.active_space();
            let folder = run.folder.clone().unwrap_or_else(|| space.clone());
            // Spelled by shown names, as the create reads it (spec
            // 2026-11-03 create folders F18a).
            let shown = self.display_folder_path(&folder);
            let suggested = run.current().suggested_name();
            // A name already taken, or one that reads as no name, is the
            // user's to settle (S4).
            let free = self.request_name_free(&shown, &suggested);
            let name = self.free_request_name(&shown, &suggested);
            // The prompt speaks folders inside the space, as New request does.
            let prefill = format!("{}{name}", self.prompt_folder_prefix(&folder));
            if !(free && self.create_unasked(&mut run, &prefill)) {
                return self.push_modal(Modal::Prompt {
                    title: run.title(),
                    input: LineInput::new(&prefill),
                    kind: PromptKind::ImportCurl(Box::new(run)),
                    revealed: false,
                });
            }
            if !run.advance() {
                return self.finish_curl_import(&run);
            }
        }
    }

    /// Whether `base` reads as a request name in `folder` (spelled by shown
    /// names, [`App::display_folder_path`]), as the create will read it,
    /// that no request there has.
    fn request_name_free(&self, folder: &str, base: &str) -> bool {
        let path = format!("{folder}/{base}");
        // Read as the create reads it (spec 2026-11-03 create folders
        // F18a): a segment can name a folder by its shown name.
        self.project().is_some_and(|p| {
            p.resolve_display_path(&path)
                .is_ok_and(|(folder, _, leaf)| !p.sibling_name_taken(&folder, &leaf, None))
        })
    }

    /// Creates `run`'s current command as `name` without asking, when it
    /// needs no prompt (spec 2026-10-30 import-without-prompt S1–S3, S11):
    /// it has a `# @name`, it ignored nothing but harmless flags and a
    /// `| …` pipeline, the paste has no other shell lines, and its
    /// variables raise nothing. `true` when it was created. An environment
    /// file that can't be read does not stop the try: the create reports
    /// it, and the prompt follows (S8).
    fn create_unasked(&mut self, run: &mut CurlImportRun, name: &str) -> bool {
        let import = run.current();
        // What another shell line did (`alias`, `source`) is unknown, as
        // for the paste's values (curl spec R7).
        if import.named.is_none() || import.ignores_sent || run.notes.skipped_lines > 0 {
            return false;
        }
        let vars = self.curl_variables(import, &Default::default());
        if vars.as_ref().is_ok_and(|v| !v.raise_nothing()) {
            return false;
        }
        // This can run inside the previous prompt's actions (Enter on the
        // command before), whose loop would bring that prompt back over
        // this one on a refusal left flagged: taken first, then put back,
        // as `commit_settings_edit` does for a write inside other actions.
        let outer = std::mem::take(&mut self.last_action_failed);
        let created = self.create_current(run, name, vars);
        self.last_action_failed = outer;
        created
    }

    /// `base`, else `base 2`, `base 3`, …: the first name no request in
    /// `folder` answers to (spec R8). A `base` with folders in it
    /// (`api/List`) numbers its leaf, in the folder it points into, read as
    /// the create will read it; one the create refuses is left as it is,
    /// for the prompt to say why.
    fn free_request_name(&self, folder: &str, base: &str) -> String {
        let Some(p) = self.project() else {
            return base.to_string();
        };
        let path = format!("{folder}/{base}");
        let Ok((folder, _, leaf)) = p.resolve_display_path(&path) else {
            return base.to_string();
        };
        if !p.sibling_name_taken(&folder, &leaf, None) {
            return base.to_string();
        }
        let n = (2..)
            .find(|n| !p.sibling_name_taken(&folder, &format!("{leaf} {n}"), None))
            .expect("some suffix is free");
        format!("{} {n}", base.trim_end())
    }

    /// `Action::ImportCurlCreate` (spec §4.2 step 4). A refused name toasts
    /// and sets `last_action_failed`, which brings the prompt back with
    /// its run untouched (`apply_modal_result`).
    pub(super) fn import_curl_create(&mut self, mut run: CurlImportRun, name: &str) -> bool {
        let vars = self.curl_variables(run.current(), &Default::default());
        if self.create_current(&mut run, name, vars) {
            self.advance_curl_import(run);
        }
        true
    }

    /// Creates `run`'s current command as `name`, its variables as `vars`
    /// sorted them, and records it in `run`; `true` when created. A
    /// refusal toasts and sets `last_action_failed`. A request that was
    /// written but could not be opened counts as created and the run moves
    /// on: asking again would only meet its own name as taken.
    fn create_current(
        &mut self,
        run: &mut CurlImportRun,
        name: &str,
        vars: Result<CurlVariables, String>,
    ) -> bool {
        let import = run.current().clone();
        let CurlVariables { secrets, kept, reserved } = match vars {
            Ok(v) => v,
            Err(e) => {
                // In create_request_from's words, which said it before.
                let path = format!("{}/{}", self.active_space(), name.trim_start_matches('/'));
                self.toasts.push(format!("could not save {path}: {e}"), ToastKind::Error);
                self.last_action_failed = true;
                return false;
            }
        };
        let env = self.project().and_then(|p| p.active_env().map(|e| p.env_name(e)));
        let name = match self.create_request_from(name, NewAt::Import(&secrets), || import.request)
        {
            CreateOutcome::Refused => return false,
            CreateOutcome::Opened => self.editor.name.clone().unwrap_or_else(|| name.to_string()),
            CreateOutcome::Unopened(leaf) => {
                // `land` toasted why; the prompt must not come back.
                self.last_action_failed = false;
                leaf
            }
        };
        if secrets.iter().any(|(_, v)| v.is_some()) {
            run.secrets_env = env;
        }
        run.created.push(CreatedImport {
            name,
            ignored: import.ignored,
            converted: import.converted,
            secrets,
            kept,
            reserved,
        });
        true
    }

    /// `import`'s variables sorted as spec R7 says: the paste's values go
    /// in as secrets, never over a variable the project (or, for a
    /// replace, the request itself, `request_vars`) already has, nor under
    /// a reserved name. Only an enabled request variable counts: a
    /// disabled one sends nothing (U10). An environment file that can't be
    /// read is an error: what it sets is unknown.
    fn curl_variables(
        &mut self,
        import: &CurlImport,
        request_vars: &indexmap::IndexMap<String, postui_core::model::Entry>,
    ) -> Result<CurlVariables, String> {
        let mut vars =
            CurlVariables { secrets: Vec::new(), kept: Vec::new(), reserved: Vec::new() };
        for (n, v) in import.variables.iter().cloned() {
            if postui_core::varmodel::is_reserved(&n) {
                vars.reserved.push(n);
                continue;
            }
            let request = request_vars.get(&n).filter(|e| e.enabled);
            // The request's own wins at send: the project's is not asked.
            let exists = request.is_some()
                || match self.project_mut() {
                    Some(p) => p.variable_exists(&n).map_err(|e| e.to_string())?,
                    None => false,
                };
            if !exists {
                vars.secrets.push((n, v));
                continue;
            }
            // A paste's value not known is no news against the project's.
            let same = v.as_ref().is_none_or(|v| match request {
                Some(e) => e.value == *v,
                None => self.project().is_some_and(|p| p.resolved().values.get(&n) == Some(v)),
            });
            vars.kept.push((n, same));
        }
        Ok(vars)
    }

    /// `Action::ReplaceWithCurl` (spec 2026-10-14 replace-with-curl): the
    /// clipboard's one curl command replaces the request in the editor.
    /// `slug` names a sidebar row, opened first, through the dirty gate
    /// (U7). Everything that can refuse (the clipboard, the parse, the
    /// target's file, the variables' sort, a `# @name` rename's checks)
    /// runs before the gate, so a
    /// refusal only toasts and the gate's answer is never left undone. An
    /// open input that refuses to close also stops it there; that stop
    /// alone marks the action failed (`close_inputs_or_stop`'s contract),
    /// while the refusals before it only toast.
    pub(super) fn replace_with_curl(&mut self, slug: Option<String>) -> bool {
        if self.refuse_without_project() {
            return true;
        }
        // As an import's entry takes it ([`Self::import_with`]): the notice
        // must not offer the curl this replace brings in.
        self.toasts.take_curl_notice(&mut self.anims);
        let parsed = self.read_clipboard_curl().map_err(|e| e.to_string());
        let Some(batch) = self.curl_or_toast(parsed) else {
            return true;
        };
        if batch.commands.len() > 1 {
            let n = batch.commands.len();
            let msg = format!("clipboard holds {n} curl commands; replace takes one");
            self.toasts.push(msg, ToastKind::Error);
            return true;
        }
        // The editor as it stands, as Copy as curl reads it: an open cell's
        // text and an open field's keys land first, as their own steps (the
        // close commits the cell and closes the field's session; the
        // capture takes whatever else is pending). A Manager or Settings
        // input that refuses to close stops the replace, as it stops an
        // import (#227, the #75 rule): a replace declares its secrets too.
        // It closes here, before the reload below (which would cancel a
        // refused Manager input on a changed file instead) and so before
        // the checks after it: a replace those refuse leaves the inputs
        // closed, their typing saved, which is a close, not a loss.
        if !self.close_inputs_or_stop(true) {
            return true;
        }
        self.capture_undo();
        // The variables are sorted against the files as they are now, as
        // Send and Copy as curl read them (plan P6).
        self.apply(Action::ReloadProjectFiles);
        let other = slug.filter(|s| self.editor.slug.as_deref() != Some(s.as_str()));
        // The variables the request will have once open: its file's, for a
        // row that is not open yet.
        let request_vars = match &other {
            None => self.editor.variables.clone(),
            Some(s) => match self.project_mut().map(|p| p.read_request(s)) {
                Some(Ok(r)) => r.variables,
                Some(Err(e)) => {
                    let msg = format!("could not read {}: {e}", self.request_display(s));
                    self.toasts.push(msg, ToastKind::Error);
                    return true;
                }
                None => return true,
            },
        };
        let vars = match self.curl_variables(&batch.commands[0], &request_vars) {
            Ok(v) => v,
            Err(e) => {
                self.toasts.push(format!("cannot replace: {e}"), ToastKind::Error);
                return true;
            }
        };
        // A scratch has no file to rename (N4).
        let target = other.clone().or_else(|| self.editor.slug.clone());
        let rename = match (target, &batch.commands[0].named) {
            (Some(slug), Some(named)) => match self.curl_rename(&slug, named) {
                Ok(rename) => rename,
                Err(msg) => {
                    self.toasts.push(format!("cannot replace: {msg}"), ToastKind::Error);
                    return true;
                }
            },
            _ => None,
        };
        let (commands, notes) = PasteNotes::split(batch);
        let import = commands.into_iter().next().expect("checked: one command");
        let replace = CurlReplace { import, notes, vars, rename };
        match other {
            // Opening another request leaves this one: it is gated like an
            // open, through `apply_gated` as OpenRequest is, so it cannot
            // forget the cell; its close is a no-op after the one above.
            Some(slug) => {
                let replace = Box::new(replace);
                self.apply_gated("open", Action::ForceReplaceWithCurl { slug, replace })
            }
            None => {
                self.apply_curl_replace(replace);
                true
            }
        }
    }

    /// The name a paste's `# @name` renames `slug` to (replace spec §6):
    /// the part after its last `/`, the request staying in its folder (spec
    /// 2026-11-03 create folders F29, replacing N3's "a name with a `/`
    /// reads from the space's top"; mine (approved: "C")). Only an import
    /// reads the folders before it; here they are dropped, so replaying the
    /// paste that imported a request (`api/List users`) names it as the
    /// import did and changes nothing. `None` when the request already shows that name,
    /// spelled the same (N5): a different spelling, case included, is what
    /// the comment asks for, as the Rename prompt takes a case-only change.
    /// Asked before the rename's checks, so a name that changes nothing
    /// never refuses. What the rename would refuse is refused here, before
    /// the dirty gate, in its own words (N2), a file gone from disk
    /// included: the paste asks for a rename that cannot happen, and
    /// refusing before anything changes says so, where replacing without
    /// it would drop the comment unsaid (a bare curl still replaces). A
    /// rename that fails only after the gate goes on without it instead
    /// (N1), since by then the gate's answer has acted.
    fn curl_rename(&self, slug: &str, named: &str) -> Result<Option<String>, String> {
        // A name may hold a `/` (F28): one that already names the request
        // whole, as it is, changes nothing either (review round 4).
        let named = if self.names_request_as_is(slug, named) {
            named
        } else {
            named.rsplit('/').next().unwrap_or(named)
        };
        let same = self.names_request_as_is(slug, named);
        let Some(p) = self.project().filter(|_| !same) else {
            return Ok(None);
        };
        p.check_rename_request(slug, named).map_err(|e| self.rename_refusal(slug, &e))?;
        Ok(Some(named.to_string()))
    }

    /// `Action::ForceReplaceWithCurl`: opens `slug`, then replaces it.
    pub(super) fn open_and_replace(&mut self, slug: String, replace: CurlReplace) {
        self.apply(Action::ForceOpenRequest(slug.clone()));
        if self.editor.slug.as_deref() != Some(slug.as_str()) {
            // The open failed and toasted why.
            return;
        }
        // The open and the replace share an input event, and a capture
        // that sees the slug change only re-seeds: seat the opened request
        // as the shadow, so the replace is a step of its own. Here, not in
        // the shared open, where a reopen of the open request would stop
        // recording its Discard (fourth review round).
        self.seed_shadow(self.editor.slug.clone(), self.editor.current_request());
        self.apply_curl_replace(replace);
    }

    /// The replace itself (U2, U3, U5, U11). The declarations are a project
    /// step recorded before the editor changes, as extract-to-variable's
    /// are: the editor change is then the next `capture_undo`'s own step,
    /// so undoing it never reloads the request over unsaved work.
    fn apply_curl_replace(&mut self, replace: CurlReplace) {
        let CurlReplace { import, notes, vars: CurlVariables { secrets, kept, reserved }, rename } =
            replace;
        let env = self.project().and_then(|p| p.active_env().map(|e| p.env_name(e)));
        if !secrets.is_empty() {
            // The variables' names, not the request's: the editor change is
            // the next step, under its own toast.
            let names: Vec<&str> = secrets.iter().map(|(n, _)| n.as_str()).collect();
            let label = crate::undo::StepLabel::variable(&names.join(", "));
            let t = self.begin_op();
            let result = match self.project_mut() {
                Some(p) => p.declare_secrets(&secrets).map_err(|e| e.to_string()),
                None => Err(NO_PROJECT.to_string()),
            };
            self.sync_varmanager();
            self.record_project_step(t, label);
            if let Err(msg) = result {
                self.toasts.push(format!("cannot replace: {msg}"), ToastKind::Error);
                return;
            }
        }
        let display = |app: &Self| match app.editor.slug.clone() {
            Some(slug) => app.request_display(&slug),
            None => "the unsaved request".to_string(),
        };
        let old = display(self);
        // The paste's `# @name` (replace spec §6, N1): rename's own step,
        // between the declarations and the editor change, so undo takes
        // back the edit first, then the rename. A rename checked before the
        // gate can still fail on the disk (a file written while the gate
        // was up): it toasts why and the replace goes on under the old
        // name, so the declarations above are never left without the
        // request that uses them.
        let renamed = match (rename, self.editor.slug.clone()) {
            // The rename re-keys the undo shadow, so the editor change below
            // is still its own step.
            (Some(to), Some(from)) if self.rename_request(&from, &to) => Some(display(self)),
            _ => None,
        };
        // Read after the rename: the name kept is the new one, and a rename
        // alone is no field change.
        let current = self.editor.current_request();
        let replaced = postui_core::model::HttpRequest {
            name: current.name.clone(),
            jq: current.jq.clone(),
            jq_enabled: current.jq_enabled,
            jq_views: current.jq_views.clone(),
            jq_current: current.jq_current.clone(),
            checks: current.checks.clone(),
            compare: current.compare.clone(),
            variables: current.variables.clone(),
            ..import.request
        };
        self.no_coalesce = true;
        self.editor.apply_snapshot(&replaced, None);
        self.sync_active_tab();
        let changed = self.editor.current_request() != current;
        // The hint only when there is a step to undo: a curl the request
        // already matches changes nothing in the editor.
        let undoable = changed || renamed.is_some() || !secrets.is_empty();
        let saved_any = secrets.iter().any(|(_, v)| v.is_some());
        let created = CreatedImport {
            name: renamed.clone().unwrap_or_else(|| old.clone()),
            ignored: import.ignored,
            converted: import.converted,
            secrets,
            kept,
            reserved,
        };
        let secrets_env = env.as_deref().filter(|_| saved_any);
        let (parts, kind) =
            crate::curl_import::summary_parts(&[created], false, &notes, secrets_env);
        // A rename is a change even when the fields already match (N6).
        let head = match (&renamed, changed) {
            (Some(new), _) => format!("Replaced {old} from curl, renamed to {new}"),
            (None, true) => format!("Replaced {old} from curl"),
            (None, false) => format!("Nothing to replace: {old} already matches the curl"),
        };
        let text = std::iter::once(head).chain(parts).collect::<Vec<_>>().join("; ");
        let hint = if undoable { self.undo_hint() } else { String::new() };
        self.toasts.push(format!("{text}{hint}"), kind);
    }

    /// The next command's prompt, or, past the last, the summary toast
    /// (spec §4.2 step 5). The last request created is already open: each
    /// create opened its own.
    pub(super) fn advance_curl_import(&mut self, mut run: CurlImportRun) {
        if run.advance() {
            self.push_curl_prompt(run);
        } else {
            self.finish_curl_import(&run);
        }
    }

    /// The summary toast past the last command (spec §4.3).
    fn finish_curl_import(&mut self, run: &CurlImportRun) {
        if let Some((text, kind)) = run.summary() {
            self.toasts.push(text, kind);
        }
    }

    /// `Action::CopyAsCurl` (spec §5): Send's own resolution, then the
    /// command on the clipboard. Unresolved variables copy nothing.
    pub(super) fn copy_as_curl(&mut self, slug: Option<String>) -> bool {
        let live = match &slug {
            None => true,
            Some(s) => self.editor.slug.as_deref() == Some(s.as_str()),
        };
        // As Send does: an open cell's text goes out, and the variables
        // are read fresh (plan P6).
        if live {
            self.commit_table_edit();
        }
        self.apply(Action::ReloadProjectFiles);
        let req = if live {
            if self.editor.url.text().trim().is_empty() {
                self.toasts.push("cannot copy: URL is empty", ToastKind::Warning);
                return true;
            }
            self.editor.current_request()
        } else {
            let slug = slug.expect("a request that is not open has a slug");
            match self.project_mut().map(|p| p.read_request(&slug)) {
                Some(Ok(r)) if r.url.trim().is_empty() => {
                    self.toasts.push("cannot copy: URL is empty", ToastKind::Warning);
                    return true;
                }
                Some(Ok(r)) => r,
                Some(Err(e)) => {
                    let msg = format!("could not read {}: {e}", self.request_display(&slug));
                    self.toasts.push(msg, ToastKind::Error);
                    return true;
                }
                None => return true,
            }
        };
        let ctx = self.prepare_context();
        match postui_core::prepare::prepare(&req, &ctx) {
            Ok((prepared, _warnings)) => {
                let text = postui_core::curl::to_curl(&prepared);
                let msg = if postui_core::curl::includes_secrets(&req, &ctx, &prepared) {
                    "Copied as curl \u{2014} includes secret values"
                } else {
                    "Copied as curl"
                };
                self.copy_text_with_toast(&text, msg.to_string());
            }
            Err(postui_core::prepare::PrepareError::Unresolved(causes)) => {
                let msg = self.unresolved_message(&causes);
                self.toasts.push(msg, ToastKind::Error);
            }
            // Any other refusal says what is wrong on its own, and in which
            // environment, as the unresolved one does.
            Err(e) => {
                let msg = format!("{e} ({})", self.env_label_display());
                self.toasts.push(msg, ToastKind::Error);
            }
        }
        true
    }
}
