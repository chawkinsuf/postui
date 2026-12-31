use crate::action::{Action, CopyTarget, ExtractSource, TabTo};
use crate::anim::{AnimKey, Anims, ListId};
use crate::components::editor::{Editor, EditorTab, SubFocus};
use crate::components::line_input::LineInput;
use crate::components::modal::{Modal, ModalResult, ModalStack, PromptKind};
use crate::components::response::{ResponseState, SYNC_PRETTY_BYTES};
use crate::components::sidebar::{Row, RowKey};
use crate::components::table_editor::{Stop, TableSpec};
use crate::components::toast::{ToastKind, Toasts};
use crate::components::varmanager::{
    VarEditOp, VarManager, VarStructOp, VmDetail, VmFocus, var_edit_op_for,
};
use crate::components::{Component, sidebar::Sidebar};
use crate::hit::{Hit, HitMap, PointerShape, ScrollbarSpec};
use crate::http::CheckJob;
use crate::keys::KeyCombo;
use crate::layout::PaneId;
use crate::theme::Theme;
use crate::undo::Open;
pub use edit_block::{EditBlock, EditBlockButton};
use landing::{CursorAim, Landing};
use postui_core::project::{HeldDrift, OpenError, Project};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

/// The migration confirm modal's title (spec §3.3) — also how
/// `prompt_migration_if_pending` recognizes its own modal already on the
/// stack.
const MIGRATION_TITLE: &str = "Migrate variables";

/// What a write refuses with when no project is open. Every such arm is
/// already gated by `refuse_without_project`, so this is the belt to that
/// braces — it exists so no write can be attempted against an empty root.
const NO_PROJECT: &str = "no project is open";

/// What a reload toasts after it cancels a Variable Manager input that
/// refused to close (task #78): the refusal's own error reads as if the
/// typing were still there to fix.
const EDIT_DISCARDED: &str = "Edit discarded — the project was re-read from disk";

/// What a quit refused under a dialog toasts (task #85).
const CLOSE_THE_DIALOG_FIRST: &str = "Close the dialog first";

/// Wall-clock dwell the caret must rest inside a `{{token}}` before its
/// tooltip appears -- matching the original 2 ticks @ the tick's nominal
/// 100ms period. Wall-clock rather than tick-counted because the tick
/// period is adaptive (16ms while anything animates, 100ms otherwise --
/// see `main.rs`), so a tick count would race up to ~6x fast whenever
/// something else on screen was mid-animation.
const CARET_TIP_DWELL: Duration = Duration::from_millis(200);

/// Wall-clock dwell the pointer must rest on one drawn `{{token}}` before
/// its tooltip appears (task #233). Longer than the caret's: a pointer
/// crosses tokens on its way to something else far more often than a
/// caret does, and a tip that opens at once covers the text around the
/// token. A click into a token is the caret's business: it lands the
/// caret there, whose own dwell raises the tip (#135).
const POINTER_TIP_DWELL: Duration = Duration::from_millis(500);

/// How long the tooltip stays up once the pointer has moved off both its
/// token and its panel (task #360). The panel is wider than its token and
/// its pills sit at its right end, so the way to them often crosses the
/// row beside the token. A time, not a larger area around the two: that
/// would keep the tip up for as long as the pointer stays beside the
/// token.
const POINTER_TIP_GRACE: Duration = Duration::from_millis(500);

/// One thing that must stay put for a while before it counts: the token
/// the caret rests in, or the drawn token the pointer rests on. The
/// variable tooltip opens once its dwell is done, so a caret or pointer
/// only passing through never flashes one up. Tracked on every `Tick`.
#[derive(Debug)]
struct Dwell<T> {
    /// What is resting, and since when.
    on: Option<(T, Instant)>,
    /// Whether `on` has rested past its dwell, kept apart from the clock
    /// so [`Dwell::track`] reports the one tick it crosses (for the
    /// redraw) and not every later one.
    done: bool,
}

impl<T> Default for Dwell<T> {
    fn default() -> Self {
        Self { on: None, done: false }
    }
}

impl<T: PartialEq> Dwell<T> {
    /// Tracks `current` at `now`: a change restarts the clock (and ends a
    /// done dwell), and resting `after` finishes it. Returns whether
    /// [`Dwell::done_on`] changed, so the tick redraws.
    fn track(&mut self, current: Option<T>, now: Instant, after: Duration) -> bool {
        if current.as_ref() != self.on.as_ref().map(|(t, _)| t) {
            let was_done = self.done;
            self.on = current.map(|t| (t, now));
            self.done = false;
            return was_done;
        }
        match &self.on {
            Some((_, since)) if !self.done && now.duration_since(*since) >= after => {
                self.done = true;
                true
            }
            _ => false,
        }
    }

    /// Puts `t` at rest with its dwell already done: the tooltip was up
    /// all along, so coming back to it is no new wait.
    fn resume(&mut self, t: T, now: Instant) {
        self.on = Some((t, now));
        self.done = true;
    }

    /// What has rested past its dwell, if anything.
    fn done_on(&self) -> Option<&T> {
        self.on.as_ref().filter(|_| self.done).map(|(t, _)| t)
    }

    /// Moves the clock back by `by`, as if the rest began that much
    /// earlier: tests run the dwell out without sleeping.
    #[cfg(any(test, feature = "test-util"))]
    fn backdate(&mut self, by: Duration) {
        if let Some((_, since)) = &mut self.on {
            *since -= by;
        }
    }
}

/// A variable tooltip to draw: which name, and the on-screen span of the
/// token it belongs to (the tooltip is placed against it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenTip {
    pub name: String,
    pub anchor: ratatui::layout::Rect,
}

/// An in-progress scrollbar drag: which pane's thumb is held, and how far
/// along the thumb the pointer grabbed it, so the thumb keeps its position
/// under the cursor instead of jumping its edge to the pointer.
/// `horizontal` picks the axis: rows down a vertical track, or columns
/// along the bottom horizontal bar.
pub struct Drag {
    pub pane: PaneId,
    pub grab_offset: u16,
    pub horizontal: bool,
}

/// A live pane resize (task #90): armed by a press on one of the two
/// handles, driven by motion, and ended — kept and saved — by the release
/// or by any lost-release cleanup (spec P2, P2a).
///
/// `moved` records whether any motion of this drag changed a size. It,
/// not where the drag ends, decides whether the end saves: a drag that
/// never moved anything was a click and has nothing to save, while one
/// that moved saves even back where it began.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResizeDrag {
    pub kind: ResizeHandle,
    pub moved: bool,
}

/// Which handle a [`ResizeDrag`] is moving.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ResizeHandle {
    /// The sidebar gutter: the pointer's column is the new gutter column.
    Sidebar,
    /// The response header strip. `grab` is the pressed row minus the
    /// strip's top row, so the strip keeps its place under the pointer;
    /// `press` is the pressed row, where motion before the drag has moved
    /// is a click's jitter; `start` is the split at the press, whose share
    /// a drag into a minimized end keeps (E9a).
    Split { grab: u16, press: u16, start: crate::split::SplitState },
}

/// Which text surface a left-button drag is sweeping a selection over,
/// armed by the `Down(Left)` that started the sweep and cleared on
/// `Up(Left)` — the text-selection sibling of the scrollbar [`Drag`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextDrag {
    /// The response pane's text.
    Response,
    /// A text field's: the body, or a one-line field.
    Field(crate::keyroute::FieldId),
    /// The variable tooltip's text (#294). While it is armed the tip stays
    /// open, wherever the pointer goes.
    Tip,
}

/// Whether `n` can't be a new declaration's name: one of the reserved
/// table names, or a variable / selector that already exists.
fn name_taken(model: &postui_core::varmodel::VarModel, n: &str) -> bool {
    n == "options"
        || n == "groups"
        || n == "entries"
        || n == "selectors"
        || model.vars.contains_key(n)
        || model.selectors.contains_key(n)
}

/// The option-name seed for "Extract to selector": the value itself when
/// it is short and reads as a name (letters, digits, `-`, `_`, `.`, spaces),
/// so `en` or `user 1` arrive ready to confirm; blank for a UUID, a URL or
/// anything long, which would make a poor option name.
fn option_name_seed(text: &str) -> String {
    let text = text.trim();
    let name_like = text.chars().count() <= 24
        && text.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' '));
    if name_like { text.to_string() } else { String::new() }
}

/// Which full-frame screen is showing. `ui::draw` and `App::handle_key`
/// each branch on this once; every screen but `Main` replaces the three
/// panes with its own full-frame draw while the header and footer stay.
/// This is also where future screens (history, console) slot in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Screen {
    #[default]
    Main,
    /// The Manage screen (spec §5): a tabbed shell over Variables,
    /// Environments and Spaces. Which tab is up lives in `App::manage`.
    Manage,
    /// The hidden primitive showcase, entered at startup when the
    /// `POSTUI_TESTBED` env var is set (see [`App::new`]). A static grid of
    /// every painted primitive in every state, for judging the visual
    /// language against — never entered any other way, and Esc/`q` quit the
    /// app outright rather than returning to `Main`.
    Testbed,
}

/// [`App::shadow`]: the open request as history last saw it.
struct Shadow {
    slug: Option<String>,
    req: postui_core::model::HttpRequest,
    /// The table cursor, taken with `req` (task #121).
    cursor: Option<crate::components::editor::TableCursor>,
}

pub struct App {
    pub should_quit: bool,
    /// The "press ^C again to quit" toast the modified quit combo's first
    /// press showed, and that combo (task #85): pressed again next, while
    /// the toast is live, it quits. See `disarm_quit`.
    quit_armed: Option<(u64, KeyCombo)>,
    /// A hash of the last clipboard curl the user was told of (the curl
    /// import notice) or imported: the notice never repeats for it (spec
    /// 2026-10-15 curl import visibility V3, #240).
    curl_noticed: Option<u64>,
    /// The same hash of the last text postui copied: the notice never
    /// shows for it (V4, #259).
    clipboard_written: Option<u64>,
    pub focus: PaneId,
    /// Which full-frame screen is showing (spec §5). `Screen::Main` is the
    /// normal three-pane layout.
    pub screen: Screen,
    /// The focus `Screen::Main` had when a non-`Main` screen was opened, so
    /// `Action::CloseScreen` can restore it exactly as left.
    prior_focus: PaneId,
    pub theme: Theme,
    pub sidebar: Sidebar,
    pub editor: Editor,
    /// The Manage screen's shell state (which tab is up), shown
    /// full-frame while `screen == Screen::Manage`.
    pub manage: crate::components::manage::Manage,
    /// The Variables tab's own state — the list, detail pane and edits.
    pub varmanager: VarManager,
    /// The row register `yy`/`y` fills and `p`/`P` spends (piece 4 spec
    /// §5.1). Dropped on a project switch.
    pub yank: crate::yank::Register,
    /// The Settings tab's own state — the row cursor, the live field
    /// edit and which of a Files row's two buttons is aimed at.
    pub settings: crate::components::settings::SettingsTab,
    /// The Project tab's own state: its cursor, the name's live edit and
    /// the default headers' table (spec 2026-11-15 project settings).
    pub project_tab: crate::components::project_tab::ProjectTab,
    /// The request session: the open request's on-screen response, the
    /// per-request response cache, and the in-flight send.
    pub session: crate::session::Session,
    pub toasts: Toasts,
    pub modals: ModalStack,
    /// The open project — the sole owner of every project file read and
    /// write. `None` when no project is open (the startup fallback, or an
    /// open that refused).
    pub project: Option<Project>,
    /// The open project's lock (`edit_block.rs`): held for as long as it is
    /// open, so no agent's `edit begin` and no second window goes ahead.
    /// Taken before the open looks for the edit flag (`lock_for_open`).
    project_lock: Option<postui_core::project::ProjectLock>,
    /// The "Updates in progress" screen, up while an open waits on an
    /// agent's edit flag (`edit_block.rs`); no project is open then.
    pub edit_block: Option<EditBlock>,
    /// When the waiting screen last looked at the flag (once a second).
    edit_flag_polled: Option<Instant>,
    /// The global registry of known projects (config.toml's `[projects]`
    /// table): cycle order, configured root, last-used project.
    pub registry: crate::config::ProjectsRegistry,
    /// The XDG config files (`config.toml`, `keys.toml`, `ui.toml`,
    /// `themes/*.toml`) — the sole owner of every config file read and
    /// write. `Config::none()` in tests, so test runs never touch the
    /// user's real config. Kept private: `main::edit_config_externally`
    /// (the terminal-suspending boundary, like `pending_terminal_action`)
    /// reaches it only through `read_config_file` / `write_config_file`
    /// below, not the whole `Config` surface (`save_registry`,
    /// `save_ui_theme`, `edit`, …).
    config: crate::config::Config,
    /// The tiered clipboard (external command / OS clipboard / OSC 52),
    /// configured from `ui_settings`.
    pub clipboard: crate::clipboard::Clipboard,
    /// Mouse-first-GUI UI settings (clipboard command, OSC 52 threshold),
    /// loaded from the same `config.toml` the registry uses.
    pub ui_settings: crate::config::UiSettings,
    /// The loaded theme registry (built-ins + custom `themes/*.toml`
    /// files) — rescanned when the picker opens, so a file dropped in
    /// mid-session shows up without a restart.
    pub themes: crate::theme::ThemeRegistry,
    /// The startup OSC answer, cached because the query can only run once,
    /// before crossterm's event reader exists.
    pub terminal_colors: crate::theme::QueriedColors,
    /// The currently-applied theme's registry name.
    pub theme_name: String,
    /// The contrast level the applied theme is resolved at (spec
    /// 2026-10-16): live, so the picker's preview moves it before a commit
    /// writes it to `ui_settings`.
    pub theme_contrast: crate::theme::Contrast,
    /// While the theme picker is open: the theme name and contrast level
    /// to restore if the picker closes without a commit. `None` whenever
    /// the picker isn't up.
    theme_preview: Option<(String, crate::theme::Contrast)>,
    /// The theme picker's polarity filter: `true` shows dark themes,
    /// `false` light ones. Set from the applied theme when the picker
    /// opens; flipped by `Action::ToggleThemePickerPolarity`. Meaningless
    /// while the picker is closed.
    theme_picker_dark: bool,
    /// Eased animated values (tab underline, hover fade, ...), constructed
    /// from `ui_settings.animations`. Time is always passed in by the
    /// caller — `Action::Tick`'s handler and `DrawCtx::now` both sample
    /// `Instant::now()` themselves — so `Anims` stays fully deterministic
    /// and testable.
    pub anims: Anims,
    /// Whether [`Self::animating`] was still true as of the *previous*
    /// `Action::Tick`. An animation's very last tick always sees
    /// `animating() == false` by the time it runs (its duration has just
    /// elapsed), so `Action::Tick`'s redraw decision can't rely on
    /// `animating()` alone without missing that final settle frame — the
    /// one where a gated modal/dropdown finally reveals its contents (see
    /// `Action::Tick`'s handler). Tracking the prior tick's reading lets
    /// that transition (active → finished) still force one more redraw.
    animating_last_tick: bool,
    /// The active key bindings (defaults + `keys.toml` overrides), used at
    /// draw time for the palette's keybinding column (`combo_for_action`)
    /// and read by `handle_key` itself, so a live reload's new bindings
    /// are in force from the next key with no copy to keep in step.
    pub keymap: crate::keys::Keymap,
    /// The key router's pending keys (piece 4 spec §3.4).
    pub router: crate::keyroute::Router,
    /// What `ctrl+w l` and `ctrl+w p` remember (piece 4 spec §5.8).
    pub(crate) panes: crate::keyroute::panes::PaneMemory,
    /// Everything the vim profile keeps: its engines, their sessions, the
    /// last search pattern, `.`, the `:` line's history. Only the vim seam
    /// (`app/vim_seam.rs`) reads or writes it.
    pub(crate) vim: vim_seam::VimState,
    /// Whether the last `Action::Undo` or `Action::Redo` stepped anything:
    /// a counted `u` or ctrl+r stops at the first repeat that did not
    /// (`App::run_steps`).
    history_stepped: bool,
    /// Palette command frecency stats (recency + count per command id),
    /// loaded from `ui.toml` at startup and saved back on quit.
    pub usage: crate::usage::UsageStore,
    /// The HTTP clients used for every send (verifying + insecure, picked
    /// per request). Built eagerly and cheaply
    /// (`reqwest::Client::builder().build()` needs no running Tokio
    /// reactor — verified in `http::tests::client_builds_without_a_tokio_runtime`
    /// — so `App` stays constructible in the many plain `#[test]`s that
    /// never touch the network).
    pub clients: crate::http::Clients,
    /// Sender for background tasks (e.g. in-flight requests) to push
    /// `Action`s back into the main loop without blocking on it.
    pub tx: UnboundedSender<Action>,
    /// The outstanding "describe a filter" AI task, if any.
    pub ai_task: Option<AiTask>,
    /// Counts every AI request ever started, so a finished background task
    /// can be matched to the request it was started for (and only that
    /// one — a cancelled or superseded one is dropped).
    ai_request: u64,
    /// Where `--debug-ai` logs every AI exchange (prompt, raw reply,
    /// status); `None` without the flag.
    pub ai_log: Option<PathBuf>,
    /// An action that can only be applied by suspending the terminal, parked
    /// here by `update` for the main loop to take and run. Keeps `update`
    /// itself terminal-free (and therefore testable without a TTY).
    pub pending_terminal_action: Option<Action>,
    /// The temp file a "keep editing" answer left behind, so the resumed
    /// editor opens the user's work rather than a fresh copy. Set by
    /// `App::keep_editing_config_edit` before it dispatches
    /// `Action::EditConfigFile`; taken (and cleared) by
    /// `App::take_resumed_config_edit`.
    resumed_config_edit: Option<(crate::action::ConfigFile, std::path::PathBuf)>,
    /// Rebuilt every frame by `ui::draw`: maps screen regions to typed
    /// [`Hit`]s for mouse routing.
    pub hits: HitMap,
    /// The `Hit` currently under the pointer, if any, updated by
    /// `handle_mouse` on `Moved`. Read by `ui::draw` to style hovered
    /// buttons/chips. `Hit::VarToken` overlays are deliberately skipped
    /// here (see `HitMap::hit_at_ignoring_var_tokens`) — they are tracked
    /// by `hovered_token` instead, so crossing a `{{token}}` never takes a
    /// row's or a button's hover styling away from it.
    pub hovered: Option<Hit>,
    /// The last input was a key or a paste, not the mouse: the footer's
    /// centre line explains the input under the keyboard cursor rather
    /// than the pointer's ([`Self::footer_hint`]; checks tabs spec section
    /// 8, H5). Set by `handle_key` and `handle_paste`, cleared by
    /// `handle_mouse`.
    pub hint_from_keys: bool,
    /// Whether the terminal can report Shift+Enter (kitty keyboard
    /// protocol). Set once by `main` after probing; only affects which
    /// send key the footer advertises — the bindings themselves are
    /// always active.
    pub shift_enter_send: bool,
    /// The drawn `{{token}}` under the pointer as of the last motion event.
    /// Only a redraw trigger: the tooltip itself re-resolves `pointer`
    /// against the *current* frame's hit map, so a token that scrolled or
    /// tabbed out from under a resting pointer takes its tooltip with it.
    hovered_token: Option<String>,
    /// The tip the last frame painted, if any: name *and* anchor, so a
    /// token drawn more than once (the URL and a header value, say) is
    /// pinned to the instance the tip was raised for.
    pub(crate) drawn_tip: Option<TokenTip>,
    /// Whether the pointer is holding `drawn_tip` open by resting on its
    /// panel or a pill. Resolved against the last drawn frame's hit map on
    /// every mouse event (a press included, so a click with no preceding
    /// motion event counts). A hold is authoritative: while set, the tip
    /// shows only if its token is still drawn at that exact anchor, and
    /// otherwise nothing shows — never a different token that happens to
    /// lie under the pointer — and the tipless frame clears the hold.
    pub(crate) tip_held: bool,
    /// The drawn tip's rows and the mouse selection over them (#294),
    /// cleared with the frame that draws no tip.
    pub(crate) tip_text: crate::components::tip_text::TipText,
    /// Set when a sidebar right-click moved `sidebar.selected` onto the
    /// clicked row to open its context menu: the selection to restore
    /// (`Some(prev)`, itself possibly `None`) if that menu is dismissed
    /// without choosing anything — clicking off / Esc must not leave the
    /// cursor marker stranded on a row the user never acted on. Cleared
    /// whenever any dropdown closes; a menu item actually chosen keeps the
    /// moved selection, since its flow acts on (and usually re-points) it.
    pub(crate) sidebar_menu_revert: Option<Option<usize>>,
    /// Set while a confirmed modal's own actions are running, after its
    /// close emptied the stack: a modal those actions push is a *handoff*
    /// (the new-selector name prompt chaining into its first-option
    /// prompt, a save-as gate chaining onward), not a fresh open. Without
    /// it `push_modal` would see an empty stack and replay the open
    /// settle — the backdrop un-dimming and re-dimming behind a
    /// momentarily blank panel, which reads as a flash.
    modal_handoff: bool,
    /// The terminal pointer shape last emitted (Kitty OSC 22, task 8d).
    /// Starts at `Default` — the terminal's own cursor is already that, so
    /// startup emits nothing until the pointer first moves onto something
    /// else. Read and updated only by `pointer_shape_update` (`app/mouse.rs`).
    last_pointer_shape: PointerShape,
    /// Where the pointer last was, so the tooltip can be re-resolved every
    /// frame rather than trusting a rect captured at motion time.
    pub(crate) pointer: Option<(u16, u16)>,
    /// Whether the pointer was inside the URL well as of the last hover
    /// change, so `begin_hover_fade` can restart the well's own fade on
    /// entry alone and hold it through moves between the well's own chips.
    url_well_hovered: bool,
    /// The token the keyboard caret is resting in; its tooltip appears
    /// once it has rested [`CARET_TIP_DWELL`].
    caret_dwell: Dwell<String>,
    /// The drawn token (name and rect) the pointer is resting on; its
    /// tooltip appears once it has rested [`POINTER_TIP_DWELL`] (#233).
    pointer_dwell: Dwell<TokenTip>,
    /// The tip the pointer has just moved off, and when: it stays up for
    /// [`POINTER_TIP_GRACE`], so the pointer can cross a gap on its way
    /// to the panel (#360). `None` while the pointer is on the tip.
    tip_linger: Option<(TokenTip, Instant)>,
    /// The secret the tooltip is showing unmasked (its `reveal` toggle):
    /// the token's name *and* the value revealed, so a different secret
    /// under the same name (another environment's, after a cycle) comes
    /// up masked. Reset whenever the tip closes, so a secret never stays
    /// revealed by accident.
    pub(crate) tip_revealed: Option<(String, String)>,
    /// An in-progress drag (e.g. a scrollbar thumb), if any.
    pub drag: Option<Drag>,
    /// A live text-selection sweep (which surface it is over), or `None`.
    pub text_drag: Option<TextDrag>,
    /// A live pane resize (the sidebar gutter or the response header
    /// strip), or `None`.
    pub resize: Option<ResizeDrag>,
    /// The terminal's size, written by every frame of every screen: what
    /// [`Self::settled_layout`] lays the panes out in (spec S8a). It
    /// changes only with a resize event, and the event loop draws after
    /// one before it reads the next event, so a key or click never sees a
    /// stale size. `None` before the first frame.
    pub(crate) term_area: Option<ratatui::layout::Rect>,
    /// A left press on a sidebar request or folder row, by its key: the
    /// promote and the release each look it up in the rows as they are
    /// then, since a reload or a landing can move it while the button is
    /// held. Armed by `on_hit`, cleared on release and, outside a live
    /// drag, by any key or paste (`end_armed_press`); becomes a live row
    /// drag the moment the pointer moves onto another row (see
    /// `mouse.rs`). A request row's press that is still armed at its
    /// release, on the same row, was a click: the release opens it (#247).
    pub sidebar_press: Option<RowKey>,
    /// A left press on a Manage screen list row (Environments or Spaces
    /// tab): `(row index, item)`. The Manage-screen twin of
    /// `sidebar_press` — armed by `on_hit` on either tab, cleared on
    /// release, promoted to a live row drag the moment the pointer moves
    /// onto another row (see `mouse.rs`).
    pub manage_press: Option<(usize, String)>,
    /// Whether the terminal has sent a `Drag` this session: it
    /// reports motion with the button held as a drag, so a bare `Moved`
    /// from it comes with the button up (#250).
    pub(crate) reports_held_drags: bool,
    /// Whether the active tab's params/headers table body is collapsed
    /// (tab strip + its count chip stay visible; only the table itself is
    /// hidden): the split's editor-minimized end, saved with the split
    /// ([`Self::persist_sizes`]).
    pub table_collapsed: bool,
    /// The editor's share of the main column while both panes are shown —
    /// the split's free share, 0 to 1 (see [`crate::split`]). Sticky
    /// through minimize/expand so re-opening lands where the user left it.
    pub split_ratio: f32,
    /// The sidebar's saved width in columns; `None` is the default 28%.
    /// Set by a drag or key, seeded from and saved to the project.
    pub sidebar_width: Option<u16>,
    /// The most recent left press, for the click counts
    /// ([`mouse::count_clicks`]).
    last_click: Option<mouse::LastClick>,
    /// Set by an action that failed, for a caller that has to stop after
    /// it: `apply_modal_result` stops a sequenced `ModalResult` — e.g.
    /// `PromptKind::NewVariableAndInsert`'s `[NewVar, InsertVarText]` —
    /// from running its later actions after an earlier one failed, and a
    /// Settings field commit keeps its edit open when `config.toml`
    /// refused the write. A reader clears it before the action whose
    /// answer it wants.
    last_action_failed: bool,
    /// The loose-file half of the last `list_requests` warning that was
    /// toasted. A file directly under `requests/` is a chronic state (it is
    /// never migrated for the user), so re-toasting it on every refresh
    /// would be a red banner on every save/open/delete. Kept here so the
    /// warning surfaces once per distinct set of loose files, and reset
    /// whenever the project root changes.
    last_loose_warning: Option<String>,
    /// The same warn-once channel as `last_loose_warning`, for entries in
    /// `project.toml`'s `spaces` that aren't valid space names. They are
    /// never rewritten away (the user's file stays the user's), so they
    /// too are a chronic state that must not re-toast on every refresh.
    last_spaces_warning: Option<String>,
    /// The same warn-once channel again, for entries in `project.toml`'s
    /// `environments` that aren't valid environment names.
    last_environments_warning: Option<String>,
    /// A warn-once flag for a failed update of the completed order lists
    /// (spec 2026-11-02 drag into folders D5a), a write or the read of
    /// `project.toml` before it: a file that can't be written stays that
    /// way, and every refresh retries. Toasted when the updates start
    /// failing, and again only after a write has succeeded (a refresh with
    /// nothing to write leaves it set). A flag, not the error text: the
    /// text names the atomic write's temporary file, which differs every
    /// time.
    order_write_failing: bool,
    /// Set when the project the app was asked to open refused (a file it
    /// would write back is unreadable — see `Project::open`). The
    /// app then runs on an empty root with nothing loaded; the message is
    /// shown where the request list would be, and only opening another
    /// project (or fixing the file and relaunching) leaves this state.
    pub open_error: Option<OpenError>,
    /// `Some` when `config.toml` exists on disk but would not parse at
    /// startup (see `config::Loaded::config_error`). Blocks a normal
    /// session behind `Modal::ConfigStartup` until the user answers —
    /// running on defaults would also mean an empty `[projects]`.
    pub config_error: Option<String>,
    /// Whether the startup gate (`Modal::ConfigStartup`) is still
    /// unanswered. Set when the gate is first raised and cleared only by
    /// the two answers that resolve it -- Continue unsaved and Quit --
    /// so that Edit and Reset, both of which have escape routes that
    /// leave `config.toml` exactly as broken, put the question back
    /// rather than dropping the gate (see
    /// `Self::reraise_startup_config_gate`).
    startup_config_gate: bool,
    /// Keeps the test-only channel's receiver alive so `tx` doesn't become
    /// a dangling sender in `App::new_for_test()`. Always `None` outside
    /// of tests.
    _test_rx: Option<UnboundedReceiver<Action>>,
    /// Owns (and, on drop, removes) the throwaway project directory made by
    /// `App::new_for_test()`. Always `None` outside of tests.
    _test_dir: Option<tempfile::TempDir>,
    /// The throwaway config directory a test gave `config` (the key matrix
    /// persists its profile there). Always `None` outside of tests.
    _test_config_dir: Option<tempfile::TempDir>,
    /// The undo/redo stacks. Populated by `capture_undo` and by later
    /// tasks' Undo/Redo apply arms.
    pub history: crate::undo::History,
    /// The `Project` journal entry the last recorded `StepKind::Project`
    /// marker points at. A `Project` call that merged into the entry
    /// already on top leaves this unchanged, so
    /// [`Self::record_project_step`] records nothing for it and a
    /// keyboard burst stays one undo step.
    marked_entry: Option<postui_core::journal::EntryId>,
    /// A journaled op is between its `Project` call and its marker. Set by
    /// `begin_op`; cleared by `record_project_step`, and, as the safety net
    /// for an op that bailed before its record, after every action in
    /// `dispatch` and at the end of every event in `handle_key` and
    /// `handle_mouse`.
    op_in_flight: bool,
    /// The open request as of the last `capture_undo` call (with its slug),
    /// diffed against the live editor each call to detect edits that never
    /// went through an `Action`. `None` before the first request is open.
    /// It holds the table cursor too, taken with the request: the spot a
    /// recorded step's undo falls back to when its row is gone (task
    /// #121), where the cursor was before the op.
    shadow: Option<Shadow>,
    /// Whether the last `capture_undo` call was held back by an open
    /// live-synced field (see [`Self::field_gate`]); the call that finds
    /// the gate off again is the field's close and records without
    /// coalescing, so two closes are two steps.
    field_gate_was_on: bool,
    /// Set by wholesale-change arms (format/minify, discard, method change,
    /// insert-var, `$EDITOR` round-trip, table row delete/duplicate) so the
    /// next `capture_undo` records a standalone, non-coalescing step and
    /// clears redo, even mid-typing-burst. Consumed (reset to `false`) by
    /// `capture_undo` on every call.
    no_coalesce: bool,
    /// Step direction (`1` = downward, `-1` = upward) the testbed screen's
    /// two looping list-travel duration-comparison demos are each
    /// currently stepping in (`_plan` for the 100ms/plan copy, `_alt` for
    /// the 250ms alternative). Only ever read/written from
    /// `Screen::Testbed`'s tick path (`tick_testbed_demos`); meaningless
    /// (and untouched) everywhere else.
    testbed_list_dir_plan: i32,
    testbed_list_dir_alt: i32,
}

/// What to do with the chosen startup root once its source is known.
///
/// The confirm-to-create prompt is reserved for a CLI-supplied root: per the
/// spec, `postui <dir>` opens `<dir>` and asks before creating a project
/// there if it lacks `project.toml`. The app's *own* fallback pick (the
/// platform default project directory, used only when nothing else applies)
/// self-initializes silently instead — the user never typed that path, so
/// asking them to confirm it would be asking about an implementation detail.
/// A root that came from the registry (last-used / known) and no longer has
/// a `project.toml` (deleted or moved outside postui) doesn't prompt either:
/// it opens as a bare directory with a warning toast, since it *was* a
/// project when registered and re-creating it silently could be surprising.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartupDisposition {
    /// A CLI-supplied root without `project.toml`: prompt before creating.
    PromptCreate,
    /// The platform default project dir, picked because nothing else was
    /// configured, without `project.toml`: self-initialize silently.
    InitDefault,
    /// Open as-is: already a project, or a registry-sourced root that no
    /// longer is (bare-dir open + warning toast, handled by the caller).
    /// `register` is set when the root came straight from the CLI and isn't
    /// already known — the caller must add it to the registry so `postui
    /// <dir>` on an existing project actually registers it (spec §1 CLI).
    OpenAsIs { register: bool },
}

/// A fresh request with nothing in it: what New request makes.
fn blank_request() -> postui_core::model::HttpRequest {
    postui_core::model::HttpRequest {
        name: None,
        method: postui_core::model::Method::Get,
        url: String::new(),
        substitute_body: false,
        insecure: false,
        jq: None,
        jq_enabled: true,
        jq_views: Vec::new(),
        jq_current: None,
        checks: Default::default(),
        compare: Default::default(),
        params: Default::default(),
        headers: Default::default(),
        variables: Default::default(),
        body: None,
    }
}

/// Where `App::create_request_from` puts a new request, and how it reads
/// the name it is given.
enum NewAt<'a> {
    /// The curl import (spec 2026-11-03 create folders F29): the name is a
    /// path inside the active space whose folders are used or made, and
    /// `secrets` are declared with it. It lands last in its level.
    Import(&'a [(String, Option<String>)]),
    /// Where the cursor is (F30): right after the cursor's row, in that
    /// row's level; last at the top level with no cursor.
    Cursor,
    /// In `level` (a full path), right after `after`, or last: a place
    /// read before the dirty gate, or "New request here…" (last inside).
    At { level: String, after: Option<RowKey> },
}

/// What `App::create_request_from` did.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CreateOutcome {
    /// Nothing was written: no project, a taken or empty name, a write
    /// failure.
    Refused,
    /// The file landed but could not be opened; the editor still holds
    /// the request it had. Carries the new request's display name.
    Unopened(String),
    /// Written and open in the editor.
    Opened,
}

/// Picks the startup root and what to do about it, given the registry, an
/// optional CLI-supplied root, and the platform's default project
/// directory. Only touches the filesystem via `is_project`'s single-file
/// check, so it's covered directly by the unit tests below rather than
/// through `App::new` (which reads the real user config file).
///
/// Precedence: `cli_root`, then the registry's last-used project if it still
/// exists (a `last` pointing at a deleted directory is skipped — the third
/// return value carries that path so the caller can toast about it), then
/// the first known project that still exists on disk, then `default_dir`.
/// `None` means no candidate root exists at all.
fn resolve_startup(
    registry: &crate::config::ProjectsRegistry,
    cli_root: Option<PathBuf>,
    default_dir: Option<PathBuf>,
) -> Option<(PathBuf, StartupDisposition, Option<PathBuf>)> {
    if let Some(root) = cli_root {
        let disposition = if Project::is_project(&root) {
            StartupDisposition::OpenAsIs { register: true }
        } else {
            StartupDisposition::PromptCreate
        };
        return Some((root, disposition, None));
    }
    let stale_last = match &registry.last {
        Some(root) if root.is_dir() => {
            return Some((root.clone(), StartupDisposition::OpenAsIs { register: false }, None));
        }
        Some(root) => Some(root.clone()),
        None => None,
    };
    if let Some(root) = registry.known.iter().find(|p| p.is_dir()).cloned() {
        return Some((root, StartupDisposition::OpenAsIs { register: false }, stale_last));
    }
    if let Some(root) = default_dir {
        let disposition = if Project::is_project(&root) {
            StartupDisposition::OpenAsIs { register: false }
        } else {
            StartupDisposition::InitDefault
        };
        return Some((root, disposition, stale_last));
    }
    None
}

/// The theme picker's title-row toggle label for the given polarity —
/// names the set currently shown; the `◂ ▸` say Left/Right flip it (so
/// do Tab and a click; the footer's `←→` chip names the keys).
fn theme_picker_toggle_label(dark: bool) -> String {
    if dark { "◂ dark ▸".into() } else { "◂ light ▸".into() }
}

impl App {
    /// Resolves the project to open (see [`resolve_startup`]) and opens it,
    /// self-initializing or prompting to create as its disposition says.
    pub fn new(tx: UnboundedSender<Action>, cli_root: Option<PathBuf>) -> Self {
        let (config, loaded, mut warnings) = crate::config::Config::load(cfg!(target_os = "macos"));
        let crate::config::Loaded {
            registry,
            ui: ui_settings,
            keymap,
            themes,
            usage,
            cmdline,
            config_error,
        } = loaded;
        let terminal_colors = {
            use crate::theme::TerminalPalette;
            crate::theme::OscQuery.query()
        };
        let contrast = ui_settings.theme_contrast;
        let (theme_name, theme) =
            match themes.resolve(&ui_settings.theme, &terminal_colors, contrast) {
                Some(t) => (ui_settings.theme.clone(), t),
                None => (
                    "terminal".to_string(),
                    themes
                        .resolve("terminal", &terminal_colors, contrast)
                        .expect("terminal is always registered"),
                ),
            };
        if theme_name != ui_settings.theme {
            warnings.push(format!(
                "unknown theme {:?} in config.toml; using terminal",
                ui_settings.theme
            ));
        }

        let testbed = std::env::var_os("POSTUI_TESTBED").is_some();

        let Some((root, disposition, stale_last)) =
            resolve_startup(&registry, cli_root, postui_core::storage::default_project_dir())
        else {
            let mut app = Self::bare(tx, PathBuf::new());
            app.registry = registry;
            app.config = config;
            app.themes = themes;
            app.terminal_colors = terminal_colors;
            app.apply_ui_settings(ui_settings, theme_name, theme);
            app.usage = usage;
            app.vim_restore_history(cmdline);
            app.keymap = keymap;
            app.config_error = config_error;
            for w in warnings {
                app.toasts.push(w, ToastKind::Warning);
            }
            app.toasts.push(
                "could not determine a project directory for this platform",
                ToastKind::Error,
            );
            app.apply_startup_config_gate();
            app.raise_keymap_choice();
            if testbed {
                app.screen = Screen::Testbed;
            }
            return app;
        };

        let mut app = Self::with_root(tx, root.clone());
        app.registry = registry;
        app.config = config;
        app.themes = themes;
        app.terminal_colors = terminal_colors;
        app.apply_ui_settings(ui_settings, theme_name, theme);
        app.usage = usage;
        app.vim_restore_history(cmdline);
        app.keymap = keymap;
        app.config_error = config_error;
        for w in warnings {
            app.toasts.push(w, ToastKind::Warning);
        }

        if let Some(missing) = stale_last {
            app.toasts.push(
                format!("last project {} no longer exists; skipped", missing.display()),
                ToastKind::Warning,
            );
        }

        if app.open_error.is_some() || app.edit_block.is_some() {
            // The project refused to open, or waits behind the edit flag's
            // screen: the app runs empty until it opens, or the user opens
            // another one, so none of the dispositions (which create or
            // open the project) apply.
            app.apply_startup_config_gate();
            app.raise_keymap_choice();
            if testbed {
                app.screen = Screen::Testbed;
            }
            return app;
        }

        match disposition {
            StartupDisposition::InitDefault => {
                app.init_default_project(root);
            }
            StartupDisposition::PromptCreate => {
                let path = root.display().to_string();
                let fallback_actions = match postui_core::storage::default_project_dir() {
                    Some(fallback) => vec![Action::SwitchProject(fallback)],
                    None => vec![],
                };
                app.push_modal(Modal::Confirm {
                    title: "Not a postui project".into(),
                    body: format!("{path} has no project.toml — create one here?"),
                    choices: vec![
                        ('y', "Create project".into(), vec![Action::InitProjectHere]),
                        ('n', "Open default project".into(), fallback_actions),
                    ],
                });
            }
            StartupDisposition::OpenAsIs { register } => {
                if !Project::is_project(&root) {
                    app.toasts.push(
                        format!(
                            "{} has no project.toml; opened as a bare directory",
                            root.display()
                        ),
                        ToastKind::Warning,
                    );
                } else if register {
                    app.registry.register(root);
                    app.save_registry();
                }
            }
        }

        app.apply_startup_config_gate();
        app.raise_keymap_choice();

        if testbed {
            app.screen = Screen::Testbed;
        }

        app
    }

    /// Raises the blocking modal when `config.toml` exists but will not
    /// parse. Startup does not reach a normal session until it is
    /// answered: running on defaults would also mean an empty
    /// `[projects]`, and `registry.last` is what picks the project to
    /// open -- so a stray bracket would silently open something else.
    pub(crate) fn apply_startup_config_gate(&mut self) {
        let Some(error) = self.config_error.clone() else {
            return;
        };
        self.startup_config_gate = true;
        self.modals.push(Modal::ConfigStartup { error });
    }

    /// Raises the keyboard question when `config.toml` has never carried a
    /// `keymap` (piece 4 spec §4.2). It stacks under the startup config
    /// gate: with any modal up it waits for the next event boundary,
    /// where the callers ask again. Never while quitting: a question
    /// nobody will see is no question, and its own Quit leaves the keymap
    /// unset, so it would be pushed again on the way out (task #86).
    pub(crate) fn raise_keymap_choice(&mut self) -> bool {
        if self.ui_settings.keymap.is_some()
            || self.should_quit
            || self.modals.top().is_some()
            || self.pending_terminal_action.is_some()
            || self.startup_config_gate
        {
            return false;
        }
        self.push_modal(Modal::KeymapChoice { aimed: None });
        true
    }

    /// The startup gate is sticky. `Action::ConfigStartupChoice` pops it
    /// to run Edit or Reset, and both have escape routes that leave
    /// `config.toml` exactly as broken as it was: Esc on the Reset
    /// confirm, or an `$EDITOR` that will not launch. Dropping the gate
    /// there would contradict [`Self::apply_startup_config_gate`]'s
    /// promise that startup does not reach a normal session until the
    /// question is answered -- so every time the app comes to rest with
    /// the error still unanswered, the question goes back up.
    ///
    /// "At rest" means no modal is up (the Reset confirm and
    /// `ConfigEditInvalid` are the gate's own continuations, not an
    /// escape) and no terminal handover is pending (the editor is about
    /// to take the screen). Continue unsaved and Quit are the two
    /// answers that genuinely resolve the gate; they clear the flag.
    fn reraise_startup_config_gate(&mut self) -> bool {
        if !self.startup_config_gate || self.pending_terminal_action.is_some() {
            return false;
        }
        let Some(error) = self.config_error.clone() else {
            self.startup_config_gate = false;
            return false;
        };
        if !self.modals.is_empty() {
            return false;
        }
        self.modals.push(Modal::ConfigStartup { error });
        true
    }

    /// `Modal::ConfigEditInvalid`'s "Keep editing" answer: stashes `path`
    /// (read back by `take_resumed_config_edit`) so the resumed editor
    /// reopens the user's own work rather than a fresh copy, pops the
    /// modal, and hands `file` to the main loop via `Action::EditConfigFile`.
    fn keep_editing_config_edit(
        &mut self,
        file: crate::action::ConfigFile,
        path: std::path::PathBuf,
    ) -> bool {
        self.resumed_config_edit = Some((file, path));
        self.modals.pop();
        // Closing (to reopen the editor right after) is always instant,
        // same as every other modal-pop path.
        self.anims.snap(AnimKey::ModalOpen, 1.0);
        self.update(Action::EditConfigFile(file))
    }

    /// The temp file a "keep editing" answer left behind, so the resumed
    /// editor opens the user's work rather than a fresh copy. `None` when
    /// there is nothing to resume, or when a stashed path belongs to the
    /// *other* config file (left untouched, for its own resume later).
    pub fn take_resumed_config_edit(
        &mut self,
        file: crate::action::ConfigFile,
    ) -> Option<std::path::PathBuf> {
        match self.resumed_config_edit.take() {
            Some((f, path)) if f == file => Some(path),
            other => {
                self.resumed_config_edit = other;
                None
            }
        }
    }

    /// `main::run_editor` came back with nothing -- the editor would not
    /// launch, exited non-zero (`vim :cq`), or its text could not be read
    /// back. Returns whether the caller may remove the temp copy.
    ///
    /// On a *resumed* round-trip (`resumed`, which the caller knows from
    /// [`Self::take_resumed_config_edit`]) it may not: that file is the user's
    /// in-progress work and the only copy of it, which is precisely what
    /// "Keep editing" was holding on to. `Modal::ConfigEditInvalid` goes
    /// back up instead, so Keep editing still reaches the work and
    /// Discard stays the one deliberate way to throw it away. A first
    /// pass has nothing in the copy the live file does not already have,
    /// so that one is dropped.
    pub fn abandon_config_edit(
        &mut self,
        file: crate::action::ConfigFile,
        path: std::path::PathBuf,
        resumed: bool,
    ) -> bool {
        if !resumed {
            return true;
        }
        self.update(Action::ConfigEditInvalid {
            file,
            path,
            error: "the editor exited without saving -- your edits are still in the copy"
                .to_string(),
        });
        false
    }

    /// The key profile the app runs on. An unset `keymap` runs arrows
    /// until the first-launch question is raised (plan M1 Deviation 2; M3
    /// raises it).
    pub fn profile(&self) -> crate::config::KeyProfile {
        self.ui_settings.profile()
    }

    /// The keymap for the running profile: `keys.toml` over that profile's
    /// defaults, or the defaults alone when the file is absent. A file
    /// that will not read or parse keeps the live bindings, laid on the
    /// new profile's defaults, and says so: reload's rule, so a profile
    /// switch never silently drops what the user is typing with.
    fn keymap_for_profile(&mut self) -> crate::keys::Keymap {
        let profile = self.profile();
        let read = self.read_config_file(crate::config::KEYS_TOML).and_then(|text| match text {
            Some(text) => crate::keys::Keymap::try_from_overrides_for(profile, &text).map(Some),
            None => Ok(None),
        });
        match read {
            Ok(Some(keymap)) => keymap,
            Ok(None) => crate::keys::Keymap::default_bindings_for(profile),
            Err(e) => {
                self.toasts.push(
                    format!("keys.toml ignored, keeping the current keys: {e}"),
                    ToastKind::Warning,
                );
                self.keymap.rebased(profile)
            }
        }
    }

    /// In vim, says which letters the installed keys.toml binds that vim
    /// reads itself. Load and reload say so, and so does every switch into
    /// vim: the Settings row, the first-launch question, and an undo or
    /// redo of either (spec §4.4).
    fn warn_of_vim_shadows(&mut self) {
        if self.profile() != crate::config::KeyProfile::Vim {
            return;
        }
        for w in self.keymap.vim_shadow_warnings() {
            self.toasts.push(w, ToastKind::Warning);
        }
    }

    /// Switches a test app's profile: the setting and the keymap together,
    /// as `Action::SetKeyProfile` does, without touching disk.
    #[cfg(test)]
    pub(crate) fn use_profile(&mut self, profile: crate::config::KeyProfile) {
        self.ui_settings.keymap = Some(profile);
        self.keymap = crate::keys::Keymap::default_bindings_for(profile);
        self.router.clear();
    }

    /// Reads `name` (`config.toml` or `keys.toml`) through the app's
    /// `Config` -- the sole owner of that file, per-repo rule. The only
    /// slice of `Config`'s surface `main::edit_config_externally` needs,
    /// so the field itself stays private.
    pub fn read_config_file(&mut self, name: &str) -> Result<Option<String>, String> {
        self.config.read(name)
    }

    /// Writes `text` to `name` verbatim and atomically, provided the
    /// caller has already validated it -- see `Config::write_validated`.
    pub fn write_config_file(&mut self, name: &str, text: &str) -> Result<(), String> {
        self.config.write_validated(name, text)
    }

    /// Whether `config.toml` as it stands on disk right now would still
    /// hand back its `[projects]` table -- used to word the Reset confirm
    /// honestly and to decide, once confirmed, whether the reset can
    /// remove just the UI keys or must replace the whole file. A missing
    /// file parses as empty (nothing to preserve, but nothing lost
    /// either), so it counts as recovering.
    fn config_toml_recovers_projects(&mut self) -> bool {
        match self.read_config_file(crate::config::CONFIG_TOML) {
            Ok(text) => toml::from_str::<toml::Value>(&text.unwrap_or_default()).is_ok(),
            Err(_) => false,
        }
    }

    /// The Edit… round-trip's validate-then-write decision, factored out
    /// of `main::edit_config_externally` so it's testable without a
    /// terminal. Validates `text` for `file` (a `toml` parse for
    /// `Config`, `Keymap::try_from_overrides` for `Keys`) and, only if
    /// that's clean, writes it. Returns the message to raise as
    /// `Action::ConfigEditInvalid` on either kind of failure -- a syntax
    /// error or, once past that, an I/O one -- and `None` once the write
    /// has actually landed on disk.
    pub fn validate_and_write_config_edit(
        &mut self,
        file: crate::action::ConfigFile,
        text: &str,
    ) -> Option<String> {
        use crate::action::ConfigFile;
        let invalid = match file {
            ConfigFile::Config => toml::from_str::<toml::Value>(text)
                .err()
                .map(|e| crate::config::config_parse_error(&e)),
            ConfigFile::Keys => crate::keys::Keymap::try_from_overrides(text).err(),
        };
        invalid.or_else(|| self.write_config_file(file.name(), text).err())
    }

    /// Persists the registry to `config.toml`, telling the user when it
    /// couldn't be (a config that doesn't parse is refused, not replaced).
    fn save_registry(&mut self) {
        if let Err(e) = self.config.save_registry(&self.registry) {
            self.toasts.push(format!("could not save project list: {e}"), ToastKind::Error);
        }
    }

    /// The `StartupDisposition::InitDefault` tail: writes `project.toml`
    /// into the platform default directory and registers it.
    ///
    /// `with_root` opened a *bare* directory — with no `project.toml`
    /// there was nothing to seed `spaces = ["main"]` from. `Project::init`
    /// here writes the file and the space list together (same order as
    /// `Action::InitProjectHere`).
    fn init_default_project(&mut self, root: PathBuf) {
        // Locked before `project.toml` is written, from when an agent's
        // `edit begin` could first find a project there.
        if !self.take_project_lock(&root) {
            return;
        }
        match Project::init(&root, Some("default")) {
            Ok((project, warnings)) => {
                self.project = Some(project);
                for w in warnings {
                    self.toasts.push(w, ToastKind::Warning);
                }
            }
            Err(e) => {
                // No project was made: the lock taken for it goes.
                self.project_lock = None;
                self.toasts.push(format!("could not open project: {e}"), ToastKind::Error);
            }
        }
        self.registry.register(root);
        self.save_registry();
    }

    /// Opens `root` as the project directory: ensures `root/requests/`
    /// exists and populates the sidebar from it. A failure to create the
    /// directory surfaces as a toast rather than a crash; the app keeps
    /// working with whatever the sidebar already had (empty, on a fresh
    /// app).
    pub fn with_root(tx: UnboundedSender<Action>, root: PathBuf) -> Self {
        let mut app = Self::bare(tx, root);
        if app.open_error.is_some() {
            // Nothing is loaded: seeding `requests/main` would land in the
            // process's cwd, and there is no saved request to restore.
            app.show_open_error();
            return app;
        }
        // The project's saved pane sizes (P5), whether or not its spaces
        // could be made below: its local state is loaded either way, and
        // every later size save writes it back beside the one that moved.
        app.seed_sizes_from_project();
        match app.project.as_mut().map(|p| p.ensure_spaces()) {
            Some(Ok(())) => {
                app.refresh_sidebar();
                // Restore the request that was open when this project was
                // last used — the same restore a project *switch* already
                // performs. Without it the sidebar draws a selection whose
                // data never made it into the editor.
                let open = app.project().and_then(|p| p.local().open_request.clone());
                if let Some(slug) = open
                    && app.project().is_some_and(|p| p.request_exists(&slug))
                {
                    app.update(Action::ForceOpenRequest(slug));
                } else {
                    // Nothing to restore: the cursor still sits on the
                    // first row (R6, OQ5), drawn only while focused.
                    app.land(Landing { cursor: Some(CursorAim::OnOpen), ..Landing::default() });
                }
            }
            Some(Err(e)) => {
                app.toasts.push(format!("could not open project: {e}"), ToastKind::Error);
            }
            None => {}
        }
        app
    }

    /// Offers the stage-6 → stage-7 conversion (spec §3.3) when the
    /// project that was just opened or reloaded is still in the old
    /// format. Idempotent: a confirm already on the stack isn't stacked
    /// on top of, so a reload while the modal is up doesn't duplicate it.
    fn prompt_migration_if_pending(&mut self) {
        let Some(outcome) = self.project().and_then(|p| p.pending_migration()) else {
            return;
        };
        if self
            .modals
            .iter()
            .any(|m| matches!(m, Modal::Confirm { title, .. } if title == MIGRATION_TITLE))
        {
            return;
        }
        let mut lines = vec![
            "This project's variables still use the old format. Convert them now? A .bak copy of each rewritten file is left beside it.".to_string(),
        ];
        // The confirm modal is a fixed, small box: list the first few
        // notes and count the rest rather than overflowing it silently
        // (every note is repeated in the toast once the migration runs).
        const SHOWN: usize = 4;
        lines.extend(outcome.notes.iter().take(SHOWN).map(|n| format!("\u{2022} {n}")));
        if let Some(rest) = outcome.notes.len().checked_sub(SHOWN).filter(|n| *n > 0) {
            lines.push(format!("\u{2022} \u{2026} and {rest} more"));
        }
        self.push_modal(Modal::Confirm {
            title: MIGRATION_TITLE.into(),
            body: lines.join("\n"),
            choices: vec![
                ('n', "Not now".into(), vec![Action::DeclineMigration]),
                ('y', "Migrate".into(), vec![Action::ApplyMigration]),
            ],
        });
    }

    /// Applies a freshly loaded `UiSettings` (and the `Theme` derived from
    /// it) to every field that depends on it: the clipboard tier, the
    /// animation state, and `ui_settings`/`theme` themselves. Both of
    /// `App::new`'s branches (a resolved project root, and the no-root
    /// fallback) call this instead of assigning each dependent field
    /// separately, so a new `UiSettings`-derived field can't be wired into
    /// one branch and silently forgotten in the other.
    fn apply_ui_settings(
        &mut self,
        ui_settings: crate::config::UiSettings,
        theme_name: String,
        theme: Theme,
    ) {
        self.clipboard = crate::clipboard::Clipboard::new(&ui_settings);
        // A fresh set, so the first frame starts with nothing in flight:
        // whatever `with_root`'s restore started (an underline, a fade) is
        // dropped, settled, and the seeded split is snapped back in, so a
        // launch draws it at once just as a project switch does (task #93).
        self.reset_anims(ui_settings.animations);
        self.theme = theme;
        self.theme_name = theme_name;
        self.theme_contrast = ui_settings.theme_contrast;
        self.finish_ui_settings(ui_settings);
    }

    /// Replaces the whole anim set with a fresh one, `enabled` or not, and
    /// snaps the split's three anims in at the split on screen, so the
    /// next frame draws it at once (task #93). Every anim set is built
    /// here, `bare`'s first one too, so the split's anims are always set.
    fn reset_anims(&mut self, enabled: bool) {
        self.anims = Anims::new(enabled);
        self.sync_split_anims(true);
    }

    /// [`Self::apply_ui_settings`] for a *live* reload, minus the theme
    /// (the reload arm resolves that through [`Self::set_theme_by_name`],
    /// which knows what to do when the name no longer names anything).
    /// The same settings land, but the clipboard and the animation set
    /// are reconfigured in
    /// place rather than replaced. Rebuilding either mid-session loses
    /// state the user can see — a fresh `Clipboard` drops `arboard`'s
    /// handle (on X11 without a clipboard manager that revokes everything
    /// already copied out of postui), and a fresh `Anims` wipes every
    /// in-flight transition.
    fn reapply_ui_settings(&mut self, ui_settings: crate::config::UiSettings) {
        self.clipboard.reconfigure(&ui_settings);
        self.anims.set_enabled(ui_settings.animations);
        let watch = (self.ui_settings.curl_button, ui_settings.curl_button);
        self.finish_ui_settings(ui_settings);
        // Turned on: check now rather than at the next focus gain; curl
        // already noticed stays quiet (V3). Turned off: the notice goes
        // (spec 2026-10-15 curl import visibility V13).
        match watch {
            (false, true) => {
                self.check_clipboard();
            }
            (true, false) => {
                self.toasts.take_curl_notice(&mut self.anims);
            }
            _ => {}
        }
    }

    /// The half both paths share: the jq tab and `ui_settings` itself.
    /// Kept in one place so a new `UiSettings`-derived field can't be
    /// wired into startup and forgotten on reload (or the reverse).
    fn finish_ui_settings(&mut self, ui_settings: crate::config::UiSettings) {
        self.session.response.set_jq_tab(ui_settings.jq_tab);
        self.ui_settings = ui_settings;
    }

    /// Applies the named theme from the registry (the Terminal option seeds
    /// from the startup query). An unknown name — a custom file deleted since
    /// the registry was built — degrades to the terminal theme, and comes
    /// back as the warning to show: this is the one resolve-or-terminal in
    /// the app, so callers that have a user to tell can tell them without
    /// hand-rolling the fallback again.
    fn set_theme_by_name(&mut self, name: &str) -> Option<String> {
        match self.themes.resolve(name, &self.terminal_colors, self.theme_contrast) {
            Some(theme) => {
                self.theme = theme;
                self.theme_name = name.to_string();
                None
            }
            None => {
                self.theme = self
                    .themes
                    .resolve("terminal", &self.terminal_colors, self.theme_contrast)
                    .expect("terminal is always registered");
                self.theme_name = "terminal".to_string();
                Some(format!("theme {name:?} is no longer available; using terminal"))
            }
        }
    }

    /// The theme picker closed without a commit: puts back the theme and
    /// the contrast level it opened with, and disarms the preview. A no-op
    /// while the picker isn't up.
    fn revert_theme_preview(&mut self) {
        if let Some((name, contrast)) = self.theme_preview.take() {
            self.theme_contrast = contrast;
            self.set_theme_by_name(&name);
        }
    }

    /// Builds the theme picker's rows for the current polarity filter
    /// (`theme_picker_dark`): one row per registry option whose seed
    /// background matches, in registry order. The Terminal row is listed
    /// in both sets (task #18, you): in the one that is not the
    /// terminal's it is disabled and says why, so the rows under it keep
    /// their places when the set flips. Disabled rather than selectable,
    /// because the highlight is the live preview and a set never shows
    /// the other polarity's palette. Only Terminal: it is the one row
    /// whose polarity is the terminal's rather than its own, and it comes
    /// first. A custom theme of the other polarity still drops out; one
    /// with a new name is listed after every built-in, so that moves no
    /// row.
    fn theme_picker_items(&self) -> Vec<crate::components::chooser::ChooserItem> {
        use crate::theme::ThemeSource;
        self.themes
            .entries()
            .iter()
            .filter_map(|e| {
                let in_set =
                    self.themes.entry_is_dark(e, &self.terminal_colors) == self.theme_picker_dark;
                let detail = match (&e.source, in_set) {
                    (ThemeSource::Terminal, true) => "terminal colors".to_string(),
                    // It names the theme's polarity, not the terminal's: a
                    // terminal that reported no colors gets the dark
                    // fallback, which is still what this theme would show.
                    (ThemeSource::Terminal, false) => {
                        let theirs = if self.theme_picker_dark { "light" } else { "dark" };
                        format!("disabled: a {theirs} theme")
                    }
                    (_, false) => return None,
                    (ThemeSource::Builtin(_), true) => "built-in".to_string(),
                    (ThemeSource::Custom(_), true) => "custom".to_string(),
                };
                Some(crate::components::chooser::ChooserItem {
                    label: e.label.clone(),
                    detail: Some(detail),
                    actions: vec![Action::ApplyTheme(e.name.clone())],
                    id: Some(e.name.clone()),
                    disabled: !in_set,
                })
            })
            .collect()
    }

    /// Live preview: while the theme picker is open, keep the applied theme
    /// in lockstep with the picker's highlighted row, and the Contrast row
    /// in step with the live level. Called after any key or click that may
    /// have moved the chooser's selection or the level.
    fn sync_theme_preview(&mut self) {
        if self.theme_preview.is_none() {
            return;
        }
        // The one place the picker learns the app's state: the Contrast
        // row shows the live level from here, as the toggle shows its
        // label, so nothing that moves the level has to update the row.
        let level = self.theme_contrast.level();
        let Some(Modal::Chooser(c)) = self.modals.top_mut() else {
            return;
        };
        c.set_stepper_level(level);
        // Nothing highlighted (an empty set): keep the last previewed theme
        // (and the toggle label — the highlight hasn't moved anywhere).
        let Some(id) = c.selected_id().map(str::to_string) else {
            return;
        };
        if id != self.theme_name {
            self.set_theme_by_name(&id);
        }
        // The light/dark switch only exists for the highlighted theme when
        // it has a counterpart: hide its label otherwise (Terminal, lone
        // customs), so the picker never advertises a dead control.
        let label = if self.themes.get(&id).is_some_and(|e| e.counterpart.is_some()) {
            theme_picker_toggle_label(self.theme_picker_dark)
        } else {
            String::new()
        };
        if let Some(Modal::Chooser(state)) = self.modals.top_mut() {
            state.set_toggle_label(label);
        }
    }

    /// The footer's centre line: the hovered button's hint (unless
    /// `hover_hints` is off), and the error for the hovered header row,
    /// or the one under the keyboard cursor, that isn't sent (task #59),
    /// which shows where the hint is missing or doesn't fit. The
    /// error stands in for a note that used to sit on the row itself, so
    /// the hints switch leaves it on. It speaks only on the request screen
    /// with no dialog up, since the keyboard is elsewhere otherwise.
    ///
    /// After a key or a paste the pointer says nothing: the hint is the
    /// one for the input under the keyboard cursor ([`Self::cursor_hit`])
    /// instead, and the error is the cursor row's, until the mouse is used
    /// again (checks tabs spec section 8, H4 to H6): the latest input used
    /// speaks, and the hints switch turns both hints off.
    pub fn footer_hint(&self) -> crate::components::footer::CentreLine {
        let cursor = self.cursor_hit();
        let pointer = if self.hint_from_keys { None } else { self.hovered.as_ref() };
        let explained = if self.hint_from_keys { cursor.as_ref() } else { pointer };
        let hint = self
            .ui_settings
            .hover_hints
            .then_some(explained)
            .flatten()
            .and_then(|h| crate::hint::hint_for(h, &self.keymap, &self.hint_ctx(h)));
        let error = if self.screen == Screen::Main && self.modals.top().is_none() {
            self.editor.client_owned_message(pointer, cursor.as_ref())
        } else {
            Vec::new()
        };
        crate::components::footer::CentreLine { hint, error }
    }

    /// The hit the keyboard cursor is on, open or closed, for the footer
    /// to explain: the request's table tab
    /// ([`crate::components::editor::Editor::cursor_hit`]), the Project
    /// tab's Name, a Settings text row. `None` where the keyboard is on
    /// anything else, a dialog included; a hit with no text of its own
    /// shows none ([`crate::hint::hint_for`]).
    pub fn cursor_hit(&self) -> Option<Hit> {
        use crate::components::manage::ManageTab;
        use crate::components::settings::SettingsRow;
        if !self.modals.is_empty() {
            return None;
        }
        match self.screen {
            Screen::Main if self.focus == PaneId::Editor => self.editor.cursor_hit(),
            Screen::Manage => match self.manage.tab {
                ManageTab::Project => {
                    let tab = &self.project_tab;
                    let on = self.project().is_some() && tab.focused && !tab.hidden;
                    (on && (tab.on_name() || tab.name_open())).then_some(Hit::ProjectName)
                }
                ManageTab::Settings if self.settings.focused => match self.settings.row() {
                    SettingsRow::Setting(f) if f.text_value(&self.ui_settings).is_some() => {
                        Some(Hit::SettingsControl(f))
                    }
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        }
    }

    /// The state the hovered control's hint needs (see [`crate::hint::HintCtx`]).
    /// Reading the app happens here, once, for the hovered hit alone, so
    /// `hint::hint_for` stays a table of wording. A control listed here and
    /// there must agree on which of its two states is the second one.
    pub fn hint_ctx(&self, hit: &Hit) -> crate::hint::HintCtx {
        use crate::components::file_picker::PickerMode;
        use crate::components::modal::Modal;
        use crate::components::sidebar::Row;
        use crate::components::varmanager::VmDetail;
        let picker = |f: &dyn Fn(&crate::components::file_picker::FilePickerState) -> bool| matches!(self.modals.top(), Some(Modal::FilePicker(s)) if f(s));
        let on = match hit {
            Hit::SendButton => self.editor.sending,
            Hit::HeaderManage => self.screen == Screen::Manage,
            // The Project tab's checkbox is a default header's; its copy
            // pill copies the value alone (R13), so it is never `on`.
            Hit::ProjectTable(crate::components::table_editor::TableHit::Checkbox(i)) => self
                .project()
                .and_then(|p| p.meta().default_headers.get_index(*i))
                .is_some_and(|(_, e)| e.enabled),
            Hit::ProjectTable(_) => false,
            Hit::TableCheckbox(i) | Hit::FooterChip(Action::ToggleTableRow(i)) => {
                self.editor.table_row_enabled(*i)
            }
            Hit::SidebarFolderArrow(i) => {
                matches!(self.sidebar.rows.get(*i), Some(Row::Folder { expanded: true, .. }))
            }
            Hit::AutoHeaderReveal => self.editor.computed.revealed,
            // A Headers-tab pill copies a header, alt+click the whole one.
            Hit::TableCopy(_) => {
                self.editor.active_tab == crate::components::editor::EditorTab::Headers
            }
            // The lit end chip restores the split rather than jumping to
            // that end.
            Hit::SplitStop(stop) => self.split_state().stop() == Some(*stop),
            // The response toolbar acts on the tab that is up: copy,
            // save, the external editor and search all run over
            // `search_corpus`, the open tab's text. Read from the same
            // view they do, so the hint can't disagree with the click.
            Hit::CopyBodyButton
            | Hit::SaveBodyButton
            | Hit::ResponseEditorButton
            | Hit::ResponseSearchButton => self
                .session
                .response
                .view()
                .is_some_and(|v| v.mode == crate::components::response::ViewMode::Headers),
            // Pressed while the bar shows, and a click then closes it.
            Hit::ResponseJqButton => self.session.response.jq_open(),
            Hit::TipReveal(name) => self.tip_revealed.as_ref().is_some_and(|(n, _)| n == name),
            Hit::VmRevealToggle => self.varmanager.form.revealed,
            Hit::ModalRevealToggle => {
                matches!(self.modals.top(), Some(Modal::Prompt { revealed: true, .. }))
            }
            Hit::VmSecretToggle => match (&self.varmanager.detail, self.project()) {
                (VmDetail::Var(name), Some(p)) => {
                    p.variables().vars.get(name).is_some_and(|d| d.secret)
                }
                _ => false,
            },
            // The Settings tab's checkbox rows. `SettingsField::checkbox`
            // is the one place `ai_confirmed`'s inversion lives, so the
            // hint reads the tick the user sees.
            Hit::SettingsControl(f) => f.checkbox(&self.ui_settings).unwrap_or(false),
            Hit::PickerHidden => picker(&|s| s.show_hidden()),
            Hit::PickerPrimary => picker(&|s| s.mode() == PickerMode::SaveFile),
            Hit::ChooserToggle => self.theme_picker_dark,
            Hit::ModalRowToggle(i) => matches!(
                self.modals.top(),
                Some(Modal::FieldsEditor(s)) if s.rows.get(*i).is_some_and(|r| r.removed)
            ),
            // Every other control has one state; nothing reads `on` there.
            _ => false,
        };
        use crate::components::response::ViewMode;
        crate::hint::HintCtx {
            on,
            checks: self.session.response.view().is_some_and(|v| v.mode == ViewMode::Checks),
            table: self.editor.active_tab.table_spec(),
            remove_scope: self.modals.value_popup_remove_scope(),
            manage_tab: (self.screen == Screen::Manage).then_some(self.manage.tab),
            // The Manager's `[Rename]`/`[Delete]` act on whatever the
            // detail pane has open, so the hint reads it from there.
            vm_noun: match self.varmanager.detail {
                VmDetail::Group(_) => crate::hint::VmNoun::Selector,
                VmDetail::Var(_) | VmDetail::None => crate::hint::VmNoun::Variable,
            },
            tip_edit: match hit {
                Hit::TipEdit(name) => self.tip_edit_verb(name),
                _ => crate::hint::TipEditVerb::default(),
            },
            row_tip: match hit {
                Hit::DropdownRowButton { row, verb } => {
                    self.modals.dropdown_row_button(*row, *verb).map_or("", |b| b.tip)
                }
                _ => "",
            },
            spell: self.spell_ctx(),
        }
    }

    /// What `Action::OpenVarTokenPopup(name)` would open, read off the same
    /// declaration it dispatches on (keep the two in step), so the
    /// tooltip's edit pill never promises a different dialog than the
    /// click delivers.
    fn tip_edit_verb(&self, name: &str) -> crate::hint::TipEditVerb {
        use crate::hint::TipEditVerb;
        use postui_core::varmodel::VarMeta;
        match self.resolved().meta.get(name) {
            Some(VarMeta::SelectorMember { .. }) => TipEditVerb::Option,
            Some(VarMeta::NeedsSelection) => {
                let in_a_selector =
                    self.variables().selectors.values().any(|s| s.fields.iter().any(|f| f == name));
                if in_a_selector { TipEditVerb::Option } else { TipEditVerb::Define }
            }
            Some(VarMeta::Secret) | Some(VarMeta::MissingSecret) => TipEditVerb::Secret,
            Some(VarMeta::Simple) => TipEditVerb::Value,
            None => {
                let has_value = self.editor.variables.contains_key(name)
                    || self.resolved().values.contains_key(name);
                if has_value { TipEditVerb::Value } else { TipEditVerb::Define }
            }
        }
    }

    /// The open project, or `None` when none is.
    pub fn project(&self) -> Option<&Project> {
        self.project.as_ref()
    }

    pub fn project_mut(&mut self) -> Option<&mut Project> {
        self.project.as_mut()
    }

    /// The open project, for a test (and the integration harness) that
    /// has already opened one.
    #[cfg(any(test, feature = "test-util"))]
    pub fn proj(&self) -> &Project {
        self.project.as_ref().expect("test needs an open project")
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn proj_mut(&mut self) -> &mut Project {
        self.project.as_mut().expect("test needs an open project")
    }

    // ----- read accessors -----
    //
    // Each answers what the app answered with no project open before
    // project is open, so the no-project screen behaves exactly as before.

    /// The project's display name — its `name`, else the root's basename.
    pub(crate) fn display_name(&self) -> String {
        self.project().map(|p| p.display_name()).unwrap_or_default()
    }

    /// The open project's root, or an empty path with no project open (as
    /// the empty context's root was — never the process's cwd, which is
    /// what [`Self::refuse_without_project`] guards).
    pub(crate) fn root(&self) -> &std::path::Path {
        self.project().map_or_else(|| std::path::Path::new(""), |p| p.root())
    }

    pub(crate) fn meta(&self) -> &postui_core::project::ProjectMeta {
        static EMPTY: std::sync::OnceLock<postui_core::project::ProjectMeta> =
            std::sync::OnceLock::new();
        self.project().map_or_else(|| EMPTY.get_or_init(Default::default), |p| p.meta())
    }

    pub(crate) fn variables(&self) -> &postui_core::varmodel::VarModel {
        static EMPTY: std::sync::OnceLock<postui_core::varmodel::VarModel> =
            std::sync::OnceLock::new();
        self.project().map_or_else(|| EMPTY.get_or_init(Default::default), |p| p.variables())
    }

    pub(crate) fn env_data(&self) -> &postui_core::varmodel::EnvData {
        static EMPTY: std::sync::OnceLock<postui_core::varmodel::EnvData> =
            std::sync::OnceLock::new();
        self.project().map_or_else(|| EMPTY.get_or_init(Default::default), |p| p.env_data())
    }

    pub(crate) fn resolved(&self) -> &postui_core::varmodel::Resolved {
        static EMPTY: std::sync::OnceLock<postui_core::varmodel::Resolved> =
            std::sync::OnceLock::new();
        self.project().map_or_else(|| EMPTY.get_or_init(Default::default), |p| p.resolved())
    }

    pub(crate) fn secrets(
        &self,
    ) -> &indexmap::IndexMap<String, indexmap::IndexMap<String, String>> {
        static EMPTY: std::sync::OnceLock<
            indexmap::IndexMap<String, indexmap::IndexMap<String, String>>,
        > = std::sync::OnceLock::new();
        self.project().map_or_else(|| EMPTY.get_or_init(Default::default), |p| p.secrets())
    }

    pub(crate) fn environments(&self) -> &[String] {
        self.project().map_or(&[], |p| p.environments())
    }

    pub(crate) fn spaces(&self) -> &[String] {
        self.project().map_or(&[], |p| p.spaces())
    }

    pub(crate) fn active_env(&self) -> Option<&str> {
        self.project().and_then(|p| p.active_env())
    }

    /// The space the sidebar is rooted at.
    pub(crate) fn active_space(&self) -> String {
        self.project().map_or_else(
            || postui_core::project::DEFAULT_SPACE.to_string(),
            |p| p.local().active_space.clone(),
        )
    }

    pub(crate) fn expanded(&self) -> std::collections::BTreeSet<String> {
        self.project().map(|p| p.local().expanded.clone()).unwrap_or_default()
    }

    /// The active environment's slug, or `"no env"`. A key, not a label:
    /// see [`Self::env_label_display`] for what the user reads.
    pub(crate) fn env_label(&self) -> String {
        self.active_env().unwrap_or("no env").to_string()
    }

    /// The toast for a request whose variables don't all resolve. Send
    /// and Copy as curl say the same thing.
    pub(crate) fn unresolved_message(
        &self,
        causes: &std::collections::BTreeMap<String, postui_core::prepare::UnresolvedCause>,
    ) -> String {
        let label = self.env_label_display();
        let mut msg =
            format!("{} ({label})", postui_core::prepare::PrepareError::Unresolved(causes.clone()));
        // Name the first (alphabetically — `causes` is a `BTreeMap`)
        // variable that just needs a pick, not a fix, so `alt+v` is a
        // visible next step rather than a dead end.
        if let Some(name) = causes.iter().find_map(|(name, cause)| {
            (*cause == postui_core::prepare::UnresolvedCause::NeedsSelection).then(|| name.clone())
        }) {
            msg.push_str(&format!(
                " \u{2014} press {}+shift+v to select {name}",
                crate::keys::alt_label()
            ));
        }
        msg
    }

    /// The active environment's display name, or `"no env"`.
    pub(crate) fn env_label_display(&self) -> String {
        match self.active_env() {
            Some(e) => self.env_name(e),
            None => "no env".into(),
        }
    }

    /// The name environment `slug` shows as (`[environment.<slug>] name`
    /// in project.toml, else the slug).
    pub(crate) fn env_name(&self, slug: &str) -> String {
        self.project().map_or_else(|| slug.to_string(), |p| p.env_name(slug))
    }

    /// The name space `slug` shows as (`[space.<slug>] name`, else the slug).
    pub(crate) fn space_name(&self, slug: &str) -> String {
        self.project().map_or_else(|| slug.to_string(), |p| p.space_name(slug))
    }

    pub(crate) fn env_tls(&self) -> Option<postui_core::project::TlsPolicy> {
        self.project().and_then(|p| p.env_tls())
    }

    pub(crate) fn prepare_context(&self) -> postui_core::prepare::PrepareContext {
        match self.project() {
            Some(p) => p.prepare_context(),
            None => postui_core::prepare::PrepareContext::default(),
        }
    }

    pub(crate) fn selections_for(&self, env: &str) -> &indexmap::IndexMap<String, String> {
        static EMPTY: std::sync::OnceLock<indexmap::IndexMap<String, String>> =
            std::sync::OnceLock::new();
        self.project()
            .map_or_else(|| EMPTY.get_or_init(Default::default), |p| p.selections_for(env))
    }

    pub(crate) fn shared_selections(&self) -> &indexmap::IndexMap<String, String> {
        static EMPTY: std::sync::OnceLock<indexmap::IndexMap<String, String>> =
            std::sync::OnceLock::new();
        self.project()
            .map_or_else(|| EMPTY.get_or_init(Default::default), |p| &p.local().shared_selections)
    }

    // ----- local-state and variable writes -----

    fn set_selection_for(&mut self, env: &str, name: &str, key: &str) {
        if let Some(p) = self.project_mut() {
            p.set_selection_for(env, name, key);
        }
    }

    fn remove_secret_for(&mut self, env: &str, name: &str) -> Result<(), String> {
        match self.project_mut() {
            Some(p) => p.remove_secret_for(env, name).map_err(|e| e.to_string()),
            None => Err(NO_PROJECT.to_string()),
        }
    }

    fn edit_variables(
        &mut self,
        f: impl FnOnce(&str) -> Result<String, postui_core::varedit::EditError>,
    ) -> Result<(), String> {
        match self.project_mut() {
            Some(p) => p.edit_variables(f).map_err(|e| e.to_string()),
            None => Err(NO_PROJECT.to_string()),
        }
    }

    fn edit_env(
        &mut self,
        env: &str,
        f: impl FnOnce(&str) -> Result<String, postui_core::varedit::EditError>,
    ) -> Result<(), String> {
        match self.project_mut() {
            Some(p) => p.edit_env(env, f).map_err(|e| e.to_string()),
            None => Err(NO_PROJECT.to_string()),
        }
    }

    fn edit_variables_and_envs(
        &mut self,
        vf: impl FnOnce(&str) -> Result<String, postui_core::varedit::EditError>,
        ef: impl Fn(&str) -> Result<String, postui_core::varedit::EditError>,
    ) -> Result<(), String> {
        match self.project_mut() {
            Some(p) => p.edit_variables_and_envs(vf, ef).map_err(|e| e.to_string()),
            None => Err(NO_PROJECT.to_string()),
        }
    }

    /// Switches the active environment (persisting the choice), returning
    /// the warnings a refused switch produced.
    fn set_active_env(&mut self, env: Option<String>) -> Vec<String> {
        match self.project_mut() {
            Some(p) => p.set_active_env(env),
            None => Vec::new(),
        }
    }

    /// The Manage screen's items for `tab` — empty with no project open.
    pub(crate) fn manage_items(&self, tab: crate::components::manage::ManageTab) -> &[String] {
        self.project().map_or(&[], |p| crate::components::manage_list::ManageList::items(tab, p))
    }

    /// The name the Manage screen's `tab` list has selected.
    pub(crate) fn manage_selected(
        &self,
        tab: crate::components::manage::ManageTab,
    ) -> Option<String> {
        self.project().and_then(|p| self.manage.list_for(tab).selected(tab, p)).map(str::to_string)
    }

    /// Re-reads the Variable Manager's caches from the project. A no-op
    /// with no project open — there is nothing to show.
    fn sync_varmanager(&mut self) {
        let Self { project, varmanager, .. } = self;
        if let Some(p) = project {
            varmanager.sync(p);
        }
    }

    fn vm_start_cell_edit(&mut self, row: usize, col: usize) {
        let Self { project, varmanager, .. } = self;
        if let Some(p) = project {
            varmanager.start_cell_edit(p, row, col);
        }
    }

    /// A click on grid row `row`'s radio, copy or trash: the grid cursor
    /// goes there (column `col`), and the keyboard with it.
    fn vm_point_grid(&mut self, row: usize, col: usize) {
        let Self { project, varmanager, .. } = self;
        if let Some(p) = project {
            varmanager.point_grid(p, row, col);
            varmanager.focus = crate::components::varmanager::VmFocus::Grid;
        }
    }

    /// Hands the Manage screen's shared state over to `tab`, for both
    /// spellings of a tab switch (`OpenManage` with a tab, and the strip's
    /// `SelectManageTab`). Each list tab keeps its own cursor, by name; one
    /// whose item went while it was away settles on the first item here
    /// (spec 2026-10-27 N6).
    /// The screen's open inputs close first, saved (`close_open_inputs`): a
    /// Settings field or a Variables input points at something the new tab
    /// does not show. The request editor's are not the screen's and stay
    /// as they are. `false`, with no switch, when one refuses to.
    fn switch_manage_tab_state(&mut self, tab: crate::components::manage::ManageTab) -> bool {
        if !self.close_inputs_or_stop(false) {
            return false;
        }
        self.manage.switch_list(tab);
        self.settle_list(tab);
        true
    }

    /// Puts `tab`'s own list cursor (live or parked) on `name`.
    fn select_list_row(&mut self, tab: crate::components::manage::ManageTab, name: &str) {
        let Self { project, manage, .. } = self;
        if let Some(p) = project {
            manage.list_for_mut(tab).select_name(tab, p, name);
        }
    }

    /// Settles `tab`'s own list cursor on the first item when it is on
    /// nothing, as the list comes on screen (spec 2026-10-27 N6). A no-op
    /// for the tabs with no list (Variables, Settings): `list_for_mut`
    /// would hand back the live list, which is another tab's.
    fn settle_list(&mut self, tab: crate::components::manage::ManageTab) {
        use crate::components::manage::ManageTab;
        if !matches!(tab, ManageTab::Environments | ManageTab::Spaces) {
            return;
        }
        let Self { project, manage, .. } = self;
        if let Some(p) = project {
            manage.list_for_mut(tab).settle(tab, p);
        }
    }

    /// The neighbour a delete of `name` from `tab`'s list hands the cursor
    /// to, read before the delete (spec N7, `ManageList::neighbour`).
    fn list_neighbour(
        &self,
        tab: crate::components::manage::ManageTab,
        name: &str,
    ) -> Option<String> {
        self.project()
            .and_then(|p| crate::components::manage_list::ManageList::neighbour(tab, p, name))
    }

    /// Re-reads the project's own documents, without the app-level
    /// refreshes `ReloadProjectFiles` performs. Test-only: tests write
    /// project files directly (with `std::fs` or the free functions) and
    /// need the project to see them without a sidebar rebuild.
    #[cfg(test)]
    fn reload_project_documents(&mut self) {
        if let Some(p) = self.project.as_mut() {
            p.invalidate_stamps();
            let _ = p.poll();
        }
    }

    /// A forced (not mtime-gated) re-read plus the app-level refreshes:
    /// the environment selectors reload the project before listing, so a
    /// file another process just created shows up in the list.
    pub fn resync_project(&mut self) {
        // Forced, so `ReloadProjectFiles` always treats it as stale and
        // closes the Variable Manager's input first (task #78; the rule is
        // spelled out there).
        if let Some(p) = self.project.as_mut() {
            p.invalidate_stamps();
        }
        self.apply(Action::ReloadProjectFiles);
    }

    /// The gate every arm that would create a file passes first: with no
    /// project open (the startup fallback, or a refused open) a write
    /// relative to the empty root lands in the process's cwd — for
    /// `postui .` the very project that just refused. Toasts and answers
    /// `true` when the arm must bail.
    fn refuse_without_project(&mut self) -> bool {
        if self.project.is_some() {
            return false;
        }
        self.toasts.push("no project is open — open or create one first", ToastKind::Error);
        self.last_action_failed = true;
        true
    }

    /// Shows `open_error` in place of the request list — the sidebar's
    /// empty state doubles as the "nothing is loaded" screen.
    fn show_open_error(&mut self) {
        self.sidebar.notice = self.open_error.as_ref().map(|e| {
            // One that names no file (another window has the project open)
            // is retried by Reload from disk.
            let next = if e.file.is_empty() {
                "Reload from disk to try again, or open another project."
            } else {
                "Fix the file and relaunch, or open another project."
            };
            format!("Could not open {}.\n\n{e}\n\n{next}", e.root.display())
        });
    }

    /// A switch's open that refused (a broken file, another window): said,
    /// and the current project stays as it was. With no project open and
    /// no screen up (a waiting project's own open, once its flag came
    /// down, or a launch's open that refused) the refusal is the app's
    /// state, as a launch's is: shown where the requests would be, and what
    /// Reload from disk retries.
    fn refused_open(&mut self, e: OpenError) {
        self.toasts.push(format!("could not open {}: {e}", e.root.display()), ToastKind::Error);
        self.last_action_failed = true;
        if self.edit_block.as_ref().is_some_and(|b| b.root == e.root) {
            self.edit_block = None;
            self.close_override_question();
        }
        if self.project.is_none() && self.edit_block.is_none() {
            self.open_error = Some(e);
            self.show_open_error();
        }
    }

    /// A switch's teardown of what the views hold of the project left,
    /// whether the next one opens now or waits behind the edit flag's
    /// screen.
    fn forget_project_views(&mut self) {
        // All of the Variable Manager's state indexes the project being
        // left, and only a switch knows that (a sync can't tell a
        // same-named declaration of the new project from the old one), so
        // it starts over as at launch (task #179). The cost: the Manager
        // opens with nothing selected, even into a project that declares
        // the name that was open.
        self.varmanager = VarManager::default();
        // The same for the Environments and Spaces lists: their cursors
        // hold the old project's slugs (task #83), which must not land on a
        // same-named item in the next.
        self.manage.reset_lists();
        // And the Project tab's, whose rows are the old project's headers.
        self.project_tab.reset();
        self.open_error = None;
        self.sidebar.notice = None;
        // A different tree has a different set of loose files.
        self.last_loose_warning = None;
        self.last_spaces_warning = None;
        self.last_environments_warning = None;
        self.order_write_failing = false;
    }

    /// Whether `target` is the open project's directory, by any spelling of
    /// its path (a symlink, `..`).
    fn is_open_project(&self, target: &std::path::Path) -> bool {
        let resolved = |p: &std::path::Path| p.canonicalize().ok();
        self.project.as_ref().is_some_and(|p| {
            p.root() == target || resolved(target).is_some_and(|t| Some(t) == resolved(p.root()))
        })
    }

    /// The refusal of a project another window has open.
    fn open_in_another_window(root: &std::path::Path) -> OpenError {
        OpenError {
            root: root.to_path_buf(),
            file: String::new(),
            error: "it is open in another postui window".into(),
        }
    }

    fn bare(tx: UnboundedSender<Action>, root: PathBuf) -> Self {
        let mut toasts = Toasts::default();
        // The lock first, then the flag (`edit_block.rs`): an agent's edit
        // keeps the project closed, behind the waiting screen, until it
        // ends.
        let opening =
            if root.as_os_str().is_empty() { None } else { Some(Self::lock_for_open(&root)) };
        let mut flagged = false;
        let (project, project_lock, open_error) = match opening {
            // An empty root is "no project", never the process's cwd.
            None => (None, None, None),
            Some(edit_block::Opening::Flagged) => {
                flagged = true;
                (None, None, None)
            }
            Some(edit_block::Opening::InUse) => {
                let e = Self::open_in_another_window(&root);
                toasts.push(format!("could not open {}: {e}", root.display()), ToastKind::Error);
                (None, None, Some(e))
            }
            Some(edit_block::Opening::Open { lock, warning }) => {
                if let Some(w) = warning {
                    toasts.push(w, ToastKind::Warning);
                }
                match Project::open(root.clone()) {
                    Ok((project, warnings)) => {
                        for w in warnings {
                            toasts.push(w, ToastKind::Warning);
                        }
                        (Some(project), lock, None)
                    }
                    Err(e) => {
                        toasts.push(
                            format!("could not open {}: {e}", e.root.display()),
                            ToastKind::Error,
                        );
                        (None, None, Some(e))
                    }
                }
            }
        };
        let mut app = Self {
            should_quit: false,
            quit_armed: None,
            curl_noticed: None,
            clipboard_written: None,
            focus: PaneId::Sidebar,
            screen: Screen::default(),
            prior_focus: PaneId::Sidebar,
            theme: Theme::for_terminal(),
            sidebar: Sidebar::default(),
            editor: Editor::default(),
            manage: crate::components::manage::Manage::default(),
            varmanager: VarManager::default(),
            yank: crate::yank::Register::default(),
            settings: crate::components::settings::SettingsTab::default(),
            project_tab: crate::components::project_tab::ProjectTab::default(),
            session: crate::session::Session::default(),
            toasts,
            modals: ModalStack::default(),
            project,
            project_lock,
            edit_block: None,
            edit_flag_polled: None,
            registry: crate::config::ProjectsRegistry::default(),
            config: crate::config::Config::none(),
            clipboard: crate::clipboard::Clipboard::new(&crate::config::UiSettings::default()),
            // A test app has answered the keyboard question (spec §4.2);
            // `App::new` applies the user's own settings over this, so a
            // real start with no `keymap` still asks.
            ui_settings: crate::config::UiSettings {
                keymap: Some(crate::config::KeyProfile::Arrows),
                ..Default::default()
            },
            themes: crate::theme::ThemeRegistry::builtin(),
            terminal_colors: crate::theme::QueriedColors::default(),
            theme_name: "terminal".into(),
            theme_contrast: crate::theme::Contrast::default(),
            theme_preview: None,
            theme_picker_dark: true,
            // Built for real by `reset_anims` below.
            anims: Anims::new(false),
            animating_last_tick: false,
            keymap: crate::keys::Keymap::default_bindings(),
            router: crate::keyroute::Router::default(),
            panes: Default::default(),
            vim: Default::default(),
            history_stepped: false,
            usage: crate::usage::UsageStore::default(),
            clients: crate::http::Clients::new(),
            tx,
            ai_task: None,
            ai_request: 0,
            ai_log: None,
            pending_terminal_action: None,
            resumed_config_edit: None,
            hits: HitMap::default(),
            hovered: None,
            hint_from_keys: false,
            shift_enter_send: false,
            hovered_token: None,
            drawn_tip: None,
            tip_held: false,
            tip_text: Default::default(),
            sidebar_menu_revert: None,
            modal_handoff: false,
            last_pointer_shape: PointerShape::Default,
            pointer: None,
            url_well_hovered: false,
            caret_dwell: Dwell::default(),
            pointer_dwell: Dwell::default(),
            tip_linger: None,
            tip_revealed: None,
            drag: None,
            text_drag: None,
            resize: None,
            term_area: None,
            sidebar_press: None,
            manage_press: None,
            reports_held_drags: false,
            table_collapsed: false,
            split_ratio: crate::split::SplitState::default().ratio,
            sidebar_width: None,
            last_click: None,
            last_action_failed: false,
            last_loose_warning: None,
            last_spaces_warning: None,
            last_environments_warning: None,
            order_write_failing: false,
            open_error,
            config_error: None,
            startup_config_gate: false,
            _test_rx: None,
            _test_dir: None,
            _test_config_dir: None,
            history: crate::undo::History::new(),
            marked_entry: None,
            op_in_flight: false,
            shadow: None,
            field_gate_was_on: false,
            no_coalesce: false,
            testbed_list_dir_plan: 1,
            testbed_list_dir_alt: 1,
        };
        app.reset_anims(app.ui_settings.animations);
        if flagged {
            app.raise_edit_block(root);
        }
        app.prompt_migration_if_pending();
        app
    }

    /// Constructs an `App` for tests, with its own channel so `tx` is
    /// always a live sender, and a fresh throwaway project directory the
    /// `App` owns and deletes on drop. A name derived from pid + a counter
    /// is *not* enough: this leaves the directory behind, and a later run
    /// that happens to reuse the pid inherits its files.
    pub fn new_for_test() -> Self {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let dir = tempfile::tempdir().expect("a temp dir for the test project");
        let mut app = Self::with_root(tx, dir.path().to_path_buf());
        app._test_rx = Some(rx);
        app._test_dir = Some(dir);
        // Integration tests have no `cfg(test)`, so `Clipboard::new` gave
        // this App the real host (see there); this keeps theirs off it too.
        // Safe on the feature: `main` never builds an App through here.
        #[cfg(feature = "test-util")]
        {
            app.clipboard =
                crate::clipboard::Clipboard::new_for_test(None, app.ui_settings.osc52_limit);
        }
        app
    }

    /// Like [`Self::new_for_test`], but takes an explicit `testbed` flag
    /// instead of reading `POSTUI_TESTBED` — tests must never depend on
    /// process-global env state. `true` opens straight onto
    /// [`Screen::Testbed`], exactly like a real startup with the env var
    /// set.
    pub fn new_for_test_with_testbed(testbed: bool) -> Self {
        let mut app = Self::new_for_test();
        if testbed {
            app.screen = Screen::Testbed;
        }
        app
    }

    /// Like [`Self::new_for_test`], but with a fresh anim set, `enabled`
    /// or not ([`Self::reset_anims`]) — needed by tests that exercise an
    /// animation (e.g. the tab-underline slide) with animations
    /// deliberately on, regardless of
    /// `UiSettings::default().animations`.
    pub fn new_for_test_with_anims(enabled: bool) -> Self {
        let mut app = Self::new_for_test();
        app.reset_anims(enabled);
        app
    }

    /// Swaps in a test-configured clipboard (e.g. `Clipboard::new_for_test`)
    /// so copy tests can exercise the cmd/OSC-52 tiers deterministically.
    /// Gated on the `test-util` feature (see `Clipboard::new_for_test`) so
    /// integration tests under `tests/` can use it while a plain build
    /// never exposes it.
    #[cfg(any(test, feature = "test-util"))]
    pub fn set_clipboard_for_test(&mut self, c: crate::clipboard::Clipboard) {
        self.clipboard = c;
    }
}

/// An in-flight "describe a filter" request: the command task, and the
/// command's run, which its separate prompt-building job reads too.
/// Dropping it ends the request: on a cancel, and when the app quits.
pub struct AiTask {
    /// Matched against `JqAiFinished::request`.
    pub request: u64,
    /// The view the request was shaped from: the request ends when that
    /// view leaves the screen (see `App::dispatch`).
    generation: u64,
    /// When it was made, for the bar's spinner.
    started: Instant,
    /// The command task, for tests to await.
    pub handle: tokio::task::JoinHandle<()>,
    /// Killed on drop. Once it is over, the prompt-building job, which is
    /// not part of the task so a prompt still reaches the `--debug-ai`
    /// log, skips the whole-body walk when nothing will read its result.
    run: std::sync::Arc<crate::ai::CommandRun>,
}

impl Drop for AiTask {
    fn drop(&mut self) {
        // Here, not left to the task's own drop: a quit shuts the runtime
        // down without waiting for its tasks to be dropped.
        self.run.kill();
        self.handle.abort();
    }
}

/// Appends to the `--debug-ai` log from a background job, and tells the
/// main loop (`AiLogFailed`) when the write fails.
fn append_log_or_report(path: &std::path::Path, text: &str, tx: &UnboundedSender<Action>) {
    if let Err(e) = crate::hostfs::append_log(path, text) {
        let _ = tx.send(Action::AiLogFailed { path: path.to_path_buf(), error: e.to_string() });
    }
}

/// The blocking-pool half of a background jq run: parse the body if the
/// view has no cached document yet, run, and flatten the outputs into
/// their tree (the slow part on a big output). Free-standing so tests can
/// call it without a runtime, and so `App::spawn_jq_run` can run it inline
/// when there is no runtime to spawn onto.
///
/// The run stops at the request's limit (#308), or once the bar lets go of
/// it (#315). Neither reaches the parse: the limit counts from after it
/// (#308 spec B4), and the switch is read by the run's steps, so a run let
/// go of while it parses stops once the parse is done. Nor is the switch
/// read before the parse: tokio's blocking pool starts a thread for a job
/// when none is idle (up to 512), so a job is let go of before its parse
/// only in the moment it takes to start. The parse this
/// worker made comes back beside the result, failed or cancelled or not,
/// so the next run needn't read the body again (#308 spec B6).
pub(crate) fn jq_worker(req: crate::components::response::JqRunRequest) -> Action {
    use crate::components::response::{JqRunOutput, JqRunRequest};
    use postui_core::jq::{JqDocument, JqError, run as jq_run};
    let JqRunRequest { generation, run, code, doc, body, limit, cancel } = req;
    let (parsed, fresh) = match (doc, body) {
        (Some(d), _) => (Ok(d), None),
        (None, Some(b)) => match JqDocument::parse(&b) {
            Ok(d) => (Ok(d.clone()), Some(d)),
            Err(e) => (Err(e), None),
        },
        (None, None) => (Err(JqError::Runtime { message: "no document".into() }), None),
    };
    let result =
        parsed.and_then(|d| jq_run(&code, &d, limit, Some(&cancel))).map(JqRunOutput::from_run);
    Action::JqRunFinished { generation, run, doc: fresh, result }
}

/// The blocking-pool half of a completion key fetch, stopped at the
/// request's limit (#308), or once the bar lets go of it (#315).
/// Free-standing for the same reasons as [`jq_worker`].
pub(crate) fn jq_complete_worker(req: crate::components::response::JqCompleteRequest) -> Action {
    let crate::components::response::JqCompleteRequest {
        generation,
        seq,
        input_expr,
        doc,
        body,
        limit,
        cancel,
    } = req;
    let (doc, fresh) = match (doc, body) {
        (Some(d), _) => (Some(d), None),
        (None, Some(b)) => {
            let d = postui_core::jq::JqDocument::parse(&b).ok();
            (d.clone(), d)
        }
        (None, None) => (None, None),
    };
    let keys = doc
        .as_ref()
        .map(|d| postui_core::jq::complete::keys_at(&input_expr, d, limit, Some(&cancel)))
        .unwrap_or_default();
    Action::JqCompleteFinished { generation, seq, input_expr, keys, doc: fresh }
}

impl App {
    /// Applies `action` to app state, then reconciles the jq filter bar
    /// with the editor and view (see [`Self::sync_jq`]) — the one place
    /// every action, key, mouse hit, and background result passes through,
    /// so the reconcile runs exactly once per action regardless of route.
    /// Returns `true` if state changed in a way that requires a redraw,
    /// `false` if the caller can skip drawing this iteration.
    pub fn update(&mut self, action: Action) -> bool {
        let changed = self.dispatch(action);
        self.sync_jq();
        // Last, so it sees where the dispatch actually left the app --
        // including a nested dispatch that pushed the gate's own
        // continuation, or one that finally fixed `config.toml`.
        let regated = self.reraise_startup_config_gate();
        let asked = self.raise_keymap_choice();
        changed || regated || asked
    }

    /// Keeps the response pane's jq bar and the editor's current filter
    /// (the current view's, or the scratch) in step, and the response view
    /// in step with both — the one place the filter is applied. Bar edits
    /// flow into the editor; everything else (open request, undo, discard,
    /// a new response) flows the editor into the bar. Blurs the bar
    /// whenever focus has moved off the response pane. Cheap when nothing
    /// changed: string compares and a few short clones.
    pub(crate) fn sync_jq(&mut self) {
        if self.focus != PaneId::Response {
            self.session.response.set_jq_focus(false);
        }
        let response = &mut self.session.response;
        if response.take_jq_edited() {
            self.editor.set_jq_filter(response.jq_text());
            self.editor.jq_enabled = response.jq_enabled();
        } else {
            if response.jq_text() != self.editor.jq_filter() {
                response.set_jq_text(self.editor.jq_filter());
            }
            if response.jq_enabled() != self.editor.jq_enabled {
                response.set_jq_enabled(self.editor.jq_enabled);
            }
        }
        // The chip names the filter the bar now holds, so it is pushed after
        // the text is carried over (a typed edit marks its view at once).
        // Rebuilt on every update, the idle tick's too: a short label and a
        // scan of a request's few views. Comparing first would keep a second
        // copy of what the chip is made of.
        let current = self.editor.jq_current_name();
        response.set_jq_chip(crate::components::response::JqChip {
            label: current.unwrap_or(crate::components::response::JqChip::NO_VIEW).to_string(),
            modified: self.editor.jq_current_modified(),
            has_views: !self.editor.jq_views.is_empty(),
            clearable: self.editor.jq_clearable(),
        });
        // A switched-off filter is applied as no filter: the text stays in
        // the bar (closed), the tree shows the full body.
        let code = if self.editor.jq_enabled {
            self.editor.jq_filter().to_string()
        } else {
            String::new()
        };
        // Every run and key fetch goes to the blocking pool (see
        // `JQ_SYNC_BYTES`): a filter's cost is unbounded whatever the
        // body's size, and the UI thread must stay free to take the Esc.
        // Each stops at the project's limit (#308).
        use crate::components::response::JQ_SYNC_BYTES;
        let limit = self.meta().jq_limit();
        if let Some(req) = self.session.response.apply_jq(&code, JQ_SYNC_BYTES, limit) {
            self.spawn_jq_run(req);
        }
        if let Some(req) = self.session.response.refresh_jq_completion(JQ_SYNC_BYTES, limit) {
            self.spawn_jq_complete(req);
        }
    }

    /// Lands a menu action's or the AI's filter (`JqApply`, `JqTeeUp`,
    /// `JqAiFinished`) in the bar as the scratch, with no view picked: such
    /// an action never rewrites a saved view (spec 8), even when the text
    /// was built on the view's own filter.
    ///
    /// With no view picked the text joins the bar's edit session, as it
    /// always has. Coming off a view, the switch must be one app-history
    /// step, so that one undo brings back the view current.
    /// Typing already made on the view in a focused bar is recorded first
    /// as its own step, and the landed text ends the session again. The
    /// caret and focus stay. Left in the session, a ctrl+z in the bar would
    /// write the view's filter into the scratch instead.
    ///
    /// Only while the bar has the caret, where the text session the flush
    /// ends is the bar's: an AI reply can land while the caret is in
    /// another field (a table cell being typed in), which it must not
    /// close. There the landing joins whatever step that field's close
    /// records: coarser, never wrong.
    fn land_jq_in_scratch(&mut self, text: &str, cursor: usize) {
        let off_view_in_bar =
            self.editor.jq_current.is_some() && self.session.response.jq_focused();
        if off_view_in_bar {
            self.flush_text_session();
        }
        self.editor.jq_current = None;
        self.session.response.set_jq_text_with_cursor(text, cursor);
        if off_view_in_bar {
            self.session.response.end_jq_edit_session();
        }
    }

    /// Pushes the views dropdown (spec 16): the views in saved order, a
    /// divider and `+ save as view…`, which an empty bar may take too
    /// (amendment C10). No view has no row: the bar's ✕ is the way there
    /// (C5). Each view row has its own rename and delete (spec 17). It hangs
    /// off the chip the last frame drew, else, on a bar opened in this same
    /// action, off where the next frame draws it.
    fn open_jq_views(&mut self) {
        use crate::action::Verb;
        use crate::components::modal::{DropdownState, MenuItem, RowButton};
        use ratatui::layout::Rect;
        const SAVE_AS: &str = "+ save as view\u{2026}";
        let delete = Verb::Delete { count: 1 };
        let mut items = Vec::new();
        for view in &self.editor.jq_views {
            let name = view.name.clone();
            let buttons = vec![
                RowButton::new(
                    Verb::Rename,
                    "rename",
                    crate::glyph::PENCIL_PILL,
                    "Rename this view",
                    Action::PromptRenameJqView(name.clone()),
                ),
                RowButton::new(
                    delete,
                    "delete",
                    crate::glyph::DELETE_PILL,
                    "Delete this view",
                    Action::DeleteJqView(name.clone()),
                )
                .destructive(),
            ];
            items.push(MenuItem::new(name.clone(), Action::PickJqView(name)).with_buttons(buttons));
        }
        // A divider only parts views from the save; with none it parts
        // nothing.
        if !items.is_empty() {
            let widest =
                items.iter().map(|i| crate::ui::cells(&i.label)).chain([crate::ui::cells(SAVE_AS)]);
            items.push(MenuItem::disabled("\u{2500}".repeat(widest.max().unwrap_or(0))));
        }
        items.push(MenuItem::new(SAVE_AS, Action::PromptSaveJqView));
        // On no view nothing is marked. With text typed the save is
        // highlighted (amendment C14): saving it is the next step, while
        // Enter on a view would replace it (C12). With nothing typed there
        // is nothing to protect, and the first row is, as in any dropdown.
        let current = self.editor.current_view();
        let typed = !self.editor.jq.is_empty();
        let selected = current.unwrap_or(if typed { items.len() - 1 } else { 0 });
        // A collapsed response pane still draws and registers its header,
        // so the pane's rect is there whenever a frame has drawn the app;
        // the zero rect is for an app no frame has drawn (a bare test app),
        // which `draw_dropdown` clamps on screen, as the method and env
        // dropdowns' zero rects are.
        let anchor = self.hits.rect_of(&Hit::ResponseJqChip).unwrap_or_else(|| {
            self.hits
                .rect_of(&Hit::Pane(PaneId::Response))
                .map_or_else(Rect::default, |pane| self.session.response.jq_chip_rect(pane))
        });
        self.push_modal(Modal::Dropdown(DropdownState { anchor, items, selected, current }));
    }

    /// Spec 18: a name the editor refused for a view keeps the prompt, with
    /// a toast saying why. A blank one says it in the words and kind the
    /// shared prompt's own refusal uses (the prompt refuses a blank name
    /// before sending; this covers any other sender of the action).
    fn refuse_view_name(&mut self, name: &str, why: postui_core::model::ViewNameRefusal) {
        use postui_core::model::ViewNameRefusal as R;
        let name = name.trim();
        let (text, kind) = match why {
            R::Blank => (crate::components::modal::type_first("name"), ToastKind::Info),
            R::Control => {
                ("A view name cannot hold a control character".to_string(), ToastKind::Error)
            }
            R::Taken => (format!("a view named \"{name}\" already exists"), ToastKind::Error),
        };
        self.toasts.push(text, kind);
        self.last_action_failed = true;
    }

    /// Runs a response's background jobs, one after the other, with their
    /// results tagged with `generation`: the Tree parse of a body too big
    /// to parse on the UI thread (`PrettyParsed`), then its check job
    /// (`ChecksJudged`), whatever the parse gave. So the Tree never waits
    /// for the checks, and jaq's document of the body is built after the
    /// parse has dropped serde's (checks tabs spec 2026-11-16, section 7,
    /// detail 3). Outside a tokio runtime (`App::new_for_test`) both run
    /// inline and their results are dispatched at once.
    fn spawn_response_jobs(
        &mut self,
        generation: u64,
        tree_of: Option<std::sync::Arc<String>>,
        checks: Option<CheckJob>,
    ) {
        use crate::components::json_tree::JsonTree;
        if tokio::runtime::Handle::try_current().is_err() {
            if let Some(body) = tree_of {
                let tree = JsonTree::parse(&body).map(Box::new);
                self.dispatch(Action::PrettyParsed { generation, tree });
            }
            if let Some(run) = checks {
                self.dispatch(Action::ChecksJudged { generation, lines: run.run() });
            }
            return;
        }
        let tx = self.tx.clone();
        tokio::spawn(async move {
            if let Some(body) = tree_of {
                let tree = tokio::task::spawn_blocking(move || JsonTree::parse(&body));
                let tree = tree.await.ok().flatten().map(Box::new);
                let _ = tx.send(Action::PrettyParsed { generation, tree });
            }
            if let Some(run) = checks {
                let lines = crate::http::judge(run).await;
                let _ = tx.send(Action::ChecksJudged { generation, lines });
            }
        });
    }

    /// Hands a background-pool jq run to the runtime. `App::new_for_test`
    /// builds its channel outside a tokio runtime, so tests run the worker
    /// inline and dispatch its result immediately instead of spawning.
    fn spawn_jq_run(&mut self, req: crate::components::response::JqRunRequest) {
        if tokio::runtime::Handle::try_current().is_err() {
            let action = jq_worker(req);
            self.dispatch(action);
            return;
        }
        let tx = self.tx.clone();
        let (generation, run) = (req.generation, req.run);
        tokio::spawn(async move {
            let action =
                tokio::task::spawn_blocking(move || jq_worker(req)).await.unwrap_or_else(|_| {
                    Action::JqRunFinished {
                        generation,
                        run,
                        doc: None,
                        result: Err(postui_core::jq::JqError::Runtime {
                            message: "filter worker panicked".into(),
                        }),
                    }
                });
            let _ = tx.send(action);
        });
    }

    /// Hands a completion key fetch to the runtime; inline (result
    /// dispatched immediately) outside one, like [`Self::spawn_jq_run`].
    fn spawn_jq_complete(&mut self, req: crate::components::response::JqCompleteRequest) {
        if tokio::runtime::Handle::try_current().is_err() {
            let action = jq_complete_worker(req);
            self.dispatch(action);
            return;
        }
        let tx = self.tx.clone();
        let (generation, seq) = (req.generation, req.seq);
        let expr = req.input_expr.clone();
        tokio::spawn(async move {
            let action = tokio::task::spawn_blocking(move || jq_complete_worker(req))
                .await
                .unwrap_or_else(|_| Action::JqCompleteFinished {
                    generation,
                    seq,
                    input_expr: expr,
                    keys: Default::default(),
                    doc: None,
                });
            let _ = tx.send(action);
        });
    }

    /// Applies `action` to app state. Returns `true` if state changed in a
    /// way that requires a redraw, `false` if the caller can skip drawing
    /// this iteration.
    fn dispatch(&mut self, action: Action) -> bool {
        let changed = self.apply(action);
        // The safety net for an arm that bailed (an `Err`, an early
        // return) between `begin_op` and its `record_project_step`: no op
        // is in flight once the action has been applied.
        self.op_in_flight = false;
        // Keeps the sidebar's dirty dot and its notion of "which slug is
        // open" in lockstep with the editor after every action, rather than
        // threading that bookkeeping through each arm individually.
        self.sidebar.open_slug = self.editor.slug.clone();
        self.sidebar.open_dirty = self.editor.is_dirty();
        // The token-highlighting/tooltip snapshot, kept in lockstep with the
        // project's resolved values and the open request's own `[variables]`;
        // `shadowed` is read from it.
        let vars = match self.project() {
            Some(p) => crate::components::var_tokens::VarView::from_context(
                p,
                &self.editor.variables,
                self.env_label_display(),
            ),
            None => crate::components::var_tokens::VarView::default(),
        };
        self.editor.shadowed = self.compute_shadowed(&vars);
        self.editor.vars = vars;
        self.editor.send_context = self.prepare_context();
        // The response pane always shows the open request's response;
        // whenever an action changed which request is open (any route),
        // swap in that request's cached response — or an empty one. The
        // collapse flag rides along (a layout preference, not response
        // state), so a swap can't break the no-blank-screen rule.
        let swapped = self.session.sync_open(&self.editor.slug);
        if swapped {
            // A response that shed its tree while cached (see
            // `Session::KEEP_WARM`) gets the same background parse a
            // fresh arrival does.
            if let Some((generation, body)) = self.session.response.take_reparse() {
                self.spawn_response_jobs(generation, Some(body), None);
            }
        }
        // A response goes when its request goes (#322): after every
        // action, the session drops what it holds for a request the
        // project no longer lists, and for the unsaved request once
        // another is open (#327). After the swap above, which is what
        // takes a removed request's response off the screen.
        //
        // Here, and not where the listing changes: that is inside the
        // project's ops, and a rename or a move re-keys the session after
        // its op (`follow_slug`). Comparing the listing as the action left
        // it needs no record of what each relist removed, and finds a
        // renamed request under its new slug. The cost: a slug that left
        // the listing and was taken again inside the one action is not
        // seen gone (a request file removed outside the app, when the
        // first op to relist since is the one that puts a request at its
        // name). A request a directory that can't be read leaves out of
        // the listing counts as gone: skipping the drop while the walk
        // warns would keep a deleted request's response for as long as it
        // does.
        let project = self.project.as_ref();
        self.session.drop_gone(|slug| project.is_some_and(|p| p.lists_request(slug)));
        self.sidebar.in_flight =
            self.session.in_flight.iter().filter_map(|f| f.slug.clone()).collect();
        // An AI request belongs to the view it was shaped from: once that
        // view has left the screen (another request opened, a send, a
        // project switch) its reply has nowhere to land, so the request
        // ends with it. The bar's "asking…" is a display copy.
        let on_screen = self.session.response.view().map(|v| v.generation);
        if self.ai_task.as_ref().is_some_and(|t| Some(t.generation) != on_screen) {
            self.cancel_ai();
        }
        self.session.response.jq_bar_mut().ai_asking = self.ai_task.as_ref().map(|t| t.started);
        // The send button shows "sending" only when the in-flight send
        // belongs to the request being looked at.
        let editor_in_flight = self.session.in_flight_for(&self.editor.slug);
        self.editor.sending = editor_in_flight.is_some();
        self.editor.send_started = editor_in_flight.map(|f| f.started);
        self.editor.table_collapsed = self.table_collapsed;
        // A copy, like the others: a fresh scratch replaces the whole
        // editor, so the default is mirrored in on every update (spec
        // 2026-10-15 R6).
        self.editor.indent_default = self.ui_settings.default_indent();
        // Display copy for the split control — the app state stays the
        // authority, the editor only lights a chip from it.
        self.editor.split = self.split_state();
        self.sync_split_anims(false);
        // Any toast pushed by `apply(action)` above gets its slide-in
        // started here rather than inside `Toasts::push` itself — `push`
        // is called from ~100 sites across this file, none of which
        // otherwise need `&mut self.anims`/`ui_settings` in scope.
        self.arm_pending_toasts();
        changed || swapped
    }

    /// Records both pane sizes the app holds, the split and the sidebar
    /// width, as the project's (`layout.toml`), in one write: the
    /// one save behind every size change. Best-effort, like every
    /// local-state save.
    fn persist_sizes(&mut self) {
        let layout = postui_core::project::LayoutState {
            main_split: Some(self.split_state().to_token()),
            sidebar_width: self.sidebar_width,
        };
        if let Some(p) = self.project_mut() {
            p.set_pane_sizes(layout);
        }
    }

    /// Takes the pane sizes of a project opened or switched to — the
    /// reopen half of [`Self::persist_sizes`]. Spec P5's one rule: the project's saved
    /// sizes win, and a size it has not saved (or an unrecognized split
    /// token) is the default, so a switch never carries the previous
    /// project's sizes over. A project created in place takes the other
    /// half of the rule: `InitProjectHere` saves the sizes on screen as its
    /// own ([`Self::persist_sizes`]). Saves nothing.
    ///
    /// The split is drawn at once, un-eased (task #93): the seed is the
    /// project's layout arriving, not a change made on screen, so the
    /// column never eases out of the default (a launch) or the previous
    /// project's split (a switch). Only here does the app know the change
    /// is a seed; the `sync_*` passes `update` runs can't tell it from a
    /// chip click.
    fn seed_sizes_from_project(&mut self) {
        let layout = self.project().map(|p| &p.local().layout);
        let split = layout
            .and_then(|l| l.main_split.as_deref())
            .and_then(crate::split::SplitState::from_token)
            .unwrap_or_default();
        self.sidebar_width = layout.and_then(|l| l.sidebar_width);
        self.set_split_now(split);
    }

    /// The whole split state the split control reads and drives — the
    /// two endpoint flags plus the free editor share, in one value.
    pub fn split_state(&self) -> crate::split::SplitState {
        crate::split::SplitState {
            editor_minimized: self.table_collapsed,
            response_minimized: self.session.response.collapsed,
            ratio: self.split_ratio,
        }
    }

    /// Jumps the split to `stop`, or restores the split when `stop` is the
    /// lit end ([`crate::split::SplitState::apply`]) — the body of
    /// `Action::SplitStop`, a click on one of the split control's two end
    /// chips. Returns whether anything actually moved.
    fn apply_split_stop(&mut self, stop: crate::split::SplitStop) -> bool {
        self.apply_split_state(self.split_state().apply(stop))
    }

    /// The split one `alt+w` / `shift+alt+w` press steps to: the next stop
    /// that way that changes the screen at the terminal's current height
    /// ([`crate::split::SplitState::cycled_moving`], spec E11). Before the
    /// first frame there is no height, and it is the plain next stop.
    fn cycled_split(&self, forward: bool) -> crate::split::SplitState {
        let now = self.split_state();
        if self.term_area.is_none() {
            return now.cycled(forward);
        }
        now.cycled_moving(forward, |s| {
            let rows = self.layout_at(s).map_or(0, |l| l.editor.height);
            (rows, s.editor_minimized, s.response_minimized)
        })
    }

    /// Sets the split to `next` — the shared body of every split change
    /// (chips, steps, the keyboard cycle). Returns whether anything
    /// actually moved.
    fn apply_split_state(&mut self, next: crate::split::SplitState) -> bool {
        let prev = self.split_state();
        self.set_split_fields(next);
        // `sync_split_anims` (run on every `update`) eases whichever of
        // the three the jump actually moved.
        if next != prev {
            self.persist_sizes();
        }
        next != prev
    }

    /// Stores `s` in the three fields [`Self::split_state`] reads — the
    /// one place they are written together. Callers add what their change
    /// needs: the save, or the un-eased snap.
    fn set_split_fields(&mut self, s: crate::split::SplitState) {
        self.table_collapsed = s.editor_minimized;
        self.session.response.collapsed = s.response_minimized;
        self.split_ratio = s.ratio;
    }

    /// Sets the split to `s` with no easing: a live drag's line follows
    /// the pointer row by row (spec E5, E14), and a project's seeded split
    /// draws at once ([`Self::seed_sizes_from_project`]). The three anims
    /// snap to the new values and their targets follow, so the
    /// `sync_split_anims` pass `update` runs finds nothing to ease. Saves
    /// nothing; the drag saves once at its end (P2).
    fn set_split_now(&mut self, s: crate::split::SplitState) {
        self.set_split_fields(s);
        self.sync_split_anims(true);
    }

    /// Brings the split's three anims to the split fields, the only setter
    /// of the three keys' targets, each chasing its value in
    /// [`crate::split_anim::SplitAnims::settled`] of [`Self::split_state`].
    /// `update` eases them (`snap` false) over `anim_ms.pane_collapse`,
    /// leaving one alone when its `Anims::target` (kept after the glide
    /// lands) is already the field's value; a change that draws at once
    /// snaps them, settled or mid-ease, and so does [`Self::reset_anims`],
    /// where every anim set is built, so the three are always set and a
    /// first ease starts from the split drawn.
    ///
    /// An eased sync debug-asserts that the key is set, animations on or
    /// off, since it checks how the set was built, not how it moves. Other
    /// builds don't check; there an unset key's first sync sets it at its
    /// target with no ease (`Anims::retarget`).
    fn sync_split_anims(&mut self, snap: bool) {
        for (key, target_v) in crate::split_anim::SplitAnims::settled(self.split_state()).keyed() {
            if snap {
                self.anims.snap(key, target_v);
                continue;
            }
            let cur = self.anims.target(key);
            debug_assert!(cur.is_some(), "{key:?} is unset (see `sync_split_anims`)");
            if cur != Some(target_v) {
                let dur = self.ui_settings.anim_ms.pane_collapse;
                self.anims.retarget(key, target_v, dur, Instant::now());
            }
        }
    }

    /// The layout the sizes put on screen at the terminal's size, with
    /// every ease settled: what each pane-sizing path (the drags, the
    /// keyboard and palette steps) measures against (spec S8, S8a). A pure
    /// function of the state and the terminal, so it is current on any
    /// screen. `None` before the first frame.
    fn settled_layout(&self) -> Option<crate::layout::AppLayout> {
        self.layout_at(self.split_state())
    }

    /// [`Self::settled_layout`] for the split `s` instead of the current
    /// one: where `s` would put the panes at the terminal's size.
    fn layout_at(&self, s: crate::split::SplitState) -> Option<crate::layout::AppLayout> {
        let v = crate::split_anim::SplitAnims::settled(s);
        self.term_area.map(|area| {
            crate::layout::compute_layout(area, v.editor, v.response, v.ratio, self.sidebar_width)
        })
    }

    /// Moves the sidebar's edge to the columns `to` wants, given the width
    /// on screen and the body, clamped by S5. Stores the width only when
    /// it differs from the one on screen, so a want the clamp can't reach
    /// leaves the default unset and a squeezed saved width saved. Returns
    /// whether the edge moved; before the first frame there is no body to
    /// measure, and nothing changes.
    ///
    /// The width on screen is [`crate::layout::sidebar_cols`] of the saved
    /// width, always within the clamp's limits, so the clamped want lies
    /// the way the want points or on the edge itself: no step or drag
    /// moves the edge against what was asked (spec S8).
    ///
    /// Measured from the screen, not the saved width, so a narrowing step
    /// on a window that squeezes a wider saved width moves the edge at
    /// once and saves what it shows. From the saved width the step would
    /// land still past the limit, and the key would do nothing visible.
    /// The wider width it replaces is the cost (S8).
    fn move_sidebar_edge(&mut self, to: impl FnOnce(u16, ratatui::layout::Rect) -> i32) -> bool {
        let Some(layout) = self.settled_layout() else {
            return false;
        };
        let (now, body) = (layout.sidebar.width, layout.body);
        let next = crate::layout::clamp_sidebar_cols(body.width, to(now, body));
        if next == now {
            return false;
        }
        self.sidebar_width = Some(next);
        true
    }

    /// The action `combo`'s keymap binding gives the key where the keyboard
    /// is: the one keymap read every key takes (`route_key`, its quit check
    /// included, `handle_key_routed`, `App::user_bare`, and the vim seam's
    /// forwarded keys), with [`Self::key_context`] applied.
    pub(crate) fn lookup_key(&self, combo: &KeyCombo) -> Option<Action> {
        let action = self.key_context().action(self.keymap.lookup(combo)?);
        // A tooltip pill's key is bound only while the keyboard's tooltip
        // shows the pill (#135, the user's context actions): otherwise it
        // is no key of the app's, and goes where an unbound combo goes.
        if let Action::TipPill(pill) = action
            && !self.tip_shows(pill)
        {
            return None;
        }
        Some(action)
    }

    /// Whether the keyboard's tooltip ([`Self::keyboard_tip_in`]) shows
    /// `pill` (#135).
    fn tip_shows(&self, pill: crate::action::TipPill) -> bool {
        self.keyboard_tip_in(&self.hits)
            .is_some_and(|tip| self.editor.vars.describe(&tip.name).offers(pill))
    }

    /// The tooltip the keyboard acts on (#135): the caret's, while it is
    /// the one shown. The pills' keys, the footer's edit chip and the
    /// palette's pill rows all read this one rule. A pointer's tooltip has
    /// its pills to click and none of these: its chip would go as the
    /// pointer heads for it, and it is gone once a palette closes. The
    /// caret's tooltip is the focused editor's on the Main screen only
    /// (`caret_tip_allowed`), where the keys run.
    pub(crate) fn keyboard_tip_in(&self, hits: &crate::hit::HitMap) -> Option<TokenTip> {
        let caret = self.caret_tip_in(hits)?;
        (self.var_token_tip_in(hits).as_ref() == Some(&caret)).then_some(caret)
    }

    /// Where the keyboard is, for [`crate::keys::KeyContext::action`]: the
    /// one input a key's action takes context from. Both palettes are
    /// opened with it too, so their key column names a key only where it
    /// runs the row.
    pub(crate) fn key_context(&self) -> crate::keys::KeyContext {
        crate::keys::KeyContext {
            sidebar_on_main: self.focus == PaneId::Sidebar && self.screen == Screen::Main,
        }
    }

    /// Moves the sidebar's edge `delta` columns from the width on screen,
    /// so the first step from the unset 28% default starts there (spec S6).
    /// It stops at the limits (S5) with no wrap, and saves on a change
    /// (P2). A step the limits stop changes nothing
    /// ([`Self::move_sidebar_edge`]), so a saved width the window squeezes
    /// stays saved.
    fn step_sidebar(&mut self, delta: i32) -> bool {
        if !self.move_sidebar_edge(|now, _| i32::from(now) + delta) {
            return false;
        }
        self.persist_sizes();
        true
    }

    /// Moves the editor/response line `editor_delta` rows down (up when
    /// negative) from where the split's state puts it, un-eased, and saves
    /// a change (spec E13, P2). A minimized pane counts from its snap: the
    /// editor from one row short of its floor (`layout::editor_min_rows`,
    /// #129; its chrome on a column too short for the floor), the response
    /// from its full header strip, so one row out of either end shows the
    /// editor at its floor or one row of response content. Past either end
    /// it snaps there, keeping the share (E6, E9a).
    ///
    /// The rows come from the state at the settled layout's column height,
    /// not from a drawn editor rect: right after an eased change (`alt+w`,
    /// a chip) that rect is partway through the ease, and counting from it
    /// would land N rows from an in-between height (review round 2 G6).
    fn resize_split_rows(&mut self, editor_delta: i32) -> bool {
        self.move_split_line(|_, editor_rows| editor_rows + editor_delta)
    }

    /// Moves the editor/response line to the editor rows `to` gives for
    /// the column's height and the editor rows the split's state puts it
    /// at, un-eased, through the same clamp and snaps as a drag, and saves
    /// a change: the body of every `ctrl+w` height key.
    fn move_split_line(&mut self, to: impl FnOnce(u16, i32) -> i32) -> bool {
        let Some(column) = self.settled_layout().map(|l| l.main) else {
            return false;
        };
        let now = self.split_state();
        let editor_rows = if now.editor_minimized {
            crate::layout::editor_min_rows(column.height) - 1
        } else if now.response_minimized {
            column.height.saturating_sub(crate::components::response::HEADER_STRIP_HEIGHT)
        } else {
            crate::layout::editor_rows_for(column.height, now.ratio)
        };
        let next = crate::layout::split_for_editor_rows(
            now,
            column.height,
            to(column.height, i32::from(editor_rows)),
        );
        if next == now {
            return false;
        }
        self.set_split_now(next);
        self.persist_sizes();
        true
    }

    /// Vim's `{N}<C-w>>` `<` `+` `-` (spec S7, E13), as Vim 9.1 resizes
    /// the current window in a `sidebar | editor/response` layout. `>` `<`
    /// widen or narrow the focused pane, so from the editor or response
    /// they move the sidebar's edge the other way. `+` `-` grow or shrink
    /// the focused one of the editor and response; the sidebar is full
    /// height, and Vim's `-` there gives rows to a command line postui
    /// does not have, so both do nothing there. `_` maximizes the focused
    /// one, or sets its content rows to the count; on the sidebar it does
    /// nothing. `=` evens the split and halves the body for the sidebar,
    /// from any window (E13).
    fn pane_resize(&mut self, dir: crate::action::ResizeDir, count: u16) -> bool {
        use crate::action::ResizeDir;
        if self.screen != Screen::Main {
            return false;
        }
        let n = i32::from(count);
        match (self.focus, dir) {
            (PaneId::Sidebar, ResizeDir::Wider) => self.step_sidebar(n),
            (PaneId::Sidebar, ResizeDir::Narrower) => self.step_sidebar(-n),
            (PaneId::Sidebar, ResizeDir::Taller | ResizeDir::Shorter) => false,
            (PaneId::Editor | PaneId::Response, ResizeDir::Wider) => self.step_sidebar(-n),
            (PaneId::Editor | PaneId::Response, ResizeDir::Narrower) => self.step_sidebar(n),
            (PaneId::Editor, ResizeDir::Taller) => self.resize_split_rows(n),
            (PaneId::Editor, ResizeDir::Shorter) => self.resize_split_rows(-n),
            (PaneId::Response, ResizeDir::Taller) => self.resize_split_rows(-n),
            (PaneId::Response, ResizeDir::Shorter) => self.resize_split_rows(n),
            // `N_` counts the focused pane's content rows: the editor's
            // below its chrome, the response's below its header strip. A
            // count that would leave the editor under its floor lands on
            // the floor (`layout::counted_editor_rows`, #129).
            (PaneId::Sidebar, ResizeDir::Height) => false,
            (PaneId::Editor, ResizeDir::Height) => self.move_split_line(|column, _| {
                let rows = i32::from(crate::components::editor::CHROME_HEIGHT).saturating_add(n);
                crate::layout::counted_editor_rows(column, rows)
            }),
            (PaneId::Response, ResizeDir::Height) => self.move_split_line(|column, _| {
                let strip = i32::from(crate::components::response::HEADER_STRIP_HEIGHT);
                crate::layout::counted_editor_rows(column, i32::from(column) - strip - n)
            }),
            // The split eases, like the keyboard stop it is (E14), and the
            // sidebar takes half the body, as Vim's CTRL-W = makes all
            // windows equally wide too.
            (_, ResizeDir::Even) => {
                let prev = self.split_state();
                self.set_split_fields(prev.apply(crate::split::SplitStop::Even));
                let split = self.split_state() != prev;
                let sidebar = self.move_sidebar_edge(|_, body| (i32::from(body.width) - 1) / 2);
                if split || sidebar {
                    self.persist_sizes();
                }
                split || sidebar
            }
        }
    }

    /// Moves the live resize's divider to the pointer at (`column`, `row`),
    /// measured against [`Self::settled_layout`]. Returns whether a size changed,
    /// and records a change in the drag's `moved`.
    fn resize_to(&mut self, column: u16, row: u16) -> bool {
        let Some(drag) = self.resize else {
            return false;
        };
        let changed = match drag.kind {
            ResizeHandle::Sidebar => {
                self.move_sidebar_edge(|_, body| i32::from(column) - i32::from(body.x))
            }
            // Motion on the pressed row before the drag has moved anything
            // is a click's jitter, and moves nothing: the share the split
            // holds need not be the one the pressed row inverts to, and a
            // frame drawn since the press (an ease going on) need not draw
            // the line there. The pressed row is known at the press, so no
            // frame is asked (review round 5 K2). Once the drag has moved,
            // every motion follows the pointer, and one on the same row
            // inverts to the share already set, so `next == now` holds.
            ResizeHandle::Split { press, .. } if !drag.moved && row == press => false,
            ResizeHandle::Split { grab, start, .. } => {
                match self.settled_layout().map(|l| l.main) {
                    Some(main) => {
                        let editor_rows = i32::from(row) - i32::from(grab) - i32::from(main.y);
                        let next =
                            crate::layout::split_for_editor_rows(start, main.height, editor_rows);
                        let moves = next != self.split_state();
                        if moves {
                            self.set_split_now(next);
                        }
                        moves
                    }
                    None => false,
                }
            }
        };
        if changed && let Some(drag) = &mut self.resize {
            drag.moved = true;
        }
        changed
    }

    /// Ends the live resize, keeping the size it reached, and saves it
    /// (spec P2, P2a). Every way a resize ends comes through here: the
    /// release and each lost-release cleanup. A drag that never moved
    /// anything (a click on a handle, the strip's being the usual way to
    /// focus the response) has nothing new to save, so it writes no state
    /// file. Returns whether one was live.
    fn finish_resize(&mut self) -> bool {
        let Some(drag) = self.resize.take() else {
            return false;
        };
        if drag.moved {
            self.persist_sizes();
        }
        true
    }

    /// Builds the Vars tab's shadow hint map: `name → "<source>: <value>"`
    /// (drawn as `overrides …`) for every open-request `[variables]` option
    /// that shares a name with a resolved project variable. The source is
    /// the shadowed value's own, labelled as its tooltip labels it (#37),
    /// and a secret shows `SECRET_MASK` (spec §3: secrets are masked
    /// everywhere by default), as the tab's referenced list does.
    fn compute_shadowed(
        &self,
        vars: &crate::components::var_tokens::VarView,
    ) -> indexmap::IndexMap<String, String> {
        self.editor
            .variables
            .keys()
            .filter_map(|name| {
                let info = vars.describe_project(name);
                info.resolved().then(|| {
                    (name.clone(), format!("{}: {}", info.source.label(), info.display_value()))
                })
            })
            .collect()
    }

    /// Opens the insert var picker (`Action::OpenVarPicker`'s plain path).
    fn open_insert_var_picker(&mut self, completing: bool) -> bool {
        use crate::components::modal::Modal;
        use crate::components::var_picker::{VarPickerState, insert_entries};
        let resolved = self.prepare_context().vars;
        let options = insert_entries(self.variables(), &resolved, &self.editor.variables);
        self.push_modal(Modal::VarPicker(VarPickerState::new(options, completing)));
        true
    }

    /// The create flow for a name defined nowhere, from
    /// `Action::OpenVarTokenPopup` (the tip's "Define this variable"): the
    /// New variable prompt, filled with the name. It only declares the
    /// variable, since the token is already in the text (#332). It opens
    /// the same wherever the caret is, so it never has to guess where a
    /// pick from the insert picker would land. A name that can't be
    /// declared, such as a selector's own name or a reserved table name,
    /// opens it too, and confirming it is refused with an error toast.
    /// The name in the prompt stays editable, and confirming declares the
    /// name the prompt holds then.
    fn open_define_flow(&mut self, name: &str) -> bool {
        self.push_modal(Modal::Prompt {
            title: "New variable".into(),
            input: LineInput::new(name),
            kind: PromptKind::NewVariable,
            revealed: false,
        });
        true
    }

    /// Bookkeeping for the tooltip's two dwells: how long (wall-clock) the
    /// caret has sat inside one `{{token}}`, and the pointer on one drawn
    /// token, each restarting whenever it moves to a different token or
    /// off every token. Run wherever either can change, not on the tick
    /// alone: after every mouse event and every drawn frame
    /// (`resync_hover`), so a pointer that leaves a token and comes back
    /// between two ticks waits again; and on every `Tick`, which finishes
    /// a dwell. The lingering tip's grace ends here too (#360). Returns
    /// whether the tooltip's visibility could have changed, so the caller
    /// redraws.
    pub(crate) fn track_tip_dwells(&mut self, now: Instant) -> bool {
        let caret = self.caret_tip_allowed().then(|| self.editor.caret_token()).flatten();
        let pointer = self.pointer_rests_on_in(&self.hits);
        let mut linger_ended = false;
        if let Some((tip, since)) = self.tip_linger.take()
            && self.drawn_tip.as_ref() == Some(&tip)
        {
            // Back on the tip counts whatever the clock says: it is still
            // on the screen.
            if pointer.as_ref() == Some(&tip) {
                self.pointer_dwell.resume(tip, now);
            } else if now.saturating_duration_since(since) >= POINTER_TIP_GRACE {
                linger_ended = true;
            } else {
                self.tip_linger = Some((tip, since));
            }
        }
        let caret_changed = self.caret_dwell.track(caret, now, CARET_TIP_DWELL);
        let pointer_changed = self.pointer_dwell.track(pointer, now, POINTER_TIP_DWELL);
        caret_changed || pointer_changed || linger_ended
    }

    /// Starts the grace of the tip the pointer has just moved off, if it
    /// was on the drawn one (#360). Called for a bare move, before
    /// [`Self::track_tip_dwells`] forgets what the pointer was on.
    pub(crate) fn linger_left_tip(&mut self, now: Instant) {
        let Some(tip) = &self.drawn_tip else { return };
        let was_on = self.pointer_dwell.on.as_ref().is_some_and(|(on, _)| on == tip);
        if was_on && self.pointer_rests_on_in(&self.hits).as_ref() != Some(tip) {
            self.tip_linger = Some((tip.clone(), now));
        }
    }

    /// Ends a lingering tip's grace now. The grace is for a mouse on its
    /// way to the panel: a key, a paste, a press or the wheel means the
    /// user is doing something else, which the tip must not cover (#360).
    /// Returns whether there was one, so the caller redraws.
    pub(crate) fn end_tip_linger(&mut self) -> bool {
        self.tip_linger.take().is_some()
    }

    /// The token the pointer rests on, as `hits` shows it: what the
    /// pointer can see. The dwell reads the last drawn frame; the tooltip
    /// reads the frame being drawn and shows only a token whose dwell is
    /// done, so the two answer by one rule. Nothing while a dialog is up
    /// (no tip shows then, and the dialog hides the tokens under it). On
    /// the drawn tip, the tip's own token: its panel hides the tokens
    /// under it, which [`crate::hit::HitMap::var_token_at`] would still
    /// find, and the pointer can go from a token to its tip and back
    /// without the tip closing. Read off the frame, not `tip_held` (set
    /// by mouse events), so a tip that opens under a still pointer counts
    /// too.
    fn pointer_rests_on_in(&self, hits: &HitMap) -> Option<TokenTip> {
        if !self.modals.is_empty() {
            return None;
        }
        let (x, y) = self.pointer?;
        if hits.hit_at_ignoring_var_tokens(x, y).and_then(Hit::tip_name).is_some() {
            return self.drawn_tip.clone();
        }
        hits.var_token_at(x, y).map(|(name, anchor)| TokenTip { name: name.to_string(), anchor })
    }

    /// Runs both tooltip dwells and a lingering tip's grace out, as if the
    /// caret and the pointer had rested where they are (against the last
    /// drawn frame) for a second: tests raise a resting tip without
    /// sleeping.
    #[cfg(any(test, feature = "test-util"))]
    pub fn run_out_tip_dwells(&mut self) {
        let now = Instant::now();
        self.track_tip_dwells(now);
        self.caret_dwell.backdate(Duration::from_secs(1));
        self.pointer_dwell.backdate(Duration::from_secs(1));
        if let Some((_, since)) = &mut self.tip_linger {
            *since -= Duration::from_secs(1);
        }
        self.track_tip_dwells(now);
    }

    /// The variable tooltip to draw this frame, if any: the tip the
    /// pointer is resting on (`tip_held`, shown only while its token is
    /// still drawn at the very anchor the tip was raised at, so the tip
    /// closes by itself once the token leaves the screen or moves), else
    /// the token the pointer has rested on for [`POINTER_TIP_DWELL`]
    /// (#233), else the tip the pointer moved off less than
    /// [`POINTER_TIP_GRACE`] ago (#360), else the one the caret has been
    /// resting in for [`CARET_TIP_DWELL`].
    /// Suppressed while a modal is up: the tooltip draws above everything
    /// else, and must not float over a dialog.
    pub fn var_token_tip(&self) -> Option<TokenTip> {
        self.var_token_tip_in(&self.hits)
    }

    /// [`Self::var_token_tip`] read off `hits`: the frame being drawn, for
    /// the footer, which is drawn before the tooltip (#135).
    pub(crate) fn var_token_tip_in(&self, hits: &crate::hit::HitMap) -> Option<TokenTip> {
        if !self.modals.is_empty() {
            return None;
        }
        if self.tip_held
            && let Some(held) = &self.drawn_tip
        {
            return hits.var_token_drawn_at(held.anchor, &held.name).then(|| held.clone());
        }
        // Read against what the pointer rests on in this frame, not the
        // dwell's alone (the last frame's): a token that moved out from
        // under the pointer closes the tip now rather than at the next
        // tick.
        if let Some(on) = self.pointer_rests_on_in(hits)
            && self.pointer_dwell.done_on() == Some(&on)
        {
            return Some(on);
        }
        // The tip the pointer has just moved off, while its token is
        // still drawn where it was.
        if let Some((tip, _)) = &self.tip_linger
            && self.drawn_tip.as_ref() == Some(tip)
            && hits.var_token_drawn_at(tip.anchor, &tip.name)
        {
            return Some(tip.clone());
        }
        self.caret_tip_in(hits)
    }

    /// The caret's tooltip, read off `hits`: what [`Self::var_token_tip_in`]
    /// shows with no pointer tip.
    fn caret_tip_in(&self, hits: &crate::hit::HitMap) -> Option<TokenTip> {
        if !self.caret_tip_allowed() {
            return None;
        }
        // Against the instance the caret is in, not another drawn token of
        // the same name; none when the field's window cuts it or the body
        // wraps it, as a token drawn nowhere raises none (#135).
        let name = self.caret_dwell.done_on()?.clone();
        let (drawn, anchor) = hits.caret_token()?;
        (drawn == name).then_some(TokenTip { name, anchor })
    }

    /// The keyboard's tooltip's variable and the pills it shows, for the
    /// palette's rows (#135).
    fn tip_offers(&self) -> Option<(String, Vec<crate::action::TipPill>)> {
        use crate::action::TipPill;
        let tip = self.keyboard_tip_in(&self.hits)?;
        let info = self.editor.vars.describe(&tip.name);
        let offers = [TipPill::Edit, TipPill::Copy, TipPill::Reveal]
            .into_iter()
            .filter(|&pill| info.offers(pill))
            .collect();
        Some((tip.name, offers))
    }

    /// Whether the editor's caret may raise a tooltip: only the focused
    /// editor's, on the main screen (#135). A cell left open by a jump to
    /// another pane keeps its caret, but not its tip. Read where the dwell
    /// is tracked and where the tip is worked out, so a focus change
    /// takes the tip and its keys down at once, not at the next tick.
    fn caret_tip_allowed(&self) -> bool {
        self.screen == Screen::Main && self.focus == PaneId::Editor
    }

    /// What the tooltip pill `pill` does for token `name`, clicked or keyed
    /// (#135). `false` where the tooltip doesn't offer that pill: copy
    /// needs a value, reveal a secret with one.
    pub(crate) fn press_tip_pill(&mut self, pill: crate::action::TipPill, name: String) -> bool {
        use crate::action::TipPill;
        let info = self.editor.vars.describe(&name);
        if !info.offers(pill) {
            return false;
        }
        match pill {
            // The path from "what is this?" to the variable itself (spec
            // §7): the popup action picks the editor the token calls for,
            // and the modal it opens takes the tip down.
            TipPill::Edit => self.update(Action::OpenVarTokenPopup(name)),
            // A secret's *real* value is what gets copied, mask or no mask
            // — the point of the button.
            TipPill::Copy => {
                let Some(value) = info.value else { return false };
                self.copy_text_with_toast(&value, format!("Copied {{{{{name}}}}}"));
                true
            }
            TipPill::Reveal => {
                let Some(value) = info.value else { return false };
                let already =
                    self.tip_revealed.as_ref().is_some_and(|(n, v)| *n == name && *v == value);
                self.tip_revealed = (!already).then_some((name, value));
                true
            }
        }
    }

    /// Diffs the open request against the shadow copy and records an undo
    /// step for any change. Runs once per input event from the main loop —
    /// the one place keystroke- and mouse-path edits (which never become
    /// Actions) get captured. Returns whether a step was recorded.
    /// ` — ^Z undoes` in arrows, ` — u undoes` in vim: the key that undoes
    /// where the keyboard is, spelled as the footer spells it (spec §4.6),
    /// appended to the toasts of destructive-but-undoable actions that act
    /// without a confirm modal.
    fn undo_hint(&self) -> String {
        let key = self.key_spelled(self.spell_ctx(), &Action::Undo);
        key.map(|key| format!(" — {key} undoes")).unwrap_or_default()
    }

    /// The toast for a deleted table row `i` named `key`, with the undo
    /// hint: a request table's row, a check and a default header alike,
    /// in `spec`'s word for a row. A row whose key was never filled in
    /// has no name to quote; its 1-based position is what the user was
    /// looking at, so that is what it says.
    pub(super) fn toast_deleted_row(&mut self, spec: &TableSpec, key: &str, i: usize) {
        let noun = spec.noun;
        let what = if key.trim().is_empty() {
            format!("{noun} {}", i + 1)
        } else {
            format!("{noun} \"{}\"", spec.quoted(key))
        };
        self.toasts.push(format!("Deleted {what}{}", self.undo_hint()), ToastKind::Info);
    }

    /// `action`'s key at `at`, spelled as the footer spells it (spec
    /// §4.6); `None` when it has none.
    fn key_spelled(&self, at: crate::keyroute::SpellCtx, action: &Action) -> Option<String> {
        crate::keyroute::spell::spell(at, action, &self.keymap)
            .map(|c| crate::keyroute::spell::glyphs(&c))
    }

    /// The request at `from` now lives at `to` (a rename, a move, their
    /// undo or redo, or `from` `None`: a Save as giving the unsaved
    /// request its first name, `save_editor_as`): what the app keys by
    /// slug beside the editor follows it, the session's cache and
    /// in-flight sends and the register.
    fn follow_slug(&mut self, from: Option<&str>, to: &str) {
        self.session.rename(from, to);
        self.yank.follow(from, to);
    }

    /// `follow_slug` for every request of the space `from`, now `to`.
    fn follow_space(&mut self, from: &str, to: &str) {
        self.session.rename_space(from, to);
        self.yank.follow_space(from, to);
    }

    /// Whether a text field that writes into the request as you type has
    /// keystrokes of its own in flight: the URL line, the jq bar, and in
    /// vim the body (an engine session's `edited()`). While
    /// it does, the app history waits — the field's own history covers the
    /// keystrokes, and the close lands as one step (spec 2026-09-15, "Two
    /// histories, one handover").
    fn field_gate(&self) -> bool {
        // Another screen takes the caret without touching `focus` or
        // `sub_focus`; there the field is not open (`open_text_field_mut`
        // agrees), so the gate must not hold either.
        if self.screen != Screen::Main {
            return false;
        }
        // In vim an engine session holds the URL's and the body's
        // keystrokes, and its `edited()` is the field's (plan M3a
        // Deviation 7).
        use crate::keyroute::FieldId;
        let url = self.focus == PaneId::Editor
            && self.editor.url_open()
            && self.vim_edited(FieldId::Url).unwrap_or_else(|| self.editor.url.edited());
        let body = self.vim_edited(FieldId::Body).unwrap_or(false);
        // In vim the engine holds the jq bar's typing (plan M3b Review Focus
        // 4); a key the bar claims or takes itself (a completion accept, a
        // segment delete) edits its own line, and the rebase that follows
        // starts the engine's count over, so either keeps the gate shut.
        let jq = self.focus == PaneId::Response
            && (self.vim_edited(FieldId::Jq).unwrap_or(false)
                || self.session.response.jq_field_edited());
        url || body || jq
    }

    pub fn capture_undo(&mut self) -> bool {
        // A caret that has left the URL line closes its session here too,
        // so a mouse blur, alt+u or a Tab out of the pane is as good as Esc
        // — focus counts, since a pane switch moves it without touching
        // `sub_focus`, and so does the screen, since Manage moves neither.
        let off_screen = self.screen != Screen::Main;
        if off_screen || self.focus != PaneId::Editor || !self.editor.url_open() {
            self.editor.url.end_edit();
        }
        // The jq bar keeps its caret across a screen change (the pane is
        // still the focused one underneath), so only its session closes.
        // Both text sessions close before a cell commits below.
        if off_screen {
            self.session.response.end_jq_edit_session();
        }
        // A table cell the caret has left (alt+u, a pane jump, the jq bar,
        // search, Manage) commits the same way, recording its own step at
        // once (spec 2026-10-19 R1, the user's rule: "when the cursor
        // leaves the cell, the input should close and the undo immediately
        // recorded"). A modal over the cell is not leaving it (R2): the
        // var picker, extract and paste act on the open cell. The close
        // changes what the table draws, so it asks for the repaint.
        let in_editor = !off_screen && self.focus == PaneId::Editor;
        let in_cell =
            in_editor && self.editor.sub_focus == crate::components::editor::SubFocus::Content;
        let closed = !in_cell && self.editor.table.editing.is_some();
        if closed {
            self.commit_table_edit();
        }
        // The same for an untouched auto-indent (spec 2026-10-16 R3): the
        // screen drops it once the caret is off its line or out of the
        // arrows body. A modal over the body is not leaving (R5).
        // The drop changes only the screen, so it asks for the repaint
        // itself.
        // `caret_in_body`, not `caret()`: `caret()` on a referenced row
        // looks the variable's name up, a scan of every field, and this
        // runs on every event.
        let in_body = in_editor && self.editor.caret_in_body() && !self.vim_owns_body();
        let dropped = self.editor.settle_auto_indent(in_body);
        // A close has already captured around its commit.
        let recorded = closed || self.capture_step();
        recorded || dropped
    }

    /// Moves the pane focus: the one way the focus actions leave a pane.
    /// A move out of the editor leaves an open cell, which commits as the
    /// move happens (spec 2026-10-19 R1) rather than at the end of the
    /// event, as `capture_undo` would: a move that also fills the field it
    /// lands in (the jq tree's tee-up) would otherwise open that field's
    /// session first, and the cell's step would wait behind it and join
    /// the field's close. `capture_undo` stays the net for the screen
    /// changes and sub-focus moves that end an event outside the cell.
    fn set_focus(&mut self, pane: PaneId) {
        if pane != PaneId::Editor {
            self.commit_table_edit();
        }
        if pane != self.focus {
            self.leave_text_field();
        }
        self.focus = pane;
    }

    /// The caret is leaving the text field that holds its typing back (a
    /// click away, a pane move, a click that puts the caret in the table):
    /// the typing is recorded as its own step now, at the field's close,
    /// before what the same event goes on to do (task #64; spec 2026-09-15,
    /// amended). Left to the end of the event, the close would take in a
    /// click's edit (the TLS lock, a row's checkbox), and one undo would
    /// take back both. Only a real close comes here, so a click that leaves
    /// the field open keeps its session and its undo history.
    ///
    /// It is called where the caret leaves (`set_focus`, the editor's
    /// `move_editor_caret`, the jq bar's blur), and by an action that edits
    /// before it moves the caret (the auto-header pencil adds its row
    /// first). That second kind is why the call is not only in a setter for
    /// `focus` and `sub_focus`: a setter runs at the move, after the edit.
    ///
    /// The vim body is left out: a document, not a field (the spec's
    /// exception), whose engine history outlives its closes (amendment C3),
    /// and the flush would end it (task #72).
    fn leave_text_field(&mut self) {
        if !self.vim_owns_body() {
            self.flush_text_session();
        }
    }

    /// [`Self::capture_undo`]'s recording half, without closing what the
    /// caret has left: diffs the open request against the shadow and
    /// records any change as a step, unless a field session holds the
    /// gate. `true` when a step was recorded. A cell's commit brackets
    /// itself with this ([`Self::commit_table_edit`]), so the close in
    /// `capture_undo` can commit through it without the two recursing.
    fn capture_step(&mut self) -> bool {
        let current_slug = self.editor.slug.clone();
        if self.field_gate() {
            // A wholesale change taken mid-field (`no_coalesce`, e.g. alt+j
            // format) is still pending here: it joins the close as one step.
            self.field_gate_was_on = true;
            return false;
        }
        let closing = std::mem::take(&mut self.field_gate_was_on);
        let current = self.editor.current_request();
        match &self.shadow {
            // Which request is open changed (open/create/delete/rename/
            // save-as): re-seed, never record — the transition itself is
            // not an edit (its disk half is captured as its own step).
            Some(shadow) if shadow.slug != current_slug => {}
            Some(shadow) if shadow.req != current => {
                let (prev, prev_cursor) = (shadow.req.clone(), shadow.cursor);
                let coalesce = !std::mem::take(&mut self.no_coalesce) && !closing;
                self.record_editor_delta(current_slug, prev, prev_cursor, current, coalesce);
                return true;
            }
            Some(_) | None => {}
        }
        self.no_coalesce = false;
        self.seed_shadow(current_slug, current);
        false
    }

    /// Sets the shadow to `req`, with the table cursor as it is now.
    fn seed_shadow(&mut self, slug: Option<String>, req: postui_core::model::HttpRequest) {
        self.shadow = Some(Shadow { slug, req, cursor: self.editor.table_cursor() });
    }

    /// Records one `EditorDelta` step on the open request and moves the
    /// shadow to its `after`: the one place a capture becomes a step. The
    /// step takes the table cursor from before the op (the shadow's, with
    /// `before`) and now.
    fn record_editor_delta(
        &mut self,
        slug: Option<String>,
        before: postui_core::model::HttpRequest,
        before_cursor: Option<crate::components::editor::TableCursor>,
        after: postui_core::model::HttpRequest,
        coalesce: bool,
    ) {
        let step = crate::undo::Step {
            kind: crate::undo::StepKind::EditorDelta {
                slug: slug.clone(),
                before: Box::new(before),
                after: Box::new(after.clone()),
                before_cursor,
                after_cursor: self.editor.table_cursor(),
            },
            context: crate::undo::Context { slug: slug.clone() },
        };
        self.history.record_maybe_coalesce(step, coalesce);
        self.seed_shadow(slug, after);
    }

    /// Closes the open field's edit session (URL line, jq bar) in place
    /// and records the keystrokes it was holding as the one app-history
    /// step they were waiting to become. For the paths that replace the
    /// editor's buffer wholesale — discard, reload, opening another
    /// request — which would otherwise lose that step: the gate only ever
    /// hands over on a close, and `Editor::load` swaps the field out from
    /// under it with the diff unrecorded.
    ///
    /// An open table cell commits first, as its own step (spec 2026-10-19
    /// R5): the cell's typing lives outside the request until it commits,
    /// so without this a discard's undo could not bring it back. Unlike
    /// the URL line, which stays open with only its session ended, the
    /// cell closes: a commit is its close.
    fn flush_field_session(&mut self) {
        self.commit_table_edit();
        self.flush_text_session();
    }

    /// [`Self::flush_field_session`] without the cell: only the URL line's,
    /// the jq bar's and the engine's sessions. What a journaled op flushes
    /// (`begin_op`), since the ops run over an open cell act on it.
    fn flush_text_session(&mut self) {
        if !self.field_gate() {
            return;
        }
        self.editor.url.end_edit();
        self.session.response.end_jq_edit_session();
        // The engine's sessions hand their edits over too: what the fields
        // hold now is where their next step starts (plan M3a Deviation 7).
        self.vim_flush();
        self.field_gate_was_on = true; // the close is its own step
        self.capture_undo();
    }

    /// The text field that currently owns the caret, if any: a modal's
    /// focused input, or the `LineInput` behind the field
    /// [`Self::screen_field`] names, through the same `line_buf` map the
    /// engine uses. The body has none to hand out (not a `LineInput`). A
    /// picker's filter box is a modal's, private behind `undo_filter`.
    /// [`Self::field_open`] answers the same question as a `bool`.
    pub(crate) fn open_text_field_mut(&mut self) -> Option<&mut LineInput> {
        use crate::keyroute::FieldId;
        if !self.modals.is_empty() {
            return self.modals.focused_input_mut();
        }
        match self.screen_field()? {
            FieldId::Jq | FieldId::Search => self.session.response.open_text_field_mut(),
            // A modal's fields are handled above; the body is no line, and
            // `line_buf` names neither.
            id => line_buf(
                id,
                &mut self.editor.url,
                &mut self.editor.table,
                &mut self.varmanager,
                &mut self.settings,
                &mut self.project_tab,
            ),
        }
    }

    /// Whether a text field owns the caret right now: a modal's focused
    /// input, or the screen's field as [`Self::screen_field`] names it,
    /// the one place that knows which tab's edit is live (plan
    /// 2026-10-05-vim-profile-m4a-consolidation). The body is a pane's
    /// content, not a field that opens and closes. A form modal's field
    /// merely *selected* (spec 2026-09-16, no caret painted) still counts
    /// as open here: it's still the field paste/`Action::CloseField`
    /// target; only `ModalStack`'s own `field_open` cares about the caret
    /// specifically.
    pub(crate) fn field_open(&self) -> bool {
        if !self.modals.is_empty() {
            return self.modals.focused_input().is_some();
        }
        self.screen_field_open()
    }

    /// [`Self::field_open`]'s screen half, whatever modal is on top: the
    /// screen has a field open that closes (the body never does).
    fn screen_field_open(&self) -> bool {
        self.screen_field().is_some_and(|id| id != crate::keyroute::FieldId::Body)
    }

    /// Whether the field that owns the caret is *`pane`'s own* — what the
    /// footer's per-pane chips ask, as against [`Self::field_open`]'s
    /// app-wide question (which only `Action::CloseField` needs). The two
    /// differ: a live cell edit survives a jump to the response pane, and
    /// an active search box survives one back to the editor, so a field on
    /// one pane must never put `esc done` on another's chip row.
    pub(crate) fn pane_field_open(&self, pane: PaneId) -> bool {
        match pane {
            PaneId::Sidebar => false,
            PaneId::Editor => self.editor.table.editing.is_some() || self.editor.url_open(),
            PaneId::Response => {
                self.focus == PaneId::Response && self.session.response.field_open()
            }
        }
    }

    /// Whether Esc on the focused editor reaches the cancel shortcut, so
    /// the footer may say `esc cancel` there (#193, the user: "probably
    /// don't put esc in the footer when in another input"). It asks the
    /// key's own path in its order: a half-typed vim count or operator
    /// takes the Esc first, to drop it (the router's step 1); then the
    /// row Esc completes, if any, runs (vim's Normal Esc row on the method
    /// badge, the closed URL line and the table is the cancel, #191); past
    /// the router, the editor's stops keep Esc for their own
    /// (`Editor::takes_esc`), and with none selected it falls through to
    /// the keymap's Esc, `Close` by default, which cancels.
    ///
    /// It mirrors that path rather than running it: the path acts as it
    /// decides, so there is nothing to ask ahead of the key. The invariant
    /// test presses Esc on every editor stop to keep the two in step
    /// (`the_editors_cancel_and_tab_chips_show_where_their_keys_work`).
    pub(crate) fn editor_esc_cancels(&self) -> bool {
        use crate::keyroute::table::Intent;
        let at = self.spell_ctx();
        if !self.router.idle_on(at.surface) {
            return false;
        }
        match crate::keyroute::spell::row_completed(at, "<Esc>") {
            Some(row) => matches!(row.intent, Intent::Act(run) if run() == Action::CancelSend),
            None => {
                !self.editor.takes_esc()
                    && self.lookup_key(&KeyCombo::from_event(&KeyEvent::from(KeyCode::Esc)))
                        == Some(Action::Close)
            }
        }
    }

    /// Whether the caret is live in the arrows body, which takes alt+←/→
    /// for its word jump ([`Self::body_takes_chord`]). In vim the engine
    /// owns the body's motions, and the chord is the keymap's (plan M3a
    /// Deviation 6).
    fn caret_in_arrows_body(&self) -> bool {
        self.focus == PaneId::Editor && self.editor.caret_in_body() && !self.vim_owns_body()
    }

    /// Whether `combo` goes to the arrows body rather than to the keymap:
    /// with the caret live there, alt+←/→ are the macOS word-jump spelling
    /// (option+arrow), so the tab chord's default keys switch no tab from
    /// inside the body (`handle_key_routed`'s step 4 exception, which asks
    /// this).
    fn body_takes_chord(&self, combo: &KeyCombo) -> bool {
        combo.modifiers.contains(KeyModifiers::ALT)
            && matches!(combo.code, KeyCode::Left | KeyCode::Right)
            && self.caret_in_arrows_body()
    }

    /// Whether the keys the footer's tab chip names switch tabs here: not
    /// where the body takes them first ([`Self::body_takes_chord`]), so the
    /// chip goes there (#193, the user: "same as esc"). A `keys.toml` that
    /// moves the chord off alt+←/→ keeps its chip in the body too. With one
    /// direction moved and the other left on alt+←/→ the chip goes as well:
    /// half its keycap would be dead.
    pub(crate) fn tab_chord_cycles(&self) -> bool {
        // The keymap is scanned only where the body could take the keys.
        !self.caret_in_arrows_body()
            || [Action::CycleTabs(-1), Action::CycleTabs(1)]
                .iter()
                .all(|a| !self.keymap.chord_for_action(a).is_some_and(|c| self.body_takes_chord(c)))
    }

    /// Whether an open text field has keystrokes of its own to undo — the
    /// condition under which the undo keys belong to it.
    pub(crate) fn open_text_field_edited(&mut self) -> bool {
        // A vim field the engine runs owns the undo keys while it has live
        // edits or a step either way (amendment C1: before the first
        // committed step the live edit still counts, or ctrl+z in Insert
        // would undo an older app step and lose the typed text).
        if let Some(edited) = self.vim_field_has_history() {
            return edited;
        }
        // Modals first, matching `open_text_field_mut` and `field_open`.
        if !self.modals.is_empty() {
            return self.modals.field_edited();
        }
        self.open_text_field_mut().is_some_and(|f| f.edited())
    }

    /// Routes an undo/redo key into the open text field. `true` when a
    /// field with history took it; `false` leaves the key to the app
    /// history.
    fn undo_in_open_field(&mut self, redo: bool) -> bool {
        // A vim field the engine runs: its own history (spec §3.7).
        if let Some(stepped) = self.vim_field_undo(redo) {
            return stepped;
        }
        // Modals first, in the same order as `open_text_field_edited` (the
        // gate that sent the key here): a palette over a live Settings
        // edit owns the caret, and the key must step the field it gated on.
        if !self.modals.is_empty() {
            return self.modals.field_undo(redo);
        }
        // The response pane's fields go through the pane, not the raw
        // accessor: stepping the jq bar has to mark the edit or `sync_jq`
        // writes the editor's filter back over it.
        if self.screen == Screen::Main && self.focus == PaneId::Response {
            return self.session.response.field_undo(redo);
        }
        match self.open_text_field_mut() {
            Some(f) if f.edited() => {
                if redo {
                    f.redo()
                } else {
                    f.undo()
                }
            }
            _ => false,
        }
    }

    /// One undo (or `redo`): the open field's own step if it has one,
    /// else the app history's. `true` when something was stepped; `false`
    /// when there was nothing to step, or the step could not be applied.
    fn step_history(&mut self, redo: bool) -> bool {
        if self.undo_in_open_field(redo) {
            return true;
        }
        // A field that has run out of steps still owns the key:
        // `edited()` — the router carve-out's gate — stays true while the
        // redo stack holds anything, so a step that found nothing must
        // stop here rather than quietly spending an app-history step
        // behind the user's back.
        if self.open_text_field_edited() {
            return false;
        }
        if !self.modals.is_empty() {
            return false;
        }
        // Every open input closes first (task #75): a live cell or field
        // edit is part of what's being undone, so its close becomes the
        // step the undo pops (spec 2026-09-16). Then any other pending
        // delta is captured; before a redo, capturing it clears the redo
        // stack, which is exactly the linear-history contract.
        if !self.close_inputs_or_stop(true) {
            return false;
        }
        self.capture_undo();
        loop {
            let popped = if redo { self.history.pop_redo() } else { self.history.pop_undo() };
            let Some(step) = popped else {
                let nothing = if redo { "Nothing to redo" } else { "Nothing to undo" };
                self.toasts.push(nothing, ToastKind::Info);
                return false;
            };
            // A marker whose journal entry is gone (merged away, netted to
            // nothing) is not a step the user made: skip it and step the
            // one beneath.
            if self.is_stale_marker(&step, redo) {
                continue;
            }
            let applied = self.apply_undo_step(step, redo);
            if applied {
                self.history.break_coalescing();
            }
            return applied;
        }
    }

    fn apply(&mut self, action: Action) -> bool {
        match action {
            // (No quit runs while a dialog is open, task #85: the requests
            // are refused where they come in, `refuse_quit`'s callers, so a
            // quit that gets here is either asked with no dialog open or a
            // dialog's own answer, which may quit.)
            //
            // An unsaved request gates quitting behind the same confirm as
            // opening/switching away from it. (An open input closes, saved,
            // on the way out: task #75.)
            Action::Quit if self.leaving_unsaved() => {
                // A live row drag owns the keyboard (Esc and the quit combo
                // aside), so it would swallow the question's answers and
                // land on release under it: the quit cancels it first, as
                // a quit closes what is open before it asks (task #85).
                self.finish_sidebar_drag(false);
                self.finish_manage_drag(false);
                self.dirty_gate("quit", Action::ForceQuit);
                true
            }
            Action::DiscardChanges => {
                // An edit still open in the URL line is a step of its own
                // before the discard becomes the next one — so the toast's
                // "undoes" is true of the discard, not of the typing.
                self.flush_field_session();
                self.no_coalesce = true;
                if !self.editor.is_dirty() {
                    return true;
                }
                if let (slug, Some(saved)) = (self.editor.slug.clone(), self.editor.saved.clone()) {
                    self.reseed_editor(slug, saved);
                    self.toasts
                        .push(format!("Changes discarded{}", self.undo_hint()), ToastKind::Info);
                }
                true
            }
            Action::ConfigStartupChoice(choice) => {
                use crate::action::ConfigStartupChoice as C;
                self.modals.pop();
                match choice {
                    C::Edit => {
                        self.update(Action::EditConfigFile(crate::action::ConfigFile::Config))
                    }
                    C::Reset => {
                        self.update(Action::ResetConfigFile(crate::action::ConfigFile::Config))
                    }
                    C::ContinueUnsaved => {
                        // The two answers that resolve the gate for good;
                        // Edit and Reset leave it armed so an abandoned
                        // one puts the question back.
                        self.startup_config_gate = false;
                        self.toasts.push(
                            "running on default settings — changes will not be saved \
                             until config.toml parses",
                            ToastKind::Warning,
                        );
                        true
                    }
                    C::Quit => {
                        self.startup_config_gate = false;
                        self.update(Action::Quit)
                    }
                }
            }
            Action::EditConfigFile(file) => {
                // Only the main loop may suspend the terminal.
                self.pending_terminal_action = Some(Action::EditConfigFile(file));
                true
            }
            Action::ConfigEditInvalid { file, path, error } => {
                self.modals.push(Modal::ConfigEditInvalid { file, path, error });
                true
            }
            Action::ConfigEditDiscard { path } => {
                // Only ever answers `Modal::ConfigEditInvalid`: popping
                // whatever happens to be on top would close an unrelated
                // modal if this ever raced with one.
                let Some(Modal::ConfigEditInvalid { .. }) = self.modals.top() else {
                    return false;
                };
                crate::hostfs::remove_tempfile(&path);
                self.modals.pop();
                true
            }
            Action::SetKeyProfile(profile) => {
                use crate::components::settings::SettingsField;
                use crate::undo::UiValue;
                // The choice already made (a click on the lit segment):
                // nothing to write, re-read or warn about again. An unset
                // keymap that runs arrows is not a choice, so answering
                // "arrows" to the question still writes it.
                if self.ui_settings.keymap == Some(profile) {
                    // A question left up after its answer arrived by
                    // another route (a hand-edited reload) still closes.
                    if matches!(self.modals.top(), Some(Modal::KeymapChoice { .. })) {
                        self.modals.pop();
                    }
                    return true;
                }
                let key = SettingsField::Keymap.key();
                let after = UiValue::Text(profile.spelling().to_string());
                // Applied whether or not it landed (spec §4.2): left
                // unset, the question would come straight back, and a
                // question that cannot be answered is worse than one
                // asked again at the next launch.
                if let Err(e) = self.write_and_record_ui_value(key, after.clone()) {
                    self.toasts.push(
                        format!(
                            "could not save {}: {e}; using {} keys for this session",
                            crate::config::CONFIG_TOML,
                            profile.spelling()
                        ),
                        ToastKind::Error,
                    );
                    self.apply_ui(key, &after);
                }
                if matches!(self.modals.top(), Some(Modal::KeymapChoice { .. })) {
                    self.modals.pop();
                }
                true
            }
            Action::KeymapAnswer(answer) => {
                use crate::action::KeymapAnswer;
                // Only ever answers the question on top: a click resolved
                // against an older frame must not answer from under
                // whatever dialog covers it now (task #85: no quit under a
                // dialog).
                let Some(Modal::KeymapChoice { .. }) = self.modals.top() else {
                    return false;
                };
                match answer {
                    // Its arm closes the question: a profile set by any
                    // route answers it.
                    KeymapAnswer::Profile(profile) => self.update(Action::SetKeyProfile(profile)),
                    // The ordinary quit, so unsaved edits are asked about
                    // and an open input closes first, as for any quit
                    // (#75). The question closes before it, never stays
                    // under the unsaved-changes question: stacking that
                    // question over a dialog is the design #85 removed.
                    // No profile was chosen, so staying brings this
                    // question back, fresh, at the next event boundary;
                    // `raise_keymap_choice` skips that once quitting.
                    KeymapAnswer::Quit => {
                        self.modals.pop();
                        self.update(Action::Quit)
                    }
                }
            }
            // Config changes are outside the undo system, so this confirm
            // is the only guard against a reset -- there is no undo path
            // to fall back on.
            Action::ResetConfigFile(file) => {
                use crate::action::ConfigFile;
                let (title, body) = match file {
                    ConfigFile::Config => {
                        // Every key `Config::reset_ui_settings` removes
                        // is named: a destructive action behind a confirm
                        // must say exactly what it destroys.
                        let body = if self.config_toml_recovers_projects() {
                            "Resets theme, theme contrast, animations, animation speeds, hover hints, \
                             the curl import notice, jq tab, indent, indent width, the AI \
                             command, the AI confirmation, clipboard command, and OSC 52 \
                             limit to their defaults. Your project list is preserved."
                        } else {
                            "config.toml could not be read far enough to recover its \
                             [projects] table, so resetting replaces the whole file -- \
                             your project list will be lost."
                        };
                        ("Reset config.toml?".to_string(), body.to_string())
                    }
                    ConfigFile::Keys => (
                        "Reset keys.toml?".to_string(),
                        "Replaces keys.toml with the default, fully commented keymap.".to_string(),
                    ),
                };
                self.push_modal(Modal::Confirm {
                    title,
                    body,
                    choices: vec![('r', "Reset".into(), vec![Action::ForceResetConfigFile(file)])],
                });
                true
            }
            Action::ForceResetConfigFile(file) => {
                use crate::action::ConfigFile;
                let name = match file {
                    ConfigFile::Config => crate::config::CONFIG_TOML,
                    ConfigFile::Keys => crate::config::KEYS_TOML,
                };
                // Folded the same way `Config::read`'s error already is
                // for a Reset's undo: a file that is there but unreadable
                // has nothing sane to restore to, so undoing this reset
                // removes the file instead, which is the least surprising
                // outcome.
                let before = self.read_config_file(name).ok().flatten();
                let result = match file {
                    // `reset_ui_settings` refuses (leaving the file
                    // untouched) when config.toml does not parse -- exactly
                    // the case the confirm just warned about, so the
                    // explicit, user-approved fallback here replaces the
                    // whole file rather than leaving Reset unable to get
                    // the user unstuck.
                    ConfigFile::Config if self.config_toml_recovers_projects() => {
                        self.config.reset_ui_settings()
                    }
                    ConfigFile::Config => {
                        self.config.write_validated(crate::config::CONFIG_TOML, "")
                    }
                    // With no keys.toml on disk this writes the seed, so
                    // the outcome is the same file either way rather than
                    // a no-op. The seed documents the running profile's
                    // defaults: vim's has no bare `q` quit or ctrl+r send.
                    ConfigFile::Keys => self.config.write_validated(
                        crate::config::KEYS_TOML,
                        &crate::keys::keys_seed(&crate::keys::Keymap::default_bindings_for(
                            self.profile(),
                        )),
                    ),
                };
                match result {
                    Ok(()) => {
                        let after = self.read_config_file(name).ok().flatten().unwrap_or_default();
                        self.history.record_no_coalesce(crate::undo::Step {
                            kind: crate::undo::StepKind::ConfigFile { file, before, after },
                            context: crate::undo::Context { slug: None },
                        });
                        self.update(Action::ReloadFromDisk)
                    }
                    Err(e) => {
                        self.toasts.push(
                            format!("could not reset {}: {e}", file.name()),
                            ToastKind::Error,
                        );
                        true
                    }
                }
            }
            Action::SetUiFlag { key, value } => {
                self.set_ui_value(key, crate::undo::UiValue::Flag(value))
            }
            Action::SetUiString { key, value } => {
                self.set_ui_value(key, crate::undo::UiValue::Text(value))
            }
            Action::SetUiInt { key, value } => {
                self.set_ui_value(key, crate::undo::UiValue::Int(value))
            }
            // A quit closes the open inputs first, saved (`leaving_unsaved`
            // did when the gate above ran); a refused close never stops a
            // quit, or a bad value could hold the app open. `ForceQuit` abandons them:
            // vim's `:qa!`, and a gate's answer, which finds them closed.
            Action::Quit => {
                self.close_open_inputs(true);
                self.apply(Action::ForceQuit)
            }
            Action::ForceQuit => {
                // A resize the button still holds ends here, saved, as
                // every end of one does (spec P2a).
                self.finish_resize();
                let slug = self.editor.slug.clone();
                if let Some(p) = self.project_mut() {
                    p.set_open_request(slug.as_deref());
                }
                let _ = self.config.save_usage(&self.usage);
                self.vim_on_quit();
                self.should_quit = true;
                true
            }
            // The actions only vim's keys make: the vim seam runs them.
            Action::WriteQuit
            | Action::ForceWrite { .. }
            | Action::CloseWindow { .. }
            | Action::OpenExPalette
            | Action::NoHlSearch
            | Action::ResponseFind(_)
            | Action::TreeFold { .. }
            | Action::ResponseMove(_)
            | Action::ResponseExtend(_)
            | Action::ResponseLines(_)
            | Action::RepeatChange { .. }
            | Action::SidebarFold { .. } => self.apply_vim(action),
            Action::Tick => {
                // Only a pointer actually over the sidebar edge-scrolls it:
                // the response pane shares the list's bottom row, and a
                // drag parked there must not scroll a pane it is not over.
                let edge_scrolled = match self.pointer.and_then(|(x, y)| {
                    (self.hits.pane_at(x, y) == Some(PaneId::Sidebar))
                        .then(|| self.sidebar.drag_edge(y).map(|d| (d, x, y)))
                        .flatten()
                }) {
                    Some((delta, x, y)) => {
                        self.sidebar.handle_scroll(delta as i16);
                        self.sidebar_drag_to(x, y);
                        true
                    }
                    None => false,
                };
                let now = Instant::now();
                // A drag resting on a closed folder springs it open (D9).
                let sprung = self.spring_sidebar_drag(now);
                let flag_changed = self.poll_edit_flag(now, false);
                let tip_changed = self.track_tip_dwells(now);
                // The testbed's looping motion demos self-drive from here,
                // never from any other screen's tick path — see
                // `tick_testbed_demos`.
                if self.screen == Screen::Testbed {
                    self.tick_testbed_demos(now);
                } else {
                    // The production Send-cap breathe: a separate pingpong
                    // from the testbed's own (they never run on the same
                    // screen at once, so sharing `AnimKey::SendBreathe`
                    // between them is safe — see the testbed's own doc).
                    self.tick_send_breathe(now);
                }
                // `self.animating()` alone misses an animation's very last
                // tick: by the moment a tick fires at or after its
                // duration's end, `done()` already reads true, so
                // `animating()` reports false on the exact tick that needs
                // to redraw one final time to reveal whatever was gated on
                // it reaching t==1.0 (a modal's contents — see
                // `paint::floating_panel_settling`). OR-ing in whether it
                // was still active as of the previous tick catches that
                // active→finished transition without keeping ticks flowing
                // once truly idle.
                let now_animating = self.animating();
                let was_animating = self.animating_last_tick;
                self.animating_last_tick = now_animating;
                self.tick_toasts(now)
                    || self.in_flight_ticking()
                    || tip_changed
                    || flag_changed
                    || now_animating
                    || was_animating
                    || edge_scrolled
                    || sprung
            }
            // No state change; forces a redraw. Background tasks use this
            // to wake the main loop when they've mutated state directly
            // (rather than through an `Action`) and just need a repaint.
            Action::Render => true,
            Action::FocusNext => {
                self.set_focus(self.focus.next());
                true
            }
            Action::FocusPrev => {
                self.set_focus(self.focus.prev());
                true
            }
            Action::FocusPane(pane) => {
                self.set_focus(pane);
                true
            }
            Action::PaneMove(dir) => self.pane_move(dir),
            Action::ScrollPane(pane, delta) => {
                // While the Manager screen is up its left list owns the
                // sidebar's pane slot (see `App::scrollbar_spec`), so a
                // click on the drawn scrollbar's track pages that list.
                if self.screen == Screen::Manage {
                    self.varmanager.handle_scroll(delta);
                    return true;
                }
                match pane {
                    PaneId::Sidebar => self.sidebar.handle_scroll(delta),
                    PaneId::Editor => self.scroll_editor(delta),
                    PaneId::Response => {
                        self.session.response.handle_scroll(delta);
                        if self.profile() == crate::config::KeyProfile::Vim {
                            self.session.response.cursor_into_view();
                        }
                    }
                }
                true
            }
            Action::OpenPalette => {
                use crate::components::modal::Modal;
                use crate::components::palette::PaletteState;
                // Where the keys mean what is known only here, where the
                // palette is opened from a focus: once it is pushed, the
                // keys go to the palette (task #132).
                let mut palette = PaletteState::new(&self.usage, crate::usage::now())
                    .opened_at(self.spell_ctx(), self.key_context());
                if let Some((name, offers)) = self.tip_offers() {
                    palette = palette.with_tip(&name, &offers);
                }
                self.push_modal(Modal::Palette(palette));
                true
            }
            Action::Close => {
                let popped_modal = self.modals.pop();
                let popped = popped_modal.is_some();
                // A dismissed context menu (clicked off / Close with
                // nothing chosen) undoes the sidebar pre-selection its
                // right-click made — same rule as `apply_modal_result`'s
                // empty-actions branch.
                if matches!(popped_modal, Some(Modal::Dropdown(_)))
                    && let Some(prev) = self.sidebar_menu_revert.take()
                {
                    self.sidebar.selected = prev;
                }
                // Closing the theme picker restores the pre-preview theme —
                // same rule as `apply_modal_result`'s Chooser-revert branch,
                // needed here too for a bare `Close` (the global esc
                // binding) that never reaches `apply_modal_result`. A click
                // outside the picker is an accept instead (see `on_hit`'s
                // `ModalOutside` arm).
                if matches!(popped_modal, Some(Modal::Chooser(_))) {
                    self.revert_theme_preview();
                }
                // A click off the `:` line abandons it, as Esc does —
                // same rule as `apply_modal_result`'s.
                self.vim_line_closed(popped_modal.as_ref());
                // Overlay close is always instant — no motion rule
                // exception for the open-settle key. Snapping `ModalOpen`
                // here also sets the next panel modal's open baseline to 1
                // for when the stack goes empty→non-empty again (see
                // `push_modal`).
                self.anims.snap(AnimKey::ModalOpen, 1.0);
                // With nothing to close, esc is the cancel shortcut: an
                // esc no component consumed falls through to here (the
                // global keymap binds esc → Close), and cancels the open
                // request's in-flight send, if any.
                if !popped && self.session.cancel() {
                    return true;
                }
                popped
            }
            Action::ShowToast(msg, kind) => {
                self.toasts.push(msg, kind);
                true
            }
            Action::ShowAbout => {
                use crate::components::modal::Modal;
                self.push_modal(Modal::Message {
                    title: "postui".into(),
                    body: "A fast, local-first terminal HTTP client.\n\nText selection: hold Shift while dragging (mouse capture is on).".into(),
                });
                true
            }
            Action::ResponseViewMode(mode) => {
                self.session.response.set_view_mode(mode);
                true
            }
            // Every tab key takes one path (`App::go_tab`): the target
            // first, then the field it leaves, then the move. Arrows' chord
            // leaves the field on the Manage screen only, and never lands
            // the caret.
            Action::CycleTabs(delta) => {
                let leave = self.tab_chord_leaves();
                self.go_tab(TabTo::By(i64::from(delta)), leave, false)
            }
            Action::GoTab { to } => self.go_tab(to, true, true),
            Action::OpenResponseSearch { backward } => {
                let focused = self.update(Action::FocusPane(PaneId::Response));
                let syntax = crate::components::response::SearchSyntax::of(self.profile());
                self.session.response.open_search(syntax, backward) || focused
            }
            Action::StepResponseSearch(delta) => self.with_response_search(|response, memory| {
                response.step_search(delta.into(), memory)
            }),
            // The row under the focused cursor; the one place that says
            // there is none, so the key is never dead (spec 2026-10-26 H2,
            // H4, H8). On the response its keys bind on the Headers view
            // only (`Surfaces::RESPONSE_HEADERS`), so the body views route
            // `y` and `"+yy` as they did before.
            Action::CopyRow { whole } => {
                let target = match self.focus {
                    PaneId::Response => self.session.response.copyable_header_row().map(|row| {
                        if whole {
                            CopyTarget::ResponseHeaderLine(row)
                        } else {
                            CopyTarget::ResponseHeader(row)
                        }
                    }),
                    PaneId::Editor => self.editor.row_copy_target(whole),
                    _ => None,
                };
                match target {
                    Some(target) => self.update(Action::CopyToClipboard(target)),
                    None => {
                        self.toasts.push(crate::action::NO_HEADER_TO_COPY, ToastKind::Info);
                        true
                    }
                }
            }
            Action::JsonRowClicked { row, toggle } => {
                self.session.response.click_row(row, toggle);
                true
            }
            Action::CopySelection(surface) => {
                if let Some(text) = self.selection_text_of(surface) {
                    self.copy_text_with_toast(&text, "Copied selection".to_string());
                }
                true
            }
            Action::CopyToClipboard(target) => {
                let Some((text, success_msg)) = self.resolve_copy(&target) else {
                    self.toasts.push("nothing to copy — send a request first", ToastKind::Warning);
                    return true;
                };
                self.copy_text_with_toast(&text, success_msg);
                true
            }
            Action::PromptSaveBody => {
                let ResponseState::Ready(data) = self.session.response.state() else {
                    self.toasts.push("nothing to copy — send a request first", ToastKind::Warning);
                    return true;
                };
                let slug = self
                    .editor
                    .slug
                    .clone()
                    .unwrap_or_else(|| "response".to_string())
                    .replace('/', "-");
                let ext = if data.content_type.as_deref().is_some_and(|c| c.contains("json")) {
                    "json"
                } else {
                    "txt"
                };
                self.open_save_picker(
                    "Save response body",
                    crate::components::file_picker::PickerTarget::SaveBody,
                    &format!("{slug}-response.{ext}"),
                )
            }
            Action::PickerConfirm { target, path } => {
                use crate::components::file_picker::PickerTarget;
                match target {
                    PickerTarget::SaveBody | PickerTarget::SaveView => {
                        let text = path.to_string_lossy().into_owned();
                        let write = if target == PickerTarget::SaveBody {
                            Action::SaveBodyToFile(text)
                        } else {
                            Action::SaveViewToFile(text)
                        };
                        // The save picker is still open beneath (it does
                        // not close itself in save mode): the overwrite
                        // question stacks on it, so `n` returns to the
                        // picker, and `y` closes the picker before writing.
                        let picker_open = matches!(self.modals.top(), Some(Modal::FilePicker(_)));
                        let close_picker =
                            || picker_open.then_some(Action::Close).into_iter().collect::<Vec<_>>();
                        if path.is_file() {
                            let name = path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| path.display().to_string());
                            let mut on_yes = close_picker();
                            on_yes.push(write);
                            self.push_modal(Modal::Confirm {
                                title: "File exists".into(),
                                body: format!("overwrite {name}?"),
                                choices: vec![
                                    ('y', "Overwrite".into(), on_yes),
                                    ('n', "Cancel".into(), vec![]),
                                ],
                            });
                            return true;
                        }
                        for a in close_picker() {
                            self.apply(a);
                        }
                        self.apply(write)
                    }
                    PickerTarget::OpenProject => {
                        self.apply(Action::OpenProjectByPath(path.to_string_lossy().into_owned()))
                    }
                    PickerTarget::NewProjectDir => {
                        let Some(Modal::NewProject { name, path: field, on_path, prefilled }) =
                            self.modals.top_mut()
                        else {
                            return false;
                        };
                        let slug = crate::components::modal::slugify(name.text());
                        let full = if slug.is_empty() {
                            format!("{}{}", path.display(), std::path::MAIN_SEPARATOR)
                        } else {
                            path.join(slug).display().to_string()
                        };
                        *field = crate::components::line_input::LineInput::new(&full);
                        *on_path = true;
                        *prefilled = true;
                        true
                    }
                }
            }
            Action::SaveBodyToFile(path) => {
                let ResponseState::Ready(data) = self.session.response.state() else {
                    return true;
                };
                let expanded = crate::config::expand_tilde(&path);
                let result = crate::hostfs::write_user_file(&expanded, data.body.as_bytes());
                match result {
                    Ok(()) => self
                        .toasts
                        .push(format!("Saved body to {}", expanded.display()), ToastKind::Success),
                    Err(e) => {
                        self.toasts.push(format!("could not save body: {e}"), ToastKind::Error)
                    }
                }
                true
            }
            Action::PromptSaveView => {
                let ResponseState::Ready(data) = self.session.response.state() else {
                    self.toasts.push("nothing to copy — send a request first", ToastKind::Warning);
                    return true;
                };
                let slug = self
                    .editor
                    .slug
                    .clone()
                    .unwrap_or_else(|| "response".to_string())
                    .replace('/', "-");
                // The extension follows the tab like the content does: the
                // header list and the checks' lines are plain text whatever
                // the body was.
                let on_body = self.session.response.view().is_some_and(|v| v.mode.is_body());
                let ext = if on_body
                    && data.content_type.as_deref().is_some_and(|c| c.contains("json"))
                {
                    "json"
                } else {
                    "txt"
                };
                self.open_save_picker(
                    "Save response to file",
                    crate::components::file_picker::PickerTarget::SaveView,
                    &format!("{slug}-response.{ext}"),
                )
            }
            Action::SaveViewToFile(path) => {
                let Some(view) = self.session.response.view() else {
                    return true;
                };
                let text = view.view_text();
                let expanded = crate::config::expand_tilde(&path);
                let result = crate::hostfs::write_user_file(&expanded, text.as_bytes());
                match result {
                    Ok(()) => self
                        .toasts
                        .push(format!("Saved to {}", expanded.display()), ToastKind::Success),
                    Err(e) => self.toasts.push(format!("could not save: {e}"), ToastKind::Error),
                }
                true
            }
            Action::EditorTabSelect(i) => {
                let target = EditorTab::from_index(i);
                if !self.editor.tab_enabled(target) {
                    return false;
                }
                // Leaving a tab commits whatever cell was being typed — the
                // reset that follows would otherwise drop it silently.
                self.commit_table_edit();
                self.editor.active_tab = target;
                self.editor.preferred_tab = target;
                self.editor.table.reset();
                true
            }
            // Cycles the on-screen order over the enabled tabs (the Body tab
            // is disabled on a GET). A step round to the tab already showing
            // changes nothing, as in vim: the table keeps its row (final
            // review M-1).
            Action::EditorTabCycle(delta) => match self.editor_tab_step(delta) {
                Some(select) => self.update(select),
                None => false,
            },
            Action::CycleMethod => {
                self.no_coalesce = true;
                self.editor.method = self.editor.method.cycle();
                self.sync_active_tab();
                true
            }
            Action::OpenMethodDropdown => {
                use crate::components::modal::{DropdownState, MenuItem};
                use postui_core::model::Method;
                let items: Vec<MenuItem> = Method::ALL
                    .iter()
                    .map(|&m| MenuItem::new(m.as_str(), Action::SetMethod(m)))
                    .collect();
                let current = Method::ALL.iter().position(|&m| m == self.editor.method);
                let anchor = self
                    .editor
                    .last_method_area
                    .unwrap_or_else(|| ratatui::layout::Rect::new(0, 0, 0, 0));
                self.push_modal(Modal::Dropdown(DropdownState {
                    anchor,
                    items,
                    selected: current.unwrap_or(0),
                    current,
                }));
                true
            }
            Action::SetMethod(m) => {
                self.no_coalesce = true;
                self.editor.method = m;
                self.sync_active_tab();
                true
            }
            Action::FocusUrl => {
                // Only a focus that actually MOVES here restarts the fade:
                // re-focusing the already-focused URL bar (clicking the
                // well the caret is in) would snap the fill to its
                // unfocused color for a frame — a visible blink.
                let already = self.focus == PaneId::Editor && self.editor.url_open();
                // The caret leaves an open cell for the URL line: it
                // commits as it leaves, before the URL can take keys, as a
                // pane move does (`set_focus`, spec 2026-10-19 R1).
                self.commit_table_edit();
                self.set_focus(PaneId::Editor);
                self.editor.open_url_from_app();
                if !already {
                    self.begin_focus_fade();
                }
                true
            }
            Action::ToggleTableCollapse => {
                self.table_collapsed = !self.table_collapsed;
                // Hiding the only expanded panel would leave the screen
                // blank: swap instead — the response expands as the editor
                // hides. (`sync_split_anims` eases both moves.)
                if self.table_collapsed && self.session.response.collapsed {
                    self.session.response.collapsed = false;
                }
                self.persist_sizes();
                true
            }
            Action::ToggleResponseCollapse => {
                // `sync_split_anims` (run on every `update`) retargets the
                // anim — here as well as when `sync_open` swaps in another
                // request's response with a different collapsed state.
                self.session.response.collapsed = !self.session.response.collapsed;
                // Hiding the only expanded panel would leave the screen
                // blank: swap instead — the editor expands as the response
                // hides.
                if self.session.response.collapsed && self.table_collapsed {
                    self.table_collapsed = false;
                }
                self.persist_sizes();
                true
            }
            Action::SplitStop(stop) => self.apply_split_stop(stop),
            // Always the split (E11). The `alt+w` key's sidebar meaning is
            // the key's, applied before it gets here (`KeyContext::action`,
            // spec S6a).
            Action::CycleSplit => self.apply_split_state(self.cycled_split(true)),
            Action::CycleSplitBack => self.apply_split_state(self.cycled_split(false)),
            Action::PaneResize { dir, count } => self.pane_resize(dir, count),
            // Always the sidebar, wherever focus is and whichever screen
            // shows (spec S6b, S8a).
            Action::StepSidebar(delta) => self.step_sidebar(i32::from(delta)),
            Action::FormatBody => {
                self.no_coalesce = true;
                // The body's own indent (spec 2026-10-15 R10).
                let unit = self.editor.body_indent().unit();
                self.transform_body(|text| postui_core::json::format_with(text, &unit))
            }
            Action::MinifyBody => {
                self.no_coalesce = true;
                self.transform_body(postui_core::json::minify)
            }
            Action::BodyClear => {
                self.no_coalesce = true;
                if !self.editor.body_text().is_empty() && !self.vim_replace_body("") {
                    self.editor.set_body_text("");
                }
                true
            }
            Action::ToggleBodyVars => {
                // No toast, from any tab: the Body tab's `substitute` chip
                // shows the flag, and no other tab names it (#329, user:
                // "not information that's really needed unless the user is
                // already editing the body").
                self.no_coalesce = true;
                self.editor.substitute_body = !self.editor.substitute_body;
                true
            }
            Action::ToggleInsecure => {
                self.no_coalesce = true;
                self.editor.insecure = !self.editor.insecure;
                // Under an environment force the flag still flips and
                // saves with the request (it comes back into effect under
                // another environment), but the send won't follow it, and
                // the toast says so rather than claiming a change.
                let forced = self.env_tls();
                if let Some(policy) = forced {
                    let name = self.env_label_display();
                    let what = match policy {
                        postui_core::project::TlsPolicy::Verify => "forces",
                        postui_core::project::TlsPolicy::Insecure => "skips",
                    };
                    self.toasts.push(
                        format!("Saved, but {name} {what} TLS verification"),
                        ToastKind::Warning,
                    );
                } else if self.editor.insecure {
                    self.toasts
                        .push("TLS verification disabled for this request", ToastKind::Warning);
                } else {
                    self.toasts.push("TLS verification enabled", ToastKind::Info);
                }
                true
            }
            Action::ToggleHeaderReveal => {
                self.editor.computed.revealed = !self.editor.computed.revealed;
                true
            }
            // Suspending the terminal is the main loop's job; park the action
            // and let it pick this up after the current key is handled.
            Action::OpenBodyInEditor => {
                self.no_coalesce = true;
                self.pending_terminal_action = Some(Action::OpenBodyInEditor);
                true
            }
            Action::OpenResponseInEditor => {
                // Unlike the body editor there may be nothing to show yet
                // (the palette can fire this any time), so gate here.
                if self.session.response.view().is_none() {
                    self.toasts.push("nothing to open — send a request first", ToastKind::Warning);
                    return true;
                }
                self.no_coalesce = true;
                self.pending_terminal_action = Some(Action::OpenResponseInEditor);
                true
            }
            Action::OpenRequest(slug) => self.apply_gated("open", Action::ForceOpenRequest(slug)),
            Action::ForceOpenRequest(slug) => {
                // The outgoing request's open field closes as its own step
                // (land flushes it) before the buffer is replaced; a slug
                // from another space switches spaces first.
                self.land(Landing {
                    open: Some(crate::undo::Open::Request { slug, buffer: None }),
                    ..Landing::default()
                });
                true
            }
            Action::SaveRequest => self.save_request_checked(None, false),
            Action::SaveRequestThen(then) => self.save_request_checked(Some(*then), false),
            Action::ForceSaveRequest => self.force_save_request(),
            Action::ReloadOpenRequest => {
                let Some(slug) = self.editor.slug.clone() else {
                    return true;
                };
                let reread = match self.project_mut() {
                    Some(p) => p.open_request(&slug).cloned(),
                    None => return true,
                };
                match reread {
                    Ok(req) => {
                        // A wholesale replacement is its own undo step, as
                        // `DiscardChanges` is: typing that follows must
                        // not merge into it, or one ctrl+z would snap the
                        // buffer back past the reload.
                        self.flush_field_session();
                        self.no_coalesce = true;
                        self.reseed_editor(Some(slug.clone()), req);
                        self.mark_saved_after_write();
                        self.refresh_sidebar();
                        self.toasts
                            .push(format!("Reloaded {slug}{}", self.undo_hint()), ToastKind::Info);
                    }
                    Err(e) => {
                        self.toasts.push(format!("could not reload {slug}: {e}"), ToastKind::Error);
                        self.last_action_failed = true;
                    }
                }
                true
            }
            Action::ShowRequestError(slug) => {
                let body = self
                    .sidebar
                    .rows
                    .iter()
                    .find_map(|r| match r {
                        Row::Request { slug: s, broken: Some(b), .. } if *s == slug => {
                            Some(b.clone())
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| "unknown error".to_string());
                self.push_modal(Modal::Message { title: format!("{slug}: parse error"), body });
                true
            }
            Action::RefreshSidebar => {
                self.refresh_sidebar();
                true
            }
            Action::PromptNewRequest => {
                if self.refuse_without_project() {
                    return true;
                }
                self.push_modal(Modal::Prompt {
                    title: "New request".into(),
                    input: crate::components::line_input::LineInput::new(""),
                    kind: PromptKind::NewRequest,
                    revealed: false,
                });
                true
            }
            Action::ImportCurl { folder } => self.import_curl(folder),
            Action::BeginCurlImport { run, discard } => self.begin_curl_import(*run, discard),
            Action::ImportCurlCreate { run, name } => self.import_curl_create(*run, &name),
            Action::ImportCurlSkip(run) => {
                self.advance_curl_import(*run);
                true
            }
            Action::CopyAsCurl(slug) => self.copy_as_curl(slug),
            Action::ReplaceWithCurl(slug) => self.replace_with_curl(slug),
            Action::ForceReplaceWithCurl { slug, replace } => {
                self.open_and_replace(slug, *replace);
                true
            }
            Action::PromptNewRequestIn(folder) => {
                if self.refuse_without_project() {
                    return true;
                }
                // A name only: the request goes inside `folder` (spec
                // 2026-11-03 create folders F28).
                self.push_modal(Modal::Prompt {
                    title: "New request".into(),
                    input: crate::components::line_input::LineInput::new(""),
                    kind: PromptKind::NewRequestIn(folder),
                    revealed: false,
                });
                true
            }
            Action::PromptNewFolder => {
                if self.refuse_without_project() {
                    return true;
                }
                // Spec 2026-11-03 create folders F14: beside the cursor's
                // row, in its level; at the top level with no cursor.
                let (level, after) = self.cursor_place();
                self.push_folder_prompt(level, after);
                true
            }
            Action::PromptNewFolderIn(path) => {
                if self.refuse_without_project() {
                    return true;
                }
                self.push_folder_prompt(path, None);
                true
            }
            Action::CreateFolder { level, after, name } => {
                self.create_folder(&level, after, &name);
                true
            }
            Action::PromptRenameFolder => {
                if let Some(path) = self.sidebar.selected_folder() {
                    let name = self.sidebar.folder_display(&path).to_string();
                    self.push_modal(Modal::Prompt {
                        title: "Rename folder".into(),
                        input: crate::components::line_input::LineInput::new(&name),
                        kind: PromptKind::RenameFolder { from: path },
                        revealed: false,
                    });
                }
                true
            }
            Action::RenameFolder { from, to } => {
                self.rename_folder(&from, &to);
                true
            }
            Action::DeleteSelectedFolder => {
                if let Some(path) = self.sidebar.selected_folder() {
                    self.delete_folder(&path);
                }
                true
            }
            Action::DuplicateRequest => {
                let Some(slug) = self.sidebar.selected_slug() else {
                    return true;
                };
                // The copy opens, so unsaved edits are gated first — before
                // anything is written (spec §4.3: the gate runs before the op).
                let force =
                    Action::ForceDuplicateRequest { slug, anchor: None, above: false, count: 1 };
                self.apply_gated("duplicate", force)
            }
            Action::ForceDuplicateRequest { slug, anchor, above, count } => {
                let t = self.begin_op();
                let Some(p) = self.project.as_mut() else {
                    self.op_in_flight = false;
                    return true;
                };
                let made = match &anchor {
                    None => p.duplicate_request(&slug).map(|s| vec![s]),
                    Some(a) => p.duplicate_requests_at(&slug, a, above, count),
                };
                match made {
                    Ok(copies) => {
                        // Copies land beside their anchor and the first
                        // opens (where vim's `3p` leaves the cursor), so
                        // the edit that motivated the duplicate can start
                        // at once.
                        let first = copies.first().cloned().unwrap_or_default();
                        self.land(Landing {
                            open: Some(crate::undo::Open::Request {
                                slug: first.clone(),
                                buffer: None,
                            }),
                            ..Landing::default()
                        });
                        let display = self.request_display(&first);
                        let (toast, label) = match copies.len() {
                            1 => (format!("Duplicated to {display}"), display),
                            n => (
                                format!("Duplicated to {display} and {} more", n - 1),
                                format!("{n} requests"),
                            ),
                        };
                        self.toasts.push(toast, ToastKind::Success);
                        self.record_project_step(t, crate::undo::StepLabel::create(label));
                    }
                    Err(e) => {
                        self.op_in_flight = false;
                        // A register naming a source that is gone (deleted
                        // since the yank) is stale: drop it rather than let
                        // the next `p` fail the same way. Any other failure
                        // leaves the source where it was, so the register
                        // is kept for a put once the cause is fixed.
                        if matches!(e, postui_core::project::Error::NotFound(_))
                            && self.yank == crate::yank::Register::Request(slug.clone())
                        {
                            self.yank = crate::yank::Register::Empty;
                        }
                        self.toasts
                            .push(format!("could not duplicate {slug}: {e}"), ToastKind::Error);
                    }
                }
                true
            }
            Action::PromptRenameRequest => {
                if let Some(slug) = self.sidebar.selected_slug() {
                    // Prefill what the user reads: the display name, and
                    // nothing of its folder (spec 2026-11-03 create folders
                    // F28).
                    let prefill = self.request_display(&slug);
                    self.push_modal(Modal::Prompt {
                        title: "Rename request".into(),
                        input: crate::components::line_input::LineInput::new(&prefill),
                        kind: PromptKind::RenameRequest { from: slug },
                        revealed: false,
                    });
                }
                true
            }
            Action::TableAddRow => {
                if self.editor.active_tab == EditorTab::Body {
                    return false;
                }
                self.commit_table_edit();
                self.set_focus(PaneId::Editor);
                self.editor.begin_add_row();
                true
            }
            Action::ToggleTableRow(i) => {
                self.no_coalesce = true;
                let tab = self.editor.active_tab;
                let Some(map) = self.editor.table_map_mut(tab) else {
                    return true;
                };
                if let Some((_, e)) = map.get_index_mut(i) {
                    e.enabled = !e.enabled;
                }
                true
            }
            // The Project tab's actions: each acts on the tab, so its cursor
            // is drawn, as for a key the tab claims (a footer chip's click
            // is a click away that dropped it).
            Action::AddDefaultHeader => {
                self.project_tab.focused = true;
                self.add_default_header();
                true
            }
            Action::DeleteDefaultHeader(i) => {
                self.project_tab.focused = true;
                self.delete_default_header(i);
                true
            }
            Action::CopyDefaultHeader(i) => {
                self.project_tab.focused = true;
                self.copy_default_header(i);
                true
            }
            Action::DeleteTableRow(i) => {
                self.no_coalesce = true;
                let Some((table, map, spec)) = self.editor.table_parts() else { return true };
                let key = map.get_index(i).map(|(k, _)| k.clone());
                table.delete_row(map, i);
                if let Some(key) = key {
                    self.toast_deleted_row(spec, &key, i);
                }
                true
            }
            Action::DeleteTableRows { start, count } => {
                self.no_coalesce = true;
                let Some((table, map, spec)) = self.editor.table_parts() else { return true };
                let gone = table.delete_rows(map, start, count);
                if gone > 0 {
                    let plural = if gone == 1 { "" } else { "s" };
                    self.toasts.push(
                        format!("Deleted {gone} {}{plural}{}", spec.noun, self.undo_hint()),
                        ToastKind::Info,
                    );
                }
                true
            }
            Action::DuplicateTableRow(i) => {
                let tab = self.editor.active_tab;
                let row = self
                    .editor
                    .table_map(tab)
                    .and_then(|m| m.get_index(i))
                    .map(|(k, e)| (k.clone(), e.clone()));
                if let Some((key, entry)) = row {
                    self.insert_row_copy(tab, &key, entry, i + 1);
                }
                true
            }
            Action::OverrideAutoHeader(i) => {
                // The pencil is drawn on the Headers tab only, and the
                // table state below is that tab's.
                if self.editor.active_tab != EditorTab::Headers {
                    return false;
                }
                // The row clicked, as the frame drew it: found again below
                // by where it comes from and its name, not by `i`.
                let Some(clicked) =
                    self.editor.computed.rows.get(i).map(|r| (r.origin, r.header.name.clone()))
                else {
                    return false;
                };
                // A cell still open commits first, as an undo step of its
                // own, so an undo of the new row leaves what was typed
                // there. The section is read again after it: the commit can
                // name this row's header and so override it.
                if self.editor.table.editing.is_some() {
                    self.commit_table_edit();
                    let ctx = self.prepare_context();
                    self.editor.recompute_computed_headers(&ctx);
                }
                let Some((name, value)) = self
                    .editor
                    .computed
                    .rows
                    .iter()
                    .find(|r| (r.origin, &r.header.name) == (clicked.0, &clicked.1))
                    .and_then(|r| r.overriding_row())
                    .map(|(name, value)| (name.to_string(), value.to_string()))
                else {
                    // The commit took the row over: the redraw drops the
                    // pencil and the closed cell.
                    return true;
                };
                let entry = postui_core::model::Entry { value, enabled: true };
                let at = self.editor.headers.len();
                // The pencil takes the caret into the table after it adds
                // its row, so a text field it leaves closes first, as its
                // own step (task #64): the row's step must not take in the
                // field's typing.
                self.leave_text_field();
                // The cursor moves onto the new row. An undo of it leaves the
                // cursor where R8 clamps it (the last real row), not on the
                // auto row or the row it started from: editor undo steps
                // store no caret (6772cd9), the same for every row add.
                // Task #121 takes that up for all of them.
                self.insert_row_copy(EditorTab::Headers, &name, entry, at);
                // You take a header over to give it a value of your own
                // (task #20), so its value opens, caret at the end: in
                // Insert in the vim profile, as an add verb's row opens
                // (vim spec §5.6).
                self.vim_open_next_in_insert();
                self.set_focus(PaneId::Editor);
                self.editor.sub_focus = SubFocus::Content;
                self.editor.table.col = crate::components::table_editor::Col::Value;
                self.editor.table.begin_edit_selected(&self.editor.headers);
                true
            }
            Action::YankRequest(slug) => {
                // Invisible until a put spends it (spec §5.1).
                self.yank = crate::yank::Register::Request(slug);
                true
            }
            Action::YankTableRow(i) => {
                let tab = self.editor.active_tab;
                let row = self
                    .editor
                    .table_map(tab)
                    .and_then(|m| m.get_index(i))
                    .map(|(k, e)| (k.clone(), e.clone()));
                if let Some((key, entry)) = row {
                    self.yank = crate::yank::Register::Row { tab, key, entry };
                    // Arrows' `y` is a GUI copy: the clipboard too, as the
                    // row's copy pill does. Vim's `yy` never writes the
                    // clipboard (spec 2026-10-26 H1, H7).
                    if self.profile() == crate::config::KeyProfile::Arrows {
                        return self.update(Action::CopyToClipboard(CopyTarget::TableRow(i)));
                    }
                }
                true
            }
            Action::PutRequest { anchor, above, count } => {
                let src = match self.yank.clone() {
                    crate::yank::Register::Request(src) => src,
                    // An empty register is vim's own no-op.
                    crate::yank::Register::Empty => return true,
                    // The register is invisible, so silence would read as a
                    // dead key: say what it holds.
                    crate::yank::Register::Row { tab, .. } => {
                        let held = tab.table_spec().unwrap_or(&TableSpec::ROWS).yanked;
                        self.toasts.push(
                            format!("nothing to put here: the register holds {held}"),
                            ToastKind::Warning,
                        );
                        self.last_action_failed = true;
                        return true;
                    }
                };
                // A copy's order slot only means something in its own
                // space, and opening it would pull the user back there:
                // refused, the register kept for a put back home.
                if postui_core::storage::space_of(&src) != Some(self.active_space().as_str()) {
                    let display = self.request_display(&src);
                    self.toasts.push(
                        format!("{display} was yanked from another space"),
                        ToastKind::Warning,
                    );
                    self.last_action_failed = true;
                    return true;
                }
                // `None` with the cursor on a folder row means the folder has
                // no direct request to put beside (`put_anchor`'s refusal);
                // with no selection at all it falls back to the source's own
                // slot. Either way this is a put, so it seeds.
                if anchor.is_none() && self.sidebar.selected_is_folder() {
                    // A collapsed folder's requests are hidden, not absent;
                    // anchoring into them would expand the folder outside
                    // the journal (Dev 16a).
                    let text = if self.sidebar.selected_is_collapsed_folder() {
                        "Open the folder to put into it"
                    } else {
                        "No request in this folder to put beside"
                    };
                    self.toasts.push(text, ToastKind::Warning);
                    self.last_action_failed = true;
                    return true;
                }
                let anchor = Some(anchor.unwrap_or_else(|| src.clone()));
                let force = Action::ForceDuplicateRequest { slug: src, anchor, above, count };
                // The copy opens, so unsaved edits are gated first, as
                // Duplicate's are: once, the count riding with the
                // deferred put.
                self.apply_gated("duplicate", force)
            }
            Action::PutTableRow { at, count } => {
                let (tab, key, entry) = match self.yank.clone() {
                    crate::yank::Register::Row { tab, key, entry } => (tab, key, entry),
                    crate::yank::Register::Empty => return true,
                    crate::yank::Register::Request(_) => {
                        self.toasts.push(
                            "nothing to put here: the register holds a request",
                            ToastKind::Warning,
                        );
                        self.last_action_failed = true;
                        return true;
                    }
                };
                // The yanked row's table, for its words and what a row is.
                let spec = tab.table_spec().unwrap_or(&TableSpec::ROWS);
                // A header is not a param: the register stays on its tab.
                if tab != self.editor.active_tab {
                    let quoted = spec.quoted(&key);
                    self.toasts
                        .push(format!("{quoted} was yanked from another tab"), ToastKind::Warning);
                    self.last_action_failed = true;
                    return true;
                }
                // No second row is made of a name-only row (`-copy` would
                // be another row): a put of one still in the list adds
                // none, as its name typed into `+ Add` adds none, and a
                // count puts the one.
                if spec.name_only && self.editor.table_index_of(&key).is_some() {
                    self.toasts.push(spec.taken(&key), ToastKind::Warning);
                    self.last_action_failed = true;
                    return true;
                }
                let count = if spec.name_only { 1 } else { count };
                // Each copy goes under the one before, so the run reads in
                // the order it was made; the cursor ends on the first, as
                // vim's `3p` leaves it. One action is one editor change.
                for i in 0..count.max(1) {
                    self.insert_row_copy(tab, &key, entry.clone(), at + i);
                }
                if let Some(len) = self.editor.table_map(tab).map(|m| m.len()) {
                    self.editor
                        .table
                        .set_selected(Some(Stop::of_row(at.min(len.saturating_sub(1)), len)));
                }
                true
            }
            Action::DeleteSelectedRequest => {
                if let Some(slug) = self.sidebar.selected_slug() {
                    self.apply(Action::DeleteRequest(slug));
                }
                true
            }
            Action::OnSelection(verb) => {
                let surface = self.surface();
                match self.selection_action(surface, verb) {
                    Some(a) => {
                        if matches!(verb, crate::action::Verb::Add | crate::action::Verb::AddAlt) {
                            self.vim_open_next_in_insert();
                        }
                        // A dropdown row's own action closes the menu the way
                        // Enter on a row does, so the close's housekeeping
                        // (a parked field's session made live first) runs.
                        if surface == crate::keyroute::Surface::Menu {
                            return self.close_dropdown_and_run(a);
                        }
                        self.apply(a)
                    }
                    // A menu's footer offers its row buttons' keys; on a row
                    // without that button the key says so, in the menu's
                    // own words for it.
                    None if surface == crate::keyroute::Surface::Menu => {
                        let why = self.modals.dropdown_refusal(verb);
                        self.toasts.push(why, ToastKind::Info);
                        true
                    }
                    None => false,
                }
            }
            // An option row menu's item: its action, unless the open grid
            // drew no option row in the last frame (task #208,
            // `VarManager::entry_context_menu`).
            Action::OptionMenu(action) => {
                if self.project().is_some_and(|p| self.varmanager.no_rows_drawn(p)) {
                    return false;
                }
                self.apply(*action)
            }
            Action::PromptMoveSelectedRequestToSpace => {
                if let Some(slug) = self.sidebar.selected_slug() {
                    self.apply(Action::PromptMoveRequestToSpace(slug));
                }
                true
            }
            Action::StartKeyMove => self.start_key_move(),
            Action::MoveRequestToSpace { slug, space } => {
                if space == self.active_space() {
                    self.toasts.push(format!("already in {space}"), ToastKind::Warning);
                    self.last_action_failed = true;
                    return true;
                }
                if !self.spaces().contains(&space) {
                    self.toasts.push(format!("no space named {space:?}"), ToastKind::Warning);
                    self.last_action_failed = true;
                    return true;
                }
                // Only a move of the open request leaves it, so only that
                // one is gated; any other leaves an open cell alone.
                let moving_open = self.editor.slug.as_deref() == Some(slug.as_str());
                let force = Action::ForceMoveRequestToSpace { slug, space };
                if moving_open { self.apply_gated("move", force) } else { self.apply(force) }
            }
            Action::ForceMoveRequestToSpace { slug, space } => {
                let display_before = self.request_display(&slug);
                let from_row = self.sidebar.row_of(&slug);
                let cursor_on = self.sidebar.selected_slug().as_deref() == Some(slug.as_str());
                let was_open = self.editor.slug.as_deref() == Some(slug.as_str());
                let t = self.begin_op();
                let Some(p) = self.project.as_mut() else {
                    self.op_in_flight = false;
                    return true;
                };
                match p.move_request(&slug, &space) {
                    Ok(new_slug) => {
                        // The move doesn't follow the request into its
                        // new space (user feedback: that made moving
                        // several in a row a chore). From this space's
                        // point of view it's a delete, so the next `m`
                        // has the neighbour to act on.
                        self.follow_slug(Some(&slug), &new_slug);
                        self.land_after_removal(from_row, was_open, cursor_on);
                        self.toasts.push(
                            format!(
                                "Moved {} to {}",
                                self.request_display(&new_slug),
                                self.space_name(&space)
                            ),
                            ToastKind::Success,
                        );
                        self.record_project_step(
                            t,
                            crate::undo::StepLabel::moved(display_before, self.space_name(&space)),
                        );
                    }
                    Err(e) => {
                        self.op_in_flight = false;
                        self.toasts.push(format!("could not move {slug}: {e}"), ToastKind::Error);
                        self.last_action_failed = true;
                    }
                }
                true
            }
            Action::CreateRequest(_) | Action::CreateRequestIn { .. } => {
                if self.refuse_without_project() {
                    return true;
                }
                // The place is read now, before the dirty gate: its Save
                // lands the cursor on the saved row (spec 2026-11-03 create
                // folders F30, review round 8).
                let force = match action {
                    Action::CreateRequestIn { folder, name } => {
                        Action::ForceCreateRequestAt { level: folder, after: None, name }
                    }
                    Action::CreateRequest(name) => {
                        let (level, after) = self.cursor_place();
                        Action::ForceCreateRequestAt { level, after, name }
                    }
                    _ => unreachable!("matched above"),
                };
                self.apply_gated("create", force)
            }
            Action::ForceCreateRequestAt { level, after, name } => {
                if self.refuse_without_project() {
                    return true;
                }
                self.create_or_save_as(&name, NewAt::At { level, after }, blank_request);
                true
            }
            Action::RenameRequest { from, to } => {
                // A name only: the request stays in its folder (spec
                // 2026-11-03 create folders F28).
                if self.names_request_as_is(&from, &to) {
                    return true;
                }
                // A refusal brings the prompt back with what was typed; no
                // project at all returns quietly, as it always did.
                if !self.rename_request(&from, &to) && self.project.is_some() {
                    self.last_action_failed = true;
                }
                true
            }
            Action::DeleteRequest(slug) => {
                let display = self.request_display(&slug);
                let from_row = self.sidebar.row_of(&slug);
                let cursor_on = self.sidebar.selected_slug().as_deref() == Some(slug.as_str());
                let was_open = self.editor.slug.as_deref() == Some(slug.as_str());
                if was_open {
                    // The delete replaces the editor: an open cell commits
                    // first, so undo brings its typing back (spec
                    // 2026-10-19 R5).
                    self.commit_table_edit();
                }
                let t = self.begin_op();
                let Some(p) = self.project.as_mut() else {
                    self.op_in_flight = false;
                    return true;
                };
                match p.delete_request(&slug) {
                    Ok(()) => {
                        self.toasts.push(
                            format!("Deleted {display}{}", self.undo_hint()),
                            ToastKind::Info,
                        );
                        self.land_after_removal(from_row, was_open, cursor_on);
                        self.record_project_step(t, crate::undo::StepLabel::delete(display));
                    }
                    Err(e) => {
                        self.op_in_flight = false;
                        self.toasts.push(format!("could not delete {slug}: {e}"), ToastKind::Error);
                    }
                }
                true
            }
            Action::DeleteRequests(slugs) => {
                let n = slugs.len();
                let noun = if n == 1 { "request" } else { "requests" };
                let from_row = slugs.first().and_then(|s| self.sidebar.row_of(s));
                let was_open = self.editor.slug.as_ref().is_some_and(|open| slugs.contains(open));
                if was_open {
                    // As a single delete (spec 2026-10-19 R5).
                    self.commit_table_edit();
                }
                let t = self.begin_op();
                let Some(p) = self.project.as_mut() else {
                    self.op_in_flight = false;
                    return true;
                };
                match p.delete_requests(&slugs) {
                    Ok(()) => {
                        self.toasts.push(
                            format!("Deleted {n} {noun}{}", self.undo_hint()),
                            ToastKind::Info,
                        );
                        // As a single delete; the batch is the cursor's
                        // rows, so the cursor always moves.
                        self.land_after_removal(from_row, was_open, true);
                        self.record_project_step(
                            t,
                            crate::undo::StepLabel::delete(format!("{n} {noun}")),
                        );
                    }
                    Err(e) => {
                        self.op_in_flight = false;
                        self.toasts
                            .push(format!("could not delete requests: {e}"), ToastKind::Error);
                    }
                }
                true
            }
            Action::SaveRequestAs(name) => {
                if self.refuse_without_project() {
                    return true;
                }
                self.save_editor_as(&name);
                true
            }
            Action::PromptSaveScratch(then) => {
                self.commit_table_edit();
                self.push_modal(Modal::Prompt {
                    title: "Save request as".into(),
                    input: crate::components::line_input::LineInput::new(""),
                    kind: PromptKind::SaveAsThen(then),
                    revealed: false,
                });
                true
            }
            Action::SaveRequestAsThen(name, then) => {
                if self.refuse_without_project() {
                    return true;
                }
                // The deferred step (quit, open another request, switch
                // project) runs only when the save lands — a bad name or a
                // write failure toasts and stays put, content intact.
                if self.save_editor_as(&name) {
                    self.apply(*then);
                }
                true
            }
            Action::Send => {
                // A request already waiting on its result cannot be sent
                // again — the button is a Cancel while in flight, and the
                // send shortcuts go dead rather than superseding the send.
                // (Other requests can still be opened and sent.)
                if self.session.is_in_flight(&self.editor.slug) {
                    return false;
                }
                // Same for sending: the typed cell is part of the request
                // that goes out, not something to discard.
                self.commit_table_edit();
                if self.editor.url.text().trim().is_empty() {
                    self.toasts.push("cannot send: URL is empty", ToastKind::Error);
                    return true;
                }
                let body = self.editor.body_text();
                if !body.is_empty() && postui_core::json::validate(&body).is_err() {
                    self.push_modal(Modal::Confirm {
                        title: "Invalid body".into(),
                        body: "Body is not valid JSON — send anyway?".into(),
                        choices: vec![
                            ('y', "Send anyway".into(), vec![Action::ForceSend]),
                            ('n', "Cancel".into(), vec![]),
                        ],
                    });
                    return true;
                }
                self.apply(Action::ForceSend)
            }
            Action::ForceSend => {
                // Same in-flight gate as `Action::Send`: ForceSend is also
                // reachable directly (invalid-body confirm, SetSecret).
                if self.session.is_in_flight(&self.editor.slug) {
                    return false;
                }
                self.apply(Action::ReloadProjectFiles);
                if self.editor.url.text().trim().is_empty() {
                    self.toasts.push("cannot send: URL is empty", ToastKind::Error);
                    return true;
                }
                let (prepared, warnings) = match postui_core::prepare::prepare(
                    &self.editor.current_request(),
                    &self.prepare_context(),
                ) {
                    Ok(x) => x,
                    Err(postui_core::prepare::PrepareError::Unresolved(causes)) => {
                        // Send-time secret prompt (spec §3): a missing
                        // secret pauses the send with a masked prompt
                        // instead of the usual toast — confirming it
                        // (`Action::SetSecret`) re-runs `ForceSend`, which
                        // either prompts for the next missing secret or,
                        // once every secret is resolved, falls through to
                        // the ordinary unresolved-variable toast for
                        // whatever's left (`causes` is a `BTreeMap`, so the
                        // first name found here is the alphabetically first
                        // one, same tie-break as the ctrl+v hint below).
                        if let Some(name) = causes.iter().find_map(|(name, cause)| {
                            (*cause == postui_core::prepare::UnresolvedCause::MissingSecret)
                                .then(|| name.clone())
                        }) {
                            self.push_modal(Modal::Prompt {
                                title: format!(
                                    "Value for `{name}` (secret, env `{}`)",
                                    self.env_label_display()
                                ),
                                input: LineInput::new(""),
                                kind: PromptKind::SecretValue {
                                    name,
                                    env: self.env_label(),
                                    then_send: true,
                                },
                                revealed: false,
                            });
                            return true;
                        }
                        let msg = self.unresolved_message(&causes);
                        self.toasts.push(msg, ToastKind::Error);
                        return true;
                    }
                    // Any other refusal says what is wrong on its own, and in
                    // which environment, as the unresolved one does: the
                    // value at fault may be that environment's.
                    Err(e) => {
                        let msg = format!("{e} ({})", self.env_label_display());
                        self.toasts.push(msg, ToastKind::Error);
                        return true;
                    }
                };
                for w in &warnings {
                    self.toasts.push(w.to_string(), ToastKind::Warning);
                }
                let generation = self.session.begin_send(&self.editor.slug);
                let tx = self.tx.clone();
                let client = self.clients.for_request(&prepared).clone();
                // The checks as they are at the send: the response is judged
                // by these, once (checks tabs spec 2026-11-16, P5).
                let checks = self.editor.checks();
                let task = tokio::spawn(async move {
                    // The response is handed over as it arrives, with those
                    // checks for `ResponseArrived` to judge it by (section 7).
                    let _ = tx.send(match crate::http::send(&client, &prepared).await {
                        Ok(data) => {
                            Action::ResponseArrived { generation, data: Box::new(data), checks }
                        }
                        Err(error) => Action::RequestFailed { generation, error },
                    });
                });
                self.session.in_flight.push(crate::session::InFlight {
                    started: Instant::now(),
                    generation,
                    slug: self.editor.slug.clone(),
                    task,
                });
                true
            }
            Action::CancelSend => self.session.cancel(),
            Action::CloseField => {
                // A dialog's field closes to selected, its edit one step on
                // the dialog's own stack (spec 2026-09-16), never through
                // Esc, which cancels a one-field prompt (plan M3b Deviation
                // 7). Off a dialog this is exactly the Esc the field would
                // have taken. In vim it skips the engine, so the chip always
                // closes the field, as on main; the end-of-event sync then
                // leaves the session (amendment A4-2).
                //
                // A close the field refuses (a Settings number that does not
                // parse, or a Settings write `config.toml` refuses) leaves it
                // open and sets `last_action_failed`, so
                // nothing after it in a row or on the `:` line runs on the
                // stale text (the final review's ruling I-2).
                // A dialog's field always closes.
                if !self.modals.is_empty() {
                    if !self.modals.field_open() {
                        return false;
                    }
                    self.modals.close_top_field();
                    return true;
                }
                if !self.field_open() {
                    return false;
                }
                let changed =
                    self.handle_key_routed(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
                // The screen's own field, whatever the refusal put on top.
                if self.screen_field_open() {
                    self.last_action_failed = true;
                }
                changed
            }
            Action::ConfirmTopModal => {
                // The button row's aim decides there (spec 2026-09-15); from
                // a field or a stop it is the dialog's confirm. A refused
                // confirm (an empty name) toasts and keeps the field as it is.
                let res = match self.modals.button_focus() {
                    Some(crate::components::modal::FormButton::Cancel) => self.modals.cancel_top(),
                    _ => self.modals.confirm_top(),
                };
                match res {
                    Some(res) => self.apply_modal_result(res),
                    None => true,
                }
            }
            Action::CancelTopModal => match self.modals.cancel_top() {
                Some(res) => self.apply_modal_result(res),
                None => false,
            },
            Action::ReopenField => self.modals.reopen_field(),
            Action::SetSecret { name, value } => {
                let t = self.begin_op();
                let result = match self.project.as_mut() {
                    Some(p) => p.set_secret(&name, value).map_err(|e| e.to_string()),
                    None => Err(NO_PROJECT.to_string()),
                };
                match result {
                    Ok(()) => {
                        self.record_project_step(t, crate::undo::StepLabel::variable(&name));
                        self.apply(Action::ForceSend)
                    }
                    Err(e) => {
                        self.toasts
                            .push(format!("could not save secret {name}: {e}"), ToastKind::Error);
                        true
                    }
                }
            }
            Action::ResponseArrived { generation, data, checks } => {
                use crate::components::response::CheckState;
                // A body too big to parse on the UI thread is handed to a
                // blocking worker, whose result comes back as
                // `PrettyParsed`. Its hold on the shared body is taken
                // before delivery so the response itself still moves into
                // the session.
                let big = (data.body.len() > SYNC_PRETTY_BYTES).then(|| data.body.clone());
                // jq checks read the body, so they are judged after the
                // response is delivered, off this thread, and for a big
                // body after its Tree parse (section 7). Nothing ends the
                // job early: a re-send starts another, and this one's lines
                // are dropped when it ends. Each jq check is stopped at the
                // project's time limit (#310).
                let limit = self.meta().jq_limit();
                let (state, job) = CheckState::on_arrival(&data, checks, limit);
                if !self.session.arrived(generation, data, state) {
                    return false;
                }
                if big.is_some() || job.is_some() {
                    self.spawn_response_jobs(generation, big, job);
                }
                true
            }
            Action::ChecksJudged { generation, lines } => {
                self.session.checks_judged(generation, lines)
            }
            Action::PrettyParsed { generation, tree } => {
                self.session.tree_arrived(generation, tree.map(|t| *t))
            }
            Action::RequestFailed { generation, error } => self.session.failed(generation, error),
            Action::InitProjectHere => {
                if !self.close_inputs_or_stop(true) {
                    return true;
                }
                // Locked before `project.toml` is written, from when an
                // agent's `edit begin` could first find a project here.
                let here = self.root().to_path_buf();
                if !self.take_project_lock(&here) {
                    return true;
                }
                match Project::init(self.root(), None) {
                    Ok((project, warnings)) => {
                        let root = project.root().to_path_buf();
                        // A new `Project` carries a new journal: every
                        // `Project` marker in the history points at an
                        // entry id that no longer means anything, as
                        // `ForceSwitchProject` does when it swaps one in.
                        self.history.clear();
                        self.marked_entry = None;
                        self.project = Some(project);
                        for w in warnings {
                            self.toasts.push(w, ToastKind::Warning);
                        }
                        self.registry.register(root);
                        self.save_registry();
                        if let Some(Err(e)) = self.project.as_mut().map(|p| p.ensure_spaces()) {
                            self.toasts
                                .push(format!("could not open project: {e}"), ToastKind::Error);
                        }
                        self.refresh_sidebar();
                        // Created in place: the sizes on screen become the
                        // new project's (spec P5), whatever its folder's
                        // `layout.toml` held.
                        self.persist_sizes();
                        // The project was opened on a bare directory, before
                        // init wrote the stock `default` env: land in it now,
                        // as an open of the finished project would.
                        if self.active_env().is_none()
                            && let Some(first) = self.environments().first().cloned()
                        {
                            self.apply(Action::SwitchEnv(Some(first)));
                        }
                    }
                    Err(e) => {
                        // No project was made: the lock taken for it goes.
                        self.project_lock = None;
                        self.toasts
                            .push(format!("could not create project here: {e}"), ToastKind::Error);
                    }
                }
                true
            }
            Action::ToggleSelectedFolder => {
                if let Some((path, now_open)) = self.sidebar.toggle_selected_folder() {
                    let mut expanded = self.expanded();
                    if now_open {
                        expanded.insert(path);
                    } else {
                        expanded.remove(&path);
                    }
                    if let Some(p) = self.project_mut() {
                        // The setter persists.
                        p.set_expanded(expanded);
                    }
                    self.refresh_sidebar();
                }
                true
            }
            Action::ConfirmOverrideEditFlag => self.confirm_override_edit_flag(),
            Action::OverrideEditFlag => self.override_edit_flag(),
            Action::OpenProjectChooser => {
                self.apply(Action::ReloadProjectFiles);
                use crate::components::chooser::{ChooserItem, ChooserState};
                let mut items: Vec<ChooserItem> = Vec::new();
                for path in &self.registry.known {
                    if !path.is_dir() {
                        self.toasts.push(
                            format!("{} no longer exists; skipped", path.display()),
                            ToastKind::Warning,
                        );
                        continue;
                    }
                    let label = Project::peek_display_name(path);
                    items.push(ChooserItem {
                        label,
                        detail: Some(path.display().to_string()),
                        actions: vec![Action::SwitchProject(path.clone())],
                        id: Some(path.display().to_string()),
                        ..Default::default()
                    });
                }
                items.push(ChooserItem {
                    label: "open by path…".into(),
                    detail: None,
                    actions: vec![Action::PromptOpenProjectPath],
                    ..Default::default()
                });
                // New project lives here rather than on a chord: it is
                // rare enough that a row in the place you look for
                // projects beats a key to remember.
                items.push(ChooserItem {
                    label: "new project…".into(),
                    detail: None,
                    actions: vec![Action::PromptNewProject],
                    ..Default::default()
                });
                let mut state = ChooserState::new("Projects", items);
                // Open on the current project, not row 0.
                state.select_id(&self.root().display().to_string());
                self.push_modal(Modal::Chooser(state));
                true
            }
            Action::OpenThemeChooser => {
                use crate::components::chooser::{ChooserState, ChooserStepper};
                // Rescan the themes dir so a custom file edited or added since
                // startup shows up without a restart (spec: rescan on picker open).
                let (themes, warnings) = self.config.reload_themes();
                for w in warnings {
                    self.toasts.push(w, ToastKind::Warning);
                }
                // A `themes/` that would not list keeps the registry the
                // app already has — the warning above says why the
                // picker's custom entries may be stale.
                if let Some(themes) = themes {
                    self.themes = themes;
                }
                // The picker opens filtered to the current theme's
                // polarity: browsing themes must not flash the opposite
                // polarity's (much brighter/darker) palettes. Left/Right,
                // Tab/BackTab or the title-row toggle flips to the other set.
                // No filter box: a handful of rows needs no search, and it
                // leaves the arrows to the toggle (task #6, you). The
                // applied Terminal theme's polarity is its entry's
                // (`entry_is_dark` reads the same seed background, the
                // queried colors are not reloaded here, and a contrast
                // step never flips it, spec 2026-10-16 C14), so the
                // applied theme is never the set's disabled Terminal row.
                self.theme_picker_dark = self.theme.is_dark();
                // Previewing: the screen behind stays undimmed, since it
                // is what the highlighted theme looks like (task #16, you).
                let mut state = ChooserState::new("Theme", self.theme_picker_items())
                    .without_filter()
                    .previewing()
                    .with_toggle(
                        theme_picker_toggle_label(self.theme_picker_dark),
                        Action::ToggleThemePickerPolarity,
                    )
                    // The Contrast row (spec 2026-10-16 C4): `-`/`+` and
                    // its buttons step the global level, previewed live.
                    .with_stepper(ChooserStepper {
                        label: "Contrast".into(),
                        level: self.theme_contrast.level(),
                        min: crate::theme::Contrast::MIN,
                        max: crate::theme::Contrast::MAX,
                        down: Action::StepThemeContrast(-1),
                        up: Action::StepThemeContrast(1),
                    });
                // Open on the currently-applied theme, not row 0 — the
                // highlight drives the live preview, so starting anywhere
                // else would instantly re-theme the app on open.
                state.select_id(&self.theme_name.clone());
                self.theme_preview = Some((self.theme_name.clone(), self.theme_contrast));
                self.push_modal(Modal::Chooser(state));
                // Settle the toggle label for the opening highlight (hidden
                // when the current theme is unpaired, e.g. Terminal).
                self.sync_theme_preview();
                true
            }
            Action::ToggleThemePickerPolarity => {
                // The switch means "this theme, other polarity": it only
                // acts when the highlighted theme has a counterpart, and
                // the highlight lands on that counterpart in the flipped
                // set. Unpaired themes (Terminal, lone customs) leave the
                // switch inert — the label is hidden for them too, via
                // `sync_theme_preview`.
                let highlighted = match self.modals.top() {
                    Some(Modal::Chooser(c)) => c.selected_id().map(str::to_string),
                    _ => None,
                };
                let Some(counterpart) = highlighted
                    .as_deref()
                    .and_then(|id| self.themes.get(id))
                    .and_then(|e| e.counterpart.clone())
                else {
                    return false;
                };
                self.theme_picker_dark = !self.theme_picker_dark;
                let items = self.theme_picker_items();
                if let Some(Modal::Chooser(state)) = self.modals.top_mut() {
                    state.set_items(items);
                    state.select_id(&counterpart);
                }
                self.sync_theme_preview();
                true
            }
            Action::StepThemeContrast(delta) => {
                // A step is a preview: only the open theme picker takes one,
                // so Esc can always put it back. Inert past either end too
                // (spec C9): the one gate, which the row's disabled button
                // only shows.
                if self.theme_preview.is_none() {
                    return false;
                }
                let Some(level) = self.theme_contrast.step(delta) else {
                    return false;
                };
                self.theme_contrast = level;
                let name = self.theme_name.clone();
                self.set_theme_by_name(&name);
                self.sync_theme_preview();
                true
            }
            Action::ApplyTheme(name) => {
                self.set_theme_by_name(&name);
                self.ui_settings.theme = self.theme_name.clone();
                self.ui_settings.theme_contrast = self.theme_contrast;
                if let Err(e) = self.config.save_ui_theme(&self.theme_name, self.theme_contrast) {
                    self.toasts.push(format!("could not save theme: {e}"), ToastKind::Error);
                }
                true
            }
            Action::CycleProject(delta) => {
                // From the edit flag's waiting screen the cycle goes on from
                // the project it waits on, which isn't open.
                let current = match (&self.project, &self.edit_block) {
                    (None, Some(block)) => block.root.clone(),
                    _ => self.root().to_path_buf(),
                };
                match self.registry.neighbor(&current, delta) {
                    None => {
                        self.toasts.push("only one project registered", ToastKind::Warning);
                    }
                    Some(target) => {
                        self.apply(Action::SwitchProject(target));
                    }
                }
                true
            }
            Action::SwitchProject(target) => {
                if self.is_open_project(&target) {
                    return false;
                }
                self.apply_gated_or_stop("switch", Action::ForceSwitchProject(target))
            }
            Action::ForceSwitchProject(target) => {
                // The open project, by whatever spelling, is already open,
                // and its lock is this app's: taking it again would meet it.
                // A directory opened bare holds none, and is opened again
                // (a project just made there, `ForceCreateProject`).
                if self.project_lock.is_some() && self.is_open_project(&target) {
                    return false;
                }
                // The incoming project's lock first, then its flag
                // (`edit_block.rs`). One another window has open refuses
                // as a broken one does. One an agent is editing opens only
                // once its flag comes down: the current project is left all
                // the same, as the gate's answer (a save, a discard)
                // expects, and the app waits with none open behind the
                // screen, as a launch onto a flagged project does.
                //
                // Open the incoming project before touching the current
                // one: a project that refuses to open (a broken file it
                // would write back) leaves the current project exactly as
                // it was, its open inputs included.
                let incoming = match Self::lock_for_open(&target) {
                    edit_block::Opening::Flagged => None,
                    edit_block::Opening::InUse => {
                        self.refused_open(Self::open_in_another_window(&target));
                        return true;
                    }
                    edit_block::Opening::Open { lock, warning } => {
                        match Project::open(target.clone()) {
                            Ok(opened) => Some((opened, lock, warning)),
                            Err(e) => {
                                self.refused_open(e);
                                return true;
                            }
                        }
                    }
                };
                // Then the open inputs close, saved, into the project they
                // were typed against.
                if !self.close_inputs_or_stop(true) {
                    return true;
                }
                // A switch can land with the mouse button still held (alt+z
                // cycles projects): every drag and armed press belongs to
                // the project being left — a press left armed would promote
                // into a drag of a same-named row in the next project, and a
                // live resize ends here, saved into the project it sized
                // (P2a), before the next one's sizes are seeded below.
                self.cancel_stale_drags(None);
                self.history.clear();
                self.marked_entry = None;
                // The row register names a request in the project being
                // left, or a row of a request about to close.
                self.yank = crate::yank::Register::Empty;
                let slug = self.editor.slug.clone();
                if let Some(p) = self.project_mut() {
                    p.set_open_request(slug.as_deref());
                }
                // The editor's request is the outgoing project's: it goes
                // before the swap, so the landing below cannot keep it
                // under the new root (task #99).
                self.release_for_project_switch();
                // Slugs are project-relative: a cached response carried
                // across the switch could resurface under an unrelated
                // request with the same slug.
                self.session.reset();
                // The project left lets go of its lock.
                self.project_lock = None;
                self.forget_project_views();
                let Some(((project, warnings), lock, lock_warning)) = incoming else {
                    self.project = None;
                    self.refresh_sidebar();
                    // Not registered yet: a folder joins the known projects
                    // only once it opens (as `ForceCreateProject` has it),
                    // which the screen's own open does.
                    self.raise_edit_block(target);
                    return true;
                };
                let name = project.display_name();
                self.project = Some(project);
                self.project_lock = lock;
                // A screen that waited on this project (or another) has
                // nothing to wait on any more.
                self.edit_block = None;
                self.close_override_question();
                // With Manage up the Variable Manager reads the new rows
                // now, for whatever runs before the next frame (with it
                // closed, `OpenManage` syncs, task #84), and a list settles
                // on the new project's first item.
                if self.screen == Screen::Manage {
                    self.sync_varmanager();
                    self.settle_list(self.manage.tab);
                }
                for w in lock_warning.into_iter().chain(warnings) {
                    self.toasts.push(w, ToastKind::Warning);
                }
                self.prompt_migration_if_pending();
                match self.project.as_mut().map(|p| p.ensure_spaces()) {
                    Some(Ok(())) => self.refresh_sidebar(),
                    Some(Err(e)) => {
                        self.toasts.push(format!("could not open project: {e}"), ToastKind::Error);
                    }
                    None => {}
                }
                // The pane sizes are per-project local state too: restore
                // the incoming project's alongside its open request (P5).
                self.seed_sizes_from_project();
                let open = self
                    .project()
                    .and_then(|p| p.local().open_request.clone())
                    .filter(|slug| self.request_exists(slug));
                self.land(Landing {
                    open: Some(match open {
                        Some(slug) => crate::undo::Open::Request { slug, buffer: None },
                        None => crate::undo::Open::Scratch { buffer: None },
                    }),
                    cursor: Some(CursorAim::OnOpen),
                    ..Landing::default()
                });
                self.registry.register(target);
                self.save_registry();
                self.toasts.push(format!("Switched to {name}"), ToastKind::Success);
                true
            }
            Action::PromptOpenProjectPath => {
                use crate::components::file_picker::{FilePickerState, PickerTarget};
                let start = self.registry.default_root();
                self.push_modal(Modal::FilePicker(FilePickerState::new(
                    "Open project",
                    PickerTarget::OpenProject,
                    &start,
                    "",
                )));
                true
            }
            Action::BrowseNewProjectDir => {
                use crate::components::file_picker::{FilePickerState, PickerTarget};
                let Some(Modal::NewProject { path, .. }) = self.modals.top() else {
                    return false;
                };
                // Start where the path field points (its nearest existing
                // folder), so browsing continues from the default root.
                let start = crate::config::expand_tilde(path.text().trim());
                self.push_modal(Modal::FilePicker(FilePickerState::new(
                    "Choose project folder",
                    PickerTarget::NewProjectDir,
                    &start,
                    "",
                )));
                true
            }
            Action::OpenProjectByPath(text) => {
                let path = crate::config::expand_tilde(&text);
                if postui_core::project::Project::is_project(&path) {
                    self.apply(Action::SwitchProject(path));
                } else {
                    let display = path.display().to_string();
                    self.push_modal(Modal::Confirm {
                        title: "Not a postui project".into(),
                        body: format!("create project at {display}?"),
                        choices: vec![
                            ('y', "Create".into(), vec![Action::CreateProjectAt(path)]),
                            ('n', "Cancel".into(), vec![]),
                        ],
                    });
                }
                true
            }
            Action::CreateProjectAt(path) => {
                self.apply_gated_or_stop("create", Action::ForceCreateProject { path, name: None })
            }
            Action::ForceCreateProject { path, name } => {
                // This runs after the dirty gate was answered, so a Cancel
                // writes nothing (task #69). The cost: an init that fails
                // fails after the gate, so a Save stays saved and a
                // Discard keeps the edits, with the toast below and no
                // switch. Nothing is lost either way.
                //
                // The handle is only the writer: the switch below opens
                // the project this just wrote, so drop it rather than
                // installing it as `self.project`. The switch registers
                // it only once it opens, so a folder that fails to open
                // never joins the known projects.
                //
                // The inputs close before the init writes anything, so a
                // refused close leaves no project behind that nothing opens.
                if !self.close_inputs_or_stop(true) {
                    return true;
                }
                match Project::init(&path, name.as_deref()) {
                    Ok((_written, warnings)) => {
                        for w in warnings {
                            self.toasts.push(w, ToastKind::Warning);
                        }
                    }
                    Err(e) => {
                        self.toasts.push(
                            format!("could not create project at {}: {e}", path.display()),
                            ToastKind::Error,
                        );
                        self.last_action_failed = true;
                        return true;
                    }
                }
                self.apply(Action::ForceSwitchProject(path))
            }
            Action::PromptNewProject => {
                let prefill = format!("{}/", self.registry.default_root().display());
                self.push_modal(Modal::NewProject {
                    name: crate::components::line_input::LineInput::new(""),
                    path: crate::components::line_input::LineInput::new(&prefill),
                    on_path: false,
                    prefilled: false,
                });
                true
            }
            Action::CreateProject { name, path } => {
                if path.trim().is_empty() {
                    self.toasts.push("project path is empty — enter a path", ToastKind::Error);
                    return true;
                }
                let path = crate::config::expand_tilde(&path);
                self.apply_gated_or_stop(
                    "create",
                    Action::ForceCreateProject { path, name: Some(name) },
                )
            }
            Action::OpenEnvChooser => {
                use crate::components::modal::{DropdownState, MenuItem};
                // Forced (not mtime-gated): an environment file created
                // in the same tick must show up in the list.
                self.resync_project();
                let mut items: Vec<MenuItem> = self
                    .environments()
                    .iter()
                    .map(|slug| {
                        MenuItem::new(self.env_name(slug), Action::SwitchEnv(Some(slug.clone())))
                    })
                    .collect();
                items.push(MenuItem::new("new environment…", Action::OpenNewEnvPrompt));
                items.push(MenuItem::new(
                    "manage environments…",
                    Action::OpenManage {
                        tab: Some(crate::components::manage::ManageTab::Environments),
                    },
                ));
                // The ✓ (and the opening cursor) sits on the active
                // environment. There is no "no environment" row: a project
                // always has at least one env (a fresh one gets `default`),
                // so the no-env state is only ever reached by a file going
                // missing — in which case the cursor opens on row 0.
                let current = self
                    .active_env()
                    .and_then(|active| self.environments().iter().position(|n| n == active));
                // Anchored under the header's env chip — the one env
                // button, visible on every screen. A keyboard open with
                // no frame drawn yet (bare test apps) falls back to the
                // method dropdown's zero-rect, which `draw_dropdown`
                // clamps on-screen.
                let anchor = self
                    .hits
                    .rect_of(&Hit::HeaderEnv)
                    .unwrap_or_else(|| ratatui::layout::Rect::new(0, 0, 0, 0));
                self.push_modal(Modal::Dropdown(DropdownState {
                    anchor,
                    items,
                    selected: current.unwrap_or(0),
                    current,
                }));
                true
            }
            Action::OpenNewEnvPrompt => {
                if self.refuse_without_project() {
                    return true;
                }
                self.push_modal(Modal::Prompt {
                    title: "New environment".into(),
                    input: crate::components::line_input::LineInput::new(""),
                    kind: PromptKind::NewEnvironment,
                    revealed: false,
                });
                true
            }
            Action::CreateEnv(name) => {
                if self.refuse_without_project() {
                    return true;
                }
                let t = self.begin_list_op(crate::components::manage::ManageTab::Environments);
                let Some(p) = self.project.as_mut() else {
                    self.op_in_flight = false;
                    return true;
                };
                match p.create_environment(&name) {
                    Ok(slug) => {
                        // Core activated the new environment inside the
                        // transaction and recorded the transition, so
                        // there is no switch to make here — only the
                        // switch's own visible effects.
                        if self.screen == Screen::Manage {
                            self.sync_varmanager();
                        }
                        let label = self.env_label_display();
                        self.toasts.push(format!("env: {label}"), ToastKind::Success);
                        self.select_list_row(
                            crate::components::manage::ManageTab::Environments,
                            &slug,
                        );
                        let step_label = crate::undo::StepLabel::environment(&self.env_name(&slug));
                        self.record_project_step(t, step_label);
                    }
                    Err(postui_core::project::Error::AlreadyExists(name)) => {
                        self.toasts.push(
                            format!("environment \"{name}\" already exists"),
                            ToastKind::Warning,
                        );
                        self.last_action_failed = true;
                    }
                    Err(e) => {
                        self.toasts
                            .push(format!("cannot create environment: {e}"), ToastKind::Warning);
                        self.last_action_failed = true;
                    }
                }
                true
            }
            Action::CycleEnv(delta) => {
                // Before the reload too, which can move what an input shows.
                if !self.close_inputs_or_stop(true) {
                    return true;
                }
                self.resync_project();
                let envs = self.environments().to_vec();
                if envs.is_empty() {
                    self.toasts.push(
                        "no environments — create environments/<name>.toml in the project",
                        ToastKind::Warning,
                    );
                    return true;
                }
                let len = envs.len() as i32;
                let next = match self
                    .active_env()
                    .and_then(|current| envs.iter().position(|e| e == current))
                {
                    Some(i) => envs[(i as i32 + delta).rem_euclid(len) as usize].clone(),
                    // From no env, step onto the list's first (or last, going
                    // back) rather than skipping one.
                    None if delta < 0 => envs[envs.len() - 1].clone(),
                    None => envs[0].clone(),
                };
                self.apply(Action::SwitchEnv(Some(next)))
            }
            Action::SwitchEnv(env) => {
                if !self.close_inputs_or_stop(true) {
                    return true;
                }
                let warnings = self.set_active_env(env);
                if !warnings.is_empty() {
                    for w in warnings {
                        self.toasts.push(w, ToastKind::Warning);
                    }
                    return true;
                }
                // The Manager caches per-env rows; an env switched under it
                // (alt+x is whitelisted through its input capture) must show
                // the new env's values.
                if self.screen == Screen::Manage {
                    self.sync_varmanager();
                }
                let label = self.env_label_display();
                self.toasts.push(format!("env: {label}"), ToastKind::Success);
                true
            }
            Action::ApplyMigration => {
                let t = self.begin_op();
                match self.project_mut().map_or_else(
                    || Err(NO_PROJECT.to_string()),
                    |p| p.apply_migration().map_err(|e| e.to_string()),
                ) {
                    Ok(notes) => {
                        // Core journals the whole conversion (the `.bak`
                        // copies included) as one entry.
                        self.refresh_sidebar();
                        self.record_project_step(t, crate::undo::StepLabel::project());
                        let summary = if notes.is_empty() {
                            "variables migrated \u{2014} a .bak of each rewritten file is beside it"
                                .to_string()
                        } else {
                            format!(
                                "variables migrated ({}) \u{2014} a .bak of each rewritten file is beside it",
                                notes.join("; ")
                            )
                        };
                        self.toasts.push(summary, ToastKind::Success);
                    }
                    Err(msg) => {
                        self.toasts.push(format!("could not migrate: {msg}"), ToastKind::Error)
                    }
                }
                true
            }
            Action::DeclineMigration => {
                if let Some(p) = self.project_mut() {
                    p.decline_migration();
                }
                self.toasts.push(
                    "left the old variable files alone \u{2014} variables stay unavailable until they're migrated",
                    ToastKind::Warning,
                );
                true
            }
            Action::Undo => {
                self.history_stepped = self.step_history(false);
                true
            }
            Action::Redo => {
                self.history_stepped = self.step_history(true);
                true
            }
            Action::ToggleJqBar => {
                if let Some(why) = self.session.response.jq_blocked_reason() {
                    self.toasts.push(why, ToastKind::Info);
                    return true;
                }
                // Open ⇄ closed, regardless of focus: an open bar closes
                // (filter off, text kept) whether or not the caret is in
                // it; a closed one opens switched on and focused. The
                // switch, not the way in — alt+q is `OpenJqBar`. Closing
                // ends an AI request outstanding for the bar too (Esc
                // ends it and stays): the bar shows while one is, so it
                // could not otherwise close.
                if self.session.response.jq_open() {
                    self.cancel_ai();
                    self.session.response.close_jq();
                } else {
                    self.dispatch(Action::FocusPane(PaneId::Response));
                    self.session.response.open_jq();
                }
                true
            }
            Action::OpenJqBar => {
                if let Some(why) = self.session.response.jq_blocked_reason() {
                    self.toasts.push(why, ToastKind::Info);
                    return true;
                }
                self.dispatch(Action::FocusPane(PaneId::Response));
                self.session.response.open_jq();
                true
            }
            Action::OpenJqViews => {
                // Opening a closed bar switches the filter on, a request
                // edit (amendment A4), so open inputs close first (#75).
                if !self.close_inputs_or_stop(true) {
                    return true;
                }
                if let Some(why) = self.session.response.jq_blocked_reason() {
                    self.toasts.push(why, ToastKind::Info);
                    self.last_action_failed = true;
                    return true;
                }
                // A collapsed pane draws no bar, so there is no chip for the
                // menu to hang off and no filter to see a pick change.
                if self.session.response.collapsed {
                    self.toasts.push("Show the response pane to pick a jq view", ToastKind::Info);
                    self.last_action_failed = true;
                    return true;
                }
                // The dropdown hangs off the bar's chip, so a closed bar
                // opens first, as alt+q opens it: switched on, and so an
                // undo step, like every flip of the switch (amendment A4).
                // Opening the menu without the bar would hang it off a chip
                // nobody can see.
                if !self.session.response.jq_open() {
                    self.dispatch(Action::FocusPane(PaneId::Response));
                    self.session.response.open_jq();
                }
                self.open_jq_views();
                true
            }
            Action::PickJqView(name) => {
                if !self.close_inputs_or_stop(true) {
                    return true;
                }
                // Its own step, like every view edit made from the menu: a
                // pick can empty the typed filter (amendment C12), and one
                // undo must bring exactly that back. A name no view has any
                // more picks nothing, so there is no step to mark.
                let replaced = self.editor.jq_current.is_none() && !self.editor.jq.is_empty();
                if self.editor.jq_pick(&name) {
                    self.no_coalesce = true;
                    // Said, as a clear is, when the pick took typed text away.
                    if replaced {
                        self.toasts.push(
                            format!(
                                "View \"{name}\" replaced the typed filter{}",
                                self.undo_hint()
                            ),
                            ToastKind::Info,
                        );
                    }
                }
                true
            }
            Action::PromptSaveJqView => {
                if !self.close_inputs_or_stop(true) {
                    return true;
                }
                // The palette reaches this without the dropdown, so its
                // rule holds here too: only where the bar can show. An empty
                // bar saves an empty view to type into (amendment C10).
                if let Some(why) = self.session.response.jq_blocked_reason() {
                    self.toasts.push(why, ToastKind::Info);
                    self.last_action_failed = true;
                    return true;
                }
                self.push_modal(Modal::Prompt {
                    title: "Save as view".into(),
                    input: LineInput::new(""),
                    kind: PromptKind::SaveJqView,
                    revealed: false,
                });
                true
            }
            Action::SaveJqView(name) => {
                if !self.close_inputs_or_stop(true) {
                    return true;
                }
                // An empty bar saves an empty view to type into (amendment
                // C10; spec 26 allows empty views). Its own step, like every
                // view edit made from the menu.
                match self.editor.jq_save_as(&name) {
                    Ok(()) => self.no_coalesce = true,
                    Err(why) => self.refuse_view_name(&name, why),
                }
                true
            }
            Action::PromptRenameJqView(from) => {
                if !self.close_inputs_or_stop(true) {
                    return true;
                }
                self.push_modal(Modal::Prompt {
                    title: "Rename view".into(),
                    input: LineInput::new(&from),
                    kind: PromptKind::RenameJqView { from },
                    revealed: false,
                });
                true
            }
            Action::RenameJqView { from, to } => {
                if !self.close_inputs_or_stop(true) {
                    return true;
                }
                // The view went while its prompt was up (a reload, a discard).
                // Not a failure: a failed action puts its prompt back, and
                // this one could never succeed, whatever name was typed. The
                // prompt closes.
                if self.editor.jq_views.iter().all(|v| v.name != from) {
                    self.toasts
                        .push(format!("No view named \"{from}\" to rename"), ToastKind::Info);
                    return true;
                }
                match self.editor.jq_rename(&from, &to) {
                    Ok(()) => self.no_coalesce = true,
                    Err(why) => self.refuse_view_name(&to, why),
                }
                true
            }
            Action::DeleteJqView(name) => {
                if !self.close_inputs_or_stop(true) {
                    return true;
                }
                // A name no view has any more (a reload under the menu)
                // deletes nothing, so it says nothing.
                if self.editor.jq_delete(&name) {
                    self.no_coalesce = true;
                    self.toasts.push(
                        format!("View \"{name}\" deleted{}", self.undo_hint()),
                        ToastKind::Info,
                    );
                }
                true
            }
            Action::RevertJqView => {
                if !self.close_inputs_or_stop(true) {
                    return true;
                }
                // The palette reaches this whatever is current; the ↺ and
                // the footer chip only show on an edited view. Only a view
                // has saved text to go back to (amendment C11).
                let refusal = match (self.editor.jq_current_name(), self.editor.jq_current_saved())
                {
                    (None, _) => Some("no view is picked".to_string()),
                    (Some(name), None) => Some(format!("view \"{name}\" is not saved yet")),
                    (Some(name), Some(_)) if !self.editor.jq_current_modified() => {
                        Some(format!("view \"{name}\" is unchanged"))
                    }
                    (Some(_), Some(_)) => None,
                }
                .map(|why| format!("Nothing to revert: {why}"));
                if let Some(why) = refusal {
                    self.toasts.push(why, ToastKind::Info);
                    self.last_action_failed = true;
                    return true;
                }
                // Its own step: joining the typing's would make undo skip
                // past the edit it is meant to bring back.
                self.no_coalesce = true;
                self.editor.jq_revert();
                true
            }
            Action::ClearJqFilter => {
                if !self.close_inputs_or_stop(true) {
                    return true;
                }
                // No `jq_blocked_reason` gate, unlike save-as and the menu:
                // those open something that needs the bar on screen, while a
                // clear is a request edit like a delete, which the toast says
                // and undo takes back wherever the bar is (amendment B8's
                // "where the bar cannot show, the palette's clear clears").
                if !self.editor.jq_clearable() {
                    self.toasts.push("Nothing to clear: the filter is empty", ToastKind::Info);
                    self.last_action_failed = true;
                    return true;
                }
                // Its own step, never asking (amendment B8), so one undo
                // brings back the old text with the view current (C4). The
                // clear is all it does, wherever it comes from: focus and the
                // switch stay put. The bar's own ✕ is a click on the bar, and
                // its handler focuses the bar as a click on the text does
                // (`Hit::ResponseJqClear`).
                self.no_coalesce = true;
                self.editor.jq_clear_filter();
                // Said, as a deleted view is: from the palette the filter may
                // not be on screen to see it go.
                self.toasts.push(format!("Filter cleared{}", self.undo_hint()), ToastKind::Info);
                true
            }
            Action::JqApply(text) => {
                let cursor = text.chars().count();
                self.land_jq_in_scratch(&text, cursor);
                true // sync_jq applies it
            }
            Action::JqTeeUp { text, cursor } => {
                // Focus before the text lands, so the tee-up joins the
                // bar's edit session and ctrl+z walks it back to the
                // filter that was there (on the scratch; see
                // `land_jq_in_scratch` for a view).
                self.dispatch(Action::FocusPane(PaneId::Response));
                self.session.response.set_jq_focus(true);
                self.land_jq_in_scratch(&text, cursor);
                true
            }
            Action::JqRunFinished { generation, run, doc, result } => {
                self.session.response.attach_jq_result(generation, run, doc, result)
            }
            Action::JqCompleteFinished { generation, seq, input_expr, keys, doc } => {
                self.session.response.attach_jq_completion(generation, seq, input_expr, keys, doc)
            }
            Action::CopyJqPath(path) => {
                self.copy_text_with_toast(&path, "Copied path".to_string());
                true
            }
            Action::CancelJqDescribe => {
                self.cancel_ai();
                true
            }
            Action::OpenJqDescribe => {
                if let Some(why) = self.session.response.jq_blocked_reason() {
                    self.toasts.push(why, ToastKind::Info);
                    return true;
                }
                // The gate passes a body whose tree is still being parsed
                // (it may yet turn out not to be JSON): refuse here, before
                // a sentence is typed that would be thrown away.
                if self.session.response.view().is_some_and(|v| v.parsing) {
                    self.toasts.push("The response is still being parsed", ToastKind::Info);
                    return true;
                }
                if !crate::ai::program_available(&self.ui_settings.ai_cmd) {
                    self.toasts.push(
                        format!(
                            "{} not found \u{2014} set ai_cmd in config.toml",
                            crate::ai::program_name(&self.ui_settings.ai_cmd)
                        ),
                        ToastKind::Error,
                    );
                    return true;
                }
                self.push_modal(Modal::Prompt {
                    title: "Create a filter with AI".into(),
                    input: LineInput::new(""),
                    kind: PromptKind::JqDescribe,
                    revealed: false,
                });
                true
            }
            Action::ConfirmJqDescribe(sentence) => {
                if self.ui_settings.ai_confirmed {
                    return self.dispatch(Action::RunJqDescribe(sentence));
                }
                let program = crate::ai::program_name(&self.ui_settings.ai_cmd).to_string();
                self.push_modal(Modal::Confirm {
                    title: "Send to AI?".into(),
                    body: format!(
                        "The response's structure (key names and types, no values) will be sent to `{program}`."
                    ),
                    choices: vec![
                        ('s', "Send once".into(), vec![Action::RunJqDescribe(sentence.clone())]),
                        (
                            'a',
                            "Always send".into(),
                            vec![Action::SetAiConfirmed, Action::RunJqDescribe(sentence)],
                        ),
                        ('n', "Cancel".into(), vec![]),
                    ],
                });
                true
            }
            Action::SetAiConfirmed => {
                self.ui_settings.ai_confirmed = true;
                if let Err(e) = self.config.save_ui_flag("ai_confirmed", true) {
                    self.toasts.push(format!("could not save config: {e}"), ToastKind::Warning);
                }
                true
            }
            Action::RunJqDescribe(sentence) => {
                // The view may have changed under a confirm dialog since the
                // prompt was gated: the same check, the same Info toast.
                if let Some(why) = self.session.response.jq_blocked_reason() {
                    self.toasts.push(why, ToastKind::Info);
                    return true;
                }
                let Some(view) = self.session.response.view() else {
                    return true;
                };
                // `OpenJqDescribe` refused this already; the view can have
                // changed under the confirm dialog since.
                if view.parsing {
                    self.toasts.push("The response is still being parsed", ToastKind::Info);
                    return true;
                }
                // No ambient runtime happens only in a plain `#[test]` that
                // reaches an already-confirmed `ConfirmJqDescribe` — the
                // real main loop, and every async test, always has one.
                let Ok(handle) = tokio::runtime::Handle::try_current() else {
                    return true;
                };
                let generation = view.generation;
                // Shared, not copied: the join (when no parsed document is
                // cached) happens on the blocking pool.
                let body = view.raw_body();
                let doc = view.jq_document();
                let current = self.session.response.jq_text().to_string();
                // A request still outstanding is superseded.
                self.cancel_ai();
                let request = self.ai_request;
                let cmd = self.ui_settings.ai_cmd.clone();
                let log = self.ai_log.clone();
                let tx = self.tx.clone();
                let run = std::sync::Arc::new(crate::ai::CommandRun::default());
                // The outline walks the whole body and the log is file I/O:
                // both on the blocking pool, so a large response or a slow
                // disk never stalls the UI thread. This job is queued here
                // and never aborted, so the prompt reaches the log even when
                // the request is cancelled before its task first runs; with
                // no log, a cancelled request skips the walk instead.
                let built = {
                    let cmd = cmd.clone();
                    let log = log.clone();
                    let tx = tx.clone();
                    let run = std::sync::Arc::clone(&run);
                    handle.spawn_blocking(move || {
                        if log.is_none() && run.is_over() {
                            return None;
                        }
                        let when = std::time::SystemTime::now();
                        let shape = match &doc {
                            Some(doc) => {
                                Some(postui_core::jq::shape::shape_of(doc, Default::default()))
                            }
                            None => postui_core::jq::shape::shape(&body.join(), Default::default()),
                        };
                        let Some(shape) = shape else {
                            if let Some(path) = log {
                                let text = crate::ai::log_not_json(request, when, &cmd);
                                append_log_or_report(&path, &text, &tx);
                            }
                            return None;
                        };
                        let stdin = postui_core::jq::ai::prompt(&shape, &current, &sentence);
                        if let Some(path) = log {
                            let text = crate::ai::log_prompt(request, when, &cmd, &stdin);
                            append_log_or_report(&path, &text, &tx);
                        }
                        Some(stdin)
                    })
                };
                let task_run = std::sync::Arc::clone(&run);
                let task = handle.spawn(async move {
                    let result = match built.await {
                        // Gated on a parsed tree, so this is a fallback for a
                        // body the tree builder and jaq disagree on.
                        Ok(None) => Err("The response is not JSON".to_string()),
                        Ok(Some(stdin)) => {
                            let outcome = crate::ai::run_command(cmd, stdin, &task_run).await;
                            if let Some(path) = log {
                                let text = crate::ai::log_reply(request, &outcome);
                                let tx = tx.clone();
                                let _ = tokio::task::spawn_blocking(move || {
                                    append_log_or_report(&path, &text, &tx);
                                })
                                .await;
                            }
                            outcome
                                .and_then(crate::ai::CommandOutput::into_reply)
                                .map_err(|e| format!("AI command failed: {e}"))
                        }
                        Err(e) => Err(format!("AI command failed: {e}")),
                    };
                    let _ = tx.send(Action::JqAiFinished { request, result });
                });
                self.ai_task = Some(AiTask {
                    request,
                    generation,
                    started: Instant::now(),
                    handle: task,
                    run,
                });
                self.dispatch(Action::FocusPane(PaneId::Response));
                self.session.response.set_jq_focus(true);
                true
            }
            Action::AiLogFailed { path, error } => {
                // Once: the flag is dropped, so no later write can fail.
                if self.ai_log.take().is_some() {
                    self.toasts.push(
                        format!(
                            "could not write {}: {error}; --debug-ai logging stopped",
                            path.display()
                        ),
                        ToastKind::Warning,
                    );
                }
                true
            }
            Action::JqAiFinished { request, result } => {
                // A reply for a request that has ended (superseded,
                // cancelled, or its view gone — see `cancel_ai`) is
                // dropped; the one still outstanding is always on screen.
                if request != self.ai_request {
                    return false;
                }
                self.ai_task = None;
                match result.map(|reply| postui_core::jq::ai::extract_filter(&reply)) {
                    Ok(Some(filter)) => {
                        let cursor = filter.chars().count();
                        self.land_jq_in_scratch(&filter, cursor);
                        self.session.response.set_jq_focus(true);
                    }
                    Ok(None) => {
                        self.toasts.push("The AI command returned nothing", ToastKind::Warning)
                    }
                    Err(e) => self.toasts.push(e, ToastKind::Error),
                }
                true
            }
            Action::JqPluckPrompt { base, path, keys } => {
                use crate::components::chooser::{ChooserItem, ChooserState};
                use postui_core::jq::{PathSeg, compose, render_path};
                let items = keys
                    .into_iter()
                    .map(|k| {
                        let key = render_path(&[PathSeg::Key(k.clone())]);
                        let expr = format!("map({key})");
                        ChooserItem {
                            label: k,
                            detail: None,
                            actions: vec![Action::JqApply(compose(&base, &path, Some(&expr)))],
                            ..Default::default()
                        }
                    })
                    .collect();
                self.push_modal(Modal::Chooser(ChooserState::new("Pluck field", items)));
                true
            }
            Action::JqWherePrompt { base, path, keys } => {
                use crate::components::chooser::{ChooserItem, ChooserState};
                use postui_core::jq::{PathSeg, compose, render_path};
                let items = keys
                    .into_iter()
                    .map(|k| {
                        let key = render_path(&[PathSeg::Key(k.clone())]);
                        let expr = format!("map(select({key} == ))");
                        let text = compose(&base, &path, Some(&expr));
                        let cursor = text.chars().count() - 2; // before "))"
                        ChooserItem {
                            label: k,
                            detail: None,
                            actions: vec![Action::JqTeeUp { text, cursor }],
                            ..Default::default()
                        }
                    })
                    .collect();
                self.push_modal(Modal::Chooser(ChooserState::new("Where field", items)));
                true
            }
            Action::ReloadProjectFiles => {
                // Every reload passes here: focus-gained, Send, the
                // choosers, `resync_project`. Focus coming back to an
                // unchanged project changes nothing, and closes nothing.
                let stale = self.project().is_some_and(|p| p.changed_on_disk());
                if stale {
                    // A dropdown on top was built from the files as they
                    // were: an option row menu's Copy and Rename carry its
                    // row, and its Edit… the values it opened with. It
                    // closes as Esc would close it (task #212).
                    if matches!(self.modals.top(), Some(Modal::Dropdown(_))) {
                        self.apply_modal_result(ModalResult { close: true, ..Default::default() });
                    }
                    // The re-read can renumber the option rows a Variable
                    // Manager grid cell finds its option by, and the header
                    // rows a Project tab cell finds its header by, so both
                    // inputs close first (task #78, the rule
                    // `close_open_inputs` states). One that refuses to
                    // close is cancelled, its typing dropped (the user's
                    // ruling), and a toast says so, since the refusal's own
                    // error reads as if the typing were still there (mine
                    // (approved)): left open across the re-read it would
                    // save into whichever option took its row, and holding
                    // the re-read back would leave Send and the pickers on
                    // stale files. Every reload does this, the choosers
                    // included (mine (approved)).
                    //
                    // The close saves into the file as it is on disk now,
                    // outside edit and all, so the typing wins where both
                    // touched the same value, and an option deleted outside
                    // comes back holding what was typed into it. That is
                    // the #75 rule's cost, taken knowingly: the other two
                    // outcomes are typing saved into whichever option took
                    // its row (this task's bug) or typing dropped that
                    // could have been saved.
                    if !self.close_project_inputs() {
                        self.varmanager.end_edits();
                        self.project_tab.end_edits();
                        self.toasts.push(EDIT_DISCARDED, ToastKind::Warning);
                    }
                    // Forced: the close's write, or the read of one that was
                    // refused, can take a changed file's new stamp with it
                    // (#81), and the re-read is due all the same.
                    let warnings = self
                        .project_mut()
                        .map(|p| {
                            p.invalidate_stamps();
                            p.poll().1
                        })
                        .unwrap_or_default();
                    // The rows a live drag is rearranging are about to be
                    // rebuilt from a tree that changed on disk under it:
                    // its working order names siblings that may be gone,
                    // so it cancels rather than write an order nobody saw.
                    self.finish_sidebar_drag(false);
                    self.finish_manage_drag(false);
                    self.refresh_sidebar();
                    // The Variable Manager caches the declarations it
                    // shows; the re-read hands it the new ones (task #82).
                    if self.screen == Screen::Manage {
                        self.sync_varmanager();
                    }
                    for w in warnings {
                        self.toasts.push(w, ToastKind::Warning);
                    }
                }
                self.prompt_migration_if_pending();
                stale
            }
            Action::ReloadFromDisk => {
                // The project half. With a project open it is a forced
                // re-read (mtime gates skipped) plus the sidebar rebuild,
                // so a file another process wrote a second ago shows up.
                // With none open because startup refused one, it is a
                // retry of that very open — "fix the file and pick it up
                // without restarting" is the whole point of the command —
                // through `SwitchProject`, which clears `open_error` and
                // the sidebar notice itself. `SwitchProject` and not
                // `ForceSwitchProject`: opening a project resets the
                // session and can hand the editor a fresh buffer, and in
                // this exact state nothing has been saved anywhere, so
                // that buffer may be the only copy of what the user
                // typed. The standard unsaved-request confirm stands in
                // front of it, as it does for every other switch.
                //
                // The editor's buffer is not part of any of this: unsaved
                // edits are the user's, and a reload is not a discard. A
                // live Settings field is kept open across it too (Settings
                // spec, "Reload while the Settings tab is open"). The
                // Variable Manager's and the Project tab's inputs close
                // first (task #75): their commits find their option or
                // header by row, and the reload can renumber the rows.
                // Closed here, before the reload's own close, because this
                // command changes state: a refusal stops it with the typing
                // kept, where a reload alone cancels it (task #78,
                // `ReloadProjectFiles`).
                if !self.close_project_inputs() {
                    self.last_action_failed = true;
                    return true;
                }
                let retried = match (self.project.is_none(), self.open_error.as_ref()) {
                    (true, Some(e)) => {
                        let root = e.root.clone();
                        self.apply(Action::SwitchProject(root));
                        true
                    }
                    _ => {
                        self.resync_project();
                        false
                    }
                };

                // The config half. Every `None` field means "that file
                // exists but could not be read or parsed": keep what we
                // have, and let the warning say which file to fix.
                let running = self.profile();
                let (reloaded, warnings) =
                    self.config.reload(cfg!(target_os = "macos"), &self.keymap, running);
                if let Some(themes) = reloaded.themes {
                    self.themes = themes;
                }
                // A reload that refuses `config.toml` leaves the in-memory
                // settings exactly as they were, so the Settings tab must
                // say so too: `config_error` records why, and
                // `ui_settings_are_editable` is what the tab's paint and
                // its keyboard/mouse guard both consult.
                self.config_error = reloaded.config_error.clone();
                let ui = match reloaded.config {
                    Some((registry, ui)) => {
                        self.registry = registry;
                        // The registry on disk can legitimately not know
                        // the open project: it was registered in memory
                        // only, because the config.toml that would have
                        // recorded it did not parse at the time. Losing it
                        // here would drop the *current* project out of the
                        // chooser. Memory only — the file is not written.
                        if let Some(root) = self.project.as_ref().map(|p| p.root().to_path_buf()) {
                            self.registry.register(root);
                        }
                        Some(ui)
                    }
                    None => None,
                };

                // The theme name comes from the freshly-read settings when
                // there are any, and otherwise stays what it is — but it
                // is always re-resolved, because `themes` was rescanned
                // and a custom file may have appeared or vanished.
                let from_config = ui.is_some();
                let wanted =
                    ui.as_ref().map(|u| u.theme.clone()).unwrap_or_else(|| self.theme_name.clone());
                if let Some(u) = &ui {
                    self.theme_contrast = u.theme_contrast;
                }
                let theme_warning = self.set_theme_by_name(&wanted).map(|gone| {
                    if from_config {
                        // The name came out of the config.toml just read,
                        // so point the user at the line to fix.
                        format!("unknown theme {wanted:?} in config.toml; using terminal")
                    } else {
                        // config.toml was NOT read this time round: the
                        // name is the app's own live one, and naming the
                        // file would blame something never opened.
                        gone
                    }
                });
                // The live-reload twin of `App::new`'s call, so every
                // `UiSettings`-derived field (clipboard tier, animations,
                // the jq tab) follows the file too — but without replacing
                // the clipboard handle or the in-flight animations.
                // `self.settings` (the Settings tab's own cursor and live
                // field edit) is deliberately untouched here: it never
                // caches a copy of `UiSettings` -- every row paints
                // straight from `self.ui_settings`, read fresh each
                // frame -- so `reapply_ui_settings` below cannot stomp a
                // half-typed field even though it replaces `ui_settings`
                // wholesale. A reload re-reads what is on disk *around*
                // unsaved work rather than discarding it, the same rule
                // the request editor's buffer already follows. If
                // `SettingsTab` ever grows a cached copy of a value this
                // reload touches, that copy needs the same guard the
                // request editor's buffer has -- skip the field currently
                // under `self.settings.editing` -- or this comment's
                // premise breaks and
                // `a_reload_does_not_stomp_a_live_settings_edit` starts
                // failing for real.
                if let Some(ui) = ui {
                    self.reapply_ui_settings(ui);
                }

                // Safe to swap under a key that is being dispatched right
                // now: `handle_key` looks the combo up once, before it
                // dispatches anything, so the new bindings can only take
                // effect from the *next* key.
                //
                // A `config.toml` that did not parse leaves the running
                // profile alone, and `reload` built the keymap (and its
                // warnings) on that profile (plan M1 Deviation 23). A
                // `keys.toml` that did not parse (`reloaded.keymap` is
                // `None`) keeps the live keys -- laid on the new profile's
                // defaults when config.toml switched it, so the old
                // profile's keys (arrows' `q`, its `ctrl+r` send) never
                // run under the new one. A switch also drops what was
                // half-typed, as the Settings switch does.
                let profile = self.profile();
                match reloaded.keymap {
                    Some(keymap) => self.keymap = keymap,
                    None if profile != running => self.keymap = self.keymap.rebased(profile),
                    None => {}
                }
                if profile != running {
                    self.router.clear();
                }

                for w in warnings.into_iter().chain(theme_warning) {
                    self.toasts.push(w, ToastKind::Warning);
                }
                // Only claim what was actually reloaded: with no project
                // open (and none recorded to retry, or the retry still
                // waiting on the unsaved-request confirm) the config is
                // all there was. And when the retry did open the project,
                // the open path has already announced it — "Switched to
                // …" — so a second toast saying the same thing is noise.
                if !(retried && self.project.is_some()) {
                    self.toasts.push(
                        if self.project.is_some() {
                            "Reloaded project and config"
                        } else {
                            "Reloaded config (no project is open)"
                        },
                        ToastKind::Success,
                    );
                }

                // The Variable Manager caches the declarations it shows;
                // like `after_replay`, a reload has to hand it the new ones.
                if self.screen == Screen::Manage {
                    self.sync_varmanager();
                }
                true
            }
            Action::OpenVarPicker { completing } => {
                if self.refuse_vars_here() {
                    return true;
                }
                self.apply(Action::ReloadProjectFiles);
                if !completing
                    && let Some((text, cursor)) =
                        self.focused_field_text().map(|(t, c)| (t.to_string(), c))
                    && let Some((name, selector)) =
                        self.project().and_then(|p| Self::selection_picker_target(p, &text, cursor))
                {
                    return self.open_select_picker(name, selector);
                }
                self.open_insert_var_picker(completing)
            }
            // A key: the keyboard's tooltip (`lookup_key` binds the key
            // only while it shows that pill).
            Action::TipPill(pill) => {
                let Some(tip) = self.keyboard_tip_in(&self.hits) else { return false };
                self.press_tip_pill(pill, tip.name)
            }
            // A palette row: the variable it was listed for. Its reveal
            // always reveals, as the row says: the palette over the
            // tooltip masked it, and nothing else need have run since.
            Action::TipPillOn { pill, name } => {
                if pill == crate::action::TipPill::Reveal {
                    self.tip_revealed = None;
                }
                self.press_tip_pill(pill, name)
            }
            Action::OpenVarTokenPopup(name) => {
                self.apply(Action::ReloadProjectFiles);
                use postui_core::varmodel::VarMeta;
                match self.resolved().meta.get(&name).cloned() {
                    Some(VarMeta::SelectorMember { selector, .. }) => {
                        return self.open_select_picker(name, selector);
                    }
                    Some(VarMeta::NeedsSelection) => {
                        let Some(selector) = self
                            .variables()
                            .selectors
                            .iter()
                            .find(|(_, s)| s.fields.contains(&name))
                            .map(|(n, _)| n.clone())
                        else {
                            // Not reached: `resolved` is recomputed from this
                            // model, and only a selector's fields come out
                            // NeedsSelection. Kept to match `tip_edit_verb`.
                            return self.open_define_flow(&name);
                        };
                        return self.open_select_picker(name, selector);
                    }
                    Some(VarMeta::Secret) | Some(VarMeta::MissingSecret) => {
                        let env = self.active_env().map(str::to_string).unwrap_or_default();
                        // Editing starts from the stored value (masked
                        // until ctrl+r), like the Manager's env-value
                        // field; a missing secret has nothing to seed.
                        let current = self
                            .project
                            .as_ref()
                            .and_then(|p| p.secrets().get(&env))
                            .and_then(|m| m.get(&name))
                            .cloned()
                            .unwrap_or_default();
                        self.push_modal(Modal::Prompt {
                            title: format!("Secret {{{{{name}}}}}"),
                            input: LineInput::new(&current),
                            kind: PromptKind::SecretValue { name, env, then_send: false },
                            revealed: false,
                        });
                        return true;
                    }
                    Some(VarMeta::Simple) => return self.open_edit_value_popup(&name),
                    None => {}
                }
                // Undeclared: a request-scoped or stray env value still has
                // a value to edit; a name defined nowhere gets the create
                // flow.
                let has_value = self.editor.variables.contains_key(&name)
                    || self.resolved().values.contains_key(&name);
                if has_value {
                    self.open_edit_value_popup(&name)
                } else {
                    self.open_define_flow(&name)
                }
            }
            Action::ConfirmEditVarValue { name, value, destination } => {
                use crate::action::ExtractDestination;
                let op = match destination {
                    ExtractDestination::Request => VarEditOp::SetRequestVar { name, value },
                    ExtractDestination::ActiveEnv => {
                        let Some(env) = self.active_env().map(str::to_string) else {
                            self.toasts
                                .push("no active environment to write to", ToastKind::Warning);
                            return true;
                        };
                        VarEditOp::SetEnvValue { env, name, value }
                    }
                    ExtractDestination::ProjectDefault => VarEditOp::SetDefault { name, value },
                };
                self.apply(Action::VarEdit(op))
            }
            Action::RemoveVarValue { name, destination } => {
                use crate::action::ExtractDestination;
                use postui_core::varedit;
                match destination {
                    ExtractDestination::Request => {
                        self.debug_assert_no_open_vars_cell();
                        self.no_coalesce = true;
                        self.editor.variables.shift_remove(&name);
                        // Names the row removed, enabled or not (a
                        // disabled row is still this request's override
                        // entry on the Vars tab), not the value it leaves.
                        self.toasts.push(
                            format!("removed this request's {name} override"),
                            ToastKind::Success,
                        );
                    }
                    ExtractDestination::ActiveEnv => {
                        let Some(env) = self.active_env().map(str::to_string) else {
                            self.toasts.push("no active environment", ToastKind::Warning);
                            self.last_action_failed = true;
                            return true;
                        };
                        // A secret's stored value lives in the secrets
                        // store, not the env file (the variable form's
                        // remove control reaches here for secrets too).
                        let secret = self.variables().vars.get(&name).is_some_and(|d| d.secret);
                        if secret {
                            let t = self.begin_op();
                            match self.remove_secret_for(&env, &name) {
                                Ok(()) => {
                                    // Core journals the secrets write, so
                                    // the removal is one undo step like
                                    // every other variable write.
                                    self.record_project_step(
                                        t,
                                        crate::undo::StepLabel::variable(&name),
                                    );
                                    self.toasts.push(
                                        format!(
                                            "removed {name}'s value for env {}",
                                            self.env_name(&env)
                                        ),
                                        ToastKind::Success,
                                    );
                                }
                                Err(msg) => {
                                    self.toasts.push(msg, ToastKind::Error);
                                    self.last_action_failed = true;
                                }
                            }
                            return true;
                        }
                        let t = self.begin_op();
                        match self.edit_env(&env, |doc| varedit::set_env_value(doc, &name, None)) {
                            Ok(()) => {
                                self.record_project_step(
                                    t,
                                    crate::undo::StepLabel::variable(&name),
                                );
                                self.toasts.push(
                                    format!("removed {name} from env {}", self.env_name(&env)),
                                    ToastKind::Success,
                                );
                            }
                            Err(msg) => {
                                self.toasts.push(msg, ToastKind::Error);
                                self.last_action_failed = true;
                            }
                        }
                    }
                    ExtractDestination::ProjectDefault => {
                        let t = self.begin_op();
                        match self.edit_variables(|doc| varedit::clear_default(doc, &name)) {
                            Ok(()) => {
                                self.record_project_step(
                                    t,
                                    crate::undo::StepLabel::variable(&name),
                                );
                                self.toasts
                                    .push(format!("removed {name}'s default"), ToastKind::Success);
                            }
                            Err(msg) => {
                                self.toasts.push(msg, ToastKind::Error);
                                self.last_action_failed = true;
                            }
                        }
                    }
                }
                true
            }
            Action::OpenNewVariablePrompt { prefill, completing } => {
                self.push_modal(Modal::Prompt {
                    title: "New variable".into(),
                    input: LineInput::new(&prefill),
                    kind: PromptKind::NewVariableAndInsert { completing },
                    revealed: false,
                });
                true
            }
            Action::InsertVarText { name, completing } => {
                self.no_coalesce = true;
                // A whole `{{token}}` never lands inside another: where it
                // would, it takes that token's place (#149). Each field
                // looks at its own caret as it puts it. A completion goes
                // in at the caret.
                let whole = !completing;
                let text =
                    if completing { format!("{name}}}}}") } else { format!("{{{{{name}}}}}") };
                // A vim field the engine runs takes the token as one engine
                // step (spec §3.7).
                if self.vim_insert(&text, whole) {
                    return true;
                }
                if self.focus == PaneId::Editor && self.editor.url_open() {
                    self.editor.url.put_var(&text, whole);
                } else if self.focus == PaneId::Editor
                    && matches!(
                        self.editor.active_tab,
                        EditorTab::Params | EditorTab::Headers | EditorTab::Vars
                    )
                    && self.editor.sub_focus == SubFocus::Content
                    && self.editor.table.editing.is_some()
                {
                    let edit = self.editor.table.editing.as_mut().unwrap();
                    edit.input.put_var(&text, whole);
                } else if self.focus == PaneId::Editor
                    && self.editor.active_tab == EditorTab::Body
                    && self.editor.sub_focus == SubFocus::Content
                {
                    self.editor.body_put_var(&text, whole);
                    self.turn_on_body_vars();
                } else {
                    self.toasts
                        .push("nowhere to insert — focus a text field first", ToastKind::Warning);
                }
                true
            }
            // The sidebar takes no text, so ctrl+v there imports the
            // clipboard's curl, into the cursor row's folder (spec
            // 2026-10-15 curl import visibility V1, V2). A terminal's own
            // paste brings its text instead (`paste_text`).
            Action::Paste if self.sidebar_takes_paste() => {
                self.update(Action::ImportCurl { folder: self.sidebar_import_folder() })
            }
            Action::Paste => {
                match self.clipboard.read() {
                    Ok(text) => {
                        self.paste_text(&text);
                    }
                    Err(e) => {
                        self.toasts.push(format!("clipboard read failed: {e}"), ToastKind::Warning);
                    }
                }
                true
            }
            Action::OpenManage { tab } => {
                // A tab switch here hands the list over to the new tab
                // (each list tab keeps its own cursor), which would drop a
                // live Manage-list row drag on the floor with its press
                // still armed: cancel it first, as `SelectManageTab` does.
                self.finish_manage_drag(false);
                // With no project open, land on the one tab that works
                // rather than on an apology. Only on the *opening* path:
                // `tab: None` is also the close half of the toggle below,
                // and applying this there would reopen instead of closing.
                let tab =
                    if tab.is_none() && self.project.is_none() && self.screen != Screen::Manage {
                        Some(crate::components::manage::ManageTab::Settings)
                    } else {
                        tab
                    };
                // A toggle: alt+r (and the header Manage chip) close the
                // screen they opened. A request for the tab that's already
                // up toggles too; a request for a different tab switches.
                let target = tab.unwrap_or(self.manage.tab);
                if self.screen == Screen::Manage && (tab.is_none() || self.manage.tab == target) {
                    return self.update(Action::CloseScreen);
                }
                if self.manage.tab != target && !self.switch_manage_tab_state(target) {
                    return true;
                }
                self.manage.tab = target;
                self.settings.clamp_to_live(self.ui_settings_are_editable());
                // The Settings tab holds the keyboard cursor exactly
                // while it is the tab on screen: arriving hands it over
                // (so the first paint already shows where the keyboard
                // is), and leaving takes it back, so a control is never
                // left lifted on a tab nobody is looking at.
                self.settings.focused = target == crate::components::manage::ManageTab::Settings;
                self.project_tab.focused = target == crate::components::manage::ManageTab::Project;
                if self.screen != Screen::Manage {
                    // The list tab coming up settles its cursor on its
                    // first item when it is on nothing (spec 2026-10-27
                    // N6): the first open, or its item went while the
                    // screen was down. (A tab switch above settled it
                    // already; settling is idempotent.)
                    self.settle_list(target);
                    self.prior_focus = self.focus;
                    self.screen = Screen::Manage;
                    // Most refresh sites (reloads, undo's landing, env
                    // switches) sync the Variable Manager only while the
                    // screen is up, so whatever changed while it was closed
                    // is handed over here, once, as the screen comes up
                    // (task #84). This one call covers every off-screen
                    // change to the declarations, including a path that
                    // forgot to sync at all, so no refresh site has to sync
                    // a hidden screen; dropping the sites' guards instead
                    // would cover only the sites that sync. This is the one
                    // place the screen comes up. It runs whichever tab
                    // opens: a tab switch on
                    // screen (`SelectManageTab`) doesn't sync, and the
                    // on-screen sites keep the Manager current from here on.
                    //
                    // Why here and not in `VarManager::draw`: the state has
                    // to be right before the next key, which can arrive
                    // ahead of the next frame, and a per-frame sync would
                    // snap the list onto the cursor on every paint,
                    // undoing the wheel. The cost: like every sync, this
                    // one snaps the list onto the cursor, so a list
                    // wheel-scrolled away from its selection reopens
                    // showing the selection again.
                    self.sync_varmanager();
                }
                true
            }
            Action::OpenInManage(name) => {
                use crate::components::manage::ManageTab;
                let on_tab = |app: &Self| {
                    app.screen == Screen::Manage && app.manage.tab == ManageTab::Variables
                };
                if !on_tab(self) {
                    // Opens the screen, or switches its tab: a switch
                    // closes the screen's open inputs, saved, and stops on
                    // one that refuses.
                    self.update(Action::OpenManage { tab: Some(ManageTab::Variables) });
                    if !on_tab(self) {
                        return true;
                    }
                } else if !self.close_inputs_or_stop(false) {
                    // Moving the list would drop a Manager field's typing.
                    return true;
                }
                self.place_list_row(crate::undo::ListRow::Var(name));
                true
            }
            Action::SelectManageTab(tab) => {
                // A live Manage-list row drag belongs to whichever tab's
                // list it is rearranging: the tab strip switching out from
                // under it cancels it (and the tab-state swap below would
                // drop the drag on the floor anyway).
                self.finish_manage_drag(false);
                // Each list tab keeps its own cursor, so switching tabs
                // does not reset it, but the screen's open inputs close,
                // saved (`switch_manage_tab_state`): they point at
                // something this tab does not show.
                if self.manage.tab != tab {
                    if !self.switch_manage_tab_state(tab) {
                        return true;
                    }
                    self.manage.tab = tab;
                    self.settings.clamp_to_live(self.ui_settings_are_editable());
                    // As in `OpenManage`: the cursor belongs to the
                    // Settings tab only while it is the one on screen.
                    self.settings.focused = tab == crate::components::manage::ManageTab::Settings;
                    self.project_tab.focused = tab == crate::components::manage::ManageTab::Project;
                }
                true
            }
            Action::CloseScreen => {
                // The screen's open inputs close first, saved: one left
                // live off-screen would go on owning ctrl+v and ctrl+c, and
                // its Enter would write whenever the tab came back. The
                // request editor's are not the screen's.
                if !self.close_inputs_or_stop(false) {
                    return true;
                }
                // Leaving the screen mid-drag cancels it — there is no
                // list left to drop onto.
                self.finish_manage_drag(false);
                self.screen = Screen::Main;
                self.focus = self.prior_focus;
                // The Project tab's cursor is drawn only while it is on
                // screen; `OpenManage` hands it back.
                self.project_tab.focused = false;
                true
            }
            Action::VarEdit(op) => {
                let t = self.begin_op();
                let label = crate::undo::StepLabel::variable(op.subject());
                match self.apply_var_edit(&op) {
                    Ok(()) => self.record_project_step(t, label),
                    Err(msg) => {
                        self.toasts.push(msg, ToastKind::Error);
                        self.last_action_failed = true;
                    }
                }
                true
            }
            Action::PromptNewVar => {
                self.push_modal(Modal::Prompt {
                    title: "New variable".into(),
                    input: LineInput::new(""),
                    kind: PromptKind::NewVariable,
                    revealed: false,
                });
                true
            }
            Action::PromptNewSelector => {
                self.push_modal(Modal::Prompt {
                    title: "New selector".into(),
                    input: LineInput::new(""),
                    kind: PromptKind::NewSelector { shared: false, on_toggle: false },
                    revealed: false,
                });
                true
            }
            Action::PromptAddSelectorField { selector } => {
                self.push_modal(Modal::Prompt {
                    title: format!("Add field to {selector}"),
                    input: LineInput::new(""),
                    kind: PromptKind::AddSelectorField { selector },
                    revealed: false,
                });
                true
            }
            Action::AddSelectorField { selector, field } => {
                let current = self
                    .variables()
                    .selectors
                    .get(&selector)
                    .map(|g| g.fields.clone())
                    .unwrap_or_default();
                if current.iter().any(|m| m == &field) {
                    self.toasts.push(
                        format!("\"{field}\" is already a field of {selector}"),
                        ToastKind::Warning,
                    );
                    self.last_action_failed = true;
                    return true;
                }
                let mut fields = current;
                fields.push(field);
                self.apply(Action::VarStruct(VarStructOp::SetFields { selector, fields }));
                true
            }
            Action::RemoveSelectorField { selector, field } => {
                // Env files first: variables.toml's validation runs against
                // the active env, whose options must no longer carry the
                // field by the time the selector's field list changes.
                let Some(fields) =
                    self.variables().selectors.get(&selector).map(|g| g.fields.clone())
                else {
                    self.toasts.push(format!("no selector \"{selector}\""), ToastKind::Error);
                    return true;
                };
                let remaining: Vec<String> = fields.into_iter().filter(|f| f != &field).collect();
                let shared = self.selector_is_shared(&selector);
                // One cascade: the env-side strips and the declaration's
                // new field list are one undo step, as the file step they
                // replace was.
                let t = self.begin_op();
                let result = match self.project_mut() {
                    None => Err(NO_PROJECT.to_string()),
                    Some(p) => p
                        .cascade("edit selector fields", |p| {
                            if shared {
                                // Options live beside the declaration:
                                // strip the field from them and rewrite
                                // the list in one write.
                                return p.edit_variables(|doc| {
                                    let stripped = postui_core::varedit::strip_option_field(
                                        doc, &selector, &field,
                                    )?;
                                    postui_core::varedit::upsert_selector(
                                        &stripped, &selector, None, &remaining,
                                    )
                                });
                            }
                            for env in p.environments().to_vec() {
                                p.edit_env(&env, |doc| {
                                    postui_core::varedit::strip_option_field(doc, &selector, &field)
                                })?;
                            }
                            p.edit_variables(|doc| {
                                postui_core::varedit::upsert_selector(
                                    doc, &selector, None, &remaining,
                                )
                            })
                        })
                        .map_err(|e| e.to_string()),
                };
                match result {
                    Ok(()) => {
                        self.record_project_step(t, crate::undo::StepLabel::variable(&selector));
                        self.toasts.push(
                            format!("removed \"{field}\" from {selector}{}", self.undo_hint()),
                            ToastKind::Info,
                        );
                    }
                    Err(msg) => {
                        self.toasts.push(msg, ToastKind::Error);
                        self.last_action_failed = true;
                    }
                }
                true
            }
            Action::PromptRenameVar { from } => {
                // Finding 7: surface `scan_usage`'s count the same way
                // `DeleteVar` already does — renaming doesn't break
                // those requests (references keep the old name until
                // someone edits them), but the user should still know the
                // name isn't as free-standing as it looks.
                let usage = self.project().map(|p| p.scan_usage(&from)).unwrap_or_default();
                // The caveat is a note, not a heading: the title stays the
                // one line it always was, and the prompt sets this below
                // the field (see the `Modal::Prompt` painter).
                let note = (!usage.is_empty()).then(|| {
                    format!(
                        "Referenced by {} request{}: {}. References keep the old name.",
                        usage.len(),
                        if usage.len() == 1 { "" } else { "s" },
                        usage.join(", ")
                    )
                });
                self.push_modal(Modal::Prompt {
                    title: format!("Rename {from}"),
                    input: LineInput::new(&from),
                    kind: PromptKind::RenameVariable { from, note },
                    revealed: false,
                });
                true
            }
            Action::DuplicateVar { name } => {
                let t = self.begin_op();
                if let Err(msg) = self.apply_duplicate_var(&name) {
                    self.toasts.push(msg, ToastKind::Error);
                    self.last_action_failed = true;
                } else {
                    self.sync_varmanager();
                    self.record_project_step(t, crate::undo::StepLabel::variable(&name));
                }
                true
            }
            Action::DeleteVar { name } => {
                let usage = self.project().map(|p| p.scan_usage(&name)).unwrap_or_default();
                self.apply(Action::VarStruct(VarStructOp::Delete { name: name.clone() }));
                // The struct arm toasts the delete itself; the deleted
                // declaration leaving dangling references is worth its own
                // warning on top.
                if !self.variables().vars.contains_key(&name) && !usage.is_empty() {
                    self.toasts.push(
                        format!(
                            "\"{name}\" was referenced by {} request(s): {}",
                            usage.len(),
                            usage.join(", ")
                        ),
                        ToastKind::Warning,
                    );
                }
                true
            }
            Action::ToggleSecretVar { name } => {
                self.open_toggle_secret_confirm(name);
                true
            }
            Action::ToggleVarReveal => {
                let VmDetail::Var(name) = &self.varmanager.detail else {
                    return false;
                };
                let secret = self
                    .project()
                    .and_then(|p| p.variables().vars.get(name))
                    .is_some_and(|d| d.secret);
                if !secret {
                    return false;
                }
                self.varmanager.form.revealed = !self.varmanager.form.revealed;
                true
            }
            Action::PromptPromoteVar { name } => {
                // Finding 8: a secret already declared at `name` used to
                // fall through to `upsert_var` writing a `default`
                // alongside `secret = true` — `edit_variables` then
                // rejected the resulting `variables.toml` on re-parse
                // (`ModelError::SecretWithDefault`), surfacing as an
                // incidental parse-error toast instead of an intentional
                // refusal. Refuse up front instead with a message modal.
                if self.variables().vars.get(&name).is_some_and(|d| d.secret) {
                    self.push_modal(Modal::Message {
                        title: "Can't promote".into(),
                        body: format!(
                            "\"{name}\" is already declared as a secret; promoting a plain value onto it would either commit a secret to variables.toml or make the declaration invalid."
                        ),
                    });
                    return true;
                }
                let mut choices = vec![(
                    'd',
                    "Default value".to_string(),
                    vec![Action::VarStruct(VarStructOp::Promote {
                        name: name.clone(),
                        target: postui_core::varedit::PromoteTarget::Default,
                    })],
                )];
                if let Some(env) = self.active_env() {
                    choices.push((
                        'e',
                        format!("Env value ({})", self.env_name(env)),
                        vec![Action::VarStruct(VarStructOp::Promote {
                            name: name.clone(),
                            target: postui_core::varedit::PromoteTarget::Env,
                        })],
                    ));
                }
                choices.push(('c', "Cancel".to_string(), vec![]));
                self.push_modal(Modal::Confirm {
                    title: format!("Promote {name}"),
                    body: "Where should the value land?".into(),
                    choices,
                });
                true
            }
            Action::VarStruct(op) => {
                // The Manager's input closes before anything below reads
                // the declarations (`begin_op` would close it only after):
                // closing a renamed option's cell renames it, and a delete
                // of the old name must then read as already gone.
                self.close_manager_input();
                // Sampled before the mutation so the delete toasts below
                // stay quiet when the target was already gone (deleting a
                // missing entry is a no-op, not news).
                let existed = match &op {
                    VarStructOp::Delete { name } => self.variables().vars.contains_key(name),
                    VarStructOp::DeleteOption { env, selector, name } => {
                        self.options_of_for(env, selector).is_some_and(|o| o.contains_key(name))
                    }
                    _ => false,
                };
                // Read before the op: an option delete's env display, and
                // the label for every other op, so a delete never reads a
                // name after the file it names is gone.
                let label = match &op {
                    VarStructOp::Delete { name } => crate::undo::StepLabel::delete_variable(name),
                    VarStructOp::DeleteOption { name, env, .. } => {
                        crate::undo::StepLabel::delete_option(name, &self.env_name(env))
                    }
                    VarStructOp::Promote { .. } => {
                        self.open_request_label(crate::undo::StepLabel::variable(op.subject()))
                    }
                    _ => crate::undo::StepLabel::variable(op.subject()),
                };
                let t = self.begin_op();
                match self.apply_var_struct(&op) {
                    Ok(()) => {
                        // A rename carries the detail pane's selection over
                        // rather than emptying it: the user is still
                        // looking at the same declaration, under its new
                        // name (`sync` would otherwise drop it as gone).
                        if let VarStructOp::Rename { from, to } = &op {
                            let vm = &mut self.varmanager;
                            if vm.detail == VmDetail::Var(from.clone()) {
                                vm.detail = VmDetail::Var(to.clone());
                            } else if vm.detail == VmDetail::Group(from.clone()) {
                                vm.detail = VmDetail::Group(to.clone());
                            }
                        }
                        self.sync_varmanager();
                        // A fresh declaration becomes the selected row —
                        // the user's next action is almost always on it.
                        if let VarStructOp::NewVar { name, .. }
                        | VarStructOp::NewSelector { name, .. } = &op
                        {
                            let Self { project, varmanager, .. } = self;
                            if let Some(p) = project {
                                varmanager.select_name(p, name);
                            }
                        }
                        self.record_project_step(t, label);
                        // Deletes act without a confirm gate, so their
                        // toasts advertise the way back.
                        match &op {
                            _ if !existed => {}
                            VarStructOp::Delete { name } => self.toasts.push(
                                format!("Deleted \"{name}\"{}", self.undo_hint()),
                                ToastKind::Info,
                            ),
                            VarStructOp::DeleteOption { name, env, .. } => self.toasts.push(
                                format!(
                                    "Deleted option \"{name}\" in {}{}",
                                    self.env_name(env),
                                    self.undo_hint()
                                ),
                                ToastKind::Info,
                            ),
                            _ => {}
                        }
                    }
                    Err(msg) => {
                        self.toasts.push(msg, ToastKind::Error);
                        self.last_action_failed = true;
                    }
                }
                true
            }

            // -- Task 16: the selector options grid (spec §3.4) --
            Action::PromptGroupFields { selector } => {
                use crate::components::modal::FieldsEditorState;
                let current = self
                    .variables()
                    .selectors
                    .get(&selector)
                    .map(|g| g.fields.clone())
                    .unwrap_or_default();
                self.push_modal(Modal::FieldsEditor(FieldsEditorState::new(selector, &current)));
                true
            }
            Action::ApplyGroupFields { selector, slots } => {
                let t = self.begin_op();
                let label = crate::undo::StepLabel::variable(&selector);
                self.apply_group_fields(selector, slots);
                self.record_project_step(t, label);
                true
            }
            Action::StartOptionNameEdit { row } => {
                let VmDetail::Group(selector) = self.varmanager.detail.clone() else {
                    return false;
                };
                // As a new option: a shared selector's options need no
                // environment; anyone else's have nowhere to live without one.
                if self.active_env().is_none() && !self.selector_is_shared(&selector) {
                    return false;
                }
                // A grid that drew no cell (task #200) opens nothing, and
                // this still returns handled with no toast. The rename
                // verb's key and chip resolve to nothing then (`grid_verb`,
                // task #202); whatever else sends this opens nothing.
                self.vm_start_cell_edit(row, 0);
                true
            }
            Action::DeleteEntry { env, selector, name } => {
                self.apply(Action::VarStruct(VarStructOp::DeleteOption { env, selector, name }));
                true
            }
            Action::CopyOption { row } => {
                // A copy writes nothing — no file, no undo entry — so the
                // toast and the paste control arming are the whole of the
                // feedback that it happened.
                let copied = self.project().and_then(|p| self.varmanager.option_row(p, row));
                let Some(copied) = copied else {
                    return false;
                };
                self.toasts.push(format!("Copied option \"{}\"", copied.name), ToastKind::Info);
                self.varmanager.stash = Some(copied);
                true
            }
            Action::StartNewOptionEdit => {
                let crate::components::varmanager::VmDetail::Group(selector) =
                    self.varmanager.detail.clone()
                else {
                    return false;
                };
                // A shared selector's options need no environment; anyone
                // else's have nowhere to live without one.
                if self.active_env().is_none() && !self.selector_is_shared(&selector) {
                    self.toasts
                        .push(crate::components::varmanager::NO_ENV_HINT, ToastKind::Warning);
                    return true;
                }
                // The ghost row *is* the new-option affordance: put the
                // cursor in its name cell and start typing.
                let row =
                    postui_core::varmodel::options_of(self.variables(), self.env_data(), &selector)
                        .map_or(0, indexmap::IndexMap::len);
                // A grid that drew no cell (task #200) opens nothing, and
                // this still returns handled with no toast. The add verb's
                // key and chip resolve to nothing then (`grid_verb`, task
                // #202), and the `+ Option` button is not painted (task
                // #207); arrows' `o` and a command still send this, and
                // open nothing.
                self.vm_start_cell_edit(row, 0);
                true
            }

            // -- Task 17: in-context flows (spec §6) --
            Action::PickOption { selector, option } => {
                // In the environment active now (a shared selector's
                // selection ignores it).
                let env = self.active_env().map(str::to_string).unwrap_or_default();
                let toast = self.selection_toast(&selector, &option);
                self.apply(Action::VarEdit(VarEditOp::SelectOption { env, selector, option }));
                self.toasts.push(toast, ToastKind::Success);
                true
            }
            Action::OpenNewOptionInlinePrompt { owner } => {
                use crate::components::modal::{NEW_OPTION_FIELD, PromptField};
                // One input per selector field, so the option is whole
                // when it lands: a selector's fields are meant to be set
                // together. A one-field selector's input just reads
                // "Value". No description field: the quick-create flow
                // stays lean; a description can be added later through
                // the option's edit prompt in the Manager.
                let selector_fields = self
                    .variables()
                    .selectors
                    .get(&owner)
                    .map(|g| g.fields.clone())
                    .unwrap_or_default();
                let mut fields = vec![PromptField::text("key", "Name", "")];
                for field in &selector_fields {
                    let label = if selector_fields.len() == 1 { "Value" } else { field.as_str() };
                    fields.push(PromptField::text(
                        &format!("{NEW_OPTION_FIELD}{field}"),
                        label,
                        "",
                    ));
                }
                self.push_modal(Modal::MultiPrompt {
                    title: format!("Add option on {owner}"),
                    fields,
                    focus: 0,
                    kind: PromptKind::NewOptionInline { owner },
                });
                true
            }
            Action::OpenEditOptionPrompt { owner, key, description, values } => {
                use crate::components::modal::PromptField;
                let mut fields: Vec<PromptField> = values
                    .iter()
                    .map(|(k, v)| {
                        let label = if k == "value" { "Value" } else { k.as_str() };
                        PromptField::text(k, label, v)
                    })
                    .collect();
                fields.push(PromptField::text(
                    "description",
                    "Description",
                    description.as_deref().unwrap_or(""),
                ));
                self.push_modal(Modal::MultiPrompt {
                    title: format!("Edit {key} on {owner}"),
                    fields,
                    focus: 0,
                    kind: PromptKind::EditOption { owner, key },
                });
                true
            }
            Action::ConfirmNewOptionInline { owner, key, values, description } => {
                if key.is_empty() {
                    self.toasts.push("option name can't be empty", ToastKind::Error);
                    self.last_action_failed = true;
                    return true;
                }
                if key == postui_core::varmodel::OPTION_DESCRIPTION {
                    self.toasts.push(
                        format!(
                            "\"{key}\" is reserved for an option's own description and can't be used as an option name"
                        ),
                        ToastKind::Error,
                    );
                    self.last_action_failed = true;
                    return true;
                }
                // A shared selector's options don't live in an environment,
                // so it doesn't need one to be active.
                let shared = self.selector_is_shared(&owner);
                let env = match self.active_env().map(str::to_string) {
                    Some(env) => env,
                    None if shared => String::new(),
                    None => {
                        self.toasts.push(
                            "no active environment \u{2014} switch to one first",
                            ToastKind::Warning,
                        );
                        return true;
                    }
                };
                // An option has to supply every field of its selector or
                // `validate_env` rejects it: the prompt collects one value
                // per field, and any field it didn't know about (a caller
                // passing a partial map) starts empty for the Manager.
                let mut values = values;
                let fields = self
                    .variables()
                    .selectors
                    .get(&owner)
                    .map(|g| g.fields.clone())
                    .unwrap_or_default();
                for field in fields {
                    values.entry(field).or_default();
                }
                let t = self.begin_op();
                match self.apply_var_struct(&VarStructOp::NewOption {
                    env: env.clone(),
                    selector: owner.clone(),
                    name: key.clone(),
                    description,
                    values,
                }) {
                    Ok(()) => {
                        self.set_selection_for(&env, &owner, &key);
                        self.record_project_step(t, crate::undo::StepLabel::variable(&owner));
                        self.toasts.push(self.selection_toast(&owner, &key), ToastKind::Success);
                    }
                    // Core refuses a name the file already holds (a create,
                    // never an update), among its other refusals: failing
                    // the action re-opens the prompt with what was typed.
                    // The refusal comes after `begin_op`, as every core
                    // refusal does: the check reads the file the write
                    // reads, and an app pre-check would read the loaded
                    // options instead. The op's opening close only saves
                    // typing that was already due to land.
                    Err(msg) => {
                        self.toasts.push(msg, ToastKind::Error);
                        self.last_action_failed = true;
                    }
                }
                true
            }
            Action::ConfirmEditOption { owner, key, values, description } => {
                // An option belongs to exactly one environment, so the
                // edit always lands in the active env's file.
                let Some(env) = self.active_env().map(str::to_string) else {
                    self.toasts.push(
                        "no active environment \u{2014} switch to one first",
                        ToastKind::Warning,
                    );
                    return true;
                };
                let t = self.begin_op();
                let result = self.edit_env(&env, |doc| {
                    // The prompt maps a cleared Description field to `None`,
                    // which means "remove the stored description" here —
                    // `upsert_option`'s own `None` deliberately preserves
                    // one (the inline cell edits rely on that).
                    let doc = postui_core::varedit::upsert_option(
                        doc,
                        &owner,
                        &key,
                        description.as_deref(),
                        &values,
                    )?;
                    if description.is_some() {
                        return Ok(doc);
                    }
                    postui_core::varedit::remove_option_description(&doc, &owner, &key)
                });
                match result {
                    Ok(()) => {
                        self.record_project_step(t, crate::undo::StepLabel::variable(&owner));
                        self.toasts.push(format!("{key} updated"), ToastKind::Success);
                    }
                    Err(msg) => self.toasts.push(msg, ToastKind::Error),
                }
                true
            }
            Action::ExtractToVariable => {
                if self.focused_extract_text().is_none() {
                    return true;
                }
                use crate::components::modal::PromptField;
                self.push_modal(Modal::MultiPrompt {
                    title: "Extract to variable".into(),
                    fields: vec![
                        PromptField::text("name", "Name", ""),
                        PromptField::choice(
                            "destination",
                            "Destination",
                            &["Project default", "Active env value", "This request"],
                        ),
                    ],
                    focus: 0,
                    kind: PromptKind::ExtractVariable,
                });
                true
            }
            Action::ConfirmExtractVariable { name, destination } => {
                self.confirm_extract(name, destination, ExtractSource::FocusedField)
            }
            Action::ConfirmExtractSelection { name, destination, surface } => {
                self.confirm_extract(name, destination, ExtractSource::Selection(surface))
            }
            Action::ExtractSelection(surface) => {
                if self.selection_extract_text(surface).is_none() {
                    return true;
                }
                use crate::components::modal::PromptField;
                self.push_modal(Modal::MultiPrompt {
                    title: "Extract to variable".into(),
                    fields: vec![
                        PromptField::text("name", "Name", ""),
                        PromptField::choice(
                            "destination",
                            "Destination",
                            &["Project default", "Active env value", "This request"],
                        ),
                    ],
                    focus: 0,
                    kind: PromptKind::ExtractSelection(surface),
                });
                true
            }
            Action::ExtractToSelector => {
                if let Some(text) = self.focused_extract_text() {
                    self.open_extract_selector_prompt(&text, ExtractSource::FocusedField);
                }
                true
            }
            Action::ExtractSelectionToSelector(surface) => {
                if let Some(text) = self.selection_extract_text(surface) {
                    self.open_extract_selector_prompt(&text, ExtractSource::Selection(surface));
                }
                true
            }
            Action::ConfirmExtractToSelector { name, option, shared, source } => {
                self.confirm_extract_to_selector(name, option, shared, source)
            }
            Action::SwitchSpace(name) => {
                if name == self.active_space() {
                    return true;
                }
                self.apply_gated("switch", Action::ForceSwitchSpace(name))
            }
            Action::ForceSwitchSpace(name) => {
                if !self.spaces().contains(&name) {
                    self.toasts.push(format!("no space named {name:?}"), ToastKind::Warning);
                    return true;
                }
                // What the space was last left on, when that request still
                // exists; else its first visible request; else its first
                // request inside folders; else a scratch.
                let target = self
                    .project()
                    .and_then(|p| p.space_open_for(&name))
                    .filter(|s| self.request_exists(s))
                    .or_else(|| self.space_fallback_request(&name));
                let open = match target {
                    Some(slug) => crate::undo::Open::Request { slug, buffer: None },
                    None => crate::undo::Open::Scratch { buffer: None },
                };
                self.land(Landing {
                    space: Some(name),
                    open: Some(open),
                    cursor: Some(CursorAim::OnOpen),
                    ..Landing::default()
                });
                true
            }
            Action::JumpSpace(n) => {
                match n.checked_sub(1).and_then(|i| self.spaces().get(i)).cloned() {
                    Some(name) => self.apply(Action::SwitchSpace(name)),
                    None => true,
                }
            }
            Action::CycleSpace(delta) => {
                let spaces = self.spaces();
                if spaces.is_empty() {
                    return true;
                }
                let idx = spaces.iter().position(|s| *s == self.active_space()).unwrap_or(0) as i32;
                let next = (idx + delta).rem_euclid(spaces.len() as i32) as usize;
                let name = spaces[next].clone();
                self.apply(Action::SwitchSpace(name))
            }
            Action::OpenSpaceChooser => {
                self.apply(Action::ReloadProjectFiles);
                use crate::components::modal::{DropdownState, MenuItem};
                let mut items: Vec<MenuItem> = self
                    .spaces()
                    .iter()
                    .enumerate()
                    .map(|(i, slug)| {
                        MenuItem::new(
                            format!("{}  {}", i + 1, self.space_name(slug)),
                            Action::SwitchSpace(slug.clone()),
                        )
                    })
                    .collect();
                items.push(MenuItem::new("new space…", Action::OpenNewSpacePrompt));
                items.push(MenuItem::new(
                    "manage spaces…",
                    Action::OpenManage { tab: Some(crate::components::manage::ManageTab::Spaces) },
                ));
                let current = self.spaces().iter().position(|s| *s == self.active_space());
                let anchor = self
                    .hits
                    .rect_of(&Hit::HeaderSpace)
                    .unwrap_or_else(|| ratatui::layout::Rect::new(0, 0, 0, 0));
                self.push_modal(Modal::Dropdown(DropdownState {
                    anchor,
                    items,
                    selected: current.unwrap_or(0),
                    current,
                }));
                true
            }
            Action::PromptMoveRequestToSpace(slug) => {
                use crate::components::chooser::ChooserState;
                let own = postui_core::storage::space_of(&slug).map(str::to_string);
                let items = self.other_space_items(own.as_deref(), |space| {
                    Action::MoveRequestToSpace { slug: slug.clone(), space }
                });
                if items.is_empty() {
                    // A warning, not an Info note: the user pressed a key
                    // and nothing happened, so this answers "why didn't `M`
                    // work" — and it names the
                    // remedy, because "no other space" reads like a
                    // failure rather than a project with one space in it.
                    self.toasts.push(
                        "Only one space — create another to move requests",
                        ToastKind::Warning,
                    );
                    return true;
                }
                self.push_modal(Modal::Chooser(ChooserState::new("Move to space", items)));
                true
            }
            Action::PromptMoveAllRequests(from) => {
                use crate::components::chooser::ChooserState;
                let items = self.other_space_items(Some(&from), |to| Action::MoveAllRequests {
                    from: from.clone(),
                    to,
                });
                if items.is_empty() {
                    // The same warning as `m`: it names the remedy.
                    self.toasts.push(
                        "Only one space — create another to move requests",
                        ToastKind::Warning,
                    );
                    return true;
                }
                self.push_modal(Modal::Chooser(ChooserState::new("Move all requests to", items)));
                true
            }
            Action::OpenNewSpacePrompt => {
                if self.refuse_without_project() {
                    return true;
                }
                self.push_modal(Modal::Prompt {
                    title: "New space".into(),
                    input: crate::components::line_input::LineInput::new(""),
                    kind: PromptKind::NewSpace,
                    revealed: false,
                });
                true
            }
            Action::CreateSpace(name) => {
                if self.refuse_without_project() {
                    return true;
                }
                // The create lists `requests/` itself, so the project is
                // re-read first: a space directory made outside shows with
                // its requests before the create meets it (#274). This is
                // the reload Send runs, with its effects: when a file
                // changed outside, a Variable Manager input that refuses to
                // close is cancelled, and the create goes on as a Send does.
                self.apply(Action::ReloadProjectFiles);
                let t = self.begin_list_op(crate::components::manage::ManageTab::Spaces);
                let Some(p) = self.project.as_mut() else {
                    self.op_in_flight = false;
                    return true;
                };
                match p.create_space(&name) {
                    Ok(slug) => {
                        self.toasts.push(
                            format!("Created space {}", self.space_name(&slug)),
                            ToastKind::Success,
                        );
                        // Creating a space does not follow you into it,
                        // the way `ForceMoveRequestToSpace` does not follow
                        // the request it moves. The Spaces list's cursor
                        // lands on the new row (live or parked).
                        self.select_list_row(crate::components::manage::ManageTab::Spaces, &slug);
                        self.record_project_step(
                            t,
                            crate::undo::StepLabel::space(&self.space_name(&slug)),
                        );
                        true
                    }
                    Err(e) => {
                        self.toasts.push(format!("cannot create space: {e}"), ToastKind::Warning);
                        self.last_action_failed = true;
                        true
                    }
                }
            }
            Action::PromptRenameEnv(name) => {
                self.push_modal(Modal::Prompt {
                    title: "Rename environment".into(),
                    input: crate::components::line_input::LineInput::new(&self.env_name(&name)),
                    kind: PromptKind::RenameEnvironment { from: name },
                    revealed: false,
                });
                true
            }
            Action::RenameEnv { from, to } => {
                // `from` is a slug; `to` is the display name typed.
                if to.trim() == self.env_name(&from) {
                    return true;
                }
                // A list op: the rename moves the Environments list's own
                // cursor, live or parked, so both undo views record it
                // (spec 2026-10-27 N3, N8).
                let t = self.begin_list_op(crate::components::manage::ManageTab::Environments);
                let Some(p) = self.project.as_mut() else {
                    self.op_in_flight = false;
                    return true;
                };
                match p.rename_environment(&from, &to) {
                    Ok(to) => {
                        let envs = crate::components::manage::ManageTab::Environments;
                        self.manage.list_for_mut(envs).renamed(&from, &to);
                        if self.screen == Screen::Manage {
                            self.sync_varmanager();
                            // With its tab on screen, the list jumps onto
                            // the renamed environment, wherever it was.
                            if self.manage.tab == envs {
                                self.select_list_row(envs, &to);
                            }
                        }
                        self.toasts.push(
                            format!("Renamed environment to {}", self.env_name(&to)),
                            ToastKind::Success,
                        );
                        self.record_project_step(
                            t,
                            crate::undo::StepLabel::environment(&self.env_name(&to)),
                        );
                    }
                    Err(e) => {
                        self.toasts
                            .push(format!("cannot rename environment: {e}"), ToastKind::Warning);
                        self.last_action_failed = true;
                    }
                }
                true
            }
            Action::SetEnvTls { env, policy } => {
                let t = self.begin_op();
                let Some(p) = self.project.as_mut() else {
                    return true;
                };
                match p.set_env_tls(&env, policy) {
                    Ok(()) => {
                        self.record_project_step(
                            t,
                            crate::undo::StepLabel::environment(&self.env_name(&env)),
                        );
                        let name = self.env_name(&env);
                        let msg = match policy {
                            Some(postui_core::project::TlsPolicy::Verify) => {
                                format!("{name} forces TLS verification")
                            }
                            Some(postui_core::project::TlsPolicy::Insecure) => {
                                format!("{name} skips TLS verification")
                            }
                            None => format!("{name} leaves TLS verification to each request"),
                        };
                        self.toasts.push(msg, ToastKind::Info);
                    }
                    Err(e) => {
                        self.toasts
                            .push(format!("cannot save TLS setting: {e}"), ToastKind::Warning);
                        self.last_action_failed = true;
                    }
                }
                true
            }
            Action::DeleteEnv(name) => {
                // The last environment stays: the app has no "no
                // environment" state to fall back to, only a default env.
                if self.environments().len() <= 1 {
                    self.toasts.push(
                        "a project keeps at least one environment — rename it instead",
                        ToastKind::Warning,
                    );
                    return true;
                }
                // No confirm (rule 2): a delete is undoable, and the undo
                // hint in the toast is the way back. The dialog's warning
                // about values and secrets moves into that toast.
                self.apply(Action::ForceDeleteEnv(name))
            }
            Action::ForceDeleteEnv(name) => {
                let display = self.env_name(&name);
                let envs = crate::components::manage::ManageTab::Environments;
                let t = self.begin_list_op(envs);
                // Named before the delete, which re-reads the list from
                // disk: the cursor's neighbour (spec 2026-10-27 N7).
                let next = self.list_neighbour(envs, &name);
                let Some(p) = self.project.as_mut() else {
                    self.op_in_flight = false;
                    return true;
                };
                // Core drops the table, the secrets and the selections,
                // and falls through to the first remaining environment.
                match p.delete_environment(&name) {
                    Ok(()) => {
                        self.toasts.push(
                            format!(
                                "Deleted environment {display}: its values and secrets went with it{}",
                                self.undo_hint()
                            ),
                            ToastKind::Info,
                        );
                        if self.screen == Screen::Manage {
                            self.sync_varmanager();
                        }
                        self.manage.list_for_mut(envs).removed(&name, next);
                        self.record_project_step(t, crate::undo::StepLabel::delete_env(&display));
                    }
                    Err(e) => {
                        self.toasts
                            .push(format!("cannot delete environment: {e}"), ToastKind::Error);
                        self.last_action_failed = true;
                    }
                }
                true
            }
            Action::PromptRenameSpace(name) => {
                self.push_modal(Modal::Prompt {
                    title: "Rename space".into(),
                    input: crate::components::line_input::LineInput::new(&self.space_name(&name)),
                    kind: PromptKind::RenameSpace { from: name },
                    revealed: false,
                });
                true
            }
            Action::RenameSpace { from, to } => {
                // `from` is a slug; `to` is the display name typed.
                if to.trim() == self.space_name(&from) {
                    return true;
                }
                let cursor = self.sidebar.selected_key();
                // A list op: the rename moves the Spaces list's own cursor,
                // live or parked, so both undo views record it (spec
                // 2026-10-27 N3, N8).
                let spaces = crate::components::manage::ManageTab::Spaces;
                let t = self.begin_list_op(spaces);
                let Some(p) = self.project.as_mut() else {
                    self.op_in_flight = false;
                    return true;
                };
                match p.rename_space(&from, &to) {
                    Ok(to) => {
                        self.manage.list_for_mut(spaces).renamed(&from, &to);
                        self.follow_space(&from, &to);
                        let from_prefix = format!("{from}/");
                        let rekey = |s: &str| {
                            s.strip_prefix(&from_prefix).map(|rest| format!("{to}/{rest}"))
                        };
                        if let Some(new_slug) = self.editor.slug.as_deref().and_then(rekey) {
                            let old = self.editor.slug.replace(new_slug);
                            // The body's engine state follows (amendment C2).
                            self.vim_body_moved(old.as_deref());
                            if let Some(shadow) = self.shadow.as_mut() {
                                shadow.slug = self.editor.slug.clone();
                            }
                        }
                        // Renaming the active space keeps the cursor on the
                        // same row, re-prefixed, folder or request (§4.5);
                        // the rows of any other space are untouched.
                        let aim = cursor.and_then(|key| match key {
                            RowKey::Folder(path) => rekey(&path).map(RowKey::Folder),
                            RowKey::Request(slug) => rekey(&slug).map(RowKey::Request),
                        });
                        self.land(Landing { cursor: aim.map(CursorAim::On), ..Landing::default() });
                        self.toasts.push(
                            format!("Renamed space to {}", self.space_name(&to)),
                            ToastKind::Success,
                        );
                        if self.screen == Screen::Manage {
                            self.sync_varmanager();
                            // With its tab on screen, the list jumps onto
                            // the renamed space, wherever it was.
                            if self.manage.tab == spaces {
                                self.select_list_row(spaces, &to);
                            }
                        }
                        self.record_project_step(
                            t,
                            crate::undo::StepLabel::space(&self.space_name(&to)),
                        );
                    }
                    Err(e) => {
                        self.toasts.push(format!("cannot rename space: {e}"), ToastKind::Warning);
                        self.last_action_failed = true;
                    }
                }
                true
            }
            Action::DeleteSpace(name) => {
                // No unsaved-changes gate (OQ4): the step carries the open
                // request's unsaved buffer, and undo brings it back.
                self.apply(Action::ForceDeleteSpace(name))
            }
            Action::ForceDeleteSpace(name) => {
                if self.spaces().len() <= 1 {
                    self.toasts.push("cannot delete the last space", ToastKind::Warning);
                    return true;
                }
                // The delete goes first, so the entry records local state
                // as it was *before* anything moved — the space still
                // active with its request open, which is where an undo
                // has to land the user. Core falls the active space back
                // to the first remaining one and clears the open request;
                // the view follows below. (Nothing to switch back on
                // failure: the transaction is atomic.)
                let was_active = self.active_space() == name;
                let display = self.space_name(&name);
                // Sampled before the delete: afterwards the space has no
                // rows to count. The count the dialog used to warn about
                // lives in the toast now, next to the undo hint.
                let count = self.sidebar.space_counts().get(&name).copied().unwrap_or(0);
                // Deleting the active space lands on another space's request
                // (whatever was open, a scratch too), and deleting the open
                // request's space takes it: either replaces the editor, so
                // an open cell commits first (spec 2026-10-19 R5).
                if was_active || self.open_in_space(&name) {
                    self.commit_table_edit();
                }
                let spaces = crate::components::manage::ManageTab::Spaces;
                let t = self.begin_list_op(spaces);
                // Named before the delete, which re-reads the list from
                // disk: the cursor's neighbour (spec 2026-10-27 N7).
                let next = self.list_neighbour(spaces, &name);
                let Some(p) = self.project.as_mut() else {
                    self.op_in_flight = false;
                    return true;
                };
                match p.delete_space(&name) {
                    Ok(()) => {
                        let undo = self.undo_hint();
                        let msg = if count > 0 {
                            let noun = if count == 1 { "request" } else { "requests" };
                            format!("Deleted space {display} and its {count} {noun}{undo}")
                        } else {
                            format!("Deleted space {display}{undo}")
                        };
                        self.toasts.push(msg, ToastKind::Info);
                        if was_active {
                            self.follow_active_space();
                        } else {
                            self.land(Landing::default());
                        }
                        self.manage.list_for_mut(spaces).removed(&name, next);
                        self.record_project_step(t, crate::undo::StepLabel::delete_space(&display));
                    }
                    Err(e) => {
                        self.toasts.push(format!("cannot delete space: {e}"), ToastKind::Error);
                        self.last_action_failed = true;
                    }
                }
                true
            }
            Action::MoveSpace { name, delta } => {
                // As `CreateSpace`: re-read first (#274). The move is one
                // step from the named row, so it runs over the rows the
                // re-read shows.
                self.apply(Action::ReloadProjectFiles);
                let t = self.begin_op();
                let Some(p) = self.project.as_mut() else {
                    return true;
                };
                match p.move_space(&name, delta) {
                    Ok(_) => {
                        // The Spaces list on screen lands on the space that
                        // just moved and scrolls it into view, so a row
                        // moved past the edge of the list stays in sight.
                        let spaces = crate::components::manage::ManageTab::Spaces;
                        if self.screen == Screen::Manage && self.manage.tab == spaces {
                            self.select_list_row(spaces, &name);
                        }
                        // A burst merges in core: the journal's top id
                        // stays the same, so nothing is re-recorded and
                        // the whole burst stays one undo step.
                        self.record_project_step(
                            t,
                            crate::undo::StepLabel::reorder(format!(
                                "space {}",
                                self.space_name(&name)
                            )),
                        );
                    }
                    Err(e) => {
                        self.toasts.push(format!("cannot move space: {e}"), ToastKind::Warning);
                    }
                }
                true
            }
            Action::MoveEnv { name, delta } => {
                // No re-read first, unlike `MoveSpace`: core moves the row
                // in the order `project.toml` holds at the write (#284).
                let t = self.begin_op();
                let Some(p) = self.project.as_mut() else {
                    return true;
                };
                match p.move_environment(&name, delta) {
                    Ok(_) => {
                        // As `MoveSpace`: the list lands on the moved
                        // environment and scrolls it into view.
                        let envs = crate::components::manage::ManageTab::Environments;
                        if self.screen == Screen::Manage && self.manage.tab == envs {
                            self.select_list_row(envs, &name);
                        }
                        // A burst merges in core: the journal's top id
                        // stays the same, so nothing is re-recorded and
                        // the whole burst stays one undo step.
                        self.record_project_step(
                            t,
                            crate::undo::StepLabel::reorder(format!(
                                "environment {}",
                                self.env_name(&name)
                            )),
                        );
                    }
                    Err(e) => {
                        self.toasts
                            .push(format!("cannot move environment: {e}"), ToastKind::Warning);
                    }
                }
                true
            }
            Action::MoveRequest { slug, delta } => {
                self.move_sidebar_row(RowKey::Request(slug), delta);
                true
            }
            Action::MoveFolder { path, delta } => {
                self.move_sidebar_row(RowKey::Folder(path), delta);
                true
            }
            Action::MoveAllRequests { from, to } => {
                if from == to {
                    self.toasts.push(format!("already in {to}"), ToastKind::Warning);
                    self.last_action_failed = true;
                    return true;
                }
                if !self.spaces().contains(&to) {
                    self.toasts.push(format!("no space named {to:?}"), ToastKind::Warning);
                    self.last_action_failed = true;
                    return true;
                }
                // The open request follows the move, and following it
                // reloads the editor from disk — so unsaved edits to a
                // request living in `from` are gated exactly like a space
                // switch.
                let gated = self.open_in_space(&from);
                let force = Action::ForceMoveAllRequests { from, to };
                if gated { self.apply_gated("move", force) } else { self.apply(force) }
            }
            Action::ForceMoveAllRequests { from, to } => {
                let open = self.editor.slug.clone();
                let t = self.begin_op();
                let Some(p) = self.project.as_mut() else {
                    return true;
                };
                // One entry for the whole move; the batch is pre-flighted,
                // so a refusal has moved nothing.
                let (moved, left_behind) = match p.move_all_requests(&from, &to) {
                    Ok(result) => result,
                    Err(e) => {
                        self.toasts.push(format!("could not move requests: {e}"), ToastKind::Error);
                        self.last_action_failed = true;
                        return true;
                    }
                };
                self.toasts
                    .push(format!("Moved {} request(s) to {to}", moved.len()), ToastKind::Success);
                for w in left_behind {
                    self.toasts.push(w, ToastKind::Warning);
                }
                for (old, new) in &moved {
                    self.follow_slug(Some(old), new);
                }
                let follow = open.and_then(|open| {
                    moved.iter().find(|(old, _)| *old == open).map(|(_, new)| new.clone())
                });
                // The open request follows the move into its new space.
                self.land(Landing {
                    open: follow.map(|slug| Open::Request { slug, buffer: None }),
                    ..Landing::default()
                });
                self.record_project_step(
                    t,
                    crate::undo::StepLabel::moved_all(moved.len(), self.space_name(&to)),
                );
                true
            }
        }
    }

    /// A variable command (the picker, an extract) run with the editor's
    /// caret in an input that takes no variables, the Checks tab's fields
    /// and checks ([`Editor::caret_takes_vars`], the one question): it is
    /// refused here with a toast. `true` when it was.
    fn refuse_vars_here(&mut self) -> bool {
        let takes = self.screen != Screen::Main
            || self.focus != PaneId::Editor
            || self.editor.caret_takes_vars();
        if !takes {
            let noun = self.editor.active_tab.table_spec().map_or("row", |spec| spec.noun);
            self.toasts.push(format!("a {noun} takes no variables"), ToastKind::Warning);
            self.last_action_failed = true;
        }
        !takes
    }

    /// The `(text, cursor)` of whichever plain text field currently holds
    /// the caret — the URL line or a table cell under edit — for
    /// cursor-on-token detection (spec §6's first picker context). `None`
    /// when focus is elsewhere (a different pane, the Body tab's edtui
    /// buffer, or a table row that's selected but not under edit).
    fn focused_field_text(&self) -> Option<(&str, usize)> {
        if self.focus != PaneId::Editor {
            return None;
        }
        if self.editor.url_open() {
            return Some((self.editor.url.text(), self.editor.url.cursor()));
        }
        if self.editor.sub_focus == SubFocus::Content
            && let Some(edit) = &self.editor.table.editing
        {
            return Some((edit.input.text(), edit.input.cursor()));
        }
        None
    }

    /// Whether `cursor` (a char index into `text`) sits on a `{{name}}`
    /// token whose name is a selector field in the active env
    /// (spec §6's cursor-on-token rule) — and if so, the `(name, selector)`
    /// pair `PickerMode::SelectOption` wants: `name` is the token's own
    /// name and `selector` is the owning selector's. `None` when the cursor
    /// isn't on a token, or the token's name isn't a selector field (a
    /// simple/secret/undeclared name — `ctrl+v` there falls back to
    /// ordinary `Insert` autocomplete).
    fn selection_picker_target(
        ctx: &Project,
        text: &str,
        cursor: usize,
    ) -> Option<(String, String)> {
        let byte_off = text.char_indices().nth(cursor).map(|(b, _)| b).unwrap_or(text.len());
        let token = postui_core::vars::find_tokens(text)
            .into_iter()
            .find(|t| byte_off >= t.start && byte_off <= t.end)?;
        use postui_core::varmodel::VarMeta;
        match ctx.resolved().meta.get(&token.name) {
            Some(VarMeta::SelectorMember { selector, .. }) => Some((token.name, selector.clone())),
            Some(VarMeta::NeedsSelection) => {
                let selector = ctx
                    .variables()
                    .selectors
                    .iter()
                    .find(|(_, g)| g.fields.contains(&token.name))
                    .map(|(n, _)| n.clone())?;
                Some((token.name, selector))
            }
            _ => None,
        }
    }

    /// The text an extract-from-focused-field gesture (palette / row menu)
    /// would take, or `None` after toasting why there is none: the body
    /// (not supported yet), no focused field, or an empty one. As a side
    /// effect, promotes a merely-selected table row to a live Value-cell
    /// edit, which is what `focused_field_text` needs — the row menu only
    /// ever *selects* a row (see `context_menu_for`).
    fn focused_extract_text(&mut self) -> Option<String> {
        if self.refuse_vars_here() {
            return None;
        }
        if self.focus == PaneId::Editor
            && self.editor.active_tab == EditorTab::Body
            && self.editor.sub_focus == SubFocus::Content
        {
            self.toasts.push("extract isn't available in the body yet", ToastKind::Warning);
            return None;
        }
        if self.focus == PaneId::Editor
            && self.editor.sub_focus == SubFocus::Content
            && self.editor.table.editing.is_none()
            && let Some(Stop::Row(row)) = self.editor.table.selected()
            && row < self.editor.table_len()
        {
            self.editor.click_table_cell(row, crate::components::table_editor::Col::Value);
        }
        let Some(text) = self.focused_field_text().map(|(t, _)| t.to_string()) else {
            self.toasts.push("focus a text field first", ToastKind::Warning);
            return None;
        };
        if text.trim().is_empty() {
            self.toasts.push("nothing to extract \u{2014} the field is empty", ToastKind::Warning);
            return None;
        }
        Some(text)
    }

    /// `surface`'s selected text for an extract, or `None` after toasting
    /// that nothing (or only whitespace) is selected there.
    fn selection_extract_text(&mut self, surface: crate::action::TextSurface) -> Option<String> {
        let Some(text) = self.selection_text_of(surface) else {
            self.toasts.push("select some text first", ToastKind::Warning);
            return None;
        };
        if text.trim().is_empty() {
            self.toasts
                .push("nothing to extract \u{2014} the selection is blank", ToastKind::Warning);
            return None;
        }
        Some(text)
    }

    /// The "Extract to selector" prompt: selector name, option name (seeded
    /// from the value when it reads as a name — see `option_name_seed`),
    /// and whether the selector's options are per-environment or shared.
    fn open_extract_selector_prompt(&mut self, text: &str, source: ExtractSource) {
        use crate::components::modal::PromptField;
        self.push_modal(Modal::MultiPrompt {
            title: "Extract to selector".into(),
            fields: vec![
                PromptField::text("name", "Name", ""),
                PromptField::text("option", "Option", &option_name_seed(text)),
                PromptField::choice("scope", "Options", &["Per environment", "Shared"]),
            ],
            focus: 0,
            kind: PromptKind::ExtractSelector(source),
        });
    }

    /// `Action::ConfirmExtractToSelector`: creates selector `name` with
    /// the one field `name`, adds `option` holding the extracted text in
    /// the active environment (or the shared options), selects it there,
    /// and rewrites the source text to `{{name}}`. Every name check runs
    /// before the first write, so a refusal leaves both files untouched;
    /// the two writes plus the selection are one undo step.
    fn confirm_extract_to_selector(
        &mut self,
        name: String,
        option: String,
        shared: bool,
        source: ExtractSource,
    ) -> bool {
        if !postui_core::vars::is_valid_var_name(&name) {
            self.toasts.push(format!("\"{name}\" is not a valid selector name"), ToastKind::Error);
            self.last_action_failed = true;
            return true;
        }
        if name_taken(self.variables(), &name) {
            self.toasts.push(format!("\"{name}\" already exists"), ToastKind::Error);
            self.last_action_failed = true;
            return true;
        }
        let option = option.trim().to_string();
        if option.is_empty() {
            self.toasts.push("give the option a name", ToastKind::Warning);
            self.last_action_failed = true;
            return true;
        }
        let text = match source {
            ExtractSource::FocusedField => self.focused_field_text().map(|(t, _)| t.to_string()),
            ExtractSource::Selection(surface) => self.selection_text_of(surface),
        };
        let Some(text) = text else {
            let msg = match source {
                ExtractSource::FocusedField => "focus a text field first",
                ExtractSource::Selection(_) => "select some text first",
            };
            self.toasts.push(msg, ToastKind::Warning);
            return true;
        };
        // A per-environment selector's option needs an environment file to
        // land in; a shared one writes variables.toml whatever is active,
        // and its selection is global too.
        let env = match self.active_env().map(str::to_string) {
            Some(env) => env,
            None if shared => String::new(),
            None => {
                self.toasts.push("no active environment", ToastKind::Warning);
                return true;
            }
        };
        // The declaration and its first option are one gesture: core runs
        // both under one journal entry, so one undo peels the whole
        // extraction (and a failed second half rolls the first back).
        use postui_core::project::VarEdit as E;
        let declare = E::NewSelector { name: name.clone(), fields: vec![name.clone()], shared };
        let mut values = indexmap::IndexMap::new();
        values.insert(name.clone(), text.clone());
        let add_option = E::NewOption {
            env: env.clone(),
            selector: name.clone(),
            name: option.clone(),
            description: None,
            values,
        };
        let t = self.begin_op();
        let result = match self.project_mut() {
            None => Err(NO_PROJECT.to_string()),
            Some(p) => p
                .cascade("extract variable", |p| {
                    p.apply_var_edit(&declare)?;
                    p.apply_var_edit(&add_option)
                })
                .map_err(|e| e.to_string()),
        };
        match result {
            Ok(()) => {
                self.set_selection_for(&env, &name, &option);
                self.sync_varmanager();
                // Recorded before the token replacement: the step's views
                // then carry no buffer, and the replacement is the next
                // `capture_undo`'s own editor step. Recorded after it, the
                // step's `after` would hold the token edit, and undoing it
                // (once the token step is undone and the file saved) would
                // reload the request over the unsaved original.
                self.record_project_step(
                    t,
                    self.open_request_label(crate::undo::StepLabel::variable(&name)),
                );
                match source {
                    ExtractSource::FocusedField => self.replace_focused_field_with_token(&name),
                    ExtractSource::Selection(surface) => {
                        self.replace_selection_with_token(surface, &name);
                    }
                }
                self.toasts.push(format!("extracted to {{{{{name}}}}}"), ToastKind::Success);
            }
            Err(msg) => {
                // A failed option write rolls the declaration back with
                // it, so there is nothing to undo — but the Manager still
                // re-reads, as it did when the half-write stood.
                self.sync_varmanager();
                self.record_project_step(
                    t,
                    self.open_request_label(crate::undo::StepLabel::variable(&name)),
                );
                self.toasts.push(msg, ToastKind::Error);
                self.last_action_failed = true;
            }
        }
        true
    }

    /// The shared tail of `Action::ConfirmExtractVariable` and
    /// `Action::ConfirmExtractSelection`: validates `name`, reads the value
    /// from `source`, writes it at `destination` (with the per-destination
    /// collision guards), then swaps the origin text for `{{name}}` —
    /// the whole field for `FocusedField`, just the selected range for
    /// `Selection` (nothing at all on the read-only response).
    fn confirm_extract(
        &mut self,
        name: String,
        destination: crate::action::ExtractDestination,
        source: ExtractSource,
    ) -> bool {
        if !postui_core::vars::is_valid_var_name(&name) {
            self.toasts.push(format!("\"{name}\" is not a valid variable name"), ToastKind::Error);
            self.last_action_failed = true;
            return true;
        }
        let text = match source {
            ExtractSource::FocusedField => self.focused_field_text().map(|(t, _)| t.to_string()),
            ExtractSource::Selection(surface) => self.selection_text_of(surface),
        };
        let Some(text) = text else {
            let msg = match source {
                ExtractSource::FocusedField => "focus a text field first",
                ExtractSource::Selection(_) => "select some text first",
            };
            self.toasts.push(msg, ToastKind::Warning);
            return true;
        };
        use crate::action::ExtractDestination;
        // A `Request` destination journals nothing (its save below is not
        // an undo step), so it begins no op either: `begin_op` would
        // close the open field session as its own step, and the typing
        // plus the token replacement are meant to peel off as one.
        let wrote_to_request = matches!(destination, ExtractDestination::Request);
        let t = (!wrote_to_request).then(|| self.begin_op());
        let write_result: Result<(), String> = match destination {
            ExtractDestination::ProjectDefault => {
                if self.variables().vars.contains_key(&name)
                    || self.variables().selectors.contains_key(&name)
                {
                    Err(format!("\"{name}\" already exists"))
                } else {
                    self.edit_variables(|doc| {
                        postui_core::varedit::upsert_var(doc, &name, None, Some(&text))
                    })
                }
            }
            ExtractDestination::ActiveEnv => {
                let Some(env) = self.active_env().map(str::to_string) else {
                    self.toasts.push("no active environment", ToastKind::Warning);
                    return true;
                };
                // Same namespace-collision guard as `ProjectDefault`
                // (a selector of this name would otherwise sit
                // alongside a same-named plain variable), plus the
                // one `validate_env` would reject outright if we
                // wrote a flat env value anyway: a secret variable
                // (env values for secrets are forbidden —
                // `ModelError::EnvValueForSecret`). Catching it
                // here — rather than letting `edit_env` fail after
                // the fact — keeps the refusal a clean toast
                // instead of a write attempt against a doc that
                // `validate_env` would then reject.
                if self.variables().selectors.contains_key(&name) {
                    self.toasts.push(format!("\"{name}\" already exists"), ToastKind::Error);
                    self.last_action_failed = true;
                    return true;
                }
                if self.variables().vars.get(&name).is_some_and(|d| d.secret) {
                    self.toasts.push(
                        format!(
                            "\"{name}\" is a secret variable \u{2014} can't set a plain env value for it"
                        ),
                        ToastKind::Error,
                    );
                    self.last_action_failed = true;
                    return true;
                }
                // The declaration (when the name is new) and the env value
                // are one gesture: core runs both under one journal entry,
                // so one undo peels the whole extraction. A failure of the
                // declaration half keeps its own toast-and-stop, exactly
                // as when it was a separate write.
                let declare = !self.variables().vars.contains_key(&name);
                let mut declare_failed = false;
                let result = match self.project_mut() {
                    None => Err(NO_PROJECT.to_string()),
                    Some(p) => p
                        .cascade("extract variable", |p| {
                            if declare {
                                p.edit_variables(|doc| {
                                    postui_core::varedit::upsert_var(doc, &name, None, None)
                                })
                                .inspect_err(|_| declare_failed = true)?;
                            }
                            p.edit_env(&env, |doc| {
                                postui_core::varedit::set_env_value(doc, &name, Some(&text))
                            })
                        })
                        .map_err(|e| e.to_string()),
                };
                if let Err(msg) = result {
                    if declare_failed {
                        self.toasts.push(msg, ToastKind::Error);
                        self.last_action_failed = true;
                        return true;
                    }
                    Err(msg)
                } else {
                    Ok(())
                }
            }
            ExtractDestination::Request => {
                // The variable goes into the map an open Vars cell edits,
                // and the cell names its row by index (see
                // `debug_assert_no_open_vars_cell`). When the cell is not
                // the source (a response, URL or body selection), nothing
                // lands in it, so it commits now, as its own step, the way
                // the value dialog commits it (#151, #203): before the
                // name check, which then sees a key typed there. When it
                // is the source, it stays open until the token lands in
                // it (spec 2026-10-19 R6), and the write waits (below).
                // `from_cell` asks what the token replacement below asks:
                // a focused field is the URL while it is open, and the
                // cell otherwise.
                //
                // A refusal below therefore finds the cell already
                // committed, and it stays closed with its typing kept as
                // one undoable step, as Cancel leaves it at a dirty gate
                // (R4); the commit is the one Enter or a click away makes.
                // Checking first would leave it open, but would miss a key
                // typed there that is this name, and the insert would then
                // overwrite that row. The refusals before this arm (an
                // invalid name, no selection) read nothing of the map, so
                // they leave the cell open.
                let from_cell = match source {
                    ExtractSource::FocusedField => !self.editor.url_open(),
                    ExtractSource::Selection(surface) => {
                        surface == crate::action::TextSurface::TableCell
                    }
                };
                if !from_cell {
                    self.commit_open_vars_cell();
                }
                // No structural-file hazard here — `[variables]`
                // options are a separate resolution layer (spec §2)
                // with no `validate_env`-style cross-checks — but an
                // existing option of the same name would otherwise be
                // silently clobbered, same as `ProjectDefault`'s
                // "already exists" refusal.
                if self.editor.variables.contains_key(&name) {
                    self.toasts.push(
                        format!("\"{name}\" already exists in this request's variables"),
                        ToastKind::Error,
                    );
                    self.last_action_failed = true;
                    return true;
                }
                // The write itself waits for the token (below). This
                // check still holds then: the token's commit can only
                // write a key holding `{{name}}`, never `name` itself.
                Ok(())
            }
        };
        match write_result {
            Ok(()) => {
                // The var-file half of the gesture (ProjectDefault/
                // ActiveEnv write variables.toml/an env file; a
                // Request destination touches neither, so this is a
                // no-op there). The editor-side half (the token
                // replacement, and a Request destination's
                // `[variables]` insert below) is captured by the next
                // `capture_undo` as an EditorDelta. For a var file, undo
                // peels the token replacement, then the declaration; the
                // step is recorded before the replacement, so its views
                // carry no buffer (see `confirm_extract_to_selector`). A
                // `Request` destination journals nothing, and its save
                // below is not an undo step: the token and the insert are
                // its one step.
                if let Some(t) = t {
                    self.record_project_step(
                        t,
                        self.open_request_label(crate::undo::StepLabel::variable(&name)),
                    );
                }
                match source {
                    ExtractSource::FocusedField => self.replace_focused_field_with_token(&name),
                    ExtractSource::Selection(surface) => {
                        self.replace_selection_with_token(surface, &name);
                    }
                }
                if wrote_to_request {
                    // A `Request` destination writes its variable only
                    // now, after the token has landed in the field and an
                    // open cell has committed (#152). On the Vars tab the
                    // cell edits this same map and names its row by index,
                    // and "+ Add" is the index one past the rows: the very
                    // index an insert takes. Written while the cell was
                    // open, the new variable became the cell's row, and the
                    // token renamed it away. The cell still holds the
                    // typing until the token lands in it (spec 2026-10-19
                    // R6), and the two writes are one editor step. Any
                    // other source committed an open Vars cell before the
                    // name check (above), so none is open here.
                    self.debug_assert_no_open_vars_cell();
                    self.editor.variables.insert(
                        name.clone(),
                        postui_core::model::Entry { value: text, enabled: true },
                    );
                    // Finding 2, same ruling as promote: the write only
                    // exists so far in the dirty editor buffer (both the
                    // new `[variables]` option and the field text
                    // `replace_focused_field_with_token` just committed)
                    // — save it synchronously rather than leaving it
                    // save-on-demand, so "extract to request, then quit"
                    // can't lose it. Nothing has been committed through
                    // core on this arm (a `Request` destination touches no
                    // var file), so unlike promote this save can afford to
                    // ask: it goes through the ordinary checked save, whose
                    // confirm carries the same Overwrite / Reload / Cancel
                    // choice ctrl+s offers.
                    if self.editor.slug.is_some() {
                        // Cleared first so the flag read below is this
                        // save's own answer. `save_request_checked` sets
                        // it both when the write failed and when it only
                        // raised the drift confirm — in either case the
                        // file has not been written, so the extract must
                        // not claim it was. The confirm (or the error
                        // toast) is the feedback; a success toast on top
                        // of it would be a lie.
                        self.last_action_failed = false;
                        self.save_request_checked(None, false);
                        if self.last_action_failed {
                            return true;
                        }
                    } else if let Err(e) = self.save_open_request() {
                        self.toasts.push(
                            format!(
                                "extracted to {{{{{name}}}}} but {e} \u{2014} save the request manually"
                            ),
                            ToastKind::Error,
                        );
                        return true;
                    }
                }
                self.toasts.push(format!("extracted to {{{{{name}}}}}"), ToastKind::Success);
            }
            Err(msg) => self.toasts.push(msg, ToastKind::Error),
        }
        true
    }

    /// `Action::ConfirmExtractVariable`'s tail: replaces whichever field
    /// `focused_field_text` found (unchanged since the extract flow opened
    /// — modals capture all input) with `{{name}}`. For the URL, that's a
    /// direct field replacement (already "dirty" the instant it differs
    /// from the saved snapshot); for a table cell under edit, the new text
    /// is committed as Enter commits it ([`Self::commit_table_cell`]) so it
    /// lands in the map (not left as a pending, uncommitted edit) and rides
    /// the same dirty/save path as any other row commit.
    fn replace_focused_field_with_token(&mut self, name: &str) {
        let token = format!("{{{{{name}}}}}");
        if self.editor.url_open() {
            self.editor.url = LineInput::new(&token);
            return;
        }
        if let Some(edit) = self.editor.table.editing.as_mut() {
            edit.input = LineInput::new(&token);
        } else {
            return;
        }
        self.commit_table_cell();
    }

    /// Replaces `surface`'s live selection with `{{name}}`, keeping the
    /// rest of the text: the line inputs and the body all take it through
    /// their paste path (which replaces a selection); a table cell is then
    /// committed as Enter commits it, exactly like
    /// [`Self::replace_focused_field_with_token`]. The response is
    /// read-only — nothing to replace.
    fn replace_selection_with_token(&mut self, surface: crate::action::TextSurface, name: &str) {
        use crate::action::TextSurface;
        let token = format!("{{{{{name}}}}}");
        match surface {
            TextSurface::Url => self.editor.url.paste(&token),
            TextSurface::Body => {
                self.editor.paste_body(&token);
            }
            TextSurface::TableCell => {
                if let Some(edit) = self.editor.table.editing.as_mut() {
                    edit.input.paste(&token);
                    self.commit_table_cell();
                }
            }
            TextSurface::Response => {}
            // Never offered on the Variable Manager's own surfaces, the jq
            // bar, or the Settings tab.
            TextSurface::VmField
            | TextSurface::VmCell
            | TextSurface::Jq
            | TextSurface::Settings
            | TextSurface::Project => {}
        }
    }

    /// The value popup's remove — shared by the clicked "✕ remove"
    /// (`Hit::ModalRemove`) and its keyboard chord (`alt+d`): marks the
    /// chosen Write-to scope's stored value for removal on Confirm, then
    /// re-lands the popup on the next supplier with its value ready to
    /// edit. Inert (returns `false`) unless the top modal is the value
    /// popup and the chosen scope actually stores something — mirroring
    /// when the 󰅖 is painted at all.
    pub(crate) fn remove_from_value_popup(&mut self) -> bool {
        use crate::components::modal::{Modal, stage_value_removal};
        let Some(Modal::MultiPrompt { fields, kind, .. }) = self.modals.top_mut() else {
            return false;
        };
        // Staged, not written: the popup is a transaction, so the removal
        // waits for Confirm (and Cancel forgets it). The popup re-lands on
        // whichever scope would supply once the value is gone, with its
        // stored value ready to edit or remove in turn.
        stage_value_removal(fields, kind) && self.update(Action::Render)
    }

    /// The value dialog's request-scope writes and a promote's removal add
    /// and remove Vars rows, and an open cell names its row by index, so
    /// its typing would land on another row. The dialog commits an open
    /// Vars cell as it opens (`open_edit_value_popup`, #151), and while it
    /// is up no cell can open again, so none is open when they run. A
    /// promote runs only from the Variable Manager, and leaving the editor
    /// for Manage commits the cell at the end of that event (`capture_undo`,
    /// the net for screen changes, spec 2026-10-19 R1), so none is open
    /// when it runs either (#153). The promote has no commit of its own:
    /// it would serve no path the app takes. A new way to promote from the
    /// main screen (a palette row, a tooltip action) must commit an open
    /// Vars cell before it reads the value, as the value dialog does. An
    /// extract to "This request" adds a row too: it commits the cell
    /// itself, or first lands its token there (`confirm_extract`, #152,
    /// #203).
    fn debug_assert_no_open_vars_cell(&self) {
        debug_assert!(
            self.editor.active_tab != EditorTab::Vars || self.editor.table.editing.is_none(),
            "a Vars row write (value dialog, promote or extract) under an open Vars cell"
        );
    }

    /// Commits an open Vars cell, as its own step, ahead of a write that
    /// adds or removes request-variable rows (why:
    /// [`Self::debug_assert_no_open_vars_cell`]). A cell on another tab
    /// stays open: those writes touch no row of its table.
    fn commit_open_vars_cell(&mut self) {
        if self.editor.active_tab == EditorTab::Vars {
            self.commit_table_edit();
        }
    }

    /// Builds and opens the value-edit popup for a simple (or
    /// request-scoped / stray-env) variable's `{{token}}`: a `value` field
    /// seeded with the landing scope's stored value (the effective one)
    /// and a `destination` choice preselected to whichever scope supplies
    /// that value today — the request's `[variables]` overlay, the active
    /// environment's flat value, or the declaration default. Confirming
    /// dispatches `Action::ConfirmEditVarValue`, which writes the chosen
    /// scope when the box changed (#205).
    fn open_edit_value_popup(&mut self, name: &str) -> bool {
        use crate::components::modal::{Modal, PromptField, PromptKind};

        // An open Vars cell commits first, as its own step (#151; why the
        // writes need it: `debug_assert_no_open_vars_cell`). Here, not at
        // the writes, because the seed below must already see the typing.
        // Any other cell stays open under the dialog, as under the
        // tooltip's pill (#135): the dialog writes no row of its table,
        // which is why this is not `close_open_inputs`.
        self.commit_open_vars_cell();
        // What each destination currently stores (`None` = nothing), so
        // cycling the scope can reseed the value field, and the Remove
        // button knows whether there is anything to delete there. A
        // disabled row is shown for what it is (#154): This request holds
        // its stored value, marked disabled, but it supplies nothing, so
        // the landing scope (and with it the seed) is what does.
        let request_row = self.editor.variables.get(name);
        let request_value = request_row.map(|e| e.value.clone());
        let request_disabled = request_row.is_some_and(|e| !e.enabled);
        let default_value = self.variables().vars.get(name).and_then(|d| d.default.clone());
        let mut scope_values = vec![
            ("Project default".to_string(), default_value),
            ("This request".to_string(), request_value),
        ];
        if self.active_env().is_some() {
            let env_value = self.env_data().values.get(name).cloned();
            scope_values.push(("Active env value".to_string(), env_value));
        }

        let (choices, preselect) =
            crate::components::modal::value_popup_choices(&scope_values, request_disabled);
        // The landing scope supplies the value, so its stored value is the
        // effective one. Read from `scope_values`, the confirm's untouched
        // check reads the same thing (#205).
        let seed = crate::components::modal::stored_in(&scope_values, preselect)
            .unwrap_or_default()
            .to_string();

        let mut destination = PromptField::choice("destination", "Write to", &choices);
        destination.input = LineInput::new(preselect);
        let declared = self.variables().vars.contains_key(name);

        self.push_modal(Modal::MultiPrompt {
            title: format!("{{{{{name}}}}}"),
            fields: vec![PromptField::text("value", "Value", &seed), destination],
            focus: 0,
            kind: PromptKind::EditVarValue {
                name: name.to_string(),
                scope_values,
                pending_removals: Vec::new(),
                request_disabled,
                declared,
            },
        });
        true
    }

    /// Builds and opens the `SelectOption` picker (spec §6's first
    /// context) for `name`, a field of `selector`: rows are `selector`'s options
    /// in the active environment, the highlighted one's per-field values
    /// shown in the detail pane, with the current selection marked with a ✓.
    fn open_select_picker(&mut self, name: String, selector: String) -> bool {
        use crate::components::modal::Modal;
        use crate::components::var_picker::{SelectOption, VarPickerState};
        use postui_core::varmodel;

        let env_key = self.active_env().map(str::to_string).unwrap_or_default();
        let selected_key = if self.selector_is_shared(&selector) {
            self.shared_selections().get(&selector).cloned()
        } else {
            self.selections_for(&env_key).get(&selector).cloned()
        };
        let options: Vec<SelectOption> =
            varmodel::options_of(self.variables(), self.env_data(), &selector)
                .map(|options| {
                    options
                        .iter()
                        .map(|(key, decl)| SelectOption {
                            key: key.clone(),
                            description: decl.description.clone(),
                            value: None,
                            selected: selected_key.as_deref() == Some(key.as_str()),
                            values: Some(decl.values.clone()),
                        })
                        .collect()
                })
                .unwrap_or_default();
        // With no options yet the picker opens on its "add new option…"
        // ghost row alone — the user chooses to create, never gets walked
        // into a prompt.
        self.push_modal(Modal::VarPicker(VarPickerState::new_select(options, name, selector)));
        true
    }

    /// Applies one committed Variable Manager op (spec §5), writing
    /// through to whichever file owns it. `Err(msg)` is always safe to
    /// toast (never a secret value); the caller (`Action::VarEdit`) toasts
    /// it and leaves the originating field untouched, so the typed text
    /// survives a retry.
    /// Commits whatever field the variable form's [`VarFormState::editing`]
    /// holds (click-away, click-another-field, or `Enter`): builds its
    /// `VarEditOp` and writes it through `apply_var_edit`. A no-op with
    /// nothing being edited. A write failure toasts and puts the edit back
    /// exactly as it was — the typed text is never lost to a failed write
    /// (spec §5's general write-failure rule), and a secret's value never
    /// appears in the toast. `false` only for that refusal.
    pub(crate) fn commit_var_form(&mut self) -> bool {
        let Some(crate::components::varmanager::FormEdit { field, input, original }) =
            self.varmanager.form.editing.take()
        else {
            return true;
        };
        let VmDetail::Var(name) = self.varmanager.detail.clone() else {
            return true;
        };
        let value = input.text().to_string();
        // Nothing was typed: clicking from field to field must not write
        // (and so must not journal an entry that lands on the undo stack).
        // The grid's `GridEdit::original` keeps the same rule.
        if value == original {
            return true;
        }
        let Some(op) = self.project().map(|p| var_edit_op_for(p, &name, field, value)) else {
            return true;
        };
        // This commit never routes through `self.apply` — it's called
        // directly from `handle_key` (click-away/Enter), so it records its
        // own marker rather than relying on `Action::VarEdit`'s wrap.
        let t = self.begin_op();
        let label = crate::undo::StepLabel::variable(op.subject());
        match self.apply_var_edit(&op) {
            Ok(()) => {
                self.record_project_step(t, label);
                true
            }
            Err(msg) => {
                self.varmanager.form.editing =
                    Some(crate::components::varmanager::FormEdit { field, input, original });
                self.toasts.push(msg, ToastKind::Error);
                false
            }
        }
    }

    /// Closes every open input, saved, before the app state changes under
    /// it (task #75, the user's rule: "when something changes in the app
    /// state like this, just close the input before the change in state").
    /// The functions that change it call this first: the env switch, the
    /// project switch and create, undo/redo, a Manage tab switch, closing
    /// the screen, a curl import and Replace with curl (both declare
    /// secrets, #227), quitting, and the dirty gate's check
    /// (`leaving_unsaved`).
    /// Three close only the inputs that hold project state, the Variable
    /// Manager's and the Project tab's (`close_project_inputs`): a
    /// journaled op (`begin_op`), which writes the project and nothing a
    /// Settings field holds; Reload from disk, which keeps a live Settings
    /// field open (Settings spec, "Reload while the Settings tab is open");
    /// and a reload of project files changed on disk (`ReloadProjectFiles`,
    /// task #78), which reads nothing a Settings field holds either, and
    /// cancels an input that refuses rather than stop.
    /// Whatever key, click, palette row, dialog or vim
    /// command reached them, the input is closed before the change, so its
    /// commit never reads the state that came after (the Variable
    /// Manager's reads the environment and option row as they are when it
    /// runs). An input's cursor stays where it was: still selected, closed.
    ///
    /// `editor`: whether the request editor's inputs close too (the table
    /// cell commits; the URL line's and jq bar's typing becomes its own
    /// step, `flush_field_session`). The Manage screen's own changes (a tab
    /// switch, closing it) pass `false`: they leave the request editor as
    /// it is.
    ///
    /// `false` when an input refused to close (a bad value or a failed
    /// write: it toasted and keeps the typing); a caller that stops then
    /// leaves its change undone (`close_inputs_or_stop`). Quitting, the dirty gate's
    /// check and a journaled op go on regardless: a refused close never
    /// stops a quit, and the other two have no way to refuse.
    ///
    /// Why stop rather than carry on (task #75, mine (approved)): carrying
    /// on leaves the typing open across the change, so a later save can
    /// land it under the env or option the change moved to, the bug this
    /// fixes. The cost, taken knowingly: a value that can never be saved
    /// holds the user on the input (no tab switch, screen close, env
    /// switch or undo, and the footer's quit chip swallows its click) until
    /// they fix it or undo the typing with ctrl+z, which is how a Manager
    /// field is discarded anyway. ctrl+c twice still leaves, through the
    /// unsaved-changes question when the request holds edits.
    fn close_open_inputs(&mut self, editor: bool) -> bool {
        // Each input closes whether or not another refused: a caller that
        // goes on past a refusal (the dirty gate's check, the quit) must
        // not leave a closable input open, a table cell least of all.
        let project = self.close_project_inputs();
        let settings = self.commit_settings_edit_for_click();
        if editor {
            self.flush_field_session();
        }
        project && settings
    }

    /// Closes the open inputs that hold project state, saved: the Variable
    /// Manager's and the Project tab's. Each closes whether or not the
    /// other refused. `false` when one refused (it toasted and keeps the
    /// typing).
    fn close_project_inputs(&mut self) -> bool {
        let manager = self.close_manager_input();
        let project = self.commit_project_tab_input();
        manager && project
    }

    /// [`Self::close_open_inputs`] for a change that stops when an input
    /// refuses to close: `false` then, with `last_action_failed` set so a
    /// sequence of actions stops there too. The caller returns at once.
    fn close_inputs_or_stop(&mut self, editor: bool) -> bool {
        let closed = self.close_open_inputs(editor);
        if !closed {
            self.last_action_failed = true;
        }
        closed
    }

    /// Closes the Variable Manager's live input, the form field or the
    /// grid cell, saved: for [`Self::close_open_inputs`] and for a click
    /// away from it. A ghost row's name commit does not walk on into the
    /// new option's first cell here: the input closes. `false` when the
    /// input refused to close (it toasted and keeps the typing): a click
    /// then stops there, as a refused Settings field swallows its click.
    fn close_manager_input(&mut self) -> bool {
        let form = self.commit_var_form();
        let grid = self.commit_grid_edit(false);
        form && grid
    }

    /// Maps one [`VarEditOp`] onto core's [`postui_core::project::VarEdit`]
    /// and applies it there: every cascade, guard and refusal message
    /// lives on `Project` now. The two editor-only ops never reach it.
    fn apply_var_edit(&mut self, op: &VarEditOp) -> Result<(), String> {
        use postui_core::project::VarEdit as E;
        let edit = match op {
            VarEditOp::SetEnvValue { env, name, value } => {
                E::SetEnvValue { env: env.clone(), name: name.clone(), value: value.clone() }
            }
            VarEditOp::SetDefault { name, value } => {
                E::SetDefault { name: name.clone(), value: value.clone() }
            }
            VarEditOp::SetDescription { owner, value } => {
                E::SetDescription { owner: owner.clone(), value: value.clone() }
            }
            VarEditOp::SetSecretValue { env, name, value } => {
                E::SetSecretValue { env: env.clone(), name: name.clone(), value: value.clone() }
            }
            VarEditOp::SetOptionValue { env, selector, option, field, value } => {
                E::SetOptionValue {
                    env: env.clone(),
                    selector: selector.clone(),
                    option: option.clone(),
                    field: field.clone(),
                    value: value.clone(),
                }
            }
            VarEditOp::SetOptionDescription { env, selector, option, description } => {
                E::SetOptionDescription {
                    env: env.clone(),
                    selector: selector.clone(),
                    option: option.clone(),
                    description: description.clone(),
                }
            }
            VarEditOp::SetRequestVar { name, value } => {
                // Editor-only: the open request's `[variables]` option
                // rides the editor's own dirty/save path, so nothing is
                // written (and nothing journaled) here.
                self.debug_assert_no_open_vars_cell();
                match self.editor.variables.get_mut(name) {
                    Some(option) => option.value = value.clone(),
                    None => {
                        self.editor.variables.insert(
                            name.clone(),
                            postui_core::model::Entry { value: value.clone(), enabled: true },
                        );
                    }
                }
                return Ok(());
            }
            VarEditOp::SelectOption { env, selector, option } => {
                // A selection is local state, not a document: not
                // journaled, so it records no undo step (as today).
                self.set_selection_for(env, selector, option);
                return Ok(());
            }
        };
        self.project_mut()
            .ok_or_else(|| NO_PROJECT.to_string())?
            .apply_var_edit(&edit)
            .map_err(|e| e.to_string())
    }

    /// `s` on a `Var` row (spec §3's two transitions): opens
    /// the direction-appropriate confirm. Un-marking secret shows the
    /// current value(s) for the user to copy — deliberately, per spec, the
    /// one place a secret value is displayed outside substituted request
    /// content — and moves nothing; marking secret lists which environment
    /// values will move into `secrets.toml` and be stripped from
    /// their env files.
    fn open_toggle_secret_confirm(&mut self, name: String) {
        let Some(decl) = self.variables().vars.get(&name) else {
            // A selector (or a name that is not declared at all) has no
            // secret flag to flip: only a variable declaration carries one.
            self.toasts.push(
                format!("\"{name}\" is not a variable; only a variable can be secret"),
                ToastKind::Error,
            );
            return;
        };
        let is_secret = decl.secret;
        if is_secret {
            let mut lines: Vec<String> = Vec::new();
            for env in self.environments().to_vec() {
                if let Some(v) = self.secrets().get(&env).and_then(|m| m.get(&name)) {
                    lines.push(format!("{}: {v}", self.env_name(&env)));
                }
            }
            let body = if lines.is_empty() {
                format!("Turn off secret for \"{name}\"? No value is stored yet.")
            } else {
                format!(
                    "Turn off secret for \"{name}\"? Copy the current value(s) first \u{2014} nothing is moved automatically:\n{}",
                    lines.join("\n")
                )
            };
            self.push_modal(Modal::Confirm {
                title: format!("Un-mark {name} as secret"),
                body,
                choices: vec![
                    ('n', "Cancel".into(), vec![]),
                    (
                        'y',
                        "Turn off".into(),
                        vec![Action::VarStruct(VarStructOp::ToggleSecret { name })],
                    ),
                ],
            });
        } else {
            let mut envs_with_values: Vec<String> = Vec::new();
            for env in self.environments().to_vec() {
                let env_data = self.env_data_for(&env);
                if env_data.values.contains_key(&name) {
                    envs_with_values.push(self.env_name(&env));
                }
            }
            let body = if envs_with_values.is_empty() {
                format!("Mark \"{name}\" as secret? No environment values to move.")
            } else {
                format!(
                    "Mark \"{name}\" as secret? These environments' values move into {} and are stripped from their env files: {}.",
                    postui_core::project::SECRETS_TOML,
                    envs_with_values.join(", ")
                )
            };
            self.push_modal(Modal::Confirm {
                title: format!("Mark {name} as secret"),
                body,
                choices: vec![
                    ('n', "Cancel".into(), vec![]),
                    (
                        'y',
                        "Mark secret".into(),
                        vec![Action::VarStruct(VarStructOp::ToggleSecret { name })],
                    ),
                ],
            });
        }
    }

    /// Applies one confirmed Variable Manager structural mutation (spec
    /// §5's action list; §4's promote; §3's secret-flag
    /// transitions). `Err(msg)` — safe to toast, never a secret value —
    /// leaves everything unchanged; the caller (`Action::VarStruct`) never
    /// clears any modal/editing state on failure of its own accord, and
    /// also sets `last_action_failed` so `apply_modal_result` breaks off a
    /// sequenced `ModalResult` before running any action after this one
    /// (e.g. `PromptKind::NewVariableAndInsert`'s trailing `InsertVarText`,
    /// which must never fire for a variable that failed to declare).
    fn apply_var_struct(&mut self, op: &VarStructOp) -> Result<(), String> {
        use postui_core::project::VarEdit as E;
        let edit = match op {
            VarStructOp::NewVar { name, description } => {
                E::NewVar { name: name.clone(), description: description.clone() }
            }
            VarStructOp::NewSelector { name, fields, shared } => {
                E::NewSelector { name: name.clone(), fields: fields.clone(), shared: *shared }
            }
            VarStructOp::Rename { from, to } => E::Rename { from: from.clone(), to: to.clone() },
            VarStructOp::Delete { name } => E::Delete { name: name.clone() },
            VarStructOp::ToggleSecret { name } => E::ToggleSecret { name: name.clone() },
            VarStructOp::SetFields { selector, fields } => {
                E::SetFields { selector: selector.clone(), fields: fields.clone() }
            }
            VarStructOp::Promote { name, target } => {
                // Checked here, before the value read, rather than at the
                // removal after core's write: an open cell's typing would be
                // missing from the value, and the removal would move its
                // row. Nothing between here and the removal opens a cell.
                self.debug_assert_no_open_vars_cell();
                // The value being promoted lives in the open request's
                // buffer, which core never sees: read it here, and refuse
                // in the same words as before when it isn't there.
                let value = self
                    .editor
                    .variables
                    .get(name)
                    .map(|o| o.value.clone())
                    .ok_or_else(|| format!("\"{name}\" is not a request-scope variable"))?;
                E::Promote { name: name.clone(), request_value: value, target: *target }
            }
            VarStructOp::NewOption { env, selector, name, description, values } => E::NewOption {
                env: env.clone(),
                selector: selector.clone(),
                name: name.clone(),
                description: description.clone(),
                values: values.clone(),
            },
            VarStructOp::RenameOption { env, selector, from, to } => E::RenameOption {
                env: env.clone(),
                selector: selector.clone(),
                from: from.clone(),
                to: to.clone(),
            },
            VarStructOp::DeleteOption { env, selector, name } => {
                E::DeleteOption { env: env.clone(), selector: selector.clone(), name: name.clone() }
            }
            VarStructOp::PasteOption { env, selector, .. } => {
                // The copied row lives in the Manager, which core never
                // sees, so it is read here — and refused here too, in the
                // same shape as `Promote`'s missing-value refusal.
                let stash = self
                    .varmanager
                    .stash
                    .as_ref()
                    .filter(|s| s.selector == *selector)
                    .ok_or_else(|| format!("no option copied from \"{selector}\" to paste"))?;
                E::PasteOption {
                    env: env.clone(),
                    selector: selector.clone(),
                    name: stash.name.clone(),
                    description: stash.description.clone(),
                    values: stash.values.clone(),
                }
            }
        };
        // A promote's second half saves the open request file
        // synchronously, and that save cannot ask (the variable half is
        // already committed by then, and a modal would strand it). So the
        // check happens here, BEFORE anything is committed: on drift the
        // whole op is refused, touching neither file.
        if let VarStructOp::Promote { .. } = op
            && let Some(slug) = self.editor.slug.clone()
            && self.project().and_then(|p| p.held_request_drift(&slug)).is_some()
        {
            return Err(format!("{slug} changed outside the app — save or reload it first"));
        }
        // A counted paste (`{N}p` on the grid) lands its rows as one undo
        // step; each paste finds the names before it taken and steps aside.
        let times = match op {
            VarStructOp::PasteOption { count, .. } => (*count).max(1),
            _ => 1,
        };
        // Where the grid cursor goes once the write lands, named now: the
        // write re-reads the file, so only a name survives it (spec
        // 2026-10-27 N7–N9).
        let grid_target = self.project().and_then(|p| self.varmanager.grid_target(p, op));
        let p = self.project_mut().ok_or_else(|| NO_PROJECT.to_string())?;
        if times == 1 {
            p.apply_var_edit(&edit)
        } else {
            p.cascade(edit.label(), |p| (0..times).try_for_each(|_| p.apply_var_edit(&edit)))
        }
        .map_err(|e| e.to_string())?;
        if let Some(spot) = grid_target
            && let Self { project: Some(p), varmanager, .. } = self
        {
            varmanager.land_grid(p, &spot);
        }
        if let VarStructOp::Promote { name, .. } = op {
            // The project side of the promote is durable the moment core
            // returns `Ok`. The compensating half — removing the option
            // from the request's own `[variables]` — only exists in the
            // dirty editor buffer until now; save it synchronously so
            // "promote, then quit" can't leave the old value stranded in
            // both places. A save failure is reported as a toast rather
            // than an `Err` (which would incorrectly roll back an op that,
            // on the project side, already committed).
            self.editor.variables.shift_remove(name);
            if let Err(e) = self.save_open_request() {
                self.toasts.push(
                    format!("promoted \"{name}\" but {e} \u{2014} save the request manually"),
                    ToastKind::Error,
                );
            }
        }
        Ok(())
    }

    /// [`Action::ApplyGroupFields`]: turns the field editor's per-slot text
    /// into renames, additions and removals, and applies all three in one
    /// transaction across `variables.toml` and every environment.
    ///
    /// **Position is the identity.** Slot `i` *is* the selector's current
    /// `i`th field: changed text renames it, cleared text removes it, and a
    /// slot past the current list adds a field. Rows are therefore never
    /// reordered — swapping two names reads as two renames (and is refused
    /// as a collision), which is the price of being able to rename a field
    /// at all through a plain list of text boxes.
    ///
    /// Every one of the three needs both files at once: an option must
    /// supply exactly its selector's declared fields (`validate_env`), so a
    /// declaration whose new field list has landed alone is invalid until
    /// the options carry the same change.
    fn apply_group_fields(&mut self, selector: String, slots: Vec<String>) {
        use postui_core::varedit;
        use postui_core::vars::is_valid_var_name;

        let Some(current) = self.variables().selectors.get(&selector).map(|g| g.fields.clone())
        else {
            self.toasts
                .push(format!("\"{selector}\" is not a declared selector"), ToastKind::Error);
            self.last_action_failed = true;
            return;
        };

        let mut renames: Vec<(String, String)> = Vec::new();
        let mut removals: Vec<String> = Vec::new();
        let mut additions: Vec<String> = Vec::new();
        let mut fields: Vec<String> = Vec::new();
        for (i, slot) in slots.iter().enumerate() {
            match current.get(i) {
                Some(old) if slot.is_empty() => removals.push(old.clone()),
                Some(old) => {
                    if slot != old {
                        renames.push((old.clone(), slot.clone()));
                    }
                    fields.push(slot.clone());
                }
                None if slot.is_empty() => {}
                None => {
                    additions.push(slot.clone());
                    fields.push(slot.clone());
                }
            }
        }
        // A prompt with fewer slots than the selector has fields drops the
        // trailing ones (today only reachable if the field list grew
        // between opening and confirming the modal).
        for old in current.iter().skip(slots.len()) {
            removals.push(old.clone());
        }
        if renames.is_empty() && removals.is_empty() && additions.is_empty() {
            return;
        }

        for name in additions.iter().chain(renames.iter().map(|(_, t)| t)) {
            if !is_valid_var_name(name) {
                self.toasts.push(format!("\"{name}\" is not a valid field name"), ToastKind::Error);
                self.last_action_failed = true;
                return;
            }
            // A field belongs to exactly one selector, and shares the
            // declaration namespace with variables and selectors — a
            // {{token}} has to name one thing. The toast names the owner.
            let owner = self.variables().selectors.iter().find_map(|(g, decl)| {
                if g == name {
                    Some(format!("\"{name}\" is already a selector"))
                } else if g != &selector && decl.fields.iter().any(|f| f == name) {
                    Some(format!("\"{name}\" already belongs to selector \"{g}\""))
                } else {
                    None
                }
            });
            if let Some(msg) = owner {
                self.toasts.push(msg, ToastKind::Error);
                self.last_action_failed = true;
                return;
            }
        }
        let mut seen = std::collections::HashSet::new();
        if let Some(dup) = fields.iter().find(|f| !seen.insert((*f).clone())) {
            self.toasts.push(format!("\"{dup}\" is listed twice"), ToastKind::Error);
            self.last_action_failed = true;
            return;
        }

        // A renamed field that has its own `[name]` declaration renames
        // through `rename_var` (which also rewrites the selector's `fields`
        // array); one that doesn't exist as a declaration only lives in
        // that array, which the closing `upsert_selector` rewrites wholesale
        // either way.
        let declared: Vec<bool> =
            renames.iter().map(|(from, _)| self.variables().vars.contains_key(from)).collect();
        let declaration_half = |doc: &str| {
            let mut out = doc.to_string();
            for ((from, to), declared) in renames.iter().zip(&declared) {
                if *declared {
                    out = varedit::rename_var(&out, from, to)?;
                }
            }
            varedit::upsert_selector(&out, &selector, None, &fields)
        };
        let options_half = |doc: &str| {
            let mut out = doc.to_string();
            for (from, to) in &renames {
                out = varedit::rename_option_field(&out, &selector, from, to)?;
            }
            for field in &removals {
                out = varedit::strip_option_field(&out, &selector, field)?;
            }
            for field in &additions {
                out = varedit::ensure_option_field(&out, &selector, field)?;
            }
            Ok(out)
        };
        // A shared selector's options sit beside the declaration in
        // variables.toml, so the reshape is one write to one file.
        let result = if self.selector_is_shared(&selector) {
            self.edit_variables(|doc| options_half(&declaration_half(doc)?))
        } else {
            self.edit_variables_and_envs(declaration_half, options_half)
        };
        match result {
            Ok(()) => {
                self.sync_varmanager();
                // Removals delete that column's values from every option —
                // no confirm gate (the write is one undo step), so the
                // toast says what happened and the way back.
                if !removals.is_empty() {
                    self.toasts.push(
                        format!(
                            "Removed {} from {selector}{}",
                            removals.join(", "),
                            self.undo_hint()
                        ),
                        ToastKind::Info,
                    );
                }
            }
            Err(msg) => self.toasts.push(msg, ToastKind::Error),
        }
    }

    /// Commits whatever cell the selector grid's [`OptionGridState::editing`]
    /// holds (click-away, click-another-cell, or `Enter`) — Task 8's rules,
    /// on the four kinds of cell the grid has: the ghost row's name cell
    /// creates an option (with an empty value for every field, so the new
    /// record validates) and, with `walk_on`, continues into its first
    /// field cell (the keyboard's Enter, Esc and Tab; a close for a click
    /// away or a state change does not), a real option's name cell renames
    /// it, a field cell writes that one value, and the description cell
    /// sets the option's description (an emptied one removes it). Text
    /// that didn't change writes nothing.
    ///
    /// A write failure toasts and puts the edit back exactly as it was, so
    /// the typed text survives a retry (spec §5) — including the reserved
    /// option name `description` and, on the ghost row, a name the file
    /// already holds (task #196), both of which core refuses. `false` only
    /// for a refusal. It leaves `last_action_failed` to its callers, which
    /// each decide what a refusal means: the grid's own keys fail, a close
    /// before a state change stops it (`close_inputs_or_stop`), an op's
    /// opening close goes on (`begin_op`), and a reload cancels the edit.
    pub(crate) fn commit_grid_edit(&mut self, walk_on: bool) -> bool {
        let Some(edit) = self.varmanager.grid.editing.take() else {
            return true;
        };
        let VmDetail::Group(selector) = self.varmanager.detail.clone() else {
            return true;
        };
        // A shared selector's grid works without an environment (its ops
        // ignore the env they carry); everyone else's needs one.
        let env = match self.active_env().map(str::to_string) {
            Some(env) => env,
            None if self.selector_is_shared(&selector) => String::new(),
            None => return true,
        };
        let value = edit.input.text().to_string();
        if value == edit.original {
            return true;
        }
        let options: Vec<String> =
            postui_core::varmodel::options_of(self.variables(), self.env_data(), &selector)
                .map(|e| e.keys().cloned().collect())
                .unwrap_or_default();
        let fields =
            self.variables().selectors.get(&selector).map(|g| g.fields.clone()).unwrap_or_default();
        let ghost = edit.row >= options.len();
        // Read before `selector` moves into the op below.
        let label = crate::undo::StepLabel::variable(&selector);

        // Same as `commit_var_form`: called directly from `handle_key`,
        // never through `self.apply`, so it records its own marker. Each
        // branch opens the op after its own guards.
        let t;
        let result = if ghost {
            // Only the ghost's name cell creates anything; an emptied name
            // creates nothing (and neither does a value typed into a row
            // that doesn't exist yet — the caller never starts one).
            if edit.col != 0 || value.is_empty() {
                return true;
            }
            // Core's `NewOption` is a create: a name the file already
            // holds is refused (task #196) and lands in the failed-write
            // arm below, which keeps the typing in the cell, as a rename
            // onto a taken name does. Esc commits too (the field rule), so
            // it is refused the same way; clearing the name is the way out,
            // since an empty ghost name creates nothing.
            let values = fields
                .iter()
                .map(|f| (f.clone(), String::new()))
                .collect::<indexmap::IndexMap<_, _>>();
            t = self.begin_op();
            self.apply_var_struct(&VarStructOp::NewOption {
                env,
                selector,
                name: value.clone(),
                description: None,
                values,
            })
        } else if edit.col == 0 {
            // Clearing a name is not a delete: leave the option as it was.
            if value.is_empty() {
                return true;
            }
            t = self.begin_op();
            self.apply_var_struct(&VarStructOp::RenameOption {
                env,
                selector,
                from: options[edit.row].clone(),
                to: value,
            })
        } else if edit.col == crate::components::varmanager::desc_col(fields.len()) {
            // The trailing description column: an emptied cell removes the
            // stored key (clearing a text value, not an entity remove).
            t = self.begin_op();
            self.apply_var_edit(&VarEditOp::SetOptionDescription {
                env,
                selector,
                option: options[edit.row].clone(),
                description: (!value.is_empty()).then(|| value.clone()),
            })
        } else {
            let Some(field) = fields.get(edit.col - 1).cloned() else {
                return true;
            };
            t = self.begin_op();
            self.apply_var_edit(&VarEditOp::SetOptionValue {
                env,
                selector,
                option: options[edit.row].clone(),
                field,
                value,
            })
        };
        match result {
            Ok(()) => {
                self.sync_varmanager();
                // The ghost flow keeps going left-to-right into the new
                // option's first field cell. Its row is read from the grid
                // cursor, which the create left on the option by name
                // (spec 2026-10-27 N9): the write re-read the file, so an
                // edit another program made can have moved the option off
                // the ghost's old index. A selector always has a field
                // (core refuses an empty field list, `varmodel::EmptyFields`),
                // so the `is_empty` check is only a guard, never a path.
                let created = self.project().and_then(|p| self.varmanager.grid_at(p));
                if walk_on
                    && ghost
                    && !fields.is_empty()
                    && let Some((row, _)) = created
                {
                    self.vm_start_cell_edit(row, 1);
                }
                self.record_project_step(t, label);
                true
            }
            Err(msg) => {
                self.varmanager.grid.editing = Some(edit);
                self.toasts.push(msg, ToastKind::Error);
                false
            }
        }
    }

    /// Called after every draw: a grid cell edit the draw before painted
    /// and this one left off screen (a resize dropped its column, or left
    /// no room for the grid) commits, saved, through
    /// [`Self::commit_grid_edit`], as closing an input does (task #199;
    /// the user: "198 a."), so the typing is kept and nothing stays live
    /// off screen. The draw is the one place that learns what fits, and a
    /// draw writes nothing, so it records what it painted
    /// ([`VarManager::take_edit_hidden_by_draw`]; the recorded grid width
    /// would miss a frame with no room for the grid, which records none)
    /// and the write happens here, at the event boundary right after it.
    /// It ends as the grid's own keys do (`handle_grid_key`), through
    /// `update(Action::Render)`, so the commit gets the same event tail
    /// as any input, then catches the vim session up, as the main loop
    /// does after an async action. Returns whether it acted (the caller
    /// repaints).
    ///
    /// A dialog over the screen doesn't stop it: the commit saves what was
    /// typed into the cell and nothing else, as a click away would, and a
    /// dialog that changes project state closes the open inputs first
    /// anyway (close-input-first).
    ///
    /// A frame that draws no grid for a reason other than size (no
    /// environment, the selector gone) never meets a live edit here: every
    /// change that could bring those about closes the Manager's input
    /// first (an environment switch, a selector delete, a reload, task
    /// #78), so `commit_grid_edit`'s early returns are as unreachable from
    /// here as from a click away.
    ///
    /// A refusal does not set `last_action_failed`: that flag stops the
    /// key or action sequence a refusal happens in, and no key is running
    /// after a draw.
    ///
    /// A refused commit keeps its edit and toasts, as every refusal does
    /// (a refused close keeps its input). Its cell is still off screen, so
    /// the edit stays live there with the toast saying why; widening the
    /// pane shows it again, and its keys (Enter, Esc, Tab) commit as
    /// before. Cancelling it instead would lose the typing the ruling
    /// keeps. It is not retried on the next draw (the edit was not
    /// painted, so nothing went off screen), so a refusal toasts once
    /// rather than once a frame. (mine)
    ///
    /// [`VarManager::take_edit_hidden_by_draw`]: crate::components::varmanager::VarManager::take_edit_hidden_by_draw
    pub fn commit_grid_edit_off_screen(&mut self) -> bool {
        if !self.varmanager.take_edit_hidden_by_draw() {
            return false;
        }
        self.commit_grid_edit(false);
        self.update(Action::Render);
        self.vim_catch_up();
        true
    }

    /// [`Action::DuplicateVar`]: copies a declaration under `<name>-copy`
    /// (then `-copy-2`, …). A variable keeps its description, its default
    /// and its secret flag; a selector copies its field list only — options
    /// live in an environment, not in the declaration, and are left alone.
    fn apply_duplicate_var(&mut self, name: &str) -> Result<(), String> {
        use postui_core::varedit;
        let mut copy = format!("{name}-copy");
        let mut n = 2;
        while self.variables().vars.contains_key(&copy)
            || self.variables().selectors.contains_key(&copy)
        {
            copy = format!("{name}-copy-{n}");
            n += 1;
        }
        let selector =
            self.variables().selectors.get(name).map(|g| (g.fields.clone(), g.description.clone()));
        let variable = self
            .variables()
            .vars
            .get(name)
            .map(|d| (d.description.clone(), d.default.clone(), d.secret));
        if selector.is_none() && variable.is_none() {
            return Err(format!("no variable \"{name}\""));
        }
        let p = self.project_mut().ok_or_else(|| NO_PROJECT.to_string())?;
        // The declaration and its secret flag are one undo step.
        p.cascade("duplicate variable", |p| {
            if let Some((fields, description)) = selector {
                return p.edit_variables(|doc| {
                    varedit::upsert_selector(doc, &copy, description.as_deref(), &fields)
                });
            }
            let (description, default, secret) = variable.expect("checked above");
            p.edit_variables(|doc| {
                varedit::upsert_var(doc, &copy, description.as_deref(), default.as_deref())
            })?;
            if secret {
                // Safe on a just-created declaration: it has no value in
                // any environment for the flag flip to have to move.
                p.edit_variables(|doc| varedit::set_secret_flag(doc, &copy, true))?;
            }
            Ok(())
        })
        .map_err(|e| e.to_string())
    }

    /// Whether `selector` is a shared selector — its options (and its one
    /// global selection) live in `variables.toml`, not per environment.
    fn selector_is_shared(&self, selector: &str) -> bool {
        self.variables().selectors.get(selector).is_some_and(|d| d.shared)
    }

    /// The `selector → option (where)` toast a selection made here says.
    fn selection_toast(&self, selector: &str, option: &str) -> String {
        let scope = self
            .project()
            .map(|p| crate::components::varmanager::selection_scope(p, selector))
            .unwrap_or_default();
        format!("{selector} \u{2192} {option} ({scope})")
    }

    /// `selector`'s options as they currently stand, from wherever they
    /// live: the model's own for a shared selector, `env`'s otherwise.
    fn options_of_for(
        &mut self,
        env: &str,
        selector: &str,
    ) -> Option<indexmap::IndexMap<String, postui_core::varmodel::OptionDecl>> {
        if self.selector_is_shared(selector) {
            self.variables().options.get(selector).cloned()
        } else {
            postui_core::varmodel::selector_options(&self.env_data_for(env), selector).cloned()
        }
    }

    /// `env`'s data: the active environment's is already loaded on the
    /// project; any other is read fresh, degrading to empty rather than
    /// erroring.
    fn env_data_for(&mut self, env: &str) -> postui_core::varmodel::EnvData {
        if self.active_env() == Some(env) {
            return self.env_data().clone();
        }
        self.project_mut().and_then(|p| p.load_environment(env).ok()).unwrap_or_default()
    }

    /// The interactive save (`Action::SaveRequest`, and
    /// `SaveRequestThen`'s "Save & quit/switch/open"): a no-name editor
    /// goes to the Save-as prompt; a named one writes only when the file
    /// still matches the stamp the editor was seeded from.
    ///
    /// On drift it writes NOTHING and asks — Overwrite / Reload from disk
    /// (only when the file still exists) / Cancel — and reports the save
    /// as failed so a queued follow-on stops: the choice, not the queue,
    /// decides what happens next. `then` rides the Overwrite choice.
    /// Replaces the editor's buffer wholesale — the one rule every such
    /// replacement shares, in one place: the row selection goes (no stale
    /// row index survives), and the tab bar re-syncs to the request that
    /// just landed. Every caller (`Action::DiscardChanges`,
    /// `Action::ReloadOpenRequest`, curl import's scratch discard) runs
    /// `flush_field_session` first, so an open cell has already committed
    /// as its own step and undoing the replacement brings its typing back
    /// (spec 2026-10-19 R5); `Editor::load` dropping a cell is only the
    /// backstop. The caller owns the undo bookkeeping (`no_coalesce`) and
    /// the toast.
    fn reseed_editor(&mut self, slug: Option<String>, req: postui_core::model::HttpRequest) {
        // `Editor::load` keeps the selection; here it is ours to drop.
        self.editor.table.set_selected(None);
        self.editor.load(slug, req);
        self.sync_active_tab();
    }

    /// A wheel notch or a scrollbar move on the editor pane, `delta` lines.
    /// On a table tab whose view it moved, the arrows profile marks the view
    /// scrolled away from its cursor (spec 2026-10-25 S23), and the vim
    /// profile drags the cursor into the view instead (S24), as its
    /// response pane does. A scroll that moved nothing (at a limit, or on
    /// content that fits) marks nothing.
    pub(crate) fn scroll_editor(&mut self, delta: i16) {
        let before = self.editor.view_offset();
        self.editor.handle_scroll(delta);
        if self.editor.active_tab == EditorTab::Body || self.editor.view_offset() == before {
            return;
        }
        let vim = self.profile() == crate::config::KeyProfile::Vim;
        let (len, section_len) = (self.editor.table_len(), self.editor.section_len());
        self.editor.table.view_scrolled(vim, len, section_len);
    }

    /// Writes the editor over the open request's file with no drift
    /// check — `Action::ForceSaveRequest`, and the drift confirm's
    /// "Overwrite". Returns whether the write landed, so a caller holding
    /// a follow-on (the dirty gate's "Save & quit/switch/open") only
    /// proceeds on success: a save that failed must stop it, or the edits
    /// it was meant to keep are discarded.
    fn force_save_request(&mut self) -> bool {
        match self.save_open_request() {
            Ok(()) => {
                let slug = self.editor.slug.as_deref().unwrap_or_default();
                self.toasts.push(format!("Saved {slug}"), ToastKind::Success);
                true
            }
            Err(e) => {
                self.toasts.push(e, ToastKind::Error);
                self.last_action_failed = true;
                false
            }
        }
    }

    /// `force` is `:w!` (plan M5b Task 1): the write lands whatever the
    /// file holds now, as the drift dialog's Overwrite does — no drift
    /// question, and a file that will not read is written over — but an
    /// un-held slug is still re-seeded first where it reads, so the drift
    /// check is live again for the next save.
    fn save_request_checked(&mut self, then: Option<Action>, force: bool) -> bool {
        if self.refuse_without_project() {
            return true;
        }
        // A cell still under the caret is part of the request the user
        // means to save.
        self.commit_table_edit();
        let Some(slug) = self.editor.slug.clone() else {
            self.push_modal(Modal::Prompt {
                title: "Save request as".into(),
                input: crate::components::line_input::LineInput::new(""),
                kind: PromptKind::SaveAs,
                revealed: false,
            });
            return true;
        };
        // `held_request_drift` answers `None` both for "the file still
        // matches" and for a slug the project does not hold at all — and
        // only the first of those is permission to write. An un-held slug
        // is re-seeded from disk first (`open_request` stamps honestly),
        // so the check below is always answering the first question.
        if self.project().is_some_and(|p| p.held_request(&slug).is_none())
            && let Some(Err(e)) = self.project_mut().map(|p| p.open_request(&slug).map(|_| ()))
            && !force
        {
            self.toasts.push(format!("could not read {slug}: {e}"), ToastKind::Error);
            self.last_action_failed = true;
            return true;
        }
        let drift =
            if force { None } else { self.project().and_then(|p| p.held_request_drift(&slug)) };
        let Some(drift) = drift else {
            if self.force_save_request()
                && let Some(then) = then
            {
                self.apply(then);
            }
            return true;
        };
        let leaf = slug.rsplit('/').next().unwrap_or(&slug);
        let (title, body) = match drift {
            HeldDrift::Changed => (
                format!("{leaf}.toml changed outside the app"),
                format!("{slug} changed outside the app since you opened it."),
            ),
            HeldDrift::Vanished => (
                format!("{leaf}.toml was deleted outside the app"),
                format!("{slug} was deleted outside the app since you opened it."),
            ),
        };
        let mut overwrite = vec![Action::ForceSaveRequest];
        overwrite.extend(then);
        let mut choices = vec![('o', "Overwrite with my edits".to_string(), overwrite)];
        if drift == HeldDrift::Changed {
            choices.push(('r', "Reload from disk".to_string(), vec![Action::ReloadOpenRequest]));
        }
        choices.push(('c', "Cancel".to_string(), vec![]));
        self.push_modal(Modal::Confirm { title, body, choices });
        self.last_action_failed = true;
        true
    }

    /// Synchronously persists the currently open request to disk (no
    /// SaveAs prompt — every caller here already knows a slug is open).
    /// The single persist path: `force_save_request` wraps it with the
    /// toasts and the failure flag, and the ops (promote,
    /// extract-to-request) whose spec-mandated "writes immediately"
    /// (spec §5) binds the request-file half of a MANAGER-driven mutation
    /// call it directly — unlike ordinary Vars-tab typing, which stays
    /// save-on-demand (plan-mandated) and never calls this.
    ///
    /// This helper itself does NOT check `held_request_drift` — it is the
    /// write that runs after a manager op has already committed the
    /// variable half, where a modal would strand it mid-op. Its callers
    /// carry the check instead, each in the shape its arm allows: promote
    /// pre-flights the drift before `apply_var_edit` and refuses the whole
    /// op, and extract-to-request (which commits nothing through core)
    /// goes through `save_request_checked` and gets the ordinary confirm.
    /// The only path still reaching here unchecked is a never-saved
    /// scratch editor, which has no file to have drifted.
    fn save_open_request(&mut self) -> Result<(), String> {
        let slug = self.editor.slug.clone().ok_or_else(|| "no request is open".to_string())?;
        let req = self.editor.current_request();
        self.project_mut()
            .ok_or_else(|| "no project is open".to_string())?
            .save_request(&slug, &req)
            .map_err(|e| format!("could not save {slug}: {e}"))?;
        self.mark_saved_after_write();
        self.refresh_sidebar();
        Ok(())
    }

    /// Marks the editor saved (resetting the baseline `is_dirty` compares
    /// against) and splits any in-flight typing burst so one undo lands
    /// exactly on the just-saved snapshot. Saving records no undo step:
    /// the baseline then always matches disk, keeping the dirty flag an
    /// honest "buffer differs from disk", and the redo stack survives (an
    /// undone edit stays redoable across a save) — matching how desktop
    /// editors treat save. Shared by `save_open_request` (and so by every
    /// save) and `Action::ReloadOpenRequest`.
    fn mark_saved_after_write(&mut self) {
        self.editor.mark_saved();
        self.history.break_coalescing();
    }

    /// The id of the entry `Project::undo` would replay next.
    fn journal_top(&self) -> Option<postui_core::journal::EntryId> {
        self.project().and_then(|p| p.last_entry()).map(|(id, _)| id)
    }

    /// Whether `id` is the entry `p` would replay next in `redo`'s
    /// direction.
    fn entry_on_top(&self, p: &Project, id: postui_core::journal::EntryId, redo: bool) -> bool {
        let top = if redo { p.next_redo() } else { p.last_entry().map(|(id, _)| id) };
        top == Some(id)
    }

    /// Re-reads the journal's top into `marked_entry` after something
    /// other than a forward op moved it (an undo, a redo, a failed
    /// replay that put its entry back). `marked_entry` tracks the top
    /// itself, not merely the last marker's id: were it the latter, a
    /// later call that journals nothing (a no-op move-all, a refused
    /// reorder) would find a stale value and record a second marker for
    /// an entry that already has one.
    fn sync_marked_entry(&mut self) {
        self.marked_entry = self.journal_top();
    }

    /// Whether `step` is a `Project` marker whose entry is no longer the
    /// one the journal would replay next — merged into an earlier entry,
    /// netted to nothing, or evicted by the journal cap. Undo and redo
    /// drop such a step and carry on to the one beneath it.
    fn is_stale_marker(&self, step: &crate::undo::Step, redo: bool) -> bool {
        let crate::undo::StepKind::Project { id, .. } = &step.kind else {
            return false;
        };
        let Some(p) = self.project() else { return true };
        let top = if redo { p.next_redo() } else { p.last_entry().map(|(id, _)| id) };
        top != Some(*id)
    }

    /// Writes whichever request the editor now holds (`None` when it
    /// holds none) into the project's local state, as both the active
    /// space's remembered request and the project-wide open one, so
    /// `state.toml` never disagrees with the screen. Its callers are
    /// `App::land` (step 7, on every landing whose state is stale — an
    /// open, a switch, a rename that re-keyed the open request) and
    /// `App::after_replay` (an undo that re-keyed or reset the editor
    /// without a landing that opened anything). The active space's memory
    /// is left alone while the editor holds another space's request (a
    /// failed cross-space open): that slug is not the space's to remember,
    /// and clearing it would lose what the space was left on.
    fn persist_open_request(&mut self) {
        let slug = self.editor.slug.clone();
        let in_active = self.editor_in_active_space();
        if let Some(p) = self.project_mut() {
            if in_active {
                p.record_space_open(slug.as_deref());
            }
            p.set_open_request(slug.as_deref());
        }
    }

    /// Whether a request file is there, through the open project.
    fn request_exists(&self, slug: &str) -> bool {
        self.project().is_some_and(|p| p.request_exists(slug))
    }

    /// The request a switch into `space` opens when the space has no
    /// remembered one: the first visible request, else the first request
    /// inside collapsed folders (spec §4.2).
    fn space_fallback_request(&self, space: &str) -> Option<String> {
        let p = self.project()?;
        let order = postui_core::order::space_order(p.meta(), space).to_vec();
        self.sidebar
            .first_visible_request_in_space(space, &order, &p.local().expanded)
            .or_else(|| self.sidebar.first_request_in_space(space, &order))
    }

    /// Brings the view to the space the project now says is active, after
    /// an op moved it there in core (deleting the active space falls back
    /// to the first remaining one). Core already made the space active,
    /// so the landing makes no switch, and the space being left is gone,
    /// so nothing is remembered for it. Opens what the space it lands in
    /// was last left on, as a switch does.
    fn follow_active_space(&mut self) {
        let space = self.active_space();
        self.toasts.push(format!("space: {}", self.space_name(&space)), ToastKind::Success);
        let target = self
            .project()
            .and_then(|p| p.space_open_for(&space))
            .filter(|s| self.request_exists(s))
            .or_else(|| self.space_fallback_request(&space));
        let open = match target {
            Some(slug) => crate::undo::Open::Request { slug, buffer: None },
            None => crate::undo::Open::Scratch { buffer: None },
        };
        self.land(Landing {
            open: Some(open),
            cursor: Some(CursorAim::OnOpen),
            ..Landing::default()
        });
    }

    /// Re-reads the project directory and rebuilds the sidebar tree,
    /// merging the ancestor folders queued in `pending_expand` (by
    /// `Sidebar::expand_to`, which `land` and `select_slug` use) into
    /// `project.expanded` first. Replaces every previous
    /// `list_requests` + `sidebar.refresh` pair so the tree/expansion
    /// state stays consistent at every call site.
    fn refresh_sidebar(&mut self) {
        let Some(p) = self.project.as_mut() else {
            // No project: nothing to list, and nothing to warn about.
            self.sidebar.refresh_tree(
                Vec::new(),
                Vec::new(),
                "",
                &std::collections::BTreeSet::new(),
                &[],
            );
            self.snap_sidebar_travel();
            return;
        };
        // Re-lists, then writes in what a list misses where it draws (spec
        // 2026-11-02 drag into folders D5a), so the rows are the same
        // whether or not the write lands. The write goes through `Disk`,
        // which re-stamps `project.toml`, so the next reload does not see it
        // as an outside change. Not an undo step.
        let order_result = p.complete_order().map_err(|e| e.to_string());
        let listing = p.requests().to_vec();
        let folders = p.folders().to_vec();
        let warnings = p.listing_warnings().to_vec();
        let spaces_warning = p.spaces_warning().map(str::to_string);
        let environments_warning = p.environments_warning().map(str::to_string);
        let mut expanded = p.local().expanded.clone();
        if !self.sidebar.pending_expand.is_empty() {
            // Only when the set actually grows: `set_expanded` persists,
            // and a refresh that changes nothing must not rewrite
            // `state.toml` on every tick.
            expanded.append(&mut self.sidebar.pending_expand);
            p.set_expanded(expanded.clone());
        }
        let space = p.local().active_space.clone();
        let order = postui_core::order::space_order(p.meta(), &space).to_vec();
        match order_result {
            Err(e) => {
                if !self.order_write_failing {
                    self.toasts
                        .push(format!("could not update the request order: {e}"), ToastKind::Error);
                }
                self.order_write_failing = true;
            }
            // Only a write that lands re-arms the toast: a refresh with
            // nothing to write says nothing about whether one would.
            Ok(true) => self.order_write_failing = false,
            Ok(false) => {}
        }
        // Two kinds of walk warning: a walk error, about no one file
        // (transient, worth an error toast every time), and those about a
        // file: a loose file (chronic by design — never migrated) or a
        // folder file that doesn't parse (spec 2026-11-03 create folders
        // F24), each staying until it is fixed, so they get a warning toast
        // only when the set changes. Told apart by the warning's own `file`,
        // as core tells a walk error, never by its text.
        let of = |about_a_file: bool| -> Vec<&str> {
            warnings
                .iter()
                .filter(|w| w.file.is_some() == about_a_file)
                .map(|w| w.message.as_str())
                .collect()
        };
        let (loose, walk) = (of(true), of(false));
        if !walk.is_empty() {
            self.toasts.push(
                format!("could not fully list requests: {}", walk.join("; ")),
                ToastKind::Error,
            );
        }
        let loose = (!loose.is_empty()).then(|| loose.join("; "));
        if loose.is_some() && loose != self.last_loose_warning {
            self.toasts.push(loose.clone().unwrap(), ToastKind::Warning);
        }
        self.last_loose_warning = loose;
        // An invalid name hand-written into `project.toml`'s `spaces` is
        // the same shape of problem: chronic (never rewritten for the
        // user — see `project::write_list`), so it warns once per change
        // through its own channel rather than on every refresh.
        if spaces_warning.is_some() && spaces_warning != self.last_spaces_warning {
            self.toasts.push(spaces_warning.clone().unwrap(), ToastKind::Warning);
        }
        self.last_spaces_warning = spaces_warning;
        // And the same again for `project.toml`'s `environments`.
        if environments_warning.is_some() && environments_warning != self.last_environments_warning
        {
            self.toasts.push(environments_warning.clone().unwrap(), ToastKind::Warning);
        }
        self.last_environments_warning = environments_warning;
        self.sidebar.refresh_tree(listing, folders, &space, &expanded, &order);
        // `refresh` can re-map the open request's row to a different index
        // (rows added/removed/reordered above it) without the open request
        // itself changing -- snap `ListTravel`'s value to match, or it
        // keeps easing toward the old index and paints a ghost selection
        // band there alongside the real one.
        self.snap_sidebar_travel();
    }

    /// Snaps `AnimKey::ListTravel(Sidebar)` to the open row's current
    /// index, if any request is open. Shared by `refresh_sidebar` and
    /// `rebuild_sidebar`: both re-index rows in ways that can move the
    /// open request to a different row without the open request itself
    /// changing, and without this the anim keeps easing toward wherever
    /// it used to be and `draw`'s crossfade paints a ghost band there.
    fn snap_sidebar_travel(&mut self) {
        if let Some(i) = self.sidebar.open_row() {
            self.anims.snap(AnimKey::ListTravel(ListId::Sidebar), i as f32);
        }
    }

    /// Rebuilds the sidebar rows from the listing it already holds — the
    /// per-motion path during a row drag, which must not re-read disk.
    ///
    /// The band tracks the open request's row, which a drag can move: the
    /// block can be that row or carry it, and a block passing it shifts it.
    /// So this snaps `ListTravel` exactly as `refresh_sidebar` does:
    /// without it the anim keeps easing toward the open row's old
    /// index while `rebuild` moves that row from slot to slot, and the
    /// `draw` crossfade paints a partial band on both the stale target and
    /// the row the open request used to be on — a ghost that lingers for
    /// the rest of the drag.
    fn rebuild_sidebar(&mut self) {
        let expanded = self.expanded();
        let space = self.active_space();
        let order = postui_core::order::space_order(self.meta(), &space).to_vec();
        self.sidebar.rebuild(&space, &expanded, &order);
        self.snap_sidebar_travel();
    }

    /// Pointer motion during a row drag (spec 2026-11-02 drag into folders
    /// D8–D14): maps the pointer to a place for the dragged block and
    /// shows it live.
    ///
    /// A pointer *outside* the sidebar pane previews the cancel a release
    /// there would be: the block shows back where it started, so the rows
    /// always show what letting go right now would leave behind. The test
    /// is the one `Up(Left)` commits on. The list's own edge rows are
    /// inside the pane, so edge auto-scroll is untouched. Motion back onto
    /// a row maps it again as usual.
    ///
    /// Below the last row is D13, above the first row with the list at its
    /// top D14. Every motion also checks the spring (D9): the tick's sleep
    /// restarts with every event, so a pointer moving along a folder's row
    /// must not hold it off.
    pub fn sidebar_drag_to(&mut self, x: u16, y: u16) -> bool {
        let changed = if !self.sidebar_drag_inside(x, y) {
            self.sidebar.drag_home()
        } else if self.sidebar.below_rows(y) {
            self.sidebar.drag_below(x)
        } else if self.sidebar.above_rows(y) {
            self.sidebar.drag_above()
        } else {
            let i = self.sidebar.row_at_y(y);
            self.sidebar.drag_to(i, x)
        };
        if changed {
            self.rebuild_sidebar();
        }
        self.spring_sidebar_drag(Instant::now()) || changed
    }

    /// D9's spring: a closed folder the drag has rested on for
    /// `SPRING_DWELL` opens, as a user open is (persisted, and left open
    /// after the drop or a cancel, D16), and the block goes in as its first
    /// item. Only in the space the drag started in. `true` when it sprang.
    fn spring_sidebar_drag(&mut self, now: Instant) -> bool {
        use crate::components::sidebar::SPRING_DWELL;
        let Some(drag) = self.sidebar.drag.as_ref() else {
            return false;
        };
        let Some((path, since)) = drag.dwell.clone() else {
            return false;
        };
        if drag.space != self.active_space() || now.saturating_duration_since(since) < SPRING_DWELL
        {
            return false;
        }
        self.spring_open(&path);
        true
    }

    /// Opens the closed folder at `path` for a live drag and puts the block
    /// in it first: the pointer's spring (D9) and a keyboard move's →
    /// (spec 2026-11-03 create folders F31). The folder opens as a user
    /// open does: persisted, and left open after the drop or a cancel
    /// (D16).
    fn spring_open(&mut self, path: &str) {
        if let Some(p) = self.project.as_mut() {
            let mut expanded = p.local().expanded.clone();
            expanded.insert(path.to_string());
            p.set_expanded(expanded);
        }
        self.sidebar.drag_into(path);
        self.rebuild_sidebar();
    }

    /// `m` on a sidebar row (spec 2026-11-03 create folders F31, F32):
    /// picks the cursor's row up for the keyboard move. An open input
    /// closes first, as before any change (task #75); the move's drop is
    /// one. `true` either way, as the close may have changed the screen.
    fn start_key_move(&mut self) -> bool {
        if !self.close_inputs_or_stop(true) {
            return true;
        }
        let space = self.active_space();
        if let Some(i) = self.sidebar.selected {
            self.sidebar.begin_key_move(i, &space);
        }
        true
    }

    /// A key while a keyboard move is live (F31), `times` over for a vim
    /// count: ↑/↓ step the block through the drag's places, `times` places
    /// in one step; any other key is pressed up to `times` times, stopping
    /// at a press that changes nothing. Esc's cancel is `route_key`'s, as
    /// for a mouse drag.
    fn key_move_key(&mut self, ev: KeyEvent, times: usize) -> bool {
        if !ev.modifiers.is_empty() {
            return false;
        }
        let delta = i32::try_from(times).unwrap_or(i32::MAX);
        let changed = match ev.code {
            KeyCode::Up => self.sidebar.drag_step(-delta),
            KeyCode::Down => self.sidebar.drag_step(delta),
            code => return (0..times).take_while(|_| self.key_move_press(code)).count() > 0,
        };
        if changed {
            self.rebuild_sidebar();
        }
        changed
    }

    /// One press of `code` in a keyboard move (F31): ←/→ pick the level
    /// where several end on the block's row, → on a closed folder beside
    /// it opens it and puts the block in first, Enter drops as a mouse
    /// release does. Every other key does nothing.
    fn key_move_press(&mut self, code: KeyCode) -> bool {
        let changed = match code {
            KeyCode::Enter => return self.finish_sidebar_drag(true),
            KeyCode::Left => self.sidebar.drag_level(true),
            KeyCode::Right if self.sidebar.drag_level(false) => true,
            KeyCode::Right => match self.sidebar.closed_beside() {
                Some(path) => {
                    self.spring_open(&path);
                    return true;
                }
                None => false,
            },
            _ => false,
        };
        if changed {
            self.rebuild_sidebar();
        }
        changed
    }

    /// Whether `(x, y)` is over the sidebar pane: where a row drag may be
    /// dropped. Commit-on-release and the drag's outside preview share it
    /// — the twin of `manage_drag_inside` — so a drop and the rows it
    /// previewed can never disagree.
    pub fn sidebar_drag_inside(&self, x: u16, y: u16) -> bool {
        self.hits.pane_at(x, y) == Some(PaneId::Sidebar)
    }

    /// The row menu's Move up/down for a sidebar row, a request or a
    /// folder: moves it `delta` places among its siblings.
    ///
    /// The move writes the row's level as the rows show it, so the rows are
    /// rebuilt first (`refresh_sidebar`), on every call: rows older than
    /// `project.toml` would be written over its order (#239).
    fn move_sidebar_row(&mut self, key: RowKey, delta: i32) {
        let noun = match key {
            RowKey::Request(_) => "request",
            RowKey::Folder(_) => "folder",
        };
        self.refresh_sidebar();
        let space = self.active_space();
        let (RowKey::Request(full) | RowKey::Folder(full)) = &key;
        let shown = postui_core::storage::space_of(full)
            .filter(|s| *s == space)
            .and_then(|_| self.sidebar.row_of_key(&key))
            .and_then(|i| self.sidebar.level_group(i, &space).map(|g| (i, g)));
        let Some((i, (level, shown))) = shown else {
            // The row menu names a visible row of the active space.
            self.toasts
                .push(format!("cannot move {noun}: {full} is not shown"), ToastKind::Warning);
            return;
        };
        let own = self.sidebar.entry_at(i, &space);
        let label = self.reorder_label(&key);
        let t = self.begin_op();
        let Some(p) = self.project.as_mut() else {
            self.op_in_flight = false;
            return;
        };
        match p.move_request_shown(&space, &level, &shown, &own, delta) {
            Ok(_) => {
                // Not a landing: nothing open or active changes. The
                // cursor stays on the moved row.
                self.rebuild_sidebar();
                self.sidebar.select_key(&key);
                // A burst merges in core: the journal's top id stays the
                // same, so nothing is re-recorded and the whole burst stays
                // one undo step.
                self.record_project_step(t, crate::undo::StepLabel::reorder(label));
            }
            Err(e) => {
                self.op_in_flight = false;
                self.toasts.push(format!("cannot move {noun}: {e}"), ToastKind::Warning);
            }
        }
    }

    /// What a reorder's undo toast names: the request's display name, or
    /// `folder <name>` (spec 2026-11-01 reorder folders R8).
    fn reorder_label(&self, key: &RowKey) -> String {
        match key {
            RowKey::Request(slug) => self.request_display(slug),
            RowKey::Folder(path) => format!("folder {}", self.sidebar.folder_display(path)),
        }
    }

    /// Ends a row drag. `commit` drops the block where it shows; otherwise
    /// (release outside, Escape) the rows snap back. Either way the
    /// sidebar is rebuilt from disk truth and the armed press is disarmed
    /// — Escape ends the drag with the button still held, and a press left
    /// armed would let the next motion event promote straight back into a
    /// drag the user just cancelled.
    pub fn finish_sidebar_drag(&mut self, commit: bool) -> bool {
        self.sidebar_press = None;
        // A drag belongs to the space it started in. If the active space
        // moved on underneath it, there is nothing sane to write — its
        // place names the *old* space's levels — so this is a cancel
        // however the drag ended.
        let space = self.active_space();
        let dropped = self.sidebar.drag.as_ref().filter(|d| commit && d.space == space);
        let commit = dropped.is_some();
        // A drop that would reorder its level writes that level as the rows
        // show it, so the rows are rebuilt first (`refresh_sidebar`), as
        // `move_sidebar_row` does (#239). The drag is still live, so the
        // rebuilt rows draw the block at its target.
        let reorders = dropped.is_some_and(|d| d.target.0 == d.origin.0 && d.target != d.origin);
        if reorders {
            self.refresh_sidebar();
        }
        // The level's entries as the rows show them, read before the drag
        // ends and the rows are rebuilt without it.
        let shown = self.sidebar.drop_entries();
        let Some(drag) = self.sidebar.drag.take() else {
            return false;
        };
        // A drop in another level moves the block there (D17).
        if commit && drag.target.0 != drag.origin.0 {
            self.drop_in_level(drag);
            return true;
        }
        let mut reordered = None;
        // A drop in the block's own level is a reorder (D20).
        if reorders && let Some(shown) = shown {
            let t = self.begin_op();
            let written =
                self.project.as_mut().map(|p| p.set_request_order(&space, &drag.origin.0, &shown));
            match written {
                Some(Ok(_)) => reordered = Some(t),
                Some(Err(e)) => {
                    self.op_in_flight = false;
                    self.toasts.push(format!("cannot reorder: {e}"), ToastKind::Warning);
                }
                // No project: nothing to write; the landing below still
                // snaps the rows back.
                None => self.op_in_flight = false,
            }
        }
        // The drag is already taken, so the landing's own drag cancel (it
        // calls back here) finds nothing to do.
        let cursor = (drag.space == self.active_space()).then(|| CursorAim::On(drag.key.clone()));
        self.land(Landing { cursor, ..Landing::default() });
        if let Some(t) = reordered {
            self.record_project_step(
                t,
                crate::undo::StepLabel::reorder(self.reorder_label(&drag.key)),
            );
        }
        true
    }

    /// A drop in another level than the block's own (spec 2026-11-02 drag
    /// into folders D17–D19): `Project::move_to_level` moves the request
    /// or the folder's directory there as one undo step, at the place the
    /// rows showed. Everything that names a moved request follows it, as
    /// after a rename; the cursor lands on what was dragged, and a moved
    /// folder stays open with whatever was open inside it. A refusal (a
    /// clash, D18) toasts and the rows snap back.
    fn drop_in_level(&mut self, drag: crate::components::sidebar::RowDrag) {
        use postui_core::project::{Error, TreeItem};
        let (level, at) = drag.target.clone();
        let dest = if level.is_empty() {
            "the top level".to_string()
        } else {
            self.sidebar.folder_display(&format!("{}/{level}", drag.space)).to_string()
        };
        let what = self.reorder_label(&drag.key);
        let (item, from, open_inside) = match &drag.key {
            RowKey::Request(slug) => (TreeItem::Request(slug.clone()), slug.clone(), Vec::new()),
            RowKey::Folder(path) => {
                let under = format!("{path}/");
                let open_inside: Vec<String> = self
                    .expanded()
                    .into_iter()
                    .filter(|e| e == path || e.starts_with(&under))
                    .collect();
                (TreeItem::Folder(path.clone()), path.clone(), open_inside)
            }
        };
        let t = self.begin_op();
        let Some(p) = self.project.as_mut() else {
            self.op_in_flight = false;
            // Landed as a refusal is: the rows are rebuilt, so the block
            // isn't left drawn at its target.
            self.land(Landing { cursor: Some(CursorAim::On(drag.key)), ..Landing::default() });
            return;
        };
        match p.move_to_level(&item, &level, at) {
            Ok((to, moves)) => {
                // Every request the move carried, the dragged one or the
                // folder's.
                for (old, new) in &moves {
                    self.follow_move(old, new);
                }
                // The new paths open; the old ones stay in the open set on
                // purpose. Undo moves the folder back to its old path, and
                // that entry is what reopens it there as it was (undo
                // restores exactly). The cost is an entry naming nothing
                // until then, which opens nothing.
                for open in &open_inside {
                    self.sidebar.pending_expand.insert(format!("{to}{}", &open[from.len()..]));
                }
                let key = match drag.key {
                    RowKey::Request(_) => RowKey::Request(to),
                    RowKey::Folder(_) => RowKey::Folder(to),
                };
                self.land(Landing { cursor: Some(CursorAim::On(key)), ..Landing::default() });
                self.record_project_step(t, crate::undo::StepLabel::moved(what, dest));
            }
            Err(e) => {
                self.op_in_flight = false;
                // A folder clash leaves out the destination, in the user's
                // wording (spec 2026-11-02 drag into folders D18, #245).
                let msg = match (e, item) {
                    (Error::AlreadyExists(name), TreeItem::Request(_)) => {
                        format!("{dest} already has a request named {name:?}")
                    }
                    (Error::AlreadyExists(name), TreeItem::Folder(_)) => {
                        format!("{name:?} already exists here")
                    }
                    (e, _) => format!("cannot move {what}: {e}"),
                };
                self.toasts.push(msg, ToastKind::Warning);
                self.land(Landing { cursor: Some(CursorAim::On(drag.key)), ..Landing::default() });
            }
        }
    }

    /// The "New folder" prompt for a folder in `level` (a full path) right
    /// after `after`, or last (spec 2026-11-03 create folders F14).
    fn push_folder_prompt(&mut self, level: String, after: Option<RowKey>) {
        self.push_modal(Modal::Prompt {
            title: "New folder".into(),
            input: crate::components::line_input::LineInput::new(""),
            kind: PromptKind::NewFolder { level, after },
            revealed: false,
        });
    }

    /// What a folder op's toast says went wrong: a shown name is said
    /// plainly (F19), anything else as the error reads.
    fn folder_refusal(verb: &str, e: postui_core::project::Error) -> String {
        match e {
            postui_core::project::Error::AlreadyExists(name) => {
                format!("A folder named {name:?} is already there")
            }
            e => format!("could not {verb} the folder: {e}"),
        }
    }

    /// Makes a folder named `name` in `level` after `after` (F14, F18,
    /// F19): the cursor lands on it, its level opens, and it is one undo
    /// step. A refusal brings the prompt back with what was typed.
    fn create_folder(&mut self, level: &str, after: Option<RowKey>, name: &str) {
        let after: Option<postui_core::project::TreeItem> = after.map(Into::into);
        let t = self.begin_op();
        let Some(p) = self.project.as_mut() else {
            self.op_in_flight = false;
            return;
        };
        match p.create_folder(level, name, after.as_ref()) {
            Ok(path) => {
                let display = name.trim().to_string();
                if level.contains('/') {
                    self.sidebar.pending_expand.insert(level.to_string());
                }
                self.land(Landing {
                    cursor: Some(CursorAim::On(RowKey::Folder(path))),
                    ..Landing::default()
                });
                self.toasts.push(format!("Created folder {display}"), ToastKind::Success);
                self.record_project_step(
                    t,
                    crate::undo::StepLabel::create(format!("folder {display}")),
                );
            }
            Err(e) => {
                self.op_in_flight = false;
                self.toasts.push(Self::folder_refusal("create", e), ToastKind::Warning);
                self.last_action_failed = true;
            }
        }
    }

    /// Renames the folder at `from` to show `to` (F21, F23): what it holds
    /// follows, as after a drop; folders that were open stay open; the
    /// cursor stays on it. A refusal brings the prompt back.
    fn rename_folder(&mut self, from: &str, to: &str) {
        // Nothing to do for a name it already shows, unless its folder file
        // doesn't parse: the name shown is then its directory's, and the
        // rename's refusal is what says why the file can't be written
        // (spec 2026-11-03 create folders F24).
        let broken = self
            .project()
            .and_then(|p| p.folders().iter().find(|f| f.path == from))
            .is_some_and(|f| f.broken.is_some());
        if !broken && self.sidebar.folder_display(from) == to.trim() {
            return;
        }
        let under = format!("{from}/");
        let open_inside: Vec<String> =
            self.expanded().into_iter().filter(|e| e == from || e.starts_with(&under)).collect();
        let t = self.begin_op();
        let Some(p) = self.project.as_mut() else {
            self.op_in_flight = false;
            return;
        };
        match p.rename_folder(from, to) {
            Ok((path, moves)) => {
                for (old, new) in &moves {
                    self.follow_move(old, new);
                }
                for open in &open_inside {
                    self.sidebar.pending_expand.insert(format!("{path}{}", &open[from.len()..]));
                }
                let display = to.trim().to_string();
                self.land(Landing {
                    cursor: Some(CursorAim::On(RowKey::Folder(path))),
                    ..Landing::default()
                });
                self.toasts.push(format!("Renamed folder to {display}"), ToastKind::Success);
                self.record_project_step(
                    t,
                    crate::undo::StepLabel::rename(format!("folder {display}")),
                );
            }
            Err(e) => {
                self.op_in_flight = false;
                self.toasts.push(Self::folder_refusal("rename", e), ToastKind::Warning);
                self.last_action_failed = true;
            }
        }
    }

    /// Deletes the folder at `path` and everything in it, with no confirm
    /// (F21): an open request in it goes as a request delete takes it
    /// (F25), and the cursor lands where a request delete puts it.
    fn delete_folder(&mut self, path: &str) {
        let display = self.sidebar.folder_display(path).to_string();
        let from_row = self.sidebar.selected;
        let under = format!("{path}/");
        let was_open = self.editor.slug.as_ref().is_some_and(|s| s.starts_with(&under));
        if was_open {
            // As a request delete (spec 2026-10-19 R5).
            self.commit_table_edit();
        }
        let t = self.begin_op();
        let Some(p) = self.project.as_mut() else {
            self.op_in_flight = false;
            return;
        };
        match p.delete_folder(path) {
            Ok(_) => {
                self.toasts
                    .push(format!("Deleted folder {display}{}", self.undo_hint()), ToastKind::Info);
                self.land_after_removal(from_row, was_open, true);
                self.record_project_step(
                    t,
                    crate::undo::StepLabel::delete(format!("folder {display}")),
                );
            }
            Err(e) => {
                self.op_in_flight = false;
                self.toasts.push(Self::folder_refusal("delete", e), ToastKind::Error);
            }
        }
    }

    /// The request at `from` now lives at `to` after an op of this app
    /// (a rename, a drop in another folder): `follow_slug`'s followers,
    /// and the editor and its shadow when they hold it, re-keyed in place
    /// without reloading, so unsaved edits stay.
    fn follow_move(&mut self, from: &str, to: &str) {
        self.follow_slug(Some(from), to);
        if self.editor.slug.as_deref() == Some(from) {
            self.editor.slug = Some(to.to_string());
            // The body's engine state follows too (amendment C2).
            self.vim_body_moved(Some(from));
            if let Some(shadow) = self.shadow.as_mut()
                && shadow.slug.as_deref() == Some(from)
            {
                shadow.slug = Some(to.to_string());
            }
        }
    }

    /// Pointer motion during a Manage screen list-row drag (Environments or
    /// Spaces tab): maps the pointer's screen row to a row index and shows
    /// the resulting order live.
    ///
    /// Outside the list the working order snaps back to the order the
    /// drag started from — the preview of the cancel a release there
    /// would be — using the same containment test `finish_manage_drag`
    /// commits on. See `sidebar_drag_to`, which does the same.
    pub fn manage_drag_to(&mut self, x: u16, y: u16) -> bool {
        if !self.manage_drag_inside(x, y) {
            return self.manage.list.drag_reset();
        }
        let i = self.manage.list.row_at_y(y);
        self.manage.list.drag_to_row(i)
    }

    /// Whether `(x, y)` is over the Manage screen's row list: the list
    /// rect the last draw recorded (the rect containment `pane_at` would
    /// do, which the list has no `Hit::Pane` for), plus the row hits
    /// themselves. Commit-on-release and the drag's outside preview share
    /// it, so a drop and the rows it previewed can never disagree.
    pub fn manage_drag_inside(&self, x: u16, y: u16) -> bool {
        let pos = ratatui::layout::Position { x, y };
        self.manage.list.list_rect().contains(pos)
            || matches!(self.hits.hit_at(x, y), Some(Hit::ManageRow(_)))
    }

    /// Ends a row drag of the Spaces or Environments list — whichever tab
    /// the drag itself belongs to. `commit` writes the working order (for
    /// an environment, the dragged row's place in it) when it differs
    /// from the original; otherwise (release outside, Escape, a
    /// right click, a tab switch) the rows snap back to disk truth. The
    /// armed press is disarmed either way — Escape ends the drag with the
    /// button still held, and a press left armed would let the next
    /// motion event promote straight back into the drag just cancelled.
    /// Like `Action::MoveSpace` and `Action::MoveEnv`, a committed drag
    /// records a reorder marker for the entry core journaled; a drag never
    /// merges with the keyboard bursts beside it.
    pub fn finish_manage_drag(&mut self, commit: bool) -> bool {
        use crate::components::manage::ManageTab;
        self.manage_press = None;
        let Some(drag) = self.manage.list.drag.take() else {
            return false;
        };
        let mut reordered = None;
        // As `CreateSpace`: a space order re-reads first (#274). A re-read
        // that found a change makes the drop a cancel, as a reload cancels
        // a live drag: whichever file changed, and with no toast of its own.
        let commit = commit
            && drag.working != drag.original
            && self.project.is_some()
            && (drag.tab != ManageTab::Spaces || !self.apply(Action::ReloadProjectFiles));
        if commit {
            // The cursor holds the dragged item's name from `begin_drag`
            // on, so the step's before-view already records that row.
            let t = self.begin_op();
            let Some(p) = self.project.as_mut() else { return true };
            let (written, label) = match drag.tab {
                ManageTab::Spaces => (
                    p.set_space_order(&drag.working),
                    crate::undo::StepLabel::reorder(format!(
                        "space {}",
                        self.space_name(&drag.name)
                    )),
                ),
                // Core takes the dragged row and its place among the rows
                // shown, and puts it at that place in the order
                // `project.toml` holds then (#284), so its neighbours are
                // the file's, not the drag's. Unlike a space order,
                // nothing is re-read first, so no re-read cancels the
                // drop (spec 2026-09-04 request reordering, the #284
                // paragraph and its costs).
                _ => (
                    p.place_environment(
                        &drag.name,
                        drag.working.iter().position(|n| *n == drag.name).unwrap_or(0),
                    ),
                    crate::undo::StepLabel::reorder(format!(
                        "environment {}",
                        self.env_name(&drag.name)
                    )),
                ),
            };
            match written {
                Ok(_) => reordered = Some((t, label)),
                Err(e) => self.toasts.push(format!("cannot reorder: {e}"), ToastKind::Warning),
            }
        }
        // The list cursor is on the dragged item by name already; this
        // scrolls it into view wherever it ended up, committed or snapped
        // back.
        self.select_list_row(drag.tab, &drag.name);
        if let Some((t, label)) = reordered {
            self.record_project_step(t, label);
        }
        true
    }

    /// Pushes a context menu anchored at the pointer: a `Modal::Dropdown`
    /// over a 1x1 anchor at `(x, y)`, so `draw_dropdown`'s existing
    /// flip-near-the-bottom and clamp-to-screen logic places it. Returns
    /// `false` (opening nothing) for an empty item list, so callers can
    /// hand over whatever they built without a guard of their own.
    pub fn open_context_menu(
        &mut self,
        x: u16,
        y: u16,
        items: Vec<crate::components::modal::MenuItem>,
    ) -> bool {
        use crate::components::modal::DropdownState;
        if items.is_empty() {
            return false;
        }
        let selected = DropdownState::first_enabled(&items);
        self.push_modal(Modal::Dropdown(DropdownState {
            anchor: ratatui::layout::Rect::new(x, y, 1, 1),
            items,
            selected,
            // Context menus are lists of commands, not of values, so no row
            // is "the current one" and nothing gets the ✓ marker.
            current: None,
        }));
        true
    }

    /// The right-click menu for a *text* surface under the pointer — Copy
    /// (greyed without a selection there) and, on editable surfaces,
    /// Paste — or `None` when `hit` isn't one: a table/grid cell that
    /// isn't the one under edit, a form field not being edited, a row
    /// background, chrome. The split rule for tables (see the right-click
    /// arm of `App::handle_mouse`): only the cell currently under edit
    /// offers this menu; every other part of a row keeps the row menu.
    ///
    /// Also claims focus for the surface (URL bar, body, the editor pane)
    /// the way a left click there would, minus the caret move, so the
    /// menu's Paste — routed by `App::paste_text` through focus — lands
    /// where the pointer was. The response pane is read-only: Copy only.
    /// Must run *before* the click-away commits, since a commit ends the
    /// edit whose selection Copy would read.
    fn text_surface_menu(&mut self, hit: &Hit) -> Option<Vec<crate::components::modal::MenuItem>> {
        use crate::action::TextSurface;
        use crate::components::modal::MenuItem;
        let mut jq_row = None;
        let (surface, editable) = match hit {
            Hit::UrlBar => {
                self.update(Action::FocusUrl);
                (TextSurface::Url, true)
            }
            Hit::BodyEditor => {
                self.update(Action::FocusPane(PaneId::Editor));
                self.move_editor_caret(SubFocus::Content);
                (TextSurface::Body, true)
            }
            // Only once there is response text to select: an empty pane
            // (nothing sent yet, in flight, an error) offers no menu. The
            // header strip is still the pane to a right click: it registers
            // as the split handle (and its control band) over the pane's
            // hit, and its facts and blank cells opened this menu before it
            // was a handle.
            Hit::Pane(PaneId::Response) | Hit::SplitHandle | Hit::StripControls
                if self.session.response.view().is_some() =>
            {
                (TextSurface::Response, false)
            }
            Hit::JsonRow(row) | Hit::JsonArrow(row) if self.session.response.view().is_some() => {
                jq_row = Some(*row);
                (TextSurface::Response, false)
            }
            // The `jq ` label (a `ResponseJqBar` hit) and the chip are the
            // bar's own row: a right-click there is the bar's text menu.
            Hit::ResponseJqBar | Hit::ResponseJqChip => {
                self.update(Action::FocusPane(PaneId::Response));
                if !self.session.response.set_jq_focus(true) {
                    return None;
                }
                (TextSurface::Jq, true)
            }
            // The table's open input: a cell, or a Checks field, under edit.
            Hit::TableCell { .. } | Hit::CheckField(_) => {
                if self.editor.table_field().and_then(mouse::field_hit).as_ref() != Some(hit) {
                    return None;
                }
                self.update(Action::FocusPane(PaneId::Editor));
                self.move_editor_caret(SubFocus::Content);
                (TextSurface::TableCell, true)
            }
            Hit::VmFormField(field) => {
                let editing_this =
                    self.varmanager.form.editing.as_ref().is_some_and(|e| &e.field == field);
                if !editing_this {
                    return None;
                }
                (TextSurface::VmField, true)
            }
            Hit::VmEntryCell { row, col } => {
                let editing_this = self
                    .varmanager
                    .grid
                    .editing
                    .as_ref()
                    .is_some_and(|e| e.row == *row && e.col == *col);
                if !editing_this {
                    return None;
                }
                (TextSurface::VmCell, true)
            }
            Hit::SettingsControl(field) => {
                // The same split every in-place surface follows: only the
                // field under edit is a text surface. A settings row that
                // is not being typed into keeps whatever menu it has.
                if self.settings.editing != Some(*field) {
                    return None;
                }
                // No focus claim: the Settings tab has no pane focus to
                // take, and the edit already owns the keyboard.
                (TextSurface::Settings, true)
            }
            // The Project tab's open name or cell, the same way.
            Hit::ProjectName | Hit::ProjectTable(_)
                if self.project_tab.field().and_then(mouse::field_hit).as_ref() == Some(hit) =>
            {
                (TextSurface::Project, true)
            }
            _ => return None,
        };
        let has_selection = self.selection_text_of(surface).is_some();
        let copy = if has_selection {
            MenuItem::new("Copy", Action::CopySelection(surface))
        } else {
            MenuItem::disabled("Copy")
        };
        let mut items = vec![copy];
        if editable {
            items.push(MenuItem::new("Paste", Action::Paste));
        }
        // Extracting a selection to a variable — offered on the request's
        // own text and on the response (where it only creates the
        // variable, there being nothing to rewrite); never on the Variable
        // Manager's surfaces, which already *are* variables, nor on the jq
        // bar, whose text is a filter rather than a value.
        // ... nor on the Settings tab, whose values are app preferences
        // rather than request text — and whose tab is reachable with no
        // project open, so there would be nowhere to put the variable.
        // ... nor on the Checks tab's inputs, which take no variables.
        let takes_vars = surface != TextSurface::TableCell || self.editor.caret_takes_vars();
        if takes_vars
            && !matches!(
                surface,
                TextSurface::VmField
                    | TextSurface::VmCell
                    | TextSurface::Jq
                    | TextSurface::Settings
                    | TextSurface::Project
            )
        {
            items.push(if has_selection {
                MenuItem::new("Extract to variable\u{2026}", Action::ExtractSelection(surface))
            } else {
                MenuItem::disabled("Extract to variable\u{2026}")
            });
            items.push(if has_selection {
                MenuItem::new(
                    "Extract to selector\u{2026}",
                    Action::ExtractSelectionToSelector(surface),
                )
            } else {
                MenuItem::disabled("Extract to selector\u{2026}")
            });
        }
        if let Some(row) = jq_row {
            let structural = self.jq_menu_items(row);
            if !structural.is_empty() {
                let mut all = structural;
                all.push(MenuItem::disabled("\u{2500}\u{2500}"));
                all.extend(items);
                items = all;
            }
        }
        Some(items)
    }

    /// The structural (jq) items for visible tree row `row` of the Pretty
    /// view, or empty when the view is not the tree (Raw/Headers, non-JSON).
    fn jq_menu_items(&self, row: usize) -> Vec<crate::components::modal::MenuItem> {
        use crate::components::modal::MenuItem;
        use postui_core::jq::{compose, render_path};
        let response = &self.session.response;
        let Some(view) = response.view() else {
            return Vec::new();
        };
        if view.mode != crate::components::response::ViewMode::Pretty {
            return Vec::new();
        }
        let Some(tree) = response.active_tree() else {
            return Vec::new();
        };
        let Some(full) = tree.full_index_of_visible(row) else {
            return Vec::new();
        };
        let line = tree.line(full);
        // Compose onto the filter whose output is on screen, not the bar
        // text: while a null-yielding or broken filter, or a run that hasn't
        // landed yet, leaves another tree up, the clicked path belongs to
        // *that* tree; piped through the bar's text it would name something
        // else. So every verb here replaces the bar's text, typed text whose
        // run is still in flight included.
        let base = response.jq_tree_code().unwrap_or("");
        let path = tree.jq_path_of(full);
        let multi = response.jq_output_count() > 1;
        let apply = |expr: Option<&str>| Action::JqApply(compose(base, &path, expr));
        let gated = |label: &str, action: Action| {
            if multi {
                MenuItem::disabled(format!("{label}  (collect into array first)"))
            } else {
                MenuItem::new(label, action)
            }
        };
        let mut items = vec![
            gated("Filter to this", apply(None)),
            MenuItem::new("Copy path", Action::CopyJqPath(path.clone())),
        ];
        match &line.container {
            Some(c) if c.is_array => {
                items.push(gated("Count", apply(Some("length"))));
                let keys = tree.first_element_keys(full);
                if !keys.is_empty() {
                    items.push(gated(
                        "Pluck field\u{2026}",
                        Action::JqPluckPrompt {
                            base: base.to_string(),
                            path: path.clone(),
                            keys: keys.clone(),
                        },
                    ));
                    items.push(gated(
                        "Where field\u{2026}",
                        Action::JqWherePrompt { base: base.to_string(), path: path.clone(), keys },
                    ));
                }
            }
            Some(_) => {}
            None => {
                if let (Some(value), Some((array_line, rel))) =
                    (line.scalar_text(), tree.nearest_array_ancestor(full))
                    && !rel.is_empty()
                {
                    let rel_path = render_path(&rel);
                    let array_path = tree.jq_path_of(array_line);
                    let key_label = rel_path.trim_start_matches('.').to_string();
                    let shown = crate::ui::ellipsize(value, 24);
                    items.push(gated(
                        &format!("Only items where {key_label} == {shown}"),
                        Action::JqApply(compose(
                            base,
                            &array_path,
                            Some(&format!("map(select({rel_path} == {value}))")),
                        )),
                    ));
                }
            }
        }
        if multi {
            items.push(MenuItem::new(
                "Collect into array",
                Action::JqApply(postui_core::jq::collect_into_array(base)),
            ));
        }
        let program = crate::ai::program_name(&self.ui_settings.ai_cmd);
        if crate::ai::program_available(&self.ui_settings.ai_cmd) {
            items.push(MenuItem::new("Describe a filter\u{2026}", Action::OpenJqDescribe));
        } else {
            items.push(MenuItem::disabled(format!(
                "Describe a filter\u{2026}  ({program} not found)"
            )));
        }
        items
    }

    /// The selected text on one named surface, or `None` when it has no
    /// selection (or, for the edit-bound surfaces, no edit is live).
    fn selection_text_of(&self, surface: crate::action::TextSurface) -> Option<String> {
        use crate::action::TextSurface;
        match surface {
            TextSurface::Url => self.editor.url.selected_text(),
            TextSurface::Body => self.editor.body_selected_text(),
            TextSurface::Response => self.session.response.selected_text(),
            TextSurface::TableCell => self.editor.table.editing.as_ref()?.input.selected_text(),
            TextSurface::VmField => self.varmanager.form.editing.as_ref()?.input.selected_text(),
            TextSurface::VmCell => self.varmanager.grid.editing.as_ref()?.input.selected_text(),
            TextSurface::Jq => self.session.response.jq_bar().input.selected_text(),
            TextSurface::Settings => self.settings.selected_text(),
            TextSurface::Project => self.project_tab.selected_text(),
        }
    }

    /// The context menu for a right-clicked `hit`, or `None` where a right
    /// click has nothing to offer (pane backgrounds, chrome, an already-open
    /// modal). The row-targeting flows the items dispatch
    /// (`PromptRenameRequest`, `DeleteSelectedRequest`, `DuplicateRequest`,
    /// `ToggleSelectedFolder`) read `sidebar.selected`, which the right-click
    /// handler has already moved onto the clicked row.
    fn context_menu_for(&mut self, hit: &Hit) -> Option<Vec<crate::components::modal::MenuItem>> {
        use crate::components::modal::MenuItem;
        let (row_index, row) = match hit {
            Hit::SidebarRow(i) | Hit::SidebarFolderArrow(i) => {
                (Some(*i), self.sidebar.rows.get(*i)?)
            }
            Hit::VmLeftRow(i) => return self.varmanager.context_menu(*i),
            Hit::ManageRow(i) => {
                return crate::components::manage_list::ManageList::context_menu(
                    self.manage.tab,
                    self.project()?,
                    *i,
                );
            }
            // An option row (either half of it — the radio and the cells all
            // belong to the same record). The right-click handler has
            // already pointed the grid cursor at it, which the menu reads.
            Hit::VmEntryRadio(_) | Hit::VmEntryCell { .. } => {
                return self.varmanager.entry_context_menu(self.project()?);
            }
            // A params/headers/vars row (Task 17, spec §5): the right-click
            // handler has already re-resolved `i` past any commit and
            // normalized the hit to `TableRow` regardless of which part of
            // the row was clicked (see `handle_mouse`), so `i` is a live
            // index into the active tab's map here.
            Hit::TableRow(i) => return self.table_row_context_menu(*i),
            _ => return None,
        };
        // One "Move to space…" row opening the chooser of the other
        // spaces — none at all in a single-space project, where there is
        // nowhere to move to. Computed into a local first so the closure's
        // borrow of `self` doesn't overlap the `vec![]` below (which also
        // borrows `self` via `Action::OpenRequest`/etc.).
        let move_rows = |slug: &str| -> Vec<MenuItem> {
            if self.spaces().len() < 2 {
                return Vec::new();
            }
            vec![MenuItem::new(
                "Move to space\u{2026}",
                Action::PromptMoveRequestToSpace(slug.to_string()),
            )]
        };
        // Whether the row is first / last of its sibling group: Move up /
        // Move down are drawn disabled there.
        let (first, last) = row_index
            .and_then(|i| {
                let sibs = self.sidebar.siblings(i)?;
                let key = row.key();
                Some((sibs.first()?.0 == key, sibs.last()?.0 == key))
            })
            .unwrap_or((true, true));
        let move_item = |label: &'static str, edge: bool, action: Action| {
            if edge { MenuItem::disabled(label) } else { MenuItem::new(label, action) }
        };
        Some(match row {
            Row::Request { slug, broken: None, .. } => {
                let moves = move_rows(slug);
                let mut items = vec![
                    MenuItem::new("Open", Action::OpenRequest(slug.clone())),
                    MenuItem::new("Duplicate", Action::DuplicateRequest),
                    MenuItem::new("Copy as curl", Action::CopyAsCurl(Some(slug.clone()))),
                    MenuItem::new("Replace with curl", Action::ReplaceWithCurl(Some(slug.clone()))),
                    move_item(
                        "Move up",
                        first,
                        Action::MoveRequest { slug: slug.clone(), delta: -1 },
                    ),
                    move_item(
                        "Move down",
                        last,
                        Action::MoveRequest { slug: slug.clone(), delta: 1 },
                    ),
                    MenuItem::new("Rename…", Action::PromptRenameRequest),
                ];
                items.extend(moves);
                items.push(MenuItem::new("Delete", Action::DeleteSelectedRequest));
                items
            }
            // A request whose file doesn't parse can't be loaded into the
            // editor, so "Open" is shown disabled rather than hidden — the
            // menu keeps its shape and the reason is one row away.
            Row::Request { slug, broken: Some(_), .. } => {
                let moves = move_rows(slug);
                let mut items = vec![
                    MenuItem::disabled("Open"),
                    MenuItem::new("Show error…", Action::ShowRequestError(slug.clone())),
                    MenuItem::new("Duplicate", Action::DuplicateRequest),
                    MenuItem::new("Rename…", Action::PromptRenameRequest),
                ];
                items.extend(moves);
                items.push(MenuItem::new("Delete", Action::DeleteSelectedRequest));
                items
            }
            // Spec 2026-11-03 create folders F13: New folder here, Rename
            // and Delete join the folder's own items, as a request row's
            // menu ends in Rename… and Delete.
            Row::Folder { path, expanded, .. } => vec![
                MenuItem::new("New request here…", Action::PromptNewRequestIn(path.clone())),
                MenuItem::new(
                    "Import curl here\u{2026}",
                    Action::ImportCurl { folder: Some(path.clone()) },
                ),
                MenuItem::new("New folder here\u{2026}", Action::PromptNewFolderIn(path.clone())),
                move_item("Move up", first, Action::MoveFolder { path: path.clone(), delta: -1 }),
                move_item("Move down", last, Action::MoveFolder { path: path.clone(), delta: 1 }),
                MenuItem::new(
                    if *expanded { "Collapse" } else { "Expand" },
                    Action::ToggleSelectedFolder,
                ),
                MenuItem::new("Rename\u{2026}", Action::PromptRenameFolder),
                MenuItem::new("Delete", Action::DeleteSelectedFolder),
            ],
        })
    }

    /// The right-click menu for row `i` of the active params/headers/vars
    /// table (Task 17, spec §5): duplicate, delete, and extract its value to
    /// a variable. `None` for the Body tab (no table there) or a row index
    /// past the map's end (the ghost row, or one that vanished under a
    /// commit the caller already resolved past). A name-only row's menu
    /// is its delete alone: no second row is made of one, and it has no
    /// value to extract.
    fn table_row_context_menu(&self, i: usize) -> Option<Vec<crate::components::modal::MenuItem>> {
        use crate::components::modal::MenuItem;
        let spec = self.editor.active_tab.table_spec()?;
        let noun = match self.editor.active_tab {
            EditorTab::Params => "param",
            EditorTab::Headers => "header",
            EditorTab::Vars => "variable",
            _ => spec.noun,
        };
        if i >= self.editor.table_len() {
            return None;
        }
        let delete = MenuItem::new(format!("Delete {noun}"), Action::DeleteTableRow(i));
        if spec.name_only {
            return Some(vec![delete]);
        }
        Some(vec![
            MenuItem::new("Duplicate row", Action::DuplicateTableRow(i)),
            delete,
            MenuItem::new("Extract value to variable…", Action::ExtractToVariable),
            MenuItem::new("Extract value to selector…", Action::ExtractToSelector),
        ])
    }

    /// Whether leaving the editor's current content behind would lose
    /// work: edits to a saved request, or a never-saved scratch with real
    /// content. Every dirty gate checks this.
    fn editor_holds_unsaved(&self) -> bool {
        self.editor.is_dirty() || self.editor.is_scratch_dirty()
    }

    /// [`Self::editor_holds_unsaved`] for a dirty gate, which is about to
    /// leave the open request (open another, quit, switch space…). An open
    /// table cell commits first, as its own undo step, so the gate sees
    /// what was typed there and asks (spec 2026-10-19 R3). The gate never
    /// counts an uncommitted draft instead: that third state was what
    /// every reader of "unsaved" had to learn on #62. So Cancel finds the
    /// cell closed with its typing committed and undoable (R4), as a click
    /// on another request's row already leaves it.
    ///
    /// A value typed on the "+ Add" row with no key is not asked about:
    /// its commit only stashes it in the table until a key arrives, and a
    /// save could not keep it (a row needs a name), so it stays outside
    /// the request and goes with the request, as on main (task #68).
    ///
    /// It commits, so a guard comes first: a move gates through
    /// [`Self::apply_gated`] only when it moves the open request, and one
    /// that does not touch it leaves its cell alone.
    ///
    /// The other open inputs close with the cell (`close_open_inputs`,
    /// task #75): what follows the gate changes the app state, and the
    /// gate's own dialog must not open over a live input whose answer
    /// (`ForceQuit`, a switch) would then run past it.
    fn leaving_unsaved(&mut self) -> bool {
        self.close_open_inputs(true);
        self.editor_holds_unsaved()
    }

    /// Run `then`, which replaces the editor, through the unsaved-changes
    /// confirm (its buttons say `verb`) when the editor holds unsaved
    /// edits. The gate asks before `then` does anything, so a Cancel
    /// leaves no trace of it: creating a project writes nothing until
    /// Save or Discard (task #69).
    ///
    /// `then`'s own answer when it runs; `true` when the gate asks, since
    /// its dialog is a change to draw.
    ///
    /// An input that refuses to close does not stop it (`leaving_unsaved`
    /// goes on past a refusal, task #75's "the dirty gate's check"): a
    /// request's open, create, duplicate or move, or a space switch, writes
    /// nothing a Manager or Settings input belongs to, so the refused
    /// typing can stay open across it
    /// (`a_refused_close_in_the_dirty_gate_check_fails_no_action`). A
    /// change that does touch that state stops first: a project switch or
    /// create through [`Self::apply_gated_or_stop`], whose name keeps the
    /// choice in sight at each call site, and a Replace with curl before it
    /// gets here (`replace_with_curl`).
    fn apply_gated(&mut self, verb: &str, then: Action) -> bool {
        if self.leaving_unsaved() {
            self.dirty_gate(verb, then);
            true
        } else {
            self.apply(then)
        }
    }

    /// [`Self::apply_gated`] for a `then` (a project switch or create) that
    /// stops on an input that refuses to close. Stopping before the gate
    /// instead keeps it from asking first, so a Discard never throws the
    /// request's edits away for a switch that then does not happen
    /// (`a_refused_input_stops_a_project_switch_before_its_gate`).
    ///
    /// It answers `true` whatever happens, not `then`'s answer: a refusal
    /// toasted, and a create's init can toast warnings before its switch
    /// answers `false` (a create at the open project's own path), so
    /// passing `then`'s answer on would leave those undrawn.
    fn apply_gated_or_stop(&mut self, verb: &str, then: Action) -> bool {
        if self.close_inputs_or_stop(true) {
            self.apply_gated(verb, then);
        }
        true
    }

    /// Push the standard unsaved-changes confirm. A slugged request's
    /// "save" path completes synchronously unless the file changed outside
    /// the app, in which case `SaveRequestThen` carries `then` into the
    /// drift confirm; a never-saved scratch has no name yet, so its save
    /// path goes through the Save-as prompt, with `then` deferred until
    /// that save succeeds.
    fn dirty_gate(&mut self, verb: &str, then: Action) {
        self.dirty_gate_split(verb, then.clone(), then);
    }

    /// `dirty_gate` for a follow-on that does not replace the editor by
    /// itself: Discard runs `discard_then`, which has to throw the edits
    /// away on its own.
    fn dirty_gate_split(&mut self, verb: &str, then: Action, discard_then: Action) {
        if self.editor.slug.is_none() {
            self.push_modal(Modal::Confirm {
                title: "Unsaved request".into(),
                body: "This request has never been saved.".into(),
                choices: vec![
                    (
                        's',
                        format!("Save as… & {verb}"),
                        vec![Action::PromptSaveScratch(Box::new(then))],
                    ),
                    ('d', "Discard request".into(), vec![discard_then]),
                ],
            });
            return;
        }
        let current = self.editor.slug.clone().unwrap_or_default();
        self.push_modal(Modal::Confirm {
            title: "Unsaved changes".into(),
            body: format!("\"{current}\" has unsaved changes."),
            choices: vec![
                (
                    's',
                    format!("Save & {verb}"),
                    // One action, not `[SaveRequest, then]`: a save that
                    // finds the file changed outside the app asks first,
                    // and the follow-on has to ride that answer.
                    vec![Action::SaveRequestThen(Box::new(then))],
                ),
                ('d', "Discard changes".into(), vec![discard_then]),
            ],
        });
    }

    /// Shared validate/exists-check/save/refresh/open path for `CreateRequest`
    /// and `SaveRequestAs`: both save a fresh `HttpRequest` (a default one, or
    /// the editor's current one) to a brand-new slug and switch the editor
    /// over to it. `build` receives the slug in case a future caller needs it;
    /// today's callers ignore it.
    /// Returns whether the request was actually saved, so callers with a
    /// deferred follow-up (the scratch gate) only proceed on success.
    /// The display name of the request at `slug` — its `name` from the
    /// listing the project already holds, otherwise the slug leaf (legacy
    /// and broken files). Reads no disk.
    fn request_display(&self, slug: &str) -> String {
        self.project()
            .and_then(|p| p.requests().iter().find(|l| l.slug == slug))
            .map_or_else(|| slug.rsplit('/').next().unwrap_or(slug), |l| l.display_name())
            .to_string()
    }

    /// `folder` (a full path, `"main/accounts"`) spelled as the prompts show
    /// it and `Project::resolve_display_path` reads it: the space, then
    /// each folder's shown name (spec 2026-11-03 create folders F18a: the
    /// TUI uses the display name). The curl import's prompt, the one input
    /// that reads a folder path (F29), is prefilled through here.
    pub(super) fn display_folder_path(&self, folder: &str) -> String {
        self.project().map_or_else(|| folder.to_string(), |p| p.shown_folder_path(folder))
    }

    /// [`Self::display_folder_path`] inside the active space, as the
    /// prompts prefill it: `""` for the space itself, else `"A/B/"`.
    pub(super) fn prompt_folder_prefix(&self, folder: &str) -> String {
        let shown = self.display_folder_path(folder);
        match shown.split_once('/') {
            Some((space, rest)) if space == self.active_space() => format!("{rest}/"),
            _ => String::new(),
        }
    }

    /// Whether the name `to` is the one the request at `slug` already
    /// shows, spelled the same (case included, as a case-only change is a
    /// rename). A
    /// rename to it changes nothing, so the Rename prompt submitted as it
    /// opened (#210) and a paste's `# @name` (replace spec N5) both skip
    /// it before anything else, as an unchanged environment or space
    /// rename does.
    ///
    /// "Before anything else" means before the rename's own checks too:
    /// what asks for nothing refuses nothing, so a file gone from disk is
    /// not reported here, as the curl path already leaves it
    /// (N5). The name is compared as stored, not trimmed: a hand-made
    /// `" Get User "` comes back from the prompt as `Get User`, which is a
    /// change to the stored name and goes through as a rename, as a padded
    /// environment name does. Core's own same-name test (#209) is a
    /// different question, which slug a rename that does go through lands
    /// at, so it trims.
    fn names_request_as_is(&self, slug: &str, to: &str) -> bool {
        to.trim() == self.request_display(slug)
    }

    /// Renames the request at `from` to the name `to`, in its own folder (a
    /// `/` in it is part of the name, spec 2026-11-03 create folders F28),
    /// as one journaled step: `Action::RenameRequest`, and a
    /// replace with curl whose paste carries a `# @name` (replace spec §6).
    /// The editor follows in place, never reloading. A refusal toasts
    /// (`rename_refusal`); whether the action failed is the caller's to
    /// say, since a replace goes on without its rename. `true` when it
    /// renamed.
    pub(super) fn rename_request(&mut self, from: &str, to: &str) -> bool {
        let cursor_on = self.sidebar.selected_slug().as_deref() == Some(from);
        let t = self.begin_op();
        let Some(p) = self.project.as_mut() else {
            self.op_in_flight = false;
            return false;
        };
        match p.rename_request(from, to) {
            Ok((slug, leaf)) => {
                let label = crate::undo::StepLabel::rename(leaf.clone());
                let was_open = self.editor.slug.as_deref() == Some(from);
                let shadowed =
                    self.shadow.as_ref().is_some_and(|s| s.slug.as_deref() == Some(from));
                // The editor and its shadow follow the new slug in place,
                // never reloading. The shadow is re-keyed as the rename's
                // undo and redo re-key it (`after_replay`): the rename is
                // the project step, so the next capture must not see the
                // slug change (it would only re-seed, dropping an edit made
                // in the same event, as a replace with curl makes). Only the
                // key moves; what the shadow holds otherwise is untouched,
                // so no pending edit is swallowed.
                self.follow_move(from, &slug);
                if was_open {
                    // The rename wrote the new display name to
                    // disk; mirror it in both the live fields and
                    // the saved snapshot so a rename alone never
                    // reads as dirty.
                    self.editor.name = Some(leaf.clone());
                    if let Some(saved) = self.editor.saved.as_mut() {
                        saved.name = Some(leaf);
                    }
                    // The shadow takes the name too: a rename that keeps
                    // the slug would otherwise record it as an editor edit,
                    // and undoing that put the old name back over the
                    // file's.
                    if shadowed && let Some(shadow) = self.shadow.as_mut() {
                        shadow.req.name = self.editor.name.clone();
                    }
                }
                // The cursor follows the row through a re-sort
                // (sweep-7 bug b).
                self.land(Landing {
                    cursor: cursor_on.then(|| CursorAim::On(RowKey::Request(slug.clone()))),
                    ..Landing::default()
                });
                self.record_project_step(t, label);
                true
            }
            Err(e) => {
                // The caller may go on (a replace without its rename).
                self.op_in_flight = false;
                let msg = self.rename_refusal(from, &e);
                self.toasts.push(msg, ToastKind::Error);
                false
            }
        }
    }

    /// A refused rename of `from`, in the words the toast reads.
    pub(super) fn rename_refusal(&self, from: &str, e: &postui_core::project::Error) -> String {
        use postui_core::project::Error;
        match e {
            Error::AlreadyExists(taken) => format!("a request named {taken:?} already exists here"),
            Error::BadName(name) if name.trim().is_empty() => {
                "request name cannot be empty".to_string()
            }
            e => format!("could not rename {}: {e}", self.request_display(from)),
        }
    }

    /// Inserts a copy of `key`/`entry` into `tab`'s table at row `at`
    /// (clamped) and puts the cursor on it. The copy keeps `key` when the
    /// table has no row by it (vim's `p` puts exactly what was yanked), and
    /// steps aside to `<key>-copy`, `-copy-2`, … when it does; a Duplicate
    /// always clashes, its source being in the table. The one place the
    /// row menu's Duplicate and the register's put share, so naming,
    /// clamping and the cursor never drift. A wholesale row change is
    /// never coalesced into the keys around it.
    fn insert_row_copy(
        &mut self,
        tab: EditorTab,
        key: &str,
        entry: postui_core::model::Entry,
        at: usize,
    ) {
        self.no_coalesce = true;
        let Some(map) = self.editor.table_map_mut(tab) else {
            return;
        };
        let mut new_key = key.to_string();
        let mut n = 1;
        while map.contains_key(&new_key) {
            new_key = if n == 1 { format!("{key}-copy") } else { format!("{key}-copy-{n}") };
            n += 1;
        }
        let at = at.min(map.len());
        map.shift_insert(at, new_key, entry);
        self.editor.table.set_selected(Some(Stop::Row(at)));
    }

    /// Saves the request in the editor as a new request named `name` and
    /// opens it there (`SaveRequestAs`, `SaveRequestAsThen`); `true` when
    /// it did. The editor holds the same text under its new slug, so the
    /// body's engine state follows it (amendment C2). An unsaved request
    /// is the same request under its first name, so its response and any
    /// send still out for it follow it too (#326). A request that had a
    /// name keeps its own: the new one is another request. Undo of the
    /// save removes the request it made, and the response goes with it
    /// (#322): the unsaved request comes back with none, as a deleted
    /// request comes back with none when its delete is undone (the user's
    /// answer on #322; checks tabs spec, section 7).
    fn save_editor_as(&mut self, name: &str) -> bool {
        self.commit_table_edit();
        let req = self.editor.current_request();
        let before = self.editor.slug.clone();
        if !self.create_or_save_as(name, NewAt::Cursor, move || req) {
            return false;
        }
        self.vim_body_moved(before.as_deref());
        if before.is_none()
            && let Some(slug) = self.editor.slug.clone()
        {
            self.follow_slug(None, &slug);
        }
        true
    }

    /// `create_request_from`, answering only whether the new request is
    /// open in the editor.
    fn create_or_save_as(
        &mut self,
        name: &str,
        at: NewAt<'_>,
        build: impl FnOnce() -> postui_core::model::HttpRequest,
    ) -> bool {
        self.create_request_from(name, at, build) == CreateOutcome::Opened
    }

    /// The level a new item goes in and the item it goes right after, by
    /// the cursor (spec 2026-11-03 create folders F14, F30): beside the
    /// cursor's row in its level (beside a folder row, not in it); last at
    /// the top level with no cursor.
    fn cursor_place(&self) -> (String, Option<RowKey>) {
        let space = self.active_space().to_string();
        let parent = |p: &str| p.rsplit_once('/').map_or(space.clone(), |(d, _)| d.into());
        match self.sidebar.selected_row() {
            Some(Row::Request { slug, .. }) => (parent(slug), Some(RowKey::Request(slug.clone()))),
            Some(Row::Folder { path, .. }) => (parent(path), Some(RowKey::Folder(path.clone()))),
            None => (space.clone(), None),
        }
    }

    /// Writes a new request built by `build` under `name`, placed by `at`,
    /// and opens it. Every outcome but `Opened` toasts why and sets
    /// `last_action_failed` — except no project at all, which is refused
    /// silently: every caller refuses that up front, with its toast. A curl
    /// import's secrets are declared as secret variables with their values,
    /// if any, in the active environment, in the same undo step (its
    /// `export` lines); the caller leaves out names the project has.
    fn create_request_from(
        &mut self,
        name: &str,
        at: NewAt<'_>,
        build: impl FnOnce() -> postui_core::model::HttpRequest,
    ) -> CreateOutcome {
        use postui_core::project::{Error, TreeItem};
        let req = build();
        if self.project.is_none() {
            return CreateOutcome::Refused;
        }
        let (level, after) = match &at {
            NewAt::Import(_) => (String::new(), None),
            NewAt::Cursor => self.cursor_place(),
            NewAt::At { level, after } => (level.clone(), after.clone()),
        };
        let after: Option<TreeItem> = after.map(Into::into);
        // An import's path lands inside the active space: the name typed
        // is relative to it.
        let path = format!("{}/{}", self.active_space(), name.trim_start_matches('/'));
        let empty = match at {
            NewAt::Import(_) => path.rsplit('/').next().unwrap_or_default().trim().is_empty(),
            _ => name.trim().is_empty(),
        };
        // Flushes the outgoing request's open field as its own step before
        // the create, and captures the view an undo returns to.
        let t = self.begin_op();
        let p = self.project.as_mut().expect("checked above");
        let created = match at {
            NewAt::Import(secrets) => p.create_request_with_secrets(&path, req, secrets),
            NewAt::Cursor | NewAt::At { .. } => {
                p.create_request_in(&level, name, after.as_ref(), req)
            }
        };
        // A read-back failure below must not leave the journal entry
        // without a marker to undo it: the file landed either way.
        match created {
            Ok((slug, leaf)) => {
                let label = crate::undo::StepLabel::create(leaf.clone());
                // The editor holds exactly what was written (display name
                // included); the landing opens the new row's folders and
                // puts the cursor on it.
                if !self.land(Landing {
                    open: Some(Open::Request { slug: slug.clone(), buffer: None }),
                    ..Landing::default()
                }) {
                    // The file landed, so the entry is real and keeps its
                    // marker; the editor was never marked saved, so this
                    // counts as a failed save and the deferred step (quit,
                    // switch) does not run. `land` toasted why.
                    self.record_project_step(t, label);
                    self.last_action_failed = true;
                    return CreateOutcome::Unopened(leaf);
                }
                self.editor.mark_saved();
                self.toasts.push(format!("Saved {leaf}"), ToastKind::Success);
                self.record_project_step(t, label);
                CreateOutcome::Opened
            }
            Err(Error::AlreadyExists(taken)) => {
                self.toasts.push(
                    format!("a request named {taken:?} already exists here"),
                    ToastKind::Error,
                );
                self.last_action_failed = true;
                CreateOutcome::Refused
            }
            Err(Error::BadName(_)) if empty => {
                self.toasts.push("request name cannot be empty", ToastKind::Error);
                self.last_action_failed = true;
                CreateOutcome::Refused
            }
            Err(e) => {
                // An import names its path, as it was typed in its space.
                let what = if level.is_empty() { path.as_str() } else { name.trim() };
                self.toasts.push(format!("could not save {what}: {e}"), ToastKind::Error);
                self.last_action_failed = true;
                CreateOutcome::Refused
            }
        }
    }

    /// Rewrites the body through a JSON transform. An empty body is a no-op
    /// (nothing to format), and invalid JSON leaves the buffer exactly as the
    /// user typed it, reporting the parse position in a toast.
    fn transform_body(
        &mut self,
        transform: impl FnOnce(&str) -> Result<String, postui_core::json::JsonError>,
    ) -> bool {
        let text = self.editor.body_text();
        if text.is_empty() {
            return true;
        }
        match transform(&text) {
            Ok(formatted) => {
                // With the body's engine session open, the rewrite is one
                // engine step that `u` takes back (spec §3.7).
                if !self.vim_replace_body(&formatted) {
                    self.editor.set_body_text(&formatted);
                }
                true
            }
            Err(e) => {
                self.toasts.push(e.to_string(), crate::components::toast::ToastKind::Error);
                true
            }
        }
    }

    /// Inserting a token into the body switches its `{{var}}` substitution
    /// on, and says so once.
    fn turn_on_body_vars(&mut self) {
        if !self.editor.substitute_body {
            self.editor.substitute_body = true;
            self.toasts.push("body {{var}} substitution enabled", ToastKind::Success);
        }
    }

    /// A paste reaches the sidebar: it has focus and no modal is above it.
    /// No field is live there (`screen_field` is `None`), so no vim field
    /// claims the paste first. The sidebar takes no text: a paste there
    /// is a curl import (spec 2026-10-15 curl import visibility V1).
    fn sidebar_takes_paste(&self) -> bool {
        self.modals.is_empty() && self.screen == Screen::Main && self.focus == PaneId::Sidebar
    }

    /// A terminal's bracketed paste (`Event::Paste`), from the event loop:
    /// it ends an armed row press first ([`Self::end_armed_press`], #247),
    /// as [`Self::handle_key`] does for a key, then routes the text
    /// ([`Self::paste_text`], which keeps its own check for the edit
    /// flag's waiting screen). That and the footer's handover to the
    /// keyboard ([`Self::hint_from_keys`]) are all it shares with
    /// `handle_key`: the key path's other steps (the quit disarm, the
    /// event-end bookkeeping) do not run for a paste, as they did not
    /// before #247.
    pub fn handle_paste(&mut self, text: &str) -> bool {
        self.end_armed_press();
        // A paste lands where the keyboard is, so it hands the footer's
        // line to the keyboard cursor's input, as a key does, one on the
        // edit flag's waiting screen included.
        let handed = !std::mem::replace(&mut self.hint_from_keys, true);
        let unlingered = self.end_tip_linger();
        self.paste_text(text) || handed || unlingered
    }

    /// Routes pasted text — read from the OS clipboard by `Action::Paste`
    /// (ctrl+v), or delivered whole by a terminal bracketed paste
    /// (`Event::Paste`: cmd+V on macOS, ctrl+shift+V on Linux) — to
    /// whatever text surface owns the caret, mirroring `handle_key`'s
    /// capture order: the top modal's text surface first (a filter-query
    /// modal's query — palette/chooser/var picker — or the focused
    /// `LineInput`), then the response pane's jq bar or live search input,
    /// then the `LineInput` behind the screen field (the editor's cell edit
    /// or URL bar, a Settings or Variables edit), then the body. A live
    /// selection is replaced (GUI semantics);
    /// single-line surfaces flatten line breaks unless they keep them, as
    /// the jq bar does (`LineInput::paste`), the body makes each CRLF and
    /// CR a line break. Returns `false` when nothing
    /// focused accepts text. The sidebar takes none, but imports the
    /// paste's curl (spec 2026-10-15 curl import visibility V1).
    ///
    /// The edit flag's waiting screen takes none; a dialog over it does.
    pub fn paste_text(&mut self, text: &str) -> bool {
        if self.edit_block.is_some() && self.modals.is_empty() {
            return false;
        }
        // A keyboard move takes no paste, as it takes no ctrl+v (spec
        // 2026-11-03 create folders F31: other keys are ignored).
        if self.sidebar.key_move() {
            return false;
        }
        // First, as no modal, field or response surface can be up when it
        // holds; and before the empty check, as an empty paste there still
        // says it holds no curl (V7).
        if self.sidebar_takes_paste() {
            return self.import_pasted_curl(text);
        }
        if text.is_empty() {
            return false;
        }
        // A vim field the engine runs takes the paste itself (plan M3a
        // Deviation 13).
        if let Some(changed) = self.vim_paste(text) {
            return changed;
        }
        if !self.modals.is_empty() {
            // In vim the engine took the paste above, so these arms are
            // arrows', and the file picker's in both profiles (it keeps its
            // folder jump, plan M3b Deviation 13).
            match self.modals.top_mut() {
                Some(crate::components::modal::Modal::Palette(p)) => {
                    p.paste(text);
                    return self.update(Action::Render);
                }
                Some(crate::components::modal::Modal::Chooser(c)) => {
                    return c.paste(text) && self.update(Action::Render);
                }
                Some(crate::components::modal::Modal::FilePicker(p)) => {
                    p.paste(text);
                    return self.update(Action::Render);
                }
                Some(crate::components::modal::Modal::VarPicker(v)) => {
                    return v.paste(text) && self.update(Action::Render);
                }
                _ => {}
            }
            if let Some(i) = self.modals.focused_input_index()
                && let Some(input) = self.modals.focus_input(i)
            {
                input.paste(text);
                return self.update(Action::Render);
            }
            return false;
        }
        // The response pane's text surfaces: the jq bar while focused, else
        // its search input while live. The pane marks the edit itself.
        if self.screen == Screen::Main && self.focus == PaneId::Response {
            if self.session.response.paste_into_jq(text) {
                return self.update(Action::Render);
            }
            return self.session.response.paste_into_search(text) && self.update(Action::Render);
        }
        // Every other field is the `LineInput` `screen_field` names, through
        // the one map `open_text_field_mut` reads: the editor's cell edit or
        // URL bar, a Settings or Variables edit. The map is tab-gated on
        // Manage, so a stale edit (a Variables edit a failed click-away
        // commit left behind another tab) never takes the clipboard from
        // the tab that is actually up.
        if let Some(field) = self.open_text_field_mut() {
            field.paste(text);
            return self.update(Action::Render);
        }
        // The body is the one screen field that is no `LineInput`.
        if self.screen_field() == Some(crate::keyroute::FieldId::Body) {
            return self.editor.paste_body(text) && self.update(Action::Render);
        }
        false
    }

    /// Copies `text` to the clipboard and toasts the outcome:
    /// `success_msg` on success, the shared size/availability warnings
    /// otherwise. The one clipboard-write path for both explicit copy
    /// actions and ctrl+c selection copies.
    fn copy_text_with_toast(&mut self, text: &str, success_msg: String) {
        match self.clipboard.copy(text) {
            crate::clipboard::CopyResult::Copied { .. } => {
                self.clipboard_written = Some(curl_flow::curl_key(text));
                self.toasts.push(success_msg, ToastKind::Success);
            }
            crate::clipboard::CopyResult::OscTooLarge => {
                self.toasts.push(
                    "Too large for the terminal clipboard — use Save body to file, or set clipboard_cmd in config",
                    ToastKind::Warning,
                );
            }
            crate::clipboard::CopyResult::Failed(_) => {
                self.toasts
                    .push("Clipboard unavailable — try Shift+drag to select", ToastKind::Error);
            }
        }
    }

    /// The text of whichever selection currently owns the keyboard, in
    /// focus-priority order: the variable tooltip's (#294; it floats over
    /// everything, and the next key or a press off the tip drops it); in vim the
    /// live engine field's Visual (a
    /// mouse selection there becomes Visual; a modal parks the field, so
    /// it never has one under a modal), the top modal's text field, a
    /// Variable Manager edit, then (on the main screen) a table cell edit,
    /// the URL bar, the body editor, and the response view. `None` when
    /// nothing is selected anywhere — the caller falls back to the key's
    /// normal meaning (ctrl+c quits).
    fn active_selection_text(&mut self) -> Option<String> {
        if let Some(text) = self.tip_text.selected_text() {
            return Some(text);
        }
        if let Some(text) = self.vim_selection_text() {
            return Some(text);
        }
        if let Some(input) = self.modals.focused_input() {
            return input.selected_text();
        }
        if self.screen == Screen::Manage {
            if self.manage.tab == crate::components::manage::ManageTab::Settings
                && let Some(text) = self.settings.selected_text()
            {
                return Some(text);
            }
            if self.manage.tab == crate::components::manage::ManageTab::Project
                && let Some(text) = self.project_tab.selected_text()
            {
                return Some(text);
            }
            if let Some(edit) = self.varmanager.form.editing.as_ref() {
                return edit.input.selected_text();
            }
            if let Some(edit) = self.varmanager.grid.editing.as_ref() {
                return edit.input.selected_text();
            }
            return None;
        }
        if let Some(edit) = self.editor.table.editing.as_ref()
            && let Some(text) = edit.input.selected_text()
        {
            return Some(text);
        }
        if self.editor.url_open()
            && let Some(text) = self.editor.url.selected_text()
        {
            return Some(text);
        }
        // The response pane's own text boxes, in the order paste routes
        // to them, and only while the pane has focus, as paste does: the
        // focused jq bar, then the live search box.
        if self.focus == PaneId::Response {
            if let Some(text) = self.session.response.jq_selected_text() {
                return Some(text);
            }
            if let Some(text) = self.session.response.search_selected_text() {
                return Some(text);
            }
        }
        // Body and response selections are visible highlights — copyable
        // whenever they exist, not only while their pane owns the
        // keyboard.
        if let Some(text) = self.editor.body_selected_text() {
            return Some(text);
        }
        if let Some(text) = self.session.response.selected_text() {
            return Some(text);
        }
        None
    }

    /// Resolves `target` to the text to copy and the success toast to show
    /// on a successful copy. `None` when `target` needs a ready response
    /// and there isn't one (or the header index is out of range).
    fn resolve_copy(&self, target: &CopyTarget) -> Option<(String, String)> {
        // A row's copy: its value, or for a whole-header target `name:
        // value` (spec 2026-10-26 H3). The toast names the row as `shown`
        // on screen, masked or not.
        let header_copy = |name: &str, value: &str, shown: &str| {
            if target.whole_header() {
                (format!("{name}: {value}"), format!("Copied {shown} header"))
            } else {
                (value.to_string(), format!("Copied {shown}"))
            }
        };
        match target {
            CopyTarget::ResponseBody => match self.session.response.state() {
                ResponseState::Ready(d) => {
                    Some((d.body.to_string(), "Copied response body".to_string()))
                }
                _ => None,
            },
            CopyTarget::ResponseView => {
                let ResponseState::Ready(_) = self.session.response.state() else {
                    return None;
                };
                let view = self.session.response.view()?;
                let what = match view.mode {
                    crate::components::response::ViewMode::Headers => "response headers",
                    crate::components::response::ViewMode::Checks => "check results",
                    crate::components::response::ViewMode::Pretty
                    | crate::components::response::ViewMode::Raw => "response body",
                };
                Some((view.view_text(), format!("Copied {what}")))
            }
            // `i` is a line of the Headers tab; the view says which header
            // it is. A sent row copies the header's real value — the row
            // shows the mask, but a copy is the user asking for the value.
            CopyTarget::ResponseHeader(i) | CopyTarget::ResponseHeaderLine(i) => {
                use crate::components::response::HeaderRow;
                let ResponseState::Ready(d) = self.session.response.state() else {
                    return None;
                };
                let (name, value, shown) = match self.session.response.view()?.header_row(*i)? {
                    HeaderRow::Received(j) => d.headers.get(j).map(|(n, v)| (n, v, n))?,
                    HeaderRow::Sent(j) => {
                        d.sent_headers.get(j).map(|h| (&h.name, &h.value, &h.display_name))?
                    }
                    HeaderRow::Divider | HeaderRow::Note => return None,
                };
                Some(header_copy(name, value, shown))
            }
            CopyTarget::Url => Some((self.editor.url.text().to_string(), "Copied URL".to_string())),
            // A row's key is never empty: the table refuses a blank name
            // on the new row and on a rename (`table_editor::commit_key`),
            // so a whole-header copy never reads `: value`.
            CopyTarget::TableRow(i) | CopyTarget::TableHeaderLine(i) => {
                let (key, value) = self.editor.table_row_at(*i)?;
                // A name-only row's copy takes its name.
                let spec = self.editor.active_tab.table_spec()?;
                if spec.name_only {
                    return Some((key.to_string(), format!("Copied {}", spec.noun)));
                }
                Some(header_copy(key, value, key))
            }
            // The real value even while the row shows masked, as the sent
            // section's pill and the tooltip's copy do (spec 2026-10-18 R7);
            // the toast names the row as the screen shows it.
            CopyTarget::ComputedHeader(i) | CopyTarget::ComputedHeaderLine(i) => {
                let computed = &self.editor.computed;
                computed.rows.get(*i).map(|r| {
                    let h = &r.header;
                    let shown = if computed.revealed { &h.name } else { &h.display_name };
                    header_copy(&h.name, &h.value, shown)
                })
            }
        }
    }

    /// Ends the outstanding AI request, if any: kills its command (the
    /// prompt-building job is separate and still reaches the `--debug-ai`
    /// log) and bumps the counter, so a reply already queued is dropped
    /// (`JqAiFinished`).
    fn cancel_ai(&mut self) {
        self.ai_task = None;
        self.ai_request += 1;
    }

    /// Whether anything is waiting on background work that draws a
    /// spinner (a send, a parse, a jq run, an AI request), so ticks must
    /// keep redrawing.
    fn in_flight_ticking(&self) -> bool {
        !self.session.in_flight.is_empty()
            // A background pretty-print animates its own spinner, so ticks
            // must keep coming while one is running — and so does the jq
            // bar's, once a background run outlives its grace period, and
            // its "asking…" while an AI request is outstanding.
            || self.session.response.view().is_some_and(|v| v.parsing)
            || self.session.response.jq_bar().pending.is_some()
            || self.ai_task.is_some()
    }

    /// Whether any tracked animation is still easing toward its target right
    /// now. Drives `Action::Tick`'s redraw decision and the main loop's
    /// adaptive tick period — both sample `Instant::now()` themselves so
    /// `Anims` stays deterministic and this stays cheap to call every frame.
    ///
    /// A tab strip's underline glide starts at paint (#119), so it counts
    /// here only once a draw has shown the switch: right after the `update`
    /// that switched, before any draw, this misses it. The main loop asks
    /// only after drawing every update that asked for a redraw, so it never
    /// misses one there; an update that asked for none changed nothing on
    /// screen yet, and the draw that first shows its tab starts the glide.
    /// A test that settles by ticking until this is false draws first.
    pub fn animating(&self) -> bool {
        self.anims.active(Instant::now())
    }

    /// Drives the production Send-cap breathe while a request is in
    /// flight: if `AnimKey::SendBreathe` has never been set, or a real
    /// send just started after it was last cleared, snaps it to 0 and
    /// starts easing to 1 over `ui_settings.anim_ms.send_breathe` (700ms
    /// by default); each tick after it finishes, retargets to the
    /// opposite pole over the same duration, so it ping-pongs for as long
    /// as `in_flight` stays set. Clears the key once nothing is in flight,
    /// so the next send starts a fresh breathe rather than resuming
    /// mid-pulse. Never called on `Screen::Testbed` — that screen drives
    /// the same `AnimKey` itself via `drive_testbed_pingpong`.
    fn tick_send_breathe(&mut self, now: Instant) {
        // The breathe animates the *open* request's Send cap; another
        // request's background send must not keep it pulsing.
        if !self.session.is_in_flight(&self.editor.slug) {
            self.anims.clear(AnimKey::SendBreathe);
            return;
        }
        let dur = self.ui_settings.anim_ms.send_breathe;
        if self.anims.value(AnimKey::SendBreathe, now).is_none() {
            self.anims.snap(AnimKey::SendBreathe, 0.0);
            self.anims.retarget(AnimKey::SendBreathe, 1.0, dur, now);
            return;
        }
        if self.anims.is_done(AnimKey::SendBreathe, now) {
            let cur = self.anims.value_or(AnimKey::SendBreathe, now, 0.0);
            let target = if cur >= 0.5 { 0.0 } else { 1.0 };
            self.anims.retarget(AnimKey::SendBreathe, target, dur, now);
        }
    }

    /// Starts the hover fade over from 0: snaps `AnimKey::Hover` to 0 and
    /// retargets it to 1 over `ui_settings.anim_ms.hover` (70ms by
    /// default, config-tunable). Called whenever `self.hovered`'s hit
    /// *changes* (see `app/mouse.rs`), so the newly hovered control's fill
    /// eases in rather than jumping.
    pub(crate) fn begin_hover_fade(&mut self) {
        let now = Instant::now();
        self.anims.snap(AnimKey::Hover, 0.0);
        self.anims.retarget(AnimKey::Hover, 1.0, self.ui_settings.anim_ms.hover, now);
        // The URL well runs its own fade off the same call. Its hover is a
        // containment question — the pointer is "on the well" while it is
        // on the lock or the copy chip inside it — so restarting on every
        // hit change (which is what the shared key above does) would dip
        // the well's fill back to rest every time the pointer crossed one
        // of its own chips. It restarts only on entry from outside.
        let inside = self.url_well_hovered_now();
        if inside && !self.url_well_hovered {
            self.anims.snap(AnimKey::UrlWellHover, 0.0);
            self.anims.retarget(AnimKey::UrlWellHover, 1.0, self.ui_settings.anim_ms.hover, now);
        }
        self.url_well_hovered = inside;
    }

    /// Whether the pointer is inside the address bar's URL well as of the
    /// last frame's geometry. `None` pointer (no mouse event yet) or a well
    /// never drawn both read as "outside".
    fn url_well_hovered_now(&self) -> bool {
        let (Some((x, y)), Some(well)) = (self.pointer, self.editor.last_url_area) else {
            return false;
        };
        well.contains(ratatui::layout::Position { x, y })
    }

    /// Starts the focus fade over from 0: snaps `AnimKey::FocusFade` to 0
    /// and retargets it to 1 over `ui_settings.anim_ms.focus` (90ms by
    /// default, config-tunable). Called wherever keyboard focus actually
    /// moves onto a control the address bar animates (today, just
    /// `Action::FocusUrl` — the single option point both the URL keyboard
    /// shortcut and clicking `Hit::UrlBar` go through), so the newly
    /// focused control's lifted fill eases in rather than jumping.
    pub(crate) fn begin_focus_fade(&mut self) {
        let now = Instant::now();
        self.anims.snap(AnimKey::FocusFade, 0.0);
        self.anims.retarget(AnimKey::FocusFade, 1.0, self.ui_settings.anim_ms.focus, now);
    }

    /// Opens the save picker in the Downloads folder (else home) with a
    /// suggested filename; confirming routes through `PickerConfirm`.
    fn open_save_picker(
        &mut self,
        title: &str,
        target: crate::components::file_picker::PickerTarget,
        suggested: &str,
    ) -> bool {
        use crate::components::file_picker::{FilePickerState, default_save_dir};
        self.push_modal(Modal::FilePicker(FilePickerState::new(
            title,
            target,
            &default_save_dir(),
            suggested,
        )));
        true
    }

    /// Pushes `modal` onto the modal stack, driving `AnimKey::ModalOpen`
    /// (the panel-style shell's open-settle): an empty→non-empty push
    /// retargets it from 0 to 1 over `ui_settings.anim_ms.modal_open`
    /// (100ms by default, config-tunable) so the panel fades/settles in;
    /// pushing an additional modal onto an already non-empty stack snaps it
    /// straight to 1 instead — no re-animation for a modal opened on top of
    /// another, and likewise for a handoff push (`modal_handoff`), where
    /// the stack is only momentarily empty between two modals of one
    /// flow. A modal that doesn't dim (`Modal::dims_backdrop`: a dropdown,
    /// the theme picker) is exempted entirely: it has no open transition
    /// (it paints whole on its first frame), and a dropdown often lands on
    /// top of an existing modal stack, so touching `ModalOpen` for it
    /// would wrongly snap a panel modal's own baseline mid-flight.
    ///
    /// A live sidebar row drag, the keyboard move's included, is cancelled
    /// first (spec 2026-11-03 create folders F31), so the dialog takes the
    /// keys.
    pub(crate) fn push_modal(&mut self, modal: Modal) {
        if self.sidebar.drag.is_some() {
            self.finish_sidebar_drag(false);
        }
        if modal.dims_backdrop() {
            let now = Instant::now();
            if self.modals.is_empty() && !self.modal_handoff {
                self.anims.snap(AnimKey::ModalOpen, 0.0);
                self.anims.retarget(
                    AnimKey::ModalOpen,
                    1.0,
                    self.ui_settings.anim_ms.modal_open,
                    now,
                );
            } else {
                self.anims.snap(AnimKey::ModalOpen, 1.0);
            }
        }
        self.modals.push(modal);
    }

    /// Drives every looping motion demo on the hidden testbed screen
    /// (Task 8b): each self-retargets once it finishes, so the demos
    /// animate continuously for as long as the screen is showing, with no
    /// interaction required. Called once per `Action::Tick` while
    /// `self.screen == Screen::Testbed`; every other screen's tick path
    /// never reaches this.
    ///
    /// The underline and hover demos are duration COMPARISON rows: the
    /// user wasn't sure whether the plan's 140ms/70ms felt right against a
    /// reference app with longer transitions, so several candidate
    /// durations are shown side by side, each labeled with its own actual
    /// duration (`components::testbed::draw_motion_section` renders the
    /// labels), so whichever one the user picks maps 1:1 to a config
    /// value. [`Self::drive_testbed_group`] is what keeps every row in a
    /// comparison starting its move at the exact same instant despite
    /// easing over different durations — the only way to compare durations
    /// fairly is to hold every other variable (including "when did it
    /// start moving") fixed.
    ///
    /// The reused `AnimKey`s here (`Hover`, `SendBreathe`,
    /// `ListTravel(Sidebar|Palette)`, and `ToastFade` borrowed with demo-
    /// only integer ids for the duration-comparison rows — real toasts
    /// never reach ids in the 70-500 range, and none of these keys are
    /// wired to anything else yet) can't collide with real usage, since
    /// the testbed is a dead end no other surface is ever drawn alongside.
    ///
    /// `animations = false` (the config kill-switch) still freezes these:
    /// `Anims::retarget` collapses every duration to zero when disabled, so
    /// each demo's very first retarget already lands on its target with
    /// nothing left in flight — `Anims::active` goes false and the main
    /// loop simply stops ticking, exactly like every other animation in
    /// the app.
    fn tick_testbed_demos(&mut self, now: Instant) {
        // Underline slide: four durations compared side by side, all
        // sharing one cycle clock. 500ms was this task's own (unauthorized,
        // now-corrected) demo-slowdown value; kept as the fourth candidate
        // since the reference app the user is comparing against runs
        // noticeably longer than the 140ms plan.
        self.drive_testbed_group(
            &[
                (AnimKey::ToastFade(140), Duration::from_millis(140)),
                (AnimKey::ToastFade(250), Duration::from_millis(250)),
                (AnimKey::ToastFade(400), Duration::from_millis(400)),
                (AnimKey::ToastFade(500), Duration::from_millis(500)),
            ],
            Duration::from_millis(1800),
            now,
        );
        // Hover fade: three durations compared side by side, same
        // synced-cycle treatment.
        self.drive_testbed_group(
            &[
                (AnimKey::ToastFade(70), Duration::from_millis(70)),
                (AnimKey::ToastFade(150), Duration::from_millis(150)),
                (AnimKey::ToastFade(300), Duration::from_millis(300)),
            ],
            Duration::from_millis(1800),
            now,
        );
        // Send breathe: the in-flight breathe from the motion catalog, at
        // its config-tunable plan duration (700ms/pole by default) —
        // continuous, no dwell between poles. Not a duration comparison
        // (there's only ever one copy), so it reads straight from
        // `ui_settings.anim_ms` rather than a literal, keeping the field
        // from going dead ahead of the tasks that wire the rest.
        self.drive_testbed_pingpong(
            AnimKey::SendBreathe,
            0.0,
            1.0,
            self.ui_settings.anim_ms.send_breathe,
            Duration::ZERO,
            now,
        );
        // List travel: the plan duration alongside one alternative
        // (250ms/row) — not synced to each other (each has its own
        // dwell-then-step cadence; a shared clock isn't needed to compare
        // a *stepped* motion the way it is for a continuous ease). The
        // plan row reads `ui_settings.anim_ms.list_travel` (100ms by
        // default) rather than a literal, for the same reason as the
        // breathe demo above; the 250ms alternative stays a literal since
        // it exists purely to be compared against the plan value.
        let mut plan_dir = self.testbed_list_dir_plan;
        self.tick_testbed_list_travel(
            AnimKey::ListTravel(ListId::Sidebar),
            &mut plan_dir,
            self.ui_settings.anim_ms.list_travel,
            Duration::from_millis(900),
            now,
        );
        self.testbed_list_dir_plan = plan_dir;

        let mut alt_dir = self.testbed_list_dir_alt;
        self.tick_testbed_list_travel(
            AnimKey::ListTravel(ListId::Palette),
            &mut alt_dir,
            Duration::from_millis(250),
            Duration::from_millis(900),
            now,
        );
        self.testbed_list_dir_alt = alt_dir;
    }

    /// One looping demo's drive step: if `key` isn't tracked yet, starts it
    /// moving from `pole0` toward `pole1`. Once a move finishes, holds at
    /// the arrived-at value for `dwell_dur` (a `retarget` to the same
    /// value — see [`crate::anim::Anims::is_static`]); once a dwell
    /// finishes, starts the next move toward whichever pole isn't the
    /// current value. A zero `dwell_dur` still takes one extra (near-
    /// instant) tick to flip, since the dwell retarget's own `done()` isn't
    /// checked until the tick after it's set — imperceptible against a
    /// ~33ms tick period.
    fn drive_testbed_pingpong(
        &mut self,
        key: AnimKey,
        pole0: f32,
        pole1: f32,
        move_dur: Duration,
        dwell_dur: Duration,
        now: Instant,
    ) {
        if self.anims.value(key, now).is_none() {
            self.anims.snap(key, pole0);
            self.anims.retarget(key, pole1, move_dur, now);
            return;
        }
        if !self.anims.is_done(key, now) {
            return;
        }
        let cur = self.anims.value_or(key, now, pole0);
        if self.anims.is_static(key) {
            let target = if (cur - pole0).abs() <= (cur - pole1).abs() { pole1 } else { pole0 };
            self.anims.retarget(key, target, move_dur, now);
        } else {
            self.anims.retarget(key, cur, dwell_dur, now);
        }
    }

    /// A duration-comparison selector's drive step: every `(key, move_dur)`
    /// field retargets at the exact same instant, each easing over its
    /// own `move_dur` — so what's compared is purely "does this duration
    /// feel right", with every other variable (start time, target,
    /// underlying geometry) held fixed. Phase changes (move → dwell →
    /// move …) are decided off a single "clock" field — the one with the
    /// longest `move_dur` in the selector — rather than each field's own
    /// timer: by the time the clock's own move finishes, every faster
    /// field has already arrived and been idling at its target, so
    /// forcing the whole selector into a dwell at that instant doesn't cut
    /// any of them off mid-motion. `dwell_dur` is shared by every field.
    fn drive_testbed_group(
        &mut self,
        fields: &[(AnimKey, Duration)],
        dwell_dur: Duration,
        now: Instant,
    ) {
        let &(clock_key, _) = fields
            .iter()
            .max_by_key(|(_, dur)| *dur)
            .expect("a duration-comparison selector always has at least one field");

        if self.anims.value(clock_key, now).is_none() {
            for &(key, dur) in fields {
                self.anims.snap(key, 0.0);
                self.anims.retarget(key, 1.0, dur, now);
            }
            return;
        }
        if !self.anims.is_done(clock_key, now) {
            return;
        }
        let cur = self.anims.value_or(clock_key, now, 0.0);
        if self.anims.is_static(clock_key) {
            let target = if cur <= 0.5 { 1.0 } else { 0.0 };
            for &(key, dur) in fields {
                self.anims.retarget(key, target, dur, now);
            }
        } else {
            for &(key, _) in fields {
                let v = self.anims.value_or(key, now, 0.0);
                self.anims.retarget(key, v, dwell_dur, now);
            }
        }
    }

    /// One list-travel demo's drive step: steps one row at a time across a
    /// 5-row list (indices `0.0..=4.0`), reversing direction at either
    /// end, with a `dwell_dur` pause at each row so the step reads as a
    /// step rather than a blur. `dir` is the caller's own per-demo
    /// direction state (`1` down / `-1` up) — the one bit `Anims` alone
    /// can't recover, since both ends of the range otherwise look like the
    /// same "arrived and dwelling" moment.
    fn tick_testbed_list_travel(
        &mut self,
        key: AnimKey,
        dir: &mut i32,
        move_dur: Duration,
        dwell_dur: Duration,
        now: Instant,
    ) {
        const LAST_ROW: f32 = 4.0;
        if self.anims.value(key, now).is_none() {
            self.anims.snap(key, 0.0);
            *dir = 1;
            self.anims.retarget(key, 1.0, move_dur, now);
            return;
        }
        if !self.anims.is_done(key, now) {
            return;
        }
        let cur = self.anims.value_or(key, now, 0.0);
        if self.anims.is_static(key) {
            if cur <= 0.0 {
                *dir = 1;
            } else if cur >= LAST_ROW {
                *dir = -1;
            }
            let next = (cur + *dir as f32).clamp(0.0, LAST_ROW);
            self.anims.retarget(key, next, move_dur, now);
        } else {
            self.anims.retarget(key, cur, dwell_dur, now);
        }
    }

    /// The toasts' tick ([`crate::components::toast::Toasts::on_tick`]),
    /// the pointer on the curl import notice holding it (#240). Whether a
    /// toast was showing.
    ///
    /// `hovered` follows the frame: outside a drag, `resync_hover`
    /// re-resolves it after each draw, so a notice the stack moved from
    /// under a still pointer is let go. A pointer that left the window
    /// unreported holds it until a motion off it or a focus loss.
    fn tick_toasts(&mut self, now: Instant) -> bool {
        let pointer_on_it = matches!(self.hovered, Some(Hit::CurlNotice(_)));
        self.toasts.hold_curl_notice(pointer_on_it, now);
        self.toasts.on_tick(&mut self.anims, now)
    }

    /// Whether a dialog or the edit flag's waiting screen is up. A new curl
    /// import notice waits for them to go before it joins the toasts, and
    /// the controls of one already up take no clicks meanwhile (spec
    /// 2026-10-15 curl import visibility V10, #240).
    pub(crate) fn dialog_up(&self) -> bool {
        !self.modals.is_empty() || self.edit_block.is_some()
    }

    /// Starts the slide-in of any toast pushed since the last call. Run at
    /// the tail of every input path (`update`, `handle_key`, `handle_mouse`)
    /// so a toast never reaches its first draw settled and then slides in
    /// over itself on the next tick — whichever code path pushed it. A curl
    /// import notice waiting for a dialog to go joins the toasts here once
    /// none is up.
    pub(crate) fn arm_pending_toasts(&mut self) {
        if !self.dialog_up() {
            self.toasts.show_curl_notice();
        }
        let slide = self.ui_settings.anim_ms.toast;
        self.toasts.start_pending_anims(&mut self.anims, Instant::now(), slide);
    }

    /// The response search's note (a wrap, a miss), toasted once at the
    /// event boundary, as Vim's message line shows it (plan M5a
    /// Deviation 4). Whether one was toasted: a miss changes nothing else,
    /// so the frame needs redrawing for the toast alone.
    fn toast_response_note(&mut self) -> bool {
        match self.session.response.take_note() {
            Some(note) => self.update(Action::ShowToast(note, ToastKind::Info)),
            None => false,
        }
    }

    /// Central key router. Order (each step tested):
    /// 1. A CTRL/ALT combo the keymap maps to Quit pre-empts everything,
    ///    including open modals, so ctrl+c always reaches the quit: its
    ///    first press arms it, the second quits (task #85).
    ///
    ///    1a. The key router (`crate::keyroute`): in the vim profile a
    ///    table row runs here (a motion replays its named key through
    ///    steps 1b–6); what it declines goes on unchanged.
    /// 2. An open modal stack captures all remaining input (swallowed keys
    ///    still count as "handled" — they return true).
    /// 3. With no modal open and a non-`Main` screen showing (e.g. the
    ///    Variable Manager), that screen captures all remaining input like
    ///    a modal does: only the small [`screen_escape_whitelist`] of
    ///    global actions (opening the palette on top of the screen,
    ///    quitting, cycling the active env, and the screen open/close
    ///    actions themselves) can
    ///    still fire on a CTRL/ALT combo; every other global shortcut
    ///    (send, save, cycle project, focus URL, …) is *not* reachable
    ///    from here, since none of it is meaningful with the panes it
    ///    targets not even drawn. Anything the screen's own component
    ///    doesn't claim is swallowed rather than falling through to the
    ///    global keymap, so e.g. plain `q` does not quit the app from a
    ///    non-`Main` screen.
    /// 4. On `Screen::Main`, a CTRL/ALT combo prefers the global keymap
    ///    over the focused component (app shortcuts beat editors), falling
    ///    through to the component if unbound.
    /// 5. Plain keys (and unbound modified ones) go to the focused
    ///    component first.
    /// 6. Anything the component ignores falls back to the global keymap.
    ///
    /// Returns whether an action was applied or a modal consumed the key
    /// (i.e. whether the caller should redraw): the OR of every
    /// `self.update(..)` call's result along the branch taken, plus any
    /// modal state change (close/typing) that bypasses `update`.
    ///
    /// The edit flag's waiting screen takes keys before all of it, unless a
    /// dialog is over it (`edit_block.rs`).
    pub fn handle_key(&mut self, ev: KeyEvent) -> bool {
        self.end_armed_press();
        // A key hands the footer's line to the keyboard cursor's input, one
        // on the edit flag's waiting screen included.
        let handed = !std::mem::replace(&mut self.hint_from_keys, true);
        if self.edit_block.is_some() && self.modals.is_empty() {
            return self.blocked_key(ev) || handed;
        }
        // Before the key runs, so the caret's tooltip and its keys are not
        // held back by a tip the pointer has left (#360).
        let unlingered = self.end_tip_linger();
        // Where the keyboard is before this key (plan M4a Deviation 6).
        self.note_pane();
        // The field session catches up first with whatever moved the caret
        // since the last event (an async result, a reload), then with what
        // this key did (spec §3.1).
        self.vim_catch_up();
        let echo = self.key_echo();
        // Every key ends an armed quit; step 1 asks whether this one is
        // its second press (task #85).
        let armed = self.disarm_quit();
        let ran = self.route_key(ev, armed.as_ref());
        // A key ends the tooltip's selection (#294), a copy key after
        // copying it, so a selection the key makes is the one ctrl+c
        // copies next.
        let unselected = self.tip_text.clear_selection();
        self.vim_after_key(ran);
        // A key that does nothing may still drop the pending keys the
        // footer echoes (a refused `<C-w>h`, `9gt` past the strip).
        let changed =
            ran.changed || self.key_echo() != echo || armed.is_some() || unselected || handed;
        // The op safety net at the event boundary, as `dispatch` has one
        // per action: a key handled without an action (a var-form or
        // grid commit) can bail between `begin_op` and its record.
        self.op_in_flight = false;
        let ended = self.vim_event_end();
        let noted = self.toast_response_note();
        self.arm_pending_toasts();
        // Not every key reaches `update` -- Esc on a modal just pops it
        // -- so the gate is re-checked at the event boundary too.
        let regated = self.reraise_startup_config_gate();
        let asked = self.raise_keymap_choice();
        changed || ended || noted || regated || asked || unlingered
    }

    /// Whether a quit asked now is refused: while any dialog is open (task
    /// #85: "The dialog must be resolved and then the application can be
    /// quit"). The quit requests are refused where they come in, by this one
    /// rule: ctrl+c (`route_key` step 1), a command run from the palette or
    /// the `:` line over another dialog (`apply_modal_result`), and the
    /// footer's quit chip, which hides. A dialog's own answer that quits
    /// (the unsaved-changes question's Discard, the startup dialog's Quit)
    /// is not a request from outside it, so it is never refused.
    pub(crate) fn quit_refused(&self) -> bool {
        !self.modals.is_empty()
    }

    /// Refuses a quit request (see [`Self::quit_refused`]): the dialog
    /// keeps its typing and its question. The unsaved-changes question is
    /// a dialog too, so a held or mashed ctrl+c stops on it; `d` is the way
    /// out without saving ("lets not let ^C again discard changes"). The
    /// toast shows once however often the request repeats.
    fn refuse_quit(&mut self) -> bool {
        self.toasts.push_once(CLOSE_THE_DIALOG_FIRST, ToastKind::Info);
        true
    }

    /// Takes down an armed quit (task #85): drops its toast and answers the
    /// combo that armed it, if the toast was still showing. Every key and
    /// every mouse press calls it first, so a quit's two presses are back
    /// to back: a key or a click between them, a copy included, makes the
    /// next press a first one again. Input that is neither (a paste, the
    /// wheel, focus, a response landing) leaves the arm: if it opened a
    /// dialog, the second press is refused like any quit under one, and
    /// otherwise the quit still meets the unsaved-changes gate.
    fn disarm_quit(&mut self) -> Option<KeyCombo> {
        let (id, combo) = self.quit_armed.take()?;
        // An expired toast is left to the tick's prune, which redraws; a
        // live one goes now, and the caller redraws for it.
        let live = self.toasts.is_live(id, Instant::now());
        if live {
            self.toasts.dismiss(id, &mut self.anims);
        }
        live.then_some(combo)
    }

    /// A press of the modified quit combo, once nothing refuses it (task
    /// #85): the second press of the combo that armed the quit, while its
    /// toast shows, quits; any other press arms it. The main keys' route
    /// and the edit flag's waiting screen both go through here.
    fn press_quit_combo(&mut self, combo: KeyCombo, armed: Option<&KeyCombo>) -> bool {
        if armed == Some(&combo) {
            return self.update(Action::Quit);
        }
        let key = crate::keys::format_combo(&combo);
        let id = self.toasts.push_id(format!("Press {key} again to quit"), ToastKind::Info);
        self.quit_armed = Some((id, combo));
        true
    }

    fn route_key(&mut self, ev: KeyEvent, armed: Option<&KeyCombo>) -> router::Ran {
        let ev = crate::keys::normalize_super_keys(ev);
        // cmd+c — SUPER+c, from terminals that report it — is copy-only:
        // copy the live selection, otherwise nothing. It is deliberately
        // not folded onto ctrl+c (whose selectionless meaning is quit): a
        // reflexive mac cmd+c must never quit the app.
        if ev.modifiers.contains(KeyModifiers::SUPER) && matches!(ev.code, KeyCode::Char('c' | 'C'))
        {
            if let Some(text) = self.active_selection_text() {
                self.copy_text_with_toast(&text, "Copied selection".to_string());
            }
            return router::Ran::routed(true);
        }
        let combo = KeyCombo::from_event(&ev);
        // Each keymap read (here, in `key_ctx`, and in `handle_key_routed`
        // once per key it routes) comes before the action it picks is
        // dispatched: an action that swaps `self.keymap` (the Reload
        // command) therefore cannot change the meaning of the key being
        // handled. That is the "never mid-key" guarantee — no copy, no
        // handshake, just ordering.
        let global = self.lookup_key(&combo);
        let modified = ev.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);

        // 1. A modified quit combo pre-empts everything — except that when
        // `active_selection_text` answers text, ctrl+c means "copy" (the
        // GUI meaning). Otherwise it goes on to the quit, a selection over
        // no text included, but vim's V over no text ends instead (below).
        // It quits on a second press of the same combo, right after the
        // first and while its toast shows (task #85): the first changes
        // nothing, so a stray ctrl+c costs no field or drag. The toast is
        // the arm (`disarm_quit`), so it never outlives it. With a dialog
        // open the press is refused, first or second (a dialog can open
        // between them by itself). The quit itself meets the unsaved-
        // changes check.
        if modified && global == Some(Action::Quit) {
            if let Some(text) = self.active_selection_text() {
                self.copy_text_with_toast(&text, "Copied selection".to_string());
                return router::Ran::routed(true);
            }
            // A half-typed key goes, as Vim's ctrl+c cancels it: `d`
            // ctrl+c `d` is not `dd`.
            self.vim_drop_pending();
            if self.quit_refused() {
                return router::Ran::routed(self.refuse_quit());
            }
            // Vim's V over no text: the press ends it (#297, I-2). Any
            // modified quit combo does, as any one copies a selection above.
            if self.vim_ctrl_c_ends_visual() {
                return router::Ran::routed(true);
            }
            return router::Ran::routed(self.press_quit_combo(combo, armed));
        }

        // A live row drag owns Escape: it cancels the drag, nothing else. A
        // keyboard move's too (spec 2026-11-03 create folders F31).
        if ev.code == KeyCode::Esc && self.sidebar.drag.is_some() {
            return router::Ran::routed(self.finish_sidebar_drag(false));
        }
        if ev.code == KeyCode::Esc && self.manage.list.drag.is_some() {
            return router::Ran::routed(self.finish_manage_drag(false));
        }

        // …and a live row drag owns the rest of the keyboard: with a row
        // in flight there is no sane meaning for a key that opens a
        // modal, moves the selection or reorders by keyboard underneath
        // it, so everything but the two escape hatches above (the
        // modified quit combo, Escape) is swallowed here — before modals
        // and before the per-screen routes. The footer says as much: while
        // a drag is live its chips are the cancel keys and nothing else.
        // A keyboard move goes on to the router, whose surface for it
        // binds only its own keys (`Surface::SidebarMove`), and then to
        // `key_move_key`.
        if self.sidebar.mouse_drag() || self.manage.list.drag.is_some() {
            return router::Ran::routed(false);
        }

        // Plan M3b Deviation 4 (the user's decision): ctrl+r shows or hides
        // the secret prompt's value in both profiles, field open or not,
        // ahead of the router (vim's register paste and redo) and of step
        // 1d (arrows' ctrl+r is Send, which used to confirm the prompt).
        if matches!(ev.code, KeyCode::Char('r' | 'R'))
            && ev.modifiers.contains(KeyModifiers::CONTROL)
            && !ev.modifiers.contains(KeyModifiers::ALT)
            && self.modals.toggle_secret_reveal()
        {
            return router::Ran::routed(true);
        }

        // The key router (piece 4 spec §3.1): one snapshot of where the
        // key lands, one lookup. What it declines takes today's routing.
        let ctx = self.key_ctx(&ev);
        match self.router.resolve(ev, &ctx) {
            crate::keyroute::Resolved::Declined => router::Ran::routed(self.handle_key_routed(ev)),
            // The pending keys grew (the footer echoes them), or vim
            // swallowed the key.
            crate::keyroute::Resolved::Consumed => router::Ran::consumed(),
            crate::keyroute::Resolved::Run(steps) => {
                let before = self.history.changes();
                let ran = self.run_steps(steps);
                self.vim_note_change(before);
                ran
            }
        }
    }

    /// Steps 1b–6 of [`Self::handle_key`]: the routing every key the
    /// router declines takes, and every named key a table row replays
    /// (`j` is Down). It never re-enters the router.
    fn handle_key_routed(&mut self, ev: KeyEvent) -> bool {
        // A live keyboard move owns the keyboard as a mouse drag does
        // (spec 2026-11-03 create folders F31).
        if self.sidebar.key_move() {
            return self.key_move_key(ev, 1);
        }
        let combo = KeyCombo::from_event(&ev);
        // A replayed key reads the keymap again: the keymap is only ever
        // swapped by an action, never mid-lookup, so this is the same
        // "one read per key" the first lookup is. The binding takes the
        // key's context (`App::lookup_key`, spec S6a).
        let global = self.lookup_key(&combo);
        let modified = ev.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);

        // 1b. A bound paste combo digs past the layers below: modals and
        // non-Main screens capture all remaining input, but ctrl+v means
        // "insert at the live caret" wherever that caret is —
        // `paste_text` (via `Action::Paste`) does the routing.
        if modified && global == Some(Action::Paste) {
            return self.update(Action::Paste);
        }

        // 1c. A bound undo/redo combo digs past the same layers when a text
        // field is open with keystrokes of its own: ctrl+z means "undo what
        // I typed here" wherever the caret is (spec 2026-09-15, "Routing").
        // With nothing typed, the key falls through to today's routing.
        if modified
            && matches!(global, Some(Action::Undo | Action::Redo))
            && self.open_text_field_edited()
        {
            return self.update(global.expect("matched above"));
        }

        // 1d. A combo bound to Send confirms the top form modal from any
        // focus — field open, field selected, or the button row — the
        // same "confirm the container" chord Send already is on the main
        // screen (spec 2026-09-16). Closes an open field first, so its
        // edit lands as one undo step before the modal's own action
        // dispatches. This deliberately does not gate on `modified`
        // (CONTROL | ALT only) the way 1b/1c do: shift+enter is one of
        // Send's default bindings and carries no CONTROL/ALT modifier,
        // so that gate would silently exclude it. Instead it checks the
        // real key event's own modifiers directly (CONTROL or SHIFT) —
        // not just what the keymap happens to map to `Send` — so a
        // hostile or careless `keys.toml` binding bare `enter` to `send`
        // still cannot make plain Enter take this path: it falls through
        // to the ordinary per-variant Enter-closes-the-field handling
        // instead, same as today.
        if global == Some(Action::Send)
            && ev.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::SHIFT)
            && self.modals.top().is_some_and(crate::components::modal::Modal::is_form)
        {
            if self.modals.field_open() {
                self.modals.close_top_field();
            }
            let Some(res) = self.modals.confirm_top() else {
                return true; // swallowed: nothing to confirm yet (e.g. empty text)
            };
            let changed = self.apply_modal_result(res);
            self.sync_theme_preview();
            return changed;
        }

        // 2. Modals capture all remaining input.
        if !self.modals.is_empty() {
            // alt+b is a toggle: over the open theme picker it closes it
            // (reverting any preview — `Action::Close`'s Chooser branch),
            // instead of being swallowed. `theme_preview` is `Some`
            // exactly while the theme picker is the open chooser, so a
            // project chooser is never mistaken for it.
            if modified
                && global == Some(Action::OpenThemeChooser)
                && self.theme_preview.is_some()
                && matches!(self.modals.top(), Some(crate::components::modal::Modal::Chooser(_)))
            {
                return self.update(Action::Close);
            }
            // The value popup's remove chord needs App (it removes, then
            // rebuilds the popup), so it can't live in the modal's own
            // key handler like the fields editor's chords do. Inert when
            // the chosen scope stores nothing — same as the unpainted 󰅖.
            if ev.modifiers.contains(KeyModifiers::ALT)
                && ev.code == KeyCode::Char('d')
                && matches!(
                    self.modals.top(),
                    Some(crate::components::modal::Modal::MultiPrompt {
                        kind: crate::components::modal::PromptKind::EditVarValue { .. },
                        ..
                    })
                )
            {
                self.remove_from_value_popup();
                return true; // swallowed even when inert — never typed
            }
            // The key that opens Manage opens an edit dialog's row there
            // (#295), as its Manage control does. It is a keymap binding,
            // which the modal's own key handler doesn't see, so it is
            // caught here; only as a ctrl/alt combo, so the dialog keeps
            // its other keys (Tab, Enter, letters). The chip and the
            // control's hint name only such a combo (`Key::Chord`). A
            // dialog with no row swallows it below, as before.
            if combo.ctrl_or_alt()
                && global == Some(Action::OpenManage { tab: None })
                && let Some(res) = self.modals.open_in_manage()
            {
                return self.apply_modal_result(res);
            }
            // `Modal::ConfigEditInvalid`'s "Keep editing" needs App (it
            // stashes the temp path so the resumed editor reopens the
            // user's own work), so — like the value popup's remove chord
            // above — it can't live in the modal's own key handler.
            // Discard needs nothing extra and is handled there instead.
            if let KeyCode::Char(c) = ev.code
                && c.eq_ignore_ascii_case(&crate::components::modal::CONFIG_EDIT_KEEP)
                && let Some(crate::components::modal::Modal::ConfigEditInvalid {
                    file, path, ..
                }) = self.modals.top()
            {
                let (file, path) = (*file, path.clone());
                return self.keep_editing_config_edit(file, path);
            }
            let Some(res) = self.modals.handle_key(ev) else {
                self.sync_theme_preview();
                return true; // typed into modal
            };
            let changed = self.apply_modal_result(res);
            self.sync_theme_preview();
            return changed;
        }

        // 3. A non-Main screen captures all remaining input, like a modal —
        // except the small whitelist of global actions that legitimately
        // work "on top of" any screen still gets first refusal.
        if self.screen != Screen::Main {
            if modified
                && let Some(a) = global.clone()
                && screen_escape_whitelist(&a)
            {
                return self.update(a);
            }
            // The testbed is a dead end, not a screen with content of its
            // own to navigate: `q`/`Esc` quit the app outright rather than
            // returning to `Main` (there's no "prior" state to restore —
            // it's only ever entered at startup), and every other key is
            // swallowed like any other non-`Main` screen.
            if self.screen == Screen::Testbed {
                return match ev.code {
                    KeyCode::Esc | KeyCode::Char('q') => self.update(Action::Quit),
                    _ => true,
                };
            }
            // The tab chord (`Action::CycleTabs`, alt+←/→ by default) walks
            // the Manage screen's strip through the whitelist above — the
            // strip belongs to the shell, so it runs above every tab body's
            // own keys.
            // The Settings tab owns its own row cursor and live field
            // edit, and — unlike the two list tabs below — runs with no
            // project open.
            if self.screen == Screen::Manage
                && self.manage.tab == crate::components::manage::ManageTab::Settings
            {
                return match self.handle_settings_key(ev) {
                    Some(handled) => handled,
                    None => self.unclaimed_screen_key(global),
                };
            }
            // The Project tab: its Name row and header table
            // (`project_settings.rs`).
            if self.screen == Screen::Manage
                && self.manage.tab == crate::components::manage::ManageTab::Project
            {
                return match self.handle_project_key(ev) {
                    Some(handled) => handled,
                    None => self.unclaimed_screen_key(global),
                };
            }
            // The Environments and Spaces tabs: the list's own keys run
            // and anything they don't claim is swallowed like on any other
            // non-`Main` screen.
            if self.screen == Screen::Manage
                && self.manage.tab != crate::components::manage::ManageTab::Variables
            {
                let tab = self.manage.tab;
                let action = match self.project.as_ref() {
                    Some(p) => self.manage.list.handle_key(ev, tab, p),
                    None => None,
                };
                if let Some(a) = action {
                    return self.update(a);
                }
                return self.unclaimed_screen_key(global);
            }
            // A variable-form field under edit owns the keyboard (the
            // field rule): `Esc` and `Enter` both commit through
            // `commit_var_form` -- which needs the mutable project access
            // `VarManager::handle_key`'s shared `&Project` can't give it
            // -- and discard is undo, not Esc. Everything else is
            // forwarded straight to its `LineInput`.
            if self.screen == Screen::Manage && self.varmanager.form.editing.is_some() {
                return self.handle_var_form_key(ev);
            }
            if self.screen == Screen::Manage && self.varmanager.grid.editing.is_some() {
                return self.handle_grid_key(ev);
            }
            let action = {
                let Self { project, varmanager, .. } = self;
                project.as_ref().and_then(|p| varmanager.handle_key(ev, p))
            };
            if let Some(a) = action {
                return self.update(a);
            }
            return self.unclaimed_screen_key(global);
        }

        // 4-exception: with the caret live in the body editor, alt+←/→
        // go to the editor instead of the global tab-cycle binding
        // (`body_takes_chord`, which the footer's tab chip asks too); tab
        // switching from inside the body is mouse-only (ctrl-digits now
        // switch spaces), and everywhere else alt+arrows cycle as before.
        // The shifted variants and alt+backspace need no carve-out: those
        // combos are unbound, so step 4 already falls through to the
        // component.
        if self.body_takes_chord(&combo)
            && let Some(a) = self.focused_component_key(ev)
        {
            return self.update(a);
        }

        // 4. Modified combos prefer the global keymap (app shortcuts beat editors).
        if modified && let Some(a) = global {
            return self.update(a);
        }

        // 4b. A bound Shift+Enter (send, by default) also beats the focused
        // component: plain Enter belongs to editors (newline/commit), but
        // the shifted chord is a global. Only terminals speaking the kitty
        // keyboard protocol can report it; elsewhere it arrives as plain
        // Enter and the ctrl+r/ctrl+enter bindings are the ones that work.
        if ev.code == KeyCode::Enter
            && ev.modifiers.contains(KeyModifiers::SHIFT)
            && let Some(a) = global.clone()
        {
            return self.update(a);
        }

        // 5. The focused component gets plain keys (and unbound modified ones) next.
        if let Some(a) = self.focused_component_key(ev) {
            return self.update(a);
        }

        // 6. Global fallback for plain keys the component ignored.
        if let Some(a) = global {
            return self.update(a);
        }

        false
    }

    /// A plain key a non-`Main` screen's own handler left unclaimed. The
    /// screen swallows it — with one exception: the small whitelist of
    /// global actions that work on top of any screen (the same list the
    /// modified combos get first refusal from) runs from the keymap here,
    /// so a plain key `keys.toml` binds to one reaches the Manage screens
    /// too, even on a tab with no project open. Modified combos never get
    /// here: they took the whitelist before the screen saw them.
    fn unclaimed_screen_key(&mut self, global: Option<Action>) -> bool {
        match global {
            Some(a) if screen_escape_whitelist(&a) => self.update(a),
            _ => true, // swallowed: a plain key never reaches Main's bindings
        }
    }

    /// Keys on the Settings tab. A live field edit owns the keyboard —
    /// `Enter` and `Esc` both commit (the field rule), everything else
    /// types — exactly as the Manage grid's cell edit does; otherwise
    /// up/down walk the rows, left/right aim a Files row's two buttons,
    /// and enter/space activates whatever the cursor is on. `Some` is the
    /// redraw answer for a key the tab claimed; `None` hands an unclaimed
    /// key to the router's [`Self::unclaimed_screen_key`]. `q` is the
    /// keymap's: arrows reaches Quit through the screen whitelist, vim's `q`
    /// is the router's macro prefix (plan M4b Deviation 18).
    fn handle_settings_key(&mut self, ev: KeyEvent) -> Option<bool> {
        use crate::components::settings::SettingsRow;
        // A key on this tab is the keyboard asking for the cursor back:
        // a click away dropped it (see `App::on_hit`), and the very next
        // arrow has to move something the user can see.
        self.settings.focused = true;
        if self.settings.editing.is_some() {
            return Some(match ev.code {
                KeyCode::Esc | KeyCode::Enter => self.commit_settings_edit(),
                _ => {
                    self.settings.type_key(ev);
                    true
                }
            });
        }
        // A named key acts bare only (ctrl+Home/End also jump): any other
        // chord does nothing rather than act as the bare key (piece 4 spec
        // §5.1).
        let plain = ev.modifiers.is_empty();
        let ctrl = ev.modifiers == KeyModifiers::CONTROL;
        Some(match ev.code {
            KeyCode::Esc => self.update(Action::CloseScreen),
            KeyCode::Up if plain => {
                self.settings.move_cursor(-1, self.ui_settings_are_editable());
                true
            }
            KeyCode::Down if plain => {
                self.settings.move_cursor(1, self.ui_settings_are_editable());
                true
            }
            // ctrl+Home/End are a second spelling of Home/End, and what
            // macOS's cmd+↑/↓ fold to (`keys::normalize_super_keys`).
            KeyCode::Home if plain || ctrl => {
                self.settings.move_cursor(i32::MIN / 2, self.ui_settings_are_editable());
                true
            }
            KeyCode::End if plain || ctrl => {
                self.settings.move_cursor(i32::MAX / 2, self.ui_settings_are_editable());
                true
            }
            // Only a Files row has two buttons to choose between; on a
            // settings row the arrows have nothing to aim at.
            KeyCode::Left | KeyCode::Right
                if plain && matches!(self.settings.row(), SettingsRow::File(_)) =>
            {
                self.settings.file_button = usize::from(ev.code == KeyCode::Right);
                true
            }
            KeyCode::Enter | KeyCode::Char(' ') if plain => self.activate_settings_row(),
            // `u` / `:` (undo, palette) are not named here: they reach the
            // router's whitelist from the keymap, like on every screen.
            _ => return None,
        })
    }

    /// Whether the Settings tab's *setting* rows accept input. False
    /// while `config.toml` will not parse: `Config::edit` refuses to
    /// write over it, so every change would be rejected. The file rows
    /// are not governed by this at all -- Edit… and Reset are the two
    /// ways out of a broken `config.toml` (Reset through
    /// `Action::ForceResetConfigFile`, Task 14), so both stay live
    /// regardless; see `activate_settings_row`.
    pub(crate) fn ui_settings_are_editable(&self) -> bool {
        self.config_error.is_none()
    }

    /// Enter/space on the focused Settings row: a checkbox toggles, the
    /// two-state control advances, a text row opens its edit, and a
    /// Files row runs whichever of its two buttons is aimed at. A File
    /// row's Edit… and Reset are always live -- they are the two ways
    /// out of a broken `config.toml`; every other row is a no-op while
    /// it will not parse.
    pub(crate) fn activate_settings_row(&mut self) -> bool {
        use crate::components::settings::{SettingsField, SettingsRow, jq_tab_spelling};
        match self.settings.row() {
            SettingsRow::File(file) => {
                let action = if self.settings.file_button == 0 {
                    Action::EditConfigFile(file)
                } else {
                    Action::ResetConfigFile(file)
                };
                self.update(action)
            }
            _ if !self.ui_settings_are_editable() => true,
            SettingsRow::Setting(SettingsField::Keymap) => {
                let next = match self.profile() {
                    crate::config::KeyProfile::Arrows => crate::config::KeyProfile::Vim,
                    crate::config::KeyProfile::Vim => crate::config::KeyProfile::Arrows,
                };
                self.update(Action::SetKeyProfile(next))
            }
            SettingsRow::Setting(SettingsField::JqTab) => {
                let next = match self.ui_settings.jq_tab {
                    crate::config::JqTab::Menu => crate::config::JqTab::Cycle,
                    crate::config::JqTab::Cycle => crate::config::JqTab::Menu,
                };
                self.update(Action::SetUiString {
                    key: SettingsField::JqTab.key(),
                    value: jq_tab_spelling(next).to_string(),
                })
            }
            SettingsRow::Setting(SettingsField::Indent) => {
                let next = match self.ui_settings.indent {
                    crate::config::IndentKind::Spaces => crate::config::IndentKind::Tabs,
                    crate::config::IndentKind::Tabs => crate::config::IndentKind::Spaces,
                };
                self.update(Action::SetUiString {
                    key: SettingsField::Indent.key(),
                    value: next.spelling().to_string(),
                })
            }
            SettingsRow::Setting(field) => {
                if let Some(on) = field.checkbox(&self.ui_settings) {
                    // The tick is what the user sees, so the tick is what
                    // flips; `ai_confirmed` is stored inverted from it
                    // (the row asks the consent question) and
                    // `SettingsField::checkbox` is the one place that
                    // inversion lives.
                    let ticked = !on;
                    let value = match field {
                        SettingsField::AiConfirmed => !ticked,
                        _ => ticked,
                    };
                    return self.update(Action::SetUiFlag { key: field.key(), value });
                }
                let seed = field.text_value(&self.ui_settings).unwrap_or_default();
                self.settings.begin_edit(field, &seed);
                true
            }
        }
    }

    /// Esc and Enter in a live Settings field edit — the field rule, both
    /// commit. `osc52_limit` and `indent_width` are validated here and
    /// *rejected* rather than coerced: the edit stays open with what was
    /// typed, the stored value stands, and a toast says what was expected.
    /// A write `config.toml` refuses (it no longer parses, or cannot be
    /// written) is the same: the edit stays open with the typing, to save
    /// once the file is fixed, and the toast says why (task #80). The edit
    /// ends only once its write landed.
    pub(crate) fn commit_settings_edit(&mut self) -> bool {
        use crate::components::settings::{SettingsField, parse_indent_width, parse_osc52_limit};
        let Some(field) = self.settings.editing else {
            return false;
        };
        let text = self.settings.field_text().to_string();
        // Nothing was typed: the close writes nothing, as the Variable
        // Manager's does. A write would pin the default the field showed
        // into config.toml, and every state change now closes the field
        // (task #75).
        if field.text_value(&self.ui_settings).as_deref() == Some(text.as_str()) {
            self.settings.end_edit();
            return true;
        }
        let int = match field {
            SettingsField::Osc52Limit => Some(parse_osc52_limit(&text)),
            SettingsField::IndentWidth => Some(parse_indent_width(&text)),
            _ => None,
        };
        let action = match int {
            Some(Ok(value)) => Action::SetUiInt { key: field.key(), value },
            Some(Err(why)) => {
                self.toasts.push(format!("{}: {why}", field.label()), ToastKind::Error);
                return true;
            }
            None => Action::SetUiString { key: field.key(), value: text },
        };
        // Cleared first so the flag read below is this write's own answer
        // (`set_ui_value` sets it when `config.toml` refused the write),
        // then put back: the commit runs inside other actions (through
        // `close_open_inputs`), and their readers want their own action's
        // answer. A caller that stops on the refusal learns it from the
        // edit still being open (`commit_settings_edit_for_click`).
        //
        // The edit stays open across the write, so a refused one still has
        // the typing; nothing the update runs reads the edit, and a landed
        // write ends it before this returns.
        let outer = std::mem::take(&mut self.last_action_failed);
        let redraw = self.update(action);
        let refused = std::mem::replace(&mut self.last_action_failed, outer);
        if !refused {
            self.settings.end_edit();
        }
        redraw
    }

    /// [`Self::commit_settings_edit`] for a click that is about to land
    /// somewhere else, reporting whether that click may proceed.
    ///
    /// A rejected value, or a write `config.toml` refused, keeps the edit
    /// open, so the click has to stop: moving `settings.cursor` out from
    /// under a still-live edit would leave the painted well on a row the
    /// cursor has left, with `editing` and `cursor` naming different rows.
    /// The toast the refusal raised is the answer to the click, and the
    /// typed text is still there to fix.
    pub(crate) fn commit_settings_edit_for_click(&mut self) -> bool {
        self.commit_settings_edit();
        self.settings.editing.is_none()
    }

    /// The body every Settings-tab action shares (`SetUiFlag` /
    /// `SetUiString` / `SetUiInt`): the write and its undo step
    /// ([`Self::write_and_record_ui_value`]). `Config::edit` refuses a
    /// `config.toml` that will not parse, so a refused write says so and
    /// changes nothing — the control keeps painting the value on disk
    /// rather than one that never landed — records nothing, and sets
    /// `last_action_failed`, which the field commit reads to keep its edit
    /// open (task #80).
    fn set_ui_value(&mut self, key: &'static str, value: crate::undo::UiValue) -> bool {
        if let Err(e) = self.write_and_record_ui_value(key, value) {
            self.toasts.push(
                format!("could not save {}: {e}", crate::config::CONFIG_TOML),
                ToastKind::Error,
            );
            self.last_action_failed = true;
        }
        true
    }

    /// A Settings action's write ([`Self::write_ui_value`]) and, once it
    /// landed, its undo step. Each side of the step is the state around
    /// the write ([`Self::held_ui_value`]): the value in effect and
    /// whether `config.toml` carried the key. So the undo of the first
    /// change to an unset key removes the key again rather than writing
    /// the default that was in effect, and a write that changed neither
    /// (clearing an unset AI command) records nothing (task #195).
    ///
    /// Every value is written, the one already in effect too, as before
    /// task #195: a click on the lit segment (jq Tab behavior, Indent) of
    /// a key the file lacks, or a field commit that types the value in
    /// effect another way (`04` for an indent width of 4), writes the key
    /// and records a step whose undo removes it again. That costs one
    /// ctrl+z step whose "Undid change to …" toast shows nothing visibly
    /// changing (only the file does), and the write clears the redo
    /// stack. Judging which values count as
    /// no change before the write would have to guess at state the file
    /// and the session hold (a carried value that reads back as the
    /// default, a session value the file never took), and each guess was
    /// wrong somewhere; the step compares what the file held instead
    /// (task #195, `mine (approved)`).
    ///
    /// `after` is read back from the file rather than worked out from
    /// `value`: which writes remove the key is `Config::save_ui_*`'s
    /// rule, and a copy of it here would drift.
    fn write_and_record_ui_value(
        &mut self,
        key: &'static str,
        value: crate::undo::UiValue,
    ) -> Result<(), String> {
        let before = self.held_ui_value(key);
        self.write_ui_value(key, &crate::undo::HeldUiValue { value, carried: true })?;
        let after = self.held_ui_value(key);
        self.record_config_step(key, before, after);
        Ok(())
    }

    /// `key`'s value in effect, and whether `config.toml` carries the key:
    /// read through `Config`, which owns the file. With no files behind
    /// the app, or a file that will not read, there is nothing to tell,
    /// and the key counts as carried, so its value is written back as
    /// before task #195.
    ///
    /// An uncarried side holds the value in effect, not the default, so
    /// an undo puts back the pre-change state exactly: when the session
    /// runs a value the file never took (a refused keymap write), the
    /// undo leaves the file without the key and the session on that
    /// value, as it was. It gives up the file and the session agreeing
    /// after the undo; writing the session value instead would put a key
    /// into the file it never held.
    ///
    /// The file is asked only whether it carries the key. A carried
    /// value is taken as the one in effect, which is what the Settings
    /// tab last wrote or the last load read; a hand edit since then that
    /// has not been reloaded, or a value that reads back as the default,
    /// is undone to the value in effect, as before task #195, which is
    /// about the absent key.
    fn held_ui_value(&self, key: &'static str) -> crate::undo::HeldUiValue {
        crate::undo::HeldUiValue {
            value: ui_value(&self.ui_settings, key),
            carried: self.config.holds_ui_key(key) != Some(false),
        }
    }

    /// The one write behind a Settings value: saves `held.value` under
    /// `key` in `config.toml` (by `Config::save_ui_*`'s rule, which removes
    /// the key for an empty text), or removes the key when it was not
    /// carried, and once that landed applies the value ([`Self::apply_ui`]).
    /// A Settings action always writes its value as carried.
    ///
    /// It records nothing. The Settings actions record their step around
    /// it ([`Self::write_and_record_ui_value`]); an undo or redo of a `Config` step
    /// replays through it and moves its own step between the stacks, the
    /// way every replay arm calls the layer under the action that
    /// recorded it (task #182: the replay kept its own copy of the
    /// mapping, and a redone clear of the AI command ran an empty one).
    fn write_ui_value(
        &mut self,
        key: &'static str,
        held: &crate::undo::HeldUiValue,
    ) -> Result<(), String> {
        use crate::undo::UiValue;
        match &held.value {
            _ if !held.carried => self.config.remove_ui_key(key),
            UiValue::Flag(v) => self.config.save_ui_flag(key, *v),
            UiValue::Text(v) => self.config.save_ui_string(key, v),
            UiValue::Int(v) => self.config.save_ui_int(key, *v),
        }?;
        self.apply_ui(key, &held.value);
        Ok(())
    }

    /// Applies a Settings value in memory: through [`apply_ui_value`],
    /// the one mapping, and the same `reapply_ui_settings` path
    /// `ReloadFromDisk` uses, so the tab and a hand-edit converge. A
    /// keymap value also swaps the live bindings, warns of the
    /// `keys.toml` letters that shadow vim's (spec §4.4), and drops a
    /// half-typed chord. [`Self::write_ui_value`]'s tail, and called on
    /// its own only by `SetKeyProfile`, which applies even a refused
    /// write (spec §4.2).
    fn apply_ui(&mut self, key: &'static str, value: &crate::undo::UiValue) {
        let mut ui = self.ui_settings.clone();
        apply_ui_value(&mut ui, key, value);
        self.reapply_ui_settings(ui);
        if key == "keymap" {
            self.keymap = self.keymap_for_profile();
            self.warn_of_vim_shadows();
            self.router.clear();
        }
    }

    /// Records a Settings write as one undo step, once it has landed: a
    /// refused write (which changes nothing) never reaches here. `before`
    /// and `after` are what [`Self::held_ui_value`] read around the write,
    /// `after` read back from the file, never the requested value.
    fn record_config_step(
        &mut self,
        key: &'static str,
        before: crate::undo::HeldUiValue,
        after: crate::undo::HeldUiValue,
    ) {
        if before == after {
            return; // no-op commit: nothing to undo, matching the field rule
        }
        self.history.record_no_coalesce(crate::undo::Step {
            kind: crate::undo::StepKind::Config { key, before, after },
            context: crate::undo::Context { slug: None },
        });
    }

    /// Keys while a variable-form field owns the keyboard (the field rule):
    /// `Esc` and `Enter` both commit via `commit_var_form` — discard is
    /// undo, in the field or after close — everything else goes to the
    /// field's own `LineInput`. Always reports a redraw, like a modal
    /// capturing every key while it's open.
    fn handle_var_form_key(&mut self, ev: KeyEvent) -> bool {
        match ev.code {
            KeyCode::Esc | KeyCode::Enter => {
                self.commit_var_form();
            }
            _ => {
                if let Some(edit) = self.varmanager.form.editing.as_mut() {
                    edit.input.handle_key(ev);
                }
            }
        }
        self.update(Action::Render)
    }

    /// Keys while a selector-grid cell owns the keyboard — the same contract
    /// as [`Self::handle_var_form_key`]: `Esc` and `Enter` both commit
    /// (the field rule), anything else goes to the cell's own `LineInput`.
    /// `Tab` commits and opens the next cell in reading order (name, each
    /// field, description, then the next row; [`Self::step_grid_edit`]),
    /// so a freshly created option can be filled in without reaching for
    /// the mouse; a commit that failed keeps its edit and stays put, and fails
    /// the key (`last_action_failed`), as the add-option prompt's refusal
    /// fails its confirm.
    fn handle_grid_key(&mut self, ev: KeyEvent) -> bool {
        let committed = match ev.code {
            KeyCode::Esc | KeyCode::Enter => self.commit_grid_edit(true),
            KeyCode::Tab => self.step_grid_edit(1),
            KeyCode::BackTab => self.step_grid_edit(-1),
            _ => {
                if let Some(edit) = self.varmanager.grid.editing.as_mut() {
                    edit.input.handle_key(ev);
                }
                true
            }
        };
        if !committed {
            self.last_action_failed = true;
        }
        self.update(Action::Render)
    }

    /// `Tab`/`BackTab` inside a live grid cell: commit, then open the cell
    /// one step away in reading order (Task 8's table parity) — a row's
    /// cells are its name, each field, then its description; off the end
    /// of a row wraps to the next row's name, and off the front of one
    /// wraps back to the previous row's description. The ghost row is the far
    /// end in both directions: forward stops there (it becomes a real option
    /// only once its name commits), and there is nothing before row 0's
    /// name cell.
    ///
    /// A commit that failed keeps its own edit (spec §5) and this leaves it
    /// exactly where it is, answering `false` (the commit's own answer); a
    /// ghost-row commit that already walked the edit on into the new
    /// option's first field is likewise left alone.
    ///
    /// The step counts from the committed option's row *after* the commit,
    /// read from the grid cursor, which stays on that option by name (a
    /// rename follows it, N8): the commit's write re-reads the file, so an
    /// edit another program made can have moved the option off the row the
    /// cell was opened at (task #83).
    fn step_grid_edit(&mut self, dir: i32) -> bool {
        let col = self.varmanager.grid.editing.as_ref().map(|e| e.col);
        if !self.commit_grid_edit(true) {
            return false;
        }
        let Some(col) = col else { return true };
        if self.varmanager.grid.editing.is_some() {
            return true;
        }
        let Some(((row, _), (ghost, ncols))) = self
            .project()
            .and_then(|p| Some((self.varmanager.grid_at(p)?, self.varmanager.grid_shape(p)?)))
        else {
            return true;
        };
        // A grid that drew no cell (task #200) has none to walk on to:
        // the commit stands and no edit opens.
        if ncols == 0 {
            return true;
        }
        // The walk's last cell is the ghost row's name, its only cell.
        let last = (ghost * ncols) as i32;
        // A cell the pane dropped after its edit opened (a narrower
        // terminal, task #198, whose commit then was refused: task #199
        // commits it otherwise) sits past the row's last drawn one: Tab
        // goes on to the next row, BackTab back to that last drawn cell.
        let flat = if col >= ncols {
            (row * ncols + ncols) as i32 - i32::from(dir < 0)
        } else {
            (row * ncols + col) as i32 + dir
        };
        let (next_row, next_col) = match flat {
            // Off either end of the grid: the walk stops rather than
            // closing the edit out from under the user — the same cell
            // re-opens, now showing what was just committed.
            f if f < 0 || f > last => (row, col),
            f => (f as usize / ncols, f as usize % ncols),
        };
        self.vm_start_cell_edit(next_row, next_col);
        true
    }

    fn focused_component_key(&mut self, ev: KeyEvent) -> Option<Action> {
        match self.focus {
            PaneId::Sidebar => {
                // Arrow-key browsing moves only the cursor; the selection
                // band stays put on the open request (an Enter that opens
                // the cursor's row retargets the band via
                // `ForceOpenRequest`).
                self.sidebar.handle_key(ev)
            }
            PaneId::Editor => {
                let was_content =
                    self.editor.sub_focus == crate::components::editor::SubFocus::Content;
                let action = self.editor.handle_key(ev);
                if !was_content
                    && self.editor.sub_focus == crate::components::editor::SubFocus::Content
                {
                    self.begin_focus_fade();
                }
                action
            }
            PaneId::Response => {
                self.with_response_search(|response, memory| response.handle_key(ev, memory))
            }
        }
    }

    /// Retargets `AnimKey::ListTravel(Sidebar)` from `prev`'s row (the row
    /// the selection band was on — the previously OPEN request) toward the
    /// newly open request's row, over the config-tunable
    /// `ui_settings.anim_ms.list_travel` (100ms by default). The band
    /// tracks the OPEN request, not the keyboard cursor. Its one caller is
    /// `App::land` (step 7), on every landing: the open row moves when the
    /// open request changes and also when a rebuild re-indexes it. `prev`
    /// is `None` when the band had no row in the space now shown (a space
    /// switch), so nothing fades out from an unrelated row. A no-op when
    /// the open row didn't move, or when nothing is open (`draw`'s own
    /// fallback already snaps to the open row whenever the anim has no
    /// tracked value).
    fn retarget_sidebar_travel(&mut self, prev: Option<usize>) {
        // `sidebar.open_slug` is normally synced from the editor after the
        // full action applies (see `update`); `land` runs mid-arm, so
        // sync it here first to compute the band's real destination.
        self.sidebar.open_slug = self.editor.slug.clone();
        let Some(cur) = self.sidebar.open_row() else {
            return;
        };
        if prev == Some(cur) {
            return;
        }
        let now = Instant::now();
        let key = AnimKey::ListTravel(ListId::Sidebar);
        // An untracked anim has no "current position" to chain from, so
        // the very first move of the session seeds one at `prev`'s row (or
        // `cur`'s, absent a prior selection) before retargeting — a move
        // already in flight instead continues smoothly from wherever it
        // actually is, even if that's not exactly `prev` (e.g. rapid
        // repeats mid-animation).
        if self.anims.value(key, now).is_none() {
            self.anims.snap(key, prev.unwrap_or(cur) as f32);
        }
        // The band crossfades rather than slides: record the row it fades
        // out from (see `Sidebar::band_fade_from`).
        self.sidebar.band_fade_from = prev;
        self.anims.retarget(key, cur as f32, self.ui_settings.anim_ms.list_travel, now);
    }

    /// Re-derives the active editor tab from the user's preferred tab and
    /// the current method, committing an open cell as a normal tab switch
    /// does. Called after every path that can change the method (cycle,
    /// dropdown select, request load, undo snapshot): a preferred Body tab
    /// hops to the first tab while the method sends no body, and comes
    /// back the moment it's enabled again — so switching through a GET
    /// request never permanently loses the user's place
    /// (`Editor::preferred_tab`).
    ///
    /// It moves only the tab: the strip aims its underline as it paints
    /// (#119), so a tab a dispatch passes through on its way (a project
    /// switch's empty GET between two POSTs, #117) is never painted and
    /// starts no glide.
    fn sync_active_tab(&mut self) {
        let preferred = self.editor.preferred_tab;
        let target = if !self.editor.tab_enabled(preferred) {
            EditorTab::from_draw_position(0)
        } else {
            preferred
        };
        if target != self.editor.active_tab {
            // A cell still open commits as an undo step of its own (#66),
            // after the change that moved the tab (a method change). Undo
            // replay drops the edit before it gets here (`apply_snapshot`),
            // and discard, reload and opening another request commit it
            // first (`flush_field_session`), so no step is recorded
            // mid-replay and no cell commits into a request it was not
            // typed into.
            self.commit_table_edit();
            self.editor.active_tab = target;
            self.editor.table.reset();
        }
    }

    /// The "move to space" choosers' rows: every space but `except`, in
    /// `project.spaces` order, each dispatching `action(space)` on pick.
    fn other_space_items(
        &self,
        except: Option<&str>,
        action: impl Fn(String) -> Action,
    ) -> Vec<crate::components::chooser::ChooserItem> {
        self.spaces()
            .iter()
            .filter(|s| Some(s.as_str()) != except)
            .map(|s| crate::components::chooser::ChooserItem {
                label: self.space_name(s),
                detail: None,
                actions: vec![action(s.clone())],
                ..Default::default()
            })
            .collect()
    }

    /// Sets `sidebar.selected` (the keyboard cursor / menu target) to row
    /// `i`. The selection band and its `ListTravel` anim track the OPEN
    /// request, not this cursor, so no anim bookkeeping happens here — the
    /// cursor's own marker (a steady control fill) just moves on the next
    /// draw.
    fn set_sidebar_selected(&mut self, i: usize) {
        self.sidebar.select_row(i);
    }

    /// Closes the dropdown on top and runs `action`, one of its rows' own
    /// (rename, delete), through [`Self::apply_modal_result`]: the close
    /// Enter on a row makes, so a key verb and a button click on the row
    /// get the same housekeeping.
    pub(crate) fn close_dropdown_and_run(&mut self, action: Action) -> bool {
        self.apply_modal_result(ModalResult {
            actions: vec![action],
            close: true,
            ..Default::default()
        })
    }

    /// Pops the top modal on `close` and dispatches each of `res`'s
    /// actions, exactly like the key path used to inline — shared by
    /// `handle_key`'s modal branch and `on_hit`'s modal click arms so a
    /// click and the equivalent keypress can never disagree.
    ///
    /// Stops dispatching the remaining actions the moment one of them is a
    /// failed `Action::VarStruct` (`last_action_failed`) — a sequenced
    /// result like `PromptKind::NewVariableAndInsert`'s `[NewVar,
    /// InsertVarText]` must not run its later, dependent actions (e.g.
    /// inserting a `{{name}}` token) after the mutation they depend on
    /// (declaring `name`) was refused.
    fn apply_modal_result(&mut self, res: ModalResult) -> bool {
        let changes_before = self.history.changes();
        let mut changed = res.close;
        let mut popped = None;
        if res.close {
            popped = self.modals.pop();
            self.vim_palette_ran(popped.as_ref(), changes_before);
            self.vim_line_closed(popped.as_ref());
            // Overlay close is always instant.
            self.anims.snap(AnimKey::ModalOpen, 1.0);
            // A dropdown that closes without dispatching anything (clicked
            // off, Esc) undoes the sidebar pre-selection its right-click
            // made — the cursor marker must not stay stranded on a row the
            // user never acted on. A chosen item (`actions` non-empty)
            // keeps the moved selection instead: its flow reads it.
            if matches!(popped, Some(Modal::Dropdown(_))) {
                let revert = self.sidebar_menu_revert.take();
                if res.actions.is_empty()
                    && let Some(prev) = revert
                {
                    self.sidebar.selected = prev;
                }
            }
            // Closing the theme picker without a commit restores the theme
            // and contrast it opened with. A commit (Enter → ApplyTheme in
            // `res.actions`) keeps what is showing — the live contrast
            // level included, which ApplyTheme then saves.
            if matches!(popped, Some(Modal::Chooser(_))) {
                if res.actions.iter().any(|a| matches!(a, Action::ApplyTheme(_))) {
                    self.theme_preview = None;
                } else {
                    self.revert_theme_preview();
                }
            }
            // A field the modal parked has the caret again: its session goes
            // live before the actions run, so an Undo, Redo or Paste reaches
            // the engine (final review C-1). Without it the palette's Undo
            // skipped the engine, the gate recorded nothing, and an older app
            // step landed over the typed text.
            self.vim_catch_up();
        }
        // A command run from the palette or the `:` line over another
        // dialog is a quit request from outside that dialog: one that quits
        // is refused whole, its leading `CloseField` included, so the
        // dialog keeps its field (task #85, `quit_refused`).
        if matches!(popped, Some(Modal::Palette(_)))
            && self.quit_refused()
            && res.actions.iter().any(Action::quits_under_a_dialog)
        {
            return self.refuse_quit() || changed;
        }
        if let Some(id) = &res.usage {
            self.usage.record(id, crate::usage::now());
        }
        let had_actions = !res.actions.is_empty();
        // A modal these actions push takes over from the one that just
        // closed, so it must not replay the open settle (see
        // `modal_handoff`).
        let outer_handoff = self.modal_handoff;
        self.modal_handoff = res.close && self.modals.is_empty();
        for a in res.actions {
            self.last_action_failed = false;
            changed |= self.update(a);
            if self.last_action_failed {
                break;
            }
        }
        self.modal_handoff = outer_handoff;
        // A refused confirm re-opens the editor it came from, typed state
        // intact — a validation error (name taken, field clash, …) must
        // never cost the user their input. Only text-entry modals come
        // back; a Confirm's choice failing just toasts.
        if had_actions
            && self.last_action_failed
            && matches!(
                popped,
                Some(
                    Modal::Prompt { .. }
                        | Modal::MultiPrompt { .. }
                        | Modal::FieldsEditor(_)
                        | Modal::NewProject { .. }
                )
            )
        {
            // Straight onto the stack, not `push_modal`: the modal never
            // visually left, so re-running the open animation would blink.
            self.modals.push(popped.expect("matched Some above"));
            changed = true;
        }
        changed
    }

    /// Switches the open editor to `target_slug` so an undo/redo step for a
    /// request that isn't the one currently open can proceed — the
    /// `EditorDelta` arm's jump-back handling. On failure
    /// (dirty gate opened, or the open itself failed) it puts `step` back
    /// where its caller popped it from and returns `false`; the caller
    /// must then return `false` without applying anything else.
    fn jump_to_request_for_undo(
        &mut self,
        target_slug: &str,
        redo: bool,
        step: &crate::undo::Step,
        noun: &str,
    ) -> bool {
        // Bypassing the dirty gate is safe only while capture provably
        // missed nothing: the departing editor's state must be exactly
        // what history last saw (the shadow, kept in lockstep with the
        // newest recorded delta). `capture_undo` ran at the top of the
        // Undo/Redo arm, so a mismatch here means a capture bug — degrade
        // to the normal prompt instead of silently dropping edits.
        let shadow_matches = self
            .shadow
            .as_ref()
            .is_some_and(|s| s.slug == self.editor.slug && s.req == self.editor.current_request());
        if self.editor_holds_unsaved() && !shadow_matches {
            // Put the step back on the stack matching its own direction —
            // a tripped guard on a redo must retry as a redo, or Ctrl+Y
            // would silently become an undo.
            if redo {
                self.history.push_redo(step.clone());
                self.dirty_gate("redo", Action::Redo);
            } else {
                self.history.push_undo_no_coalesce(step.clone());
                self.dirty_gate("undo", Action::Undo);
            }
            return false;
        }
        self.land(Landing {
            open: Some(crate::undo::Open::Request { slug: target_slug.to_string(), buffer: None }),
            ..Landing::default()
        });
        if self.editor.slug.as_deref() != Some(target_slug) {
            // The open failed (file gone/broken — `land` already toasted
            // the reason); drop the step.
            return false;
        }
        self.capture_undo(); // re-seed the shadow for the newly opened request
        let display = self.request_display(target_slug);
        self.toasts.push(
            format!("{} {noun} in {display}", if redo { "Redid" } else { "Undid" }),
            ToastKind::Info,
        );
        true
    }

    /// The kind of the step Undo would apply next. Test-only.
    #[cfg(test)]
    pub(crate) fn history_top_kind_for_test(&self) -> Option<&crate::undo::StepKind> {
        self.history.peek_undo().map(|s| &s.kind)
    }

    /// Applies one popped step in the given direction and pushes it onto
    /// the opposite stack. Returns false when the step could not be
    /// applied (it is then dropped — spec: failure handling).
    ///
    /// A project step whose files held text it did not leave is not
    /// applied: that text is taken back in its place, as a step pushed
    /// onto the opposite stack, the popped step goes back on its own, and
    /// the call returns true (#283).
    fn apply_undo_step(&mut self, step: crate::undo::Step, redo: bool) -> bool {
        use crate::undo::StepKind;
        match &step.kind {
            StepKind::EditorDelta { slug, before, after, before_cursor, after_cursor } => {
                if *slug != self.editor.slug {
                    let Some(target_slug) = slug.clone() else {
                        // A scratch request has no slug to reopen; once it's
                        // been replaced its steps are unusable.
                        self.toasts
                            .push("cannot undo: that unsaved request is gone", ToastKind::Error);
                        return false;
                    };
                    if !self.jump_to_request_for_undo(&target_slug, redo, &step, "edit") {
                        return false;
                    }
                    // fall through to the normal same-request apply below
                }
                let (target, cursor) = if redo {
                    ((**after).clone(), *after_cursor)
                } else {
                    ((**before).clone(), *before_cursor)
                };
                // Focus and the caret stay where they are (the snapshot
                // swap re-places the editor's own caret against the new
                // fields) — undo never moves focus, as on the Manage screen.
                // A table cursor whose row the swap removes goes back to the
                // step's spot (task #121).
                self.editor.apply_snapshot(&target, cursor);
                self.sync_active_tab();
                // The applied state IS the new shadow; without this the
                // capture hook would record the undo as a fresh edit.
                self.seed_shadow(self.editor.slug.clone(), target);
                if redo {
                    self.history.push_undo_no_coalesce(step.clone());
                } else {
                    self.history.push_redo(step.clone());
                }
                true
            }
            StepKind::Project { id, label, before, after } => {
                // The replay restores `state.toml`, so the active
                // space can move under the app (undoing a space delete
                // goes back into the deleted space). `after_replay` needs
                // to know where it started to announce the change. Same
                // for the active environment, which the entry's own
                // `active_env` transition moves.
                let space_before = self.active_space();
                let env_before = self.active_env().map(str::to_string);
                let Some(p) = self.project.as_mut() else {
                    return false;
                };
                let expected = if redo { p.next_redo() } else { p.last_entry().map(|(id, _)| id) };
                if expected != Some(*id) {
                    // Stale: the caller drops it and carries on to the
                    // step beneath. (`Action::Undo`/`Redo` check this
                    // before popping, so this is belt and braces.)
                    return false;
                }
                let result = if redo { p.redo() } else { p.undo() };
                let verb = if redo { "redo" } else { "undo" };
                let reorder = matches!(label.verb, crate::undo::Verb::Reorder);
                match result {
                    // The step's files held text it did not leave, and the
                    // project took that text back in place of replaying
                    // the step (#283; spec 2026-11-11 outside edit undo
                    // step, R4 to R6). The step goes back where it was
                    // popped from, and a step for the text taken back goes
                    // on the other stack, with one view for both sides.
                    Ok(Some(u)) if !u.outside.is_empty() => {
                        let view = Box::new(self.view());
                        self.after_replay(
                            &u,
                            &view,
                            &view,
                            false,
                            &space_before,
                            env_before.as_deref(),
                        );
                        self.sync_marked_entry();
                        let taken = crate::undo::StepLabel::outside(&u.outside, redo);
                        let back = if redo { "Undo" } else { "Redo" };
                        self.toasts.push(
                            format!("{}. {back} brings them back.", taken.toast(redo)),
                            ToastKind::Warning,
                        );
                        let found = crate::undo::Step {
                            kind: StepKind::Project {
                                id: u.id,
                                label: taken,
                                before: view.clone(),
                                after: view,
                            },
                            context: crate::undo::Context { slug: self.editor.slug.clone() },
                        };
                        if redo {
                            self.history.push_redo(step.clone());
                            self.history.push_undo_no_coalesce(found);
                        } else {
                            self.history.push_undo_no_coalesce(step.clone());
                            self.history.push_redo(found);
                        }
                        true
                    }
                    Ok(Some(u)) => {
                        self.after_replay(
                            &u,
                            before,
                            after,
                            reorder,
                            &space_before,
                            env_before.as_deref(),
                        );
                        // `marked_entry` tracks the journal's top as the
                        // app last saw it: a replay moved it, so re-read.
                        self.sync_marked_entry();
                        let msg = label.toast(redo);
                        self.toasts.push(msg, ToastKind::Info);
                        if redo {
                            self.history.push_undo_no_coalesce(step.clone());
                        } else {
                            self.history.push_redo(step.clone());
                        }
                        true
                    }
                    // The journal emptied under the marker: nothing to
                    // replay, and the step is dropped.
                    Ok(None) => false,
                    Err(e) => {
                        let msg = if reorder {
                            format!("could not {verb} the reorder: {e}")
                        } else {
                            format!("could not {verb}: {e}")
                        };
                        self.toasts.push(msg, ToastKind::Error);
                        // `replay` puts the entry back on the stack it came
                        // from only after a *mid-replay* failure; a refused
                        // preflight returns before that and drops the entry
                        // for good. So the marker follows its entry: kept
                        // for the retry, dropped when the entry is gone
                        // (today's "the failed step is dropped").
                        let kept = self.project().is_some_and(|p| self.entry_on_top(p, *id, redo));
                        self.sync_marked_entry();
                        if kept {
                            if redo {
                                self.history.push_redo(step.clone());
                            } else {
                                self.history.push_undo_no_coalesce(step.clone());
                            }
                        }
                        false
                    }
                }
            }
            StepKind::Config { key, before, after } => {
                let value = if redo { after } else { before };
                match self.write_ui_value(key, value) {
                    Ok(()) => {
                        let verb = if redo { "Redid" } else { "Undid" };
                        let label = crate::components::settings::SettingsField::from_key(key)
                            .map(crate::components::settings::SettingsField::label)
                            .unwrap_or(key);
                        self.toasts.push(format!("{verb} change to {label}"), ToastKind::Info);
                        if redo {
                            self.history.push_undo_no_coalesce(step.clone());
                        } else {
                            self.history.push_redo(step.clone());
                        }
                        true
                    }
                    // A refused write (config.toml hand-broken meanwhile)
                    // drops the step rather than keeping it for a retry:
                    // spec 2026-09-16 field states, "popped anyway,
                    // matching how a skipped `Project` marker behaves".
                    Err(e) => {
                        self.toasts.push(format!("could not undo: {e}"), ToastKind::Error);
                        false
                    }
                }
            }
            StepKind::ConfigFile { file, before, after } => {
                let bytes = if redo { after.clone() } else { before.clone().unwrap_or_default() };
                let name = match file {
                    crate::action::ConfigFile::Config => crate::config::CONFIG_TOML,
                    crate::action::ConfigFile::Keys => crate::config::KEYS_TOML,
                };
                let result = if !redo && before.is_none() {
                    self.config.write_validated(name, "")
                } else {
                    self.config.write_validated(name, &bytes)
                };
                match result {
                    Ok(()) => {
                        self.update(Action::ReloadFromDisk);
                        let verb = if redo { "Redid" } else { "Undid" };
                        self.toasts
                            .push(format!("{verb} reset of {}", file.name()), ToastKind::Info);
                        if redo {
                            self.history.push_undo_no_coalesce(step.clone());
                        } else {
                            self.history.push_redo(step.clone());
                        }
                        true
                    }
                    Err(e) => {
                        self.toasts.push(format!("could not undo: {e}"), ToastKind::Error);
                        false
                    }
                }
            }
        }
    }
}

/// The one mapping from a written Settings value to what it means in
/// memory, shared by the Settings actions and the undo replay through
/// [`App::write_ui_value`]. It mirrors what `Config::save_ui_*` left on
/// disk: an empty text value removed its key, so what applies is the
/// key's default (the default AI command, no clipboard command).
fn apply_ui_value(ui: &mut crate::config::UiSettings, key: &str, value: &crate::undo::UiValue) {
    use crate::config::{IndentKind, JqTab, KeyProfile, UiSettings};
    use crate::undo::UiValue;
    match (key, value) {
        ("animations", UiValue::Flag(v)) => ui.animations = *v,
        ("hover_hints", UiValue::Flag(v)) => ui.hover_hints = *v,
        ("curl_button", UiValue::Flag(v)) => ui.curl_button = *v,
        ("ai_confirmed", UiValue::Flag(v)) => ui.ai_confirmed = *v,
        ("ai_cmd", UiValue::Text(v)) => {
            ui.ai_cmd = if v.is_empty() { UiSettings::default().ai_cmd } else { v.clone() }
        }
        ("clipboard_cmd", UiValue::Text(v)) => {
            ui.clipboard_cmd = (!v.is_empty()).then(|| v.clone())
        }
        ("jq_tab", UiValue::Text(v)) => {
            ui.jq_tab = if v == "menu" { JqTab::Menu } else { JqTab::Cycle }
        }
        // "" is the unset keymap the first answer replaced (an undo of
        // that answer writes it back).
        ("keymap", UiValue::Text(v)) => ui.keymap = KeyProfile::from_spelling(v),
        ("indent", UiValue::Text(v)) => {
            ui.indent = IndentKind::from_spelling(v).unwrap_or_default()
        }
        ("osc52_limit", UiValue::Int(v)) => ui.osc52_limit = *v,
        ("indent_width", UiValue::Int(v)) => ui.indent_width = *v,
        // A key that writes to disk but applies to nothing is the "state
        // that never landed" defect wearing the other shoe. Keys are
        // `&'static str` from `SettingsField::key`, and a replayed step
        // carries the key and value kind its action wrote through here,
        // so this can only be a typo in a new key's wiring.
        (other, value) => debug_assert!(false, "no setting {other:?} taking {value:?}"),
    }
}

/// `ui`'s value for the Settings `key`, in the shape the Settings action
/// writes it: the inverse of [`apply_ui_value`]. An unset clipboard
/// command or keymap reads as `""`, which writes as no key. Panics (in a
/// debug build) only on a typo `Action::SetUi*` can't otherwise reach,
/// the same contract as `apply_ui_value`'s `debug_assert!` arm.
fn ui_value(ui: &crate::config::UiSettings, key: &str) -> crate::undo::UiValue {
    use crate::undo::UiValue;
    match key {
        "animations" => UiValue::Flag(ui.animations),
        "hover_hints" => UiValue::Flag(ui.hover_hints),
        "curl_button" => UiValue::Flag(ui.curl_button),
        "ai_confirmed" => UiValue::Flag(ui.ai_confirmed),
        "ai_cmd" => UiValue::Text(ui.ai_cmd.clone()),
        "clipboard_cmd" => UiValue::Text(ui.clipboard_cmd.clone().unwrap_or_default()),
        "jq_tab" => {
            UiValue::Text(crate::components::settings::jq_tab_spelling(ui.jq_tab).to_string())
        }
        "keymap" => UiValue::Text(ui.keymap.map_or(String::new(), |p| p.spelling().to_string())),
        "indent" => UiValue::Text(ui.indent.spelling().to_string()),
        "osc52_limit" => UiValue::Int(ui.osc52_limit),
        "indent_width" => UiValue::Int(ui.indent_width),
        other => {
            debug_assert!(false, "no setting named {other:?}");
            UiValue::Text(String::new())
        }
    }
}

/// The only global actions a modified (ctrl/alt) combo may still trigger
/// while a non-`Main` screen (e.g. the Variable Manager) has captured
/// input: opening a modal on top of the screen (today, just the command
/// palette and the theme chooser — the spec's "the modal stack works on
/// top unchanged"), the
/// screen open/close actions themselves, quit, re-reading the project and
/// config from disk (alt+shift+r — the files a non-`Main` screen shows are
/// exactly the ones a user edits in another window, and the Environments
/// and Spaces tabs bind a bare `r` to Rename, and alt+r toggles the screen
/// itself), cycling the active
/// environment (alt+x) — the one Main shortcut whose target state, the
/// active env, is also meaningful inside the Variable Manager (it shows
/// per-env values; `SwitchEnv` re-syncs the Manager) — and the space
/// switchers (ctrl-digits, alt+c / alt+shift+c), since spaces are global
/// context that the Manage screen itself is scoped to. Everything else in
/// the global keymap (send, save, cycle project, focus URL, …) targets
/// panes that aren't even drawn while a non-`Main` screen is open, so it
/// must not be reachable from here — see the Task 9 review finding this
/// whitelist fixes: an unbounded carve-out let ctrl+enter send the loaded
/// request invisibly, alt+u silently reassign focus, etc.
fn screen_escape_whitelist(action: &Action) -> bool {
    matches!(
        action,
        Action::OpenPalette
            | Action::CycleTabs(_)
            | Action::OpenThemeChooser
            | Action::OpenManage { .. }
            | Action::CloseScreen
            | Action::ReloadFromDisk
            | Action::EditConfigFile(_)
            | Action::Quit
            | Action::Undo
            | Action::Redo
            | Action::CycleEnv(_)
            | Action::CycleSpace(_)
            | Action::JumpSpace(_)
            | Action::OpenSpaceChooser
    )
}

/// `id`'s one-line buffer, or none when that field is not open, is the
/// body, or is a modal's or the response pane's (those live elsewhere).
/// Takes the parts of `App` that hold one, which leave the body free, so
/// a carry out of the body can hold both (amendment C3). The one map from
/// a screen field to its `LineInput`: `App::open_text_field_mut` and the
/// vim seam's sessions read it.
fn line_buf<'a>(
    id: crate::keyroute::FieldId,
    url: &'a mut LineInput,
    table: &'a mut crate::components::table_editor::TableEditorState,
    varmanager: &'a mut VarManager,
    settings: &'a mut crate::components::settings::SettingsTab,
    project: &'a mut crate::components::project_tab::ProjectTab,
) -> Option<&'a mut LineInput> {
    use crate::keyroute::FieldId;
    match id {
        FieldId::Url => Some(url),
        // A cell, or a Checks field: the table's one open input.
        FieldId::TableCell { .. } | FieldId::CheckField(_) => {
            table.editing.as_mut().map(|e| &mut e.input)
        }
        FieldId::VmForm(_) => varmanager.form.editing.as_mut().map(|e| &mut e.input),
        FieldId::VmGrid { .. } => varmanager.grid.editing.as_mut().map(|e| &mut e.input),
        FieldId::Settings(_) => settings.editing.is_some().then(|| settings.input_mut()),
        FieldId::ProjectName => project.name_input_mut(),
        FieldId::ProjectCell { .. } => project.table.editing.as_mut().map(|e| &mut e.input),
        _ => None,
    }
}

#[cfg(test)]
mod checks_tests;
mod curl_flow;
#[cfg(test)]
mod curl_tests;
#[cfg(test)]
mod dialog_tests;
#[cfg(test)]
mod dot_tests;
mod edit_block;
#[cfg(test)]
mod edit_block_tests;
#[cfg(test)]
mod ex_tests;
#[cfg(test)]
mod field_tests;
#[cfg(test)]
mod global_tests;
#[cfg(test)]
mod key_invariant_tests;
#[cfg(test)]
mod key_matrix_tests;
mod landing;
mod mouse;
#[cfg(test)]
mod pane_tests;
mod panes;
mod project_settings;
#[cfg(test)]
mod project_tests;
#[cfg(test)]
mod resize_tests;
#[cfg(test)]
mod response_conformance_tests;
mod router;
pub mod start_at;
#[cfg(test)]
mod tab_underline_tests;
#[cfg(test)]
mod tests;
mod verbs;
mod vim_seam;
