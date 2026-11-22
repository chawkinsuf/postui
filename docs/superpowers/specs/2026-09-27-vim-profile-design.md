# Vim profile (piece 4) — design

Status: approved by the user 2026-09-28, after a section-by-section
review (drafted by Claude 2026-09-27). The user decided all
three open questions on 2026-09-27, each by accepting my recommendation
(§10). Piece 4 of the vim rebuild. It implements §6–§9 of the target key list
(`docs/superpowers/specs/2026-09-27-vim-target-keys.md`, "the key list")
and integrates piece 3's text engine into every text surface. Where this
spec and the key list disagree, the key list wins and this spec is fixed.
It supersedes `2026-09-18-vim-mode-design.md` for everything outside the
text engine.

Every decision is labelled:

- `you`: one of your stated rules, or a choice you made on 2026-09-27.
- `mine`: my recommendation. Accept, change or reject it.
- `earlier`: decided during the vim-mode rounds, and I can't show it was
  yours. It is a default, not a rule.

## 1. Background

Branch `vim-mode` added a vim profile in 155 commits over seven sweep
rounds. The review of 2026-09-27 found the router sound in intent but
grown by special cases. `Router::resolve` has 17 order-dependent
early-return arms, 7 pending mechanisms, 5 count accumulators and about 14
App→Router setter seams. One drifted copy of the "is a field open" gate
made a real wrong edit: `daw` in an open table cell committed the cell and
added a row. You decided not to merge the branch and to rebuild from
`main` in four pieces (`you`). This is piece 4. It runs last. It depends
on piece 2 (undo and list-cursor model) and piece 3 (the text engine),
and it uses `vim-mode` as reference only.

## 2. Goals and success criteria

Goals:

1. A vim user can use the whole app with common keys at once, and it
   doesn't feel like "vim in the text boxes" (`you`).
2. The arrows profile stays complete and modeless. Nothing requires vim
   (`you`, rule 4).
3. There is no default profile. You pick vim or arrows on first launch
   (`you`).
4. One router with one pending machine and one table, so a key's meaning
   is looked up once and never guessed again later.

Success criteria. Piece 4 is done when all of these hold:

- Every tier-1 row of key-list §6–§9, and every tier-2 row this spec
  ships (§9, M5), has at least one App-level behavioural test in the
  matrix of §8. The coverage test proves it.
- Every row marked Out has a negative test. The key does nothing else,
  and the next key is not eaten.
- Every named action and every list verb can be reached by keyboard in
  both profiles. The reachability test in §8 checks this.
- Every change a key makes passes the undo-restores-exactly check in §8
  (`you`, rule 1).
- The acceptance tmux sweep in §8 passes: every scripted step matches,
  and there is no data loss or wrong edit.
- `Router::resolve` has no early-return arm ordered for correctness. A
  key's meaning is exactly one table lookup plus the pending machine's
  transition.

## 3. Architecture

### 3.1 Where the router sits

`App::handle_key_inner` (`crates/postui/src/app.rs:9846`) keeps its
numbered steps. The router goes in one place: after the super-key
normalization, the cmd+c copy, step 1 (the modified-quit escape hatch)
and the two live-drag guards, and before step 1b. Everything the router
declines runs today's steps 1b–6 unchanged.

```
handle_key_inner(ev):
  normalize_super_keys, cmd+c, step 1 (ctrl+c), drag guards   // unchanged
  let ctx = self.key_ctx();                  // one snapshot per event (§3.2)
  let edge = self.router.sync(&ctx);         // field-session edges (§3.3)
  self.apply_session_edge(edge);             // engine.enter / carry / settle / leave
  match self.router.resolve(ev, &ctx) {
      Resolved::Declined     => self.handle_key_routed(ev),   // steps 1b–6 as on main
      Resolved::Consumed     => true,        // pending grew, or a key swallowed
      Resolved::Run(steps)   => self.run_steps(steps),        // see below
  }
  end of event: ctx2 = self.key_ctx(); edge = router.sync(&ctx2); apply it
```

`run_steps` runs each `Step` in order:

- `Step::Action(a)` goes to `self.update(a)`.
- `Step::Key(ev)` goes to `handle_key_routed(ev)`, which is today's
  routing. It never re-enters the router. This is how a count replays a
  named key (`3j` is three `Down`s).
- `Step::Engine(ev)` goes to the piece-3 engine against the live field.

`OpenAs` is carried by `Resolved::Run` when a key opens a field. An
example is `i` on a table row: `[Key(Enter)]` plus `OpenAs::Insert(Keep)`.
It is applied by the end-of-event `sync`, from a local variable. There
is no one-event router flag for it (vim-mode's `open_insert`) (`mine`).

`App::handle_mouse` also ends with `sync`. A click that opens or moves a
field gets its edge in the same event.

### 3.2 `KeyCtx`: one snapshot per event

`App::key_ctx()` computes this fresh for every key. The router reads
nothing else from `App`. This replaces vim-mode's roughly 14 setters
(`set_focus`, `set_body_typing`, `set_body_visual`, `set_url_closed`,
`set_known_singles`, `note_field_caret`, …) (`mine`, from the review).

```rust
pub struct KeyCtx {
    pub profile: KeyProfile,           // Arrows | Vim
    pub surface: Surface,              // where the keys go (§3.3)
    pub field: FieldCaret,             // None | Live(FieldId) | Parked(FieldId)
    pub engine: EngineView,            // mode + pending, meaningful when Live
    pub answers: SmallVec<[char; 4]>,  // the top dialog's letter answers (§5.10)
    pub user_bare: bool,               // vim: keys.toml binds this bare char (§4.4)
}
```

Amended by plan M1 (Deviations 5, 11, 26):

- `answers` is dropped until M3 (`you`, 2026-10-02, Deviation 26), and so
  is `engine` (`mine`, Deviation 5). `field` keeps `Parked`: a modal with no
  field of its own parks the field under it (`FieldCaret::Parked(FieldId)`).
- `user_bare` is the bound `Option<Action>`, not a `bool`, because the
  router runs the keys.toml binding itself (`mine`, Deviation 11).
- `KeyCtx` gains `cap` (`mine`, Deviation 11): the most rows (or columns) a
  repeated motion can move on the surface, floored at 1, so a 9 999 count
  costs at most one pass. `App::repeat_cap` gives it per surface: the
  sidebar 2x its rows; a table (rows+1).max(2); the response max(lines,
  widest measured line) (`MAX_COUNT` while unmeasured); Settings its rows; a
  Manage list its items, a Manage detail pane its controls
  (`ManageList::detail_span`); the Variables list its rows, the options grid
  (options+1) + (fields+2), the variable form its stops.
- `SpellCtx` (profile, surface, field live) is the `Copy` part the keycap
  speller and `HintCtx` need (`mine`, Deviation 11).

### 3.3 `Surface`, `FieldId`, `FieldSession`

`Surface` replaces vim-mode's `Focus` (`vim/focus.rs`) and extends it. It
names the thing the keys go to. It never names a stale `PaneId`.

```rust
pub enum Surface {
    Sidebar, UrlLine, Method, Table(EditorTab), Body, Response(ViewMode),
    VarList, VarGrid, VarForm, ManageList(ManageTab), ManageDetail(ManageTab),
    Settings, Prompt, Form, Dialog, Picker, CommandLine, Other,
}
```

`FieldId` enumerates every text surface once (`mine`, from the review).
Kept from vim-mode (`vim/field.rs:79`), with `Body` and the query inputs
added:

```rust
pub enum FieldId {
    Url, TableCell { row: usize, col: usize }, Body,
    VmForm(VmField), VmGrid { row: usize, col: usize }, Settings(SettingsField),
    ModalInput(usize), FilePicker, Jq, Search, Palette, ChooserFilter, VarPickerFilter,
}
impl FieldId { pub fn kind(self) -> FieldKind }   // Buffer | Body | Prompt | Cmdline
```

`App::field_caret() -> FieldCaret` is the one match over App state that
says which field has the caret. `open_text_field_mut` (`app.rs:2308`),
`field_open` (`:2350`), `pane_field_open` (`:2383`) and
`open_text_field_edited` (`:2395`) are rewritten to call it. Today they
are four parallel enumerations. They become four views of one.

The router keeps one piece of field state across events:
`FieldSession { None, Live(FieldId), Parked(FieldId) }` (`mine`, from
the review). `sync` compares the session with `ctx.field` and returns
the edge. The edge semantics are the same as vim-mode
`note_field_caret` (`earlier`):

| Before → after | Edge | Engine call |
|---|---|---|
| None → Live(a) | open | `engine.enter(start, seat, target)`: `start` from the kind or `OpenAs` |
| Live(a) → Live(b), a ≠ b | carry (Tab, or a click into the next field) | `engine.carry(target)`, mode kept |
| Live(a) → None | close | `engine.leave(target)`, the field session's app-history step is recorded (§3.7), and the router's pending is cleared |
| Live(a) → Parked(a) | park (palette, `{{` picker, menu over the field) | none; the session keeps its mode |
| Parked(a) → Live(a) | unpark | none |

After a click, a mouse sweep, or a key the router ran itself while a
session is Live, `sync` also calls `engine.settle(target, how)` (piece 3
§4.2), so a mouse selection becomes Visual and a Normal caret never
rests past the last char.

While a session is Parked, `ctx.surface` is the modal on top. No
field-only table row can match, so the rule "a parked field never claims
the modal's keys" holds by construction, not by a guard.

Amended by plan M3a (Deviations 2, 4, 5; all `mine`): the session lives in the engine glue (`keyroute/engine_glue.rs`), not the router, and `App::sync_session` applies the edges at the start and the end of every key and mouse button event. When the key that moved the caret also dropped the source field's buffer (Tab commits a cell), the engine leaves a stand-in built from the text and caret the glue last saw. When text changes outside the engine under a session (an app undo, a reload, `$EDITOR`, a request switch), the session re-enters on the new text in its current mode with a fresh `BufState`, without leaving the replaced buffer: Insert, Replace and Insert ctrl+o re-enter as Insert, anything else as Normal (Insert ctrl+o amended by you, §3.7).

Amended during M3a's execution:

- **The body's state follows an in-place slug change** (`you`, 2026-10-03). `Glue::follow_body(from, to)` re-keys the body's engine state when the open request's slug changes under it. It is called by rename, both save-as arms, a space rename, and the undo and redo replay of a rename or move. A real request switch still drops the state and clears the search highlight. Extending it to the space rename and to the rename and move replay was `mine`. Treating the undo or redo of a save-as as a switch (it re-lands the editor) is `mine`.
- **A carry whose source is the body lends the real body** (`you`, 2026-10-03): `carry_from` hands the engine the live body buffer. The ghost serves only a source that is gone, and a one-line source.

### 3.4 The pending machine

One state machine replaces vim-mode's seven mechanisms: `seq::Pending`,
`window_pending`, `field_tab_pending`, `field_tab_count`, `field_prefix`,
`body_count` and the `known_singles` rescue (`mine`, from the review).

```rust
enum Pending { Idle, Count(u32), Seq { count: Option<u32>, keys: SmallVec<[Tok; 3]> } }
enum Tok { Char(char), Ctrl(char), Named(KeyCode) }   // table keys also use Tok::Any
```

Transitions for one key `k` on surface `s`, in vim:

1. **Esc.** If the state is not Idle, clear it and return `Consumed`
   with no note, even after `q` or `@`. If the state is Idle, Esc goes
   to the table like any other key.
2. **Digit.** `1`–`9`, or `0` after a count has started, is added to the
   count. The count saturates at 9 999 (vim-mode `seq::accumulate_count`
   and `MAX_COUNT`, copied) and the result is `Consumed`. A leading `0`
   is a key, not a count.
3. **Table step.** Look up `buffer + k` against `s` (§3.5):
   - `Complete(b)`: run `b.intent` with the count under `b.count_rule`,
     go back to Idle, return `Run`.
   - `Prefix`: store it, return `Consumed`. The footer echo shows it.
   - `NoMatch`: go to step 4.
4. **No match.** What happens depends on what is buffered:
   - Nothing buffered: the key is `Declined`, except in the vim profile
     on a non-field surface. There a bare char is `Consumed` silently,
     because vim beeps and there is no letter arm left to reach (§3.6).
   - Only a count, and `k` is an arrow key, PgUp or PgDn: `k` repeats N
     times, so `3<Down>` moves three rows as in Vim. For any other key the
     count is dropped and the key is re-stepped from Idle, so a stray
     count never multiplies a later key.
   - A prefix, and `k` is a modified chord: the prefix is dropped and the
     chord is `Declined`, so `d` followed by ctrl+c still reaches the quit
     (since task #85, 2026-10-22: arms it; a second ctrl+c quits).
   - A prefix, and `k` is anything else: both are swallowed and the state
     goes back to Idle. This is vim's beep.
   - In an open field in Normal (§3.7): the buffered keys and `k` are
     replayed into the engine, in order, as `Step::Engine`. This is the
     lookahead rule.
5. **Macro and mark prefixes.** `q`, `@`, `m` in a field, `'` and `` ` ``
   match the table row `x<any>`. Any next key completes the pair,
   including Enter, arrows and chords. Esc cancels silently. §5.11 says
   what each pair does.

In the arrows profile, the machine never leaves Idle. Every arrows table
row is one key long, and a test enforces that (§8.3).

A surface change (`ctx.surface` differs from the last event's) clears
the machine before step 1. A key typed on one surface never completes a
sequence on another (`earlier`).

### 3.5 The binding table

`crates/postui/src/keyroute/table.rs` holds one static table for both
profiles and every surface. vim-mode kept this knowledge in four places:
`seq::is_known`, `seq::PREFIXES`, `Router::dispatch_seq`, and
`intent::action_for` together with `pane_letter` and `normalize_open`.
They merge here (`mine`, from the review).

```rust
pub struct Binding {
    pub keys: &'static str,        // vim notation: "dd", "gt", "<C-w>h", "q<any>", "<CR>"
    pub profile: Profiles,         // ARROWS | VIM | BOTH
    pub on: Surfaces,              // bitset of surface classes, incl. FIELD_NORMAL_1LINE etc.
    pub intent: Intent,
    pub count: CountRule,          // Ignore | Repeat | Pass | Refuse(&'static str)
    pub caption: &'static str,     // footer/hint label: "delete", "add", "tabs"
}
pub enum Intent {
    Key(KeyCode),                  // replay a named key: j → Down
    Keys(&'static [KeyCode]),      // e.g. "gg" on the response → ctrl+Home
    Verb(Verb),                    // → Action::OnSelection(verb)   (§6)
    Act(fn(Option<u32>) -> Action),// fixed actions: Undo, OpenExPalette, SelectTab(n)…
    Open(OpenAs),                  // i / a / I / A / o on a closed field
    LeaveField(Dir),               // j / k in an open one-line field: CloseField + Up/Down
    Window(char),                  // ctrl+w targets, resolved by keyroute/panes.rs
    Note(&'static str),            // "Macros are not supported" …
    Recording(char),               // q{reg}: note, and arm the recording flag (§5.11)
    Swallow,                       // a known key with no meaning here
}
```

Lookup is a linear scan with `keys` pre-parsed once into `Tok`s. The
table has about 150 rows, so this is cheap. `Prefix` means "some row on
this surface extends the buffer". It is derived from the rows, so no
separate prefix list can drift.

`CountRule` applies the count:

- `Repeat` runs the intent N times, as N separate dispatches and N undo
  steps.
- `Pass` hands N to the intent, as in `SelectTab(N)`, `Delete{count:N}`
  and `NG`.
- `Ignore` runs it once.
- `Refuse(note)` runs nothing and shows the note.

The same table answers "how is this spelled?" for the footer and the
hover hints (§4.6). That makes it the one source for key spellings.

### 3.6 The `Declined` contract

`Declined` means exactly "route this key as main does today". The router
declines these:

- named keys, when no Seq is pending;
- modified chords with no table row, which reach step 4's keymap
  precedence;
- every key while the live field's engine is in Insert, after the engine
  has declined it;
- in the arrows profile, every key with no arrows row.

The router never returns `Declined` for a key it partly consumed. There
is one change on main: the components lose their letter arms (§4.5 and
§6). Main's routing therefore gets named keys and chords only, plus the
bare chars that fields type.

### 3.7 The engine boundary

Piece 3 provides the engine, and its §4 (`2026-09-27-vim-text-engine-design.md`)
is the source for the API. Piece 4 calls it through
`keyroute/engine_glue.rs` and nowhere else:

```rust
engine.enter(start, seat, target); engine.carry(target); engine.settle(target, how);
engine.leave(target); engine.external_edit(target, f);   // session edges, piece 3 §4.2
engine.handle(key, target, &view_ctx) -> Outcome;         // Consumed { changed, note, request } | Declined { count, keys }
engine.paste(text, target) -> Outcome;
engine.mode() -> Normal | Insert | InsertNormal | Replace | Visual(shape) | Search(dir);
engine.pending() -> bool; engine.echo() -> String; engine.search_line();
// target: Target { buf: OneLineBuf(&mut LineInput) | BodyBuf(&mut EditorState), state: &mut BufState }
```

What piece 4 relies on (all stated in piece 3; if the implementation
differs, M3 stops and the user is asked):

1. The engine declines exactly the keys in piece 3's decline table (§4.3),
   without changing state. That table is the single source; this spec
   must not assume a broader rule. Esc in idle Normal is declined there.
   Other plain keys with no engine command are consumed silently, with an
   "unsupported" note for the few listed there. Every app key piece 4
   needs in a field is caught by the look-ahead below before the engine
   sees it, and every ctrl/alt chord that is not the engine's is
   declined.
2. Every query box runs through the engine with `Start::InsertOnly`: the
   `:` command line, the palette query, the jq bar, the `{{` variable
   picker filter, the chooser filters and the file-picker filter
   (`FieldKind::Cmdline`). There is no Normal layer there, Esc is
   declined, and `BS`, ctrl+w and ctrl+u are the engine's Insert keys,
   so they behave exactly as in any other field (`you`, 2026-09-28: the
   engine, not a second text path).
3. The engine handles register prefixes (`"x`) itself. It consumes the
   register key, and for an unsupported register it returns `Consumed`
   with a `Note`, which piece 4 shows.
4. In the body the engine drives edtui's public `EditorState`, edtui's own
   vim keys never run in the vim profile, and the engine owns the body's
   undo (piece 3 §3.11, open question 1 there, accepted). edtui only
   stores and draws the text.
5. `Consumed.request` carries `AppRequest::CopyToClipboard` (`"+y`, tier
   2), which piece 4 runs through the existing OSC 52 path.

**The app history around an engine session** (piece 3 §3.11, a
requirement on this piece). While a session is Live, `u` and `ctrl+r`
go to the engine first (below). When the session closes, piece 4 records
one `EditorDelta` from `BufState::text_at_start()` to the text at close,
if `BufState::edited()`, then calls `end_session()`. This is the rule the
one-line fields follow on main today. While an engine session is live on
the body, the body's per-key app-history capture is suppressed, so the
body also gets one app step per session. Edits made outside the key path
(a picked `{{token}}`, format, minify, paste in Normal) go through
`engine.external_edit`.

**Who sees a key in an open field.** In Insert, Visual, Search, or Normal
with `pending()` true, the engine sees every key first. The router adds
nothing, and a key the engine declines goes to today's routing.

In idle Normal, the router looks first, but only at rows whose surface
class is `FIELD_NORMAL_*`. There are few of them:

| Keys | Meaning in an open field (Normal, idle) | Who |
|---|---|---|
| digits | buffered, then replayed into the engine on NoMatch | mine |
| `gt` `gT` `{N}gt` | tab keys (§5.8); `g` + any other key is replayed into the engine (`gg`, `ge`, `gu`…) | earlier |
| `<C-w>`+target | the field closes (commits), then the pane moves (§5.8) | earlier |
| `:` | opens the command line over the field, which is parked | earlier |
| `ZZ` `ZQ` | quit (§5.11) | you |
| `q<any>` `@<any>` | macro note (§5.11) | earlier |
| `m<any>` `'<any>` `` `<any> `` | marks note, and the key after is consumed | mine |
| `j` `k` (one-line fields only) | leave the field and move rows: `CloseField`, then Down/Up × count | you |
| `ctrl+d` `ctrl+u` `ctrl+f` `ctrl+b` (one-line fields only) | leave the field and page: `CloseField`, then the chord as on the closed surface. Piece 3 declines these for this purpose (its §4.3) | mine, extending decision 2 (`j`/`k`) to the paging keys |

On a NoMatch, the buffered keys replay into the engine. `2gg`, `3dw`,
`ge`, `gU` and `0` all reach the engine exactly as typed. The engine
never knows the router looked ahead (`mine`). This one rule replaces
vim-mode's `field_tab_pending`, `field_prefix`, the table-cell `a` arm
and the count lifting (`yield_count`).

**`u` and `ctrl+r` in a field.** The field's own history goes first. If
it has none, the key goes to the app history. This is the same rule main
applies to ctrl+z (2026-09-15, step 1c, `app.rs:9913`) (`earlier`).

Amended by plan M3a (Deviations 6–9; all `mine`, except where a line says `you`):

- **A declined key** goes to the app history if it is `u` or ctrl+r and the engine was in idle Normal before it (the final review's amendment below). Otherwise it runs a field row if its keys match one. Otherwise it goes on to today's routing only if the keymap binds it or it is the container's named key (a one-line field: Esc, Enter, Tab, BackTab, Up, Down, PageUp, PageDown; the body: Esc). A declined key never reaches the field's text input in vim, so GUI keyboard selection, word hops and word deletes are arrows-only in fields. This narrows piece 3 §4.4's "route `Declined` keys exactly as if no engine were there": the app routes them, but the field's text input is not part of that routing in vim.
- **The app-history step** per session goes through main's existing gate (`field_gate`), which reads the engine's `edited()` for the URL line and the body. The gate counts live engine edits: `glue.edited || can_undo || can_redo` (`you`, 2026-10-03). So ctrl+z in Insert before the first committed step never reaches the app history.
- **The body's `BufState` is not `end_session()`-ed at close.** This follows piece 3 §3.11, against the sentence above ("then calls `end_session()`"). The body's engine history ends in the ways piece 3 §3.11 Decision 2 names, and in one more (`you`, 2026-10-03): `Glue::flush` always ends the line state, and ends the body state only when the body owns the session. So a flush while the body owns an edited session drops its engine history, because it was taken as one app step.
- **The field caret is not undo state** (`you`, 2026-10-03). An app undo restores data and list cursors, not whether a text field is open or its mode.
- **ctrl+z and ctrl+shift+z** in a vim field are `u` and ctrl+r in idle Normal, and do nothing in other modes while the field has history.
- **The "esc done" CloseField chip** closes the field directly, as on main, even from Insert or Visual (`mine`, A4-2). It does not go through the engine's Esc.
- **The field rows whose actions are M4's** (`gt`, `^W`, `ZZ`/`ZQ`, the recording flag) wait for M4. Until then `q<any>`, `@<any>`, `m<any>`, `'<any>`, `` `<any> `` show their notes and `Z<any>` is swallowed, so a prefix key never reaches the engine as a wrong edit.

Amended by the M3a final review (2026-10-03):

- **A paste in Visual replaces the selection** (`you`). This overrides plan Deviation 13, which covered Normal only and ended Visual before putting the text after the caret. A paste in Visual, the mouse's Visual included, deletes the selected span and puts the paste there, as one engine undo step (`Glue::visual_span`, then `Edit::Replace` through `external_edit`), as Vim and GUI editors do. It ends in Normal with the caret on the last char put (Vim's rule). A one-line field flattens the text first (amended 2026-11-21, #307, `mine (approved)`: except the jq bar's, which keeps its line breaks; see the text engine spec §3.10). A picked `{{token}}` in Visual replaces the selection the same way. The span is what the selection paints: charwise it is inclusive and takes the line break when it ends on a line's end with a line below; linewise it is the whole lines but the last line break, which the replacement keeps, as Vim's `c` on lines does (that detail `mine`).
- **ctrl+c and cmd+c copy the live engine field's Visual** (`you`), from a mouse selection or keyboard Visual, through `App::active_selection_text`, which asks the glue for the span's text. So ctrl+c never quits while a Visual span is up. This replaces the plan's "Not in M3a" deferral of a ctrl+c copy from Visual: in vim a mouse selection becomes Visual, which had turned the commonest copy gesture into quit. Amended 2026-11-21 (#297, `Vim`): the response's `V` on one empty line covers no text, so there is nothing to copy; ctrl+c then ends V and is spent (`App::vim_ctrl_c_ends_visual`), so it still never quits while V is up. Vim 9.1's ctrl+c stops Visual and quits nothing (`:help v_CTRL-C`; probe over tmux: `V` or `v` on an empty line, then ctrl+c, is back in Normal with the cursor kept and the unnamed register untouched, and a second ctrl+c only shows "Type :qa and press <Enter> to exit Vim"). The next ctrl+c is Normal's here, which arms the quit as it does in both profiles (task #85). A V over text still copies at ctrl+c and stays up, as above. Any other ctrl or alt key bound to quit ends the empty V too, as it copies a V over text just as ctrl+c does (`route_key` step 1 treats every such key as ctrl+c; `mine`). cmd+c, which never quits, copies nothing over the empty V and leaves it up, as it does with no selection. An arrows shift selection of an empty line is a GUI selection: ctrl+c passes over it and arms the quit.
- **A one-line field's search echoes its pattern** (`you`). While the URL line or another one-line field has the engine's search prompt open, the footer echo shows `/pattern` (or `?pattern`) as it is typed (`Glue::echo`). The body keeps its prompt row (§5.6).
- **A rebase under Insert ctrl+o re-enters as Insert** (`you`). This overrides plan Deviation 5, which re-entered Insert and Replace as Insert and anything else, Insert ctrl+o included, as Normal. The field was being typed in.
- **A declined `u` or ctrl+r is the app's only from idle Normal** (`mine`). `App::engine_key` reads `Glue::undo_ready` before the key: Normal, with at most a count (and a register, which undo ignores). From Visual, Insert ctrl+o, or with an operator or prefix pending (`v<C-r>`, `d<C-r>`), the key is dropped, as Vim does nothing. A count still repeats the app step (`2u`).
- **The body's Tab and shift+Tab never indent under an engine session** (`mine`). The body component's indent and dedent arms are gated on "no engine session on the body" (`Editor::body_engine`, mirrored by `sync_session`), and the key is swallowed, as it already was in Normal. A declined shift+Tab in Insert had dedented outside the engine and wiped the body's engine history.
- **A press-drag that opens a closed field selects** (`mine`), as on an open field and in arrows. Seating the caret on `enter` drops a one-line field's click anchor, so a mouse open re-plants it after `enter`. The body's anchor lives apart from its caret and was already kept.

Amended 2026-10-14 (task #15, the mouse on a field's text). A double click in vim selected nothing: its release settled as a click and ended the Visual its press had made. A double-click drag in a one-line field went by chars, since the press's settle dropped the field's word anchor. You asked for every vim mouse gesture on the text to be Vim's (`you`, 2026-10-14: items 1–6 of the task's findings, the right press included). The rules are Vim 9.1's with `'mouse'` `a` and the default `'mousemodel'` `extend`, probed over tmux with SGR mouse bytes and read from `do_mouse()` (`Vim`):

- **The engine makes the selection from the pointer.** The design is `2026-10-14-vim-mouse-selection-design.md`, approved by you after review round 1. One place maps a field's text to a char (`App::text_at`). The press and sweep helpers offer that char to the seam first (`vim_text_press`, `vim_text_drag`, `vim_text_extend`), and in vim the field's own mouse builds nothing. The engine settles `Settled::Mouse(at, Press(n) | Drag | Extend)` and builds Vim's shape (`vim/engine/mouse.rs`). A release settles nothing, so the old `Sweep`/`Release` settles and the glue's `sweeping` flag are gone. A press off the text is still `Settled::Click`, and a query box keeps its own GUI selection.
- **Clicks on a field's text are counted as Vim counts them.** A press on the same cell as the last one, within 500 ms (`'mousetime'`), counts on. After a fourth press the count starts over. Lists and buttons keep arrows' count (same control, 400 ms) in vim too (`you`, Q1). One record per press gives both counts (`mouse::count_clicks`).
- **Press.** A left press ends Visual and puts the caret on the char. Past the end of the line, that is the last char in Normal and the line's end in Insert. A drag after it makes charwise Visual from the press, and Visual takes the char under the pointer. So a sweep takes one char more than arrows' does at its moving end.
- **Double press.** It selects the word under the pointer by Vim's `get_mouse_class()`. In ASCII, blanks are one class and word chars another. The operator chars `-+*/%<>&|^!=` go together, so `->` and `!=` are one word, and every other punctuation char is a word of its own. Past ASCII the engine's `class()` applies. A blank run that reaches the line's end takes the end. When the char under the pointer (blanks skipped) is not a word char, the `%` match is selected from the pointer instead, if there is one, so `{` selects through its `}`. Under Insert no match is tried. A drag after a double press goes by words, and leftward the pressed word's end becomes the anchor.
- **Triple press.** It makes linewise Visual from the press, and a drag after it goes by lines. Vim's fourth press is blockwise Visual, which the engine does not have, so here it is a plain press, as Vim's fifth is (`mine`).
- **Right press on the field being edited.** It extends the selection instead of opening the Copy/Paste menu. In Visual the end nearer the pointer moves (by columns on one line, else by lines, and on the middle line by the columns' midpoint), and the shape stays. Outside Visual, charwise Visual starts at the caret. It is decided once, in the right-click arm, after a dropdown over the field closes, and it arms no sweep. A right press anywhere else, including a closed field, the response and a query box, still opens the menu (`mine`).
- **Under Insert.** A mouse selection runs inside `ctrl+o`, as Vim stuffs one, so Esc, an operator or a later click gives Insert back where the caret is. Insert used to end when a mouse selection started.
- The response pane's mouse is unchanged, since it has no charwise Visual.

Amended by plan M3b: every query box, the response search included (piece 3 §4.2's list), runs with `Start::InsertOnly`. The palette, choosers, the variable picker and the file picker share the dialog engine with prompts and forms; the jq bar and the response search run on the screen's. A query box's Backspace on an empty filter (the file picker) and Right/End on an offered completion (the jq bar) are the box's before the engine's (`you`, 2026-10-04). The jq bar also claims plain Tab and BackTab, its completion menu, before the engine (`mine`).

Amended by plan M4b: the field rows that waited for M4 are live. `ZZ` in a screen field's idle Normal closes (commits) the field, then writes and quits; `ZQ` quits; `Z` and any other key stay swallowed in every field. `q{reg}` in a field shows the macro note and arms the recording flag, as on a list (§5.11). `:` opens the command line over the field, which is parked and committed before the verb runs (§5.9). A dialog's field keeps `Z<any>` swallowed and has no `ZZ` (`mine`).

### 3.8 Echo and mode indicator: one function

`Router::echo(&self, ctx: &KeyCtx, engine: &EngineView) -> Echo` is the
only source. The footer calls it through `App::key_echo()`. It takes the
first of these that applies:

1. the router's pending, e.g. `3`, `2d`, `g`, `^W`;
2. otherwise the engine's `echo()` when a session is Live;
3. otherwise the recording note `recording @a — not supported` (§5.11).

The mode indicator is a function of `ctx`:

| State | Indicator |
|---|---|
| an open field | the engine's mode |
| a Cmdline, prompt in Insert, or picker query | `INSERT` |
| anything else | `NORMAL` |

It only shows in the vim profile. It sits at the footer's right end
before the palette and quit chips. It is gated on room like the hover
hint, and is never truncated (`earlier`, vim-mode 056dc75). The rule
"the mode indicator always names the thing taking the keys" (`earlier`)
holds by construction, because the indicator reads the same `ctx` the
router just used.

## 4. Profiles

### 4.1 The setting

`config.rs` gains `KeyProfile { Arrows, Vim }` and
`UiSettings.keymap: Option<KeyProfile>`. `None` means "never asked". It
is written as `keymap = "arrows"` or `keymap = "vim"`.

vim-mode spelled these `Default` and `"default"` (11808df). There is no
default any more, so the name goes (`you`: "vim and arrows are equal";
spelling `mine`). An unknown value warns and leaves the choice unmade, so
the question is asked again (`earlier`, 11808df). `config_seed()` gains a
commented line.

### 4.2 The first-launch question

`App::raise_keymap_choice` is copied from vim-mode a21a167, with these
changes (`mine` unless marked):

- **Wording.** Title "Keyboard". Body: "Use vim keys, or arrows and Enter?
  You can change this later on the Settings tab." Answers are `a`
  "Arrows and Enter" and `v` "Vim keys". Both are painted as Secondary and
  neither is aimed. Enter does nothing until an answer is aimed with ←/→
  or a letter is pressed. Esc does nothing, because there is no default
  to fall back to (`you`: no default). ctrl+c still quits (amended
  2026-10-22 by task #85: no quit runs while a dialog is open, this one
  included, `you`: "no ^c ^c in dialogs"; an answer is the way out).
  Amended 2026-10-22 by task #86: a third answer, `q` "Quit", last in the
  row, leaves without choosing, so nothing is written and the question
  comes back next launch (`you`: "yes add a quit button"). It is the
  ordinary quit once the question has closed, so unsaved edits meet the
  unsaved-changes question first, and staying brings the keyboard question
  back. ←/→ step one answer and stop at the ends; with nothing aimed, ←
  aims Arrows and → aims Vim, so a second → aims Quit (`mine (approved)`:
  the order, the stepping and the ordinary quit).
- **Stacking.** It stacks under the startup config gate and is re-raised
  at every event boundary (`earlier`, a21a167).
- **When the write fails.** This happens if `config.toml` is unwritable,
  or the gate's "Continue unsaved" was taken. The choice applies for this
  session only, a toast says it could not be saved, and the question
  comes back next launch. vim-mode re-raised the modal forever here.
- **Test apps.** `App::bare` sets `keymap: Some(Arrows)`. Vim cases set
  Vim explicitly.

### 4.3 The Settings row

This is the "Keyboard profile" row. It uses segments `Arrows` and `Vim`
and `Hit::SettingsKeymap(profile)`, copied from 6668bdc: the
`components/settings.rs` segment painter, `hit.rs`, `hint.rs` and the
`app/mouse.rs` click arm. It writes through `Action::SetKeyProfile`
(a21a167).

A switch is recorded as a config undo step, like other Settings rows
(`mine`). A switch clears the router's pending state. An open field stays
open, with its text and caret untouched. Vim to arrows: arrows has no
Normal mode, so the engine session is left and the field goes on as
main's modeless field (`mine`). Arrows to vim: the engine session is
entered in Insert with `Seat::Keep`, because the field was being typed
in, so nothing changes under the user's fingers (`mine`).

### 4.4 Per-profile keymaps

`Keymap::default_bindings_for(profile)` and `try_from_overrides_for` are
copied from 11808df and a21a167, including the profile-aware
`Config::read_all`. The chords that differ are the 2026-09-18 spec's list
(`earlier`), with one change: `u`, `ctrl+r` and `:` move out of the vim
keymap and into the vim table (§3.5). That removes vim-mode's
`known_singles`/`bare_singles` rescue seam (`mine`).

| Key | Arrows | Vim |
|---|---|---|
| `q` | Quit | macro prefix (§5.11); quit is `:q` or `ZZ` |
| `ctrl+r` | Send | Redo (table row) |
| `ctrl+s` | Save | unbound (`:w`) |
| `alt+w` / `shift+alt+w` | cycle split | unbound (`:split`, `:splitback`) |
| `alt+←` / `alt+→` | cycle tabs | unbound (`gt` / `gT`) |
| `alt+a` | add table row | unbound (`a`) |
| `u`, `:` | unbound: undo is ctrl+z, the palette is ctrl+p (open question 1, decided) | table rows |

Every other chord is the same in both profiles. That covers ctrl+c,
ctrl+p, ctrl+z/ctrl+shift+z, ctrl+v (paste), ctrl+o (project chooser),
ctrl+enter/shift+enter (send), ctrl+1–9 and every alt chord (`earlier`).

**keys.toml.** It layers on the active profile, and your bindings win
(`earlier`, a21a167). A keys.toml binding of a bare char in the vim
profile wins over the vim table while the machine is Idle. At load,
`Keymap::vim_shadow_warnings()` reports it, e.g. "keys.toml binds `x`,
which shadows vim's `x`", the same shape as `caret_warnings`
(`keys.rs:509`) (`mine`).

Amended by plan M1 (Deviations 19, 21, 23, 4):

- **Letter reach** (`you`, 2026-10-02, Deviation 21). A keys.toml bare
  letter wins in vim only where today's keymap step reaches: `Screen::Main`
  with no modal open and a navigation surface (`Surfaces::NAV`). On the
  Manage screens it is also filtered through `screen_escape_whitelist`. It
  never fires under a modal or a non-whitelisted screen.
- **Warnings** (`mine`, Deviation 19). They name only chars that start a vim
  row, plus the digits 1-9 (vim reads them as counts, so such a binding can
  never fire on a count-taking surface). They are issued at load, on reload
  (only when the keymap changed, computed against the keymap actually
  installed), on switching to vim from Settings, and on an undo or redo
  that switches back into vim.
- **Reload** (`you`, 2026-10-02, Deviation 23). A config.toml that will not
  parse on reload keeps the running profile's keymap (`Config::reload`
  takes the running profile).
- **M1's vim keymap** (`mine`, Deviation 4) is the arrows keymap minus `q`
  and minus `ctrl+r`->Send. `ctrl+s`, `alt+w`, `shift+alt+w`,
  `alt+left`/`alt+right` and `alt+a` stay bound in vim until the milestone
  that gives each its vim key (M2 for `a`, M4 for the rest); the table's
  "unbound" cells for them hold from then on. A keys.toml reset seeds the
  running profile's defaults.
- **Tokens** (`mine`). `Tok::of` returns None for ctrl+shift letter chords
  (they are not `<C-x>`).
- **M2** (`mine`, plan M2 Deviation 5): vim gives up `alt+a`; `a` on a table adds a row.
- **M2 letter reach in arrows** (`you`, plan M2 Deviation 18): a keys.toml bare letter wins in arrows too, on the same navigation (NAV) surfaces as vim, under M1 Deviation 21's conditions. In arrows only a keys.toml override counts, not a default binding, because the components beat the arrows defaults on these surfaces today.

Amended by plan M4b: vim's keymap drops `ctrl+s`, `alt+w` and `shift+alt+w` (`:w`, `:split`, `:splitback`), so the table above holds in full. In vim the three chords do nothing: no component names them, and a generated test proves it from every start state (`mine`).

### 4.5 Letters leave the components

The per-component letter arms move into the table's arrows rows and vim
rows. These are the verb letters in `sidebar.rs:717–725`,
`table_editor.rs:447–501`, `manage_list.rs:577–585`,
`varmanager.rs:1129–1523`, `response.rs:2486` (`c`) and `:2601–2608`
(`n`/`N`), and the Settings arms in `app.rs:10194–10256`. The components
keep named keys only: arrows, Home/End, PgUp/PgDn, Enter, Space, Tab, Esc
and their own ctrl chords (`earlier`, vim-mode 0bced15/7599f94). Each
letter's spelling then lives in one place.

The vim aliases main has in the arrows profile leave it: `j` `k` `h` `l`
`g` `G` in every list and the response, `i` in `keys::opens_field`
(`keys.rs:36`), and the bare `u` and `:` keymap rows. Arrows keeps `q`
quit and the ctrl+d/u/f/b paging chords. This was the 2026-09-18 spec's
"Default mode gets its letters back" (`earlier`), and the user accepted my
recommendation to do it on 2026-09-27 (open question 1).

### 4.6 One source for spellings: footer chips and hints

vim-mode's two-spelling `FooterChip` struct (056dc75) and its
`hint::vim_native_key` table (83bdf1f) are replaced by computing the
spelling:

```rust
keyroute::spell(profile, surface, &action) -> Option<Cow<str>>
```

1. If `action` is `OnSelection(verb)` or a fixed intent action, the
   answer is the table row's `keys`, rendered for display. `<C-w>h`
   becomes `^W h`, `dd` stays `dd`.
2. Otherwise it is `Keymap::combo_for`, as today.

The chip type becomes `(label, Option<Action>)` plus a keycap computed at
paint time. The hover hint (`hint.rs`, `HintCtx` gains `profile`) calls
the same `spell`. A chip or hint can therefore never name a key the
router doesn't bind.

Only the pieces that name keys change. `footer_chips` (`footer.rs:50`)
keeps its per-pane shape and ordering rules. `QUIT_CHIP` (`footer.rs:278`)
shows `q quit` in arrows and `:q quit` in vim.

## 5. Behaviour, surface by surface

The tables below give the vim keys, then the arrows spelling where the
verb exists in both. Each row is a row of key-list §6–§9 unless it says
otherwise. Any unsupported key does nothing visible, except where a vim user would
expect something, in which case a short note shows. It never arms a
pending state that eats the next key (key list §9, `earlier`).

### 5.1 Rules every list and table shares

| Keys (vim) | Arrows | Behaviour | Count | Who |
|---|---|---|---|---|
| `j` `k` | ↓ ↑ | move the row cursor | Repeat | earlier |
| `gg` `G` | Home End | first / last row | `{N}G`/`{N}gg`: row N, 1-based, clamped (Home, then N−1 × Down) | earlier; `{N}G` mine |
| `ctrl+d` `ctrl+u` `ctrl+f` `ctrl+b` | same chords | half page / page, as main's arms today | Ignore | earlier |
| `Enter` `o` | Enter | open the row | Ignore | earlier |
| `a` | `a` | add, the same letter in both profiles | Ignore | you (shared letters); letter `a` earlier |
| `r` | `r` | rename the row | Ignore | you; earlier |
| `m` | `m` | move (sidebar: to a space; Spaces tab: move all) | Ignore | you; earlier |
| `dd` | `d`, Delete | delete, never confirms | `{N}dd` Pass (§5.2, §5.3) | you (rules 2, 3) |
| `yy` | `y` | yank the row into the in-app register (invisible: no file, step or toast) | `{N}yy` Refuse "Counted yank is not supported" | earlier; refuse mine |
| `p` `P` | `p` `P` | put a copy below / above the cursor. `{N}p` puts N copies as one action and one undo step, as vim's `3p` is one change: one unsaved-changes gate, the cursor on the first copy | `{N}p` Pass, capped by the surface (§5.2–§5.4) | earlier; one step you (code review, 2026-10-03) |
| `u` `ctrl+r` | ctrl+z, ctrl+shift+z | app undo / redo, which reselects what came back (piece 2) | Repeat | you (rule 1) |
| `.` | — | repeat the last list change (§5.12, tier 2) | Pass | you |
| `H` `M` `L` `zz` `zt` `zb`, `/` `n` `N` | — | Swallow. `/` shows the note "No search in this list yet" | — | you (`/` parked); rest mine |

`O`, `x`, `i` on a row with no field, and other letters with no row are
swallowed silently (`mine`).

Amended by plan M1 (Deviation 22): digits build a count only in vim, and
only where some row takes a count (`you`, 2026-10-02). That is read as a
navigation surface where some row takes one (`mine`: your "lists and panes
only"), so `table::takes_count` is derived from the table's `Repeat` and
`Pass` rows on `Surfaces::NAV`. Elsewhere a digit goes on as it does today.
A `0` with no count started is a key, not a count.

A list's keys act only on the chord they name (plan 2026-10-05-vim-profile-m4a-consolidation, `mine`): a named key bare (`↓`, `Enter`, `Home`), or a chord spelled exactly (`alt+↑` moves the row on a Manage list, and since #258, 2026-11-05, not in the sidebar; `ctrl+d` pages, `ctrl+Home`/`ctrl+End` jump to the first or last row, which is also cmd+↑/↓ on macOS, `you`, 2026-10-07). A chord no keymap binds and no list names (`shift+↓`, `alt+shift+→`, `ctrl+→`) does nothing, in both profiles, rather than act as the bare key. A generated test sends every such chord to every surface (`app/key_invariant_tests.rs`). On the response, whose bare `Home`/`End` scroll sideways, `ctrl+Home`/`ctrl+End` are its document jumps. The response pane also names `shift+↑/↓` (line-wise selection) on purpose and keeps them (`you`, 2026-10-07); the generated test exempts those two chords on the response only.

### 5.2 Sidebar

| Keys (vim) | Arrows | Behaviour | Who |
|---|---|---|---|
| `h` `l` | ← → | collapse a folder or go to its parent / expand it (main's `Left`/`Right` arms) | earlier |
| `zo` `zc` `za` `zR` `zM` | — | Vim's folds over the folders (tier 2): `zo` opens the outermost shut folder holding the cursor's row, `zc` shuts the innermost open one, `za` toggles, each counted; `zR` `zM` open and shut every folder of the space | Vim (plan M5b) |
| `a` | `a` (was `n`) | `PromptNewRequest` in the cursor's folder | you; earlier |
| `dd`, `{N}dd` | `d` | delete the request, or N request rows from the cursor down as **one** undo step (core `delete_requests`, ported from ada2e90 in M2 and recorded as one piece 2 step). Folder rows are skipped, collapsed folders are untouched, a count past the end is clamped, and on a folder row nothing happens | you; count earlier |
| `yy` `p` `P` | `y` `p` `P` | put duplicates the yanked request into the slot under (`p`) or over (`P`) the cursor with core `duplicate_request_at` (684893c), seeding the level's order array first (571b519). A put in another space is refused with a toast and the register is kept (ac03b90). The register is dropped on a project switch | earlier |

Amended by plan M5b (2026-10-10). The fold keys follow Vim 9.1, probed on a buffer that mirrors a sidebar (probes F1–F38): a folder is a fold whose first line is its own row; `zc` on a shut folder shuts the one around it; the cursor keeps the row a shut folder hides and comes back to it on `zo`, and any probed move forgets it (`Vim`; the mechanism `mine`). `h` and `l` forgetting it too is `mine`, not `Vim`: it was never probed, and Vim's `h`/`l` on a closed fold would open it (default `'foldopen'` has `hor`) and show the real line. The sidebar's `h`/`l` are main's ←/→ tree rows (the controller's ruling). Backlog for the §8.4 acceptance sweep: compare sidebar `h`/`l` on a closed folder with Vim's `'foldopen'` behaviour (compared 2026-10-10: the folder row matches; the hidden row does not, see the sweep's backlog item 3). `zo` `zc` `za` with no folder at the cursor say "No fold found", Vim's E490, and so do they on every other list and table, so `za` never adds a row there (`Vim`). Folds persist as `h` and `l` do and are never undo steps (`mine`). Not done: Vim's whole-fold `dd` and `yy` on a shut folder; list verbs on a closed folder act on the folder row, as on main (`mine`).

Amended after the sweep (2026-10-11; backlog item 3). On the folder row that shows a row a shut folder hides, `l` opens every folder around that row and lands on it, and `h` does nothing and keeps it for a later `zo` (`Vim`, probes P1–P11: the cursor sits at column 0 of the hidden line, `l` moves and `'foldopen'`'s `hor` opens every fold around the cursor, leaving other folds shut; `h` cannot move, so nothing opens). Elsewhere `h` and `l` are main's tree rows as before, and a folder toggle (Enter, a click) still forgets the hidden row (`mine`).

Amended 2026-10-11 (plan M2 final review, item M3). A yanked request follows its slug: a rename, a move to another space, a space rename, and the undo or redo of each re-key the register as they re-key the session's cache, so `yy`, a rename, then `p` copies the request as it is now instead of failing on the old slug (`mine`; the user asked for the fix). It comes nearer Vim, whose register holds the yanked text, which a rename does not touch, without changing the register's design: it still names the request and the put re-reads it (§5.2, M2), so a deleted source still fails loudly and empties the register, where Vim would still put the text. A request moved to another space stays in the register, and its put is refused in the old space as any cross-space put is ("yanked from another space"), the register kept for a put there.

### 5.3 Tables (Params, Headers, Vars)

| Keys (vim) | Arrows | Behaviour | Who |
|---|---|---|---|
| `h` `l` | ← → | move the cell cursor | earlier |
| `Enter` `o` | Enter | open the cell under the cursor in Normal | earlier |
| `i` | — | open that cell in Insert | earlier |
| `a` | `a` | add a row; its key cell opens in Insert | you; Insert earlier |
| `Space` | Space | toggle the row's enabled flag (the surface owns Space) | earlier |
| `dd`, `{N}dd` | `d`, Delete | delete the row, or N rows as one editor undo step (new `Editor::delete_rows(start, n)`). Undo reselects the first restored row and never lands on the ghost row (piece 2) | you; count earlier |
| `yy` `p` `P` | `y` `p` `P` | copy a row below or above it. The copy keeps its key when the table has no row by it (vim's `p` puts what was yanked, so a header put into another request goes out under its own name), and takes `DuplicateTableRow`'s `-copy` naming on a clash. A row yanked on another tab is refused with a toast (684893c, ac03b90) | earlier; key kept you (code review, 2026-10-03) |

Amended after the sweep (2026-10-11; backlog item 2). A delete that reaches the end of the table lands on the new last row, as Vim's `dd` on the last line does, not on the "+ Add" row (`Vim`); arrows the same (`you`, 2026-10-11, accepting my recommendation). Only an emptied table lands on the add row.

### 5.4 Manage lists and the Variable Manager

The rule for the vim profile: lists bind the motions, the shared letters
`a` `A` `r` `m`, `dd` `yy` `p` `P`, `o`/Enter/`i` and `u` `ctrl+r`. Every
other arrows letter on these screens is reached in vim by an ex verb
(§5.9), because each of those letters has a vim meaning a vim hand
expects (`earlier`, 2026-09-18 spec "Vim mode on navigation surfaces").

| Surface | Vim | Arrows | Who |
|---|---|---|---|
| Environments / Spaces list | `a` new, `r` rename, `dd` delete, `m` move all (Spaces). `{N}dd` refused: "Counted delete works on requests and table rows". `:tls` for TLS | `a` (was `n`), `r`, `d`, `m`, `t` | you; earlier; refuse mine |
| Variables list | `a` new variable, `A` new selector, `r` rename, `dd` delete; `:secret`, `:fields`, `:promote` | `a` (was `n`), `A` (was `a`), `r` (was `e`/F2; F2 kept), `d`, `s`, `m` | you; earlier (38353d4) |
| Options grid | `yy` / `p` copy / paste an option through the grid's own stash, which is scoped to its selector (`earlier`); `dd` delete; `a` new option; `:rename`, `:value` | `y` `p` `d`, `o` new option and `a` new option, `r`, `e` | earlier; `a` = new option mine, accepted 2026-09-27 (not new variable as in vim-mode: a row here is an option). *Amended 2026-10-26 (#145):* the arrows copy and paste were `c` and `v`; they are `y` and `p`, as on every other list (you: "we should be consistent with the shortcuts"). No `P`: a pasted option has no position (mine) |
| Variable form | fields only: `j` `k` between fields, Enter/`i` open; `:promote` `:reveal` `:secret` `:clear` `:delete` | `p` `r` `s` `x` | earlier |
| Manage detail panes | fields and buttons: `j` `k`, Enter/`i`; `:delete` `:rename` reach the row | as today | earlier |

Amended after the sweep (2026-10-11; backlog item 4). Where `Esc` leaves the screen (the Variables, Environments and Spaces lists, and Settings with no field open), the footer ends with an `esc back` chip that runs `CloseScreen`, in both profiles; before, only the header's Manage chip showed a way back (`mine`, under the footer-advertises-its-keys rule). In vim the window verbs close the screen: see §5.11.

### 5.5 Settings tab

`j` `k` `gg` `G` move the row cursor. `h` and `l` aim a Files row's two
buttons. `Enter` opens a value in Normal and `i` opens it in Insert. Esc
closes the screen. In arrows the same keys are ↓ ↑ Home End ← → Enter,
from `app.rs:10178`, minus the letter arms (`earlier`).

### 5.6 Text fields at the boundary

This is the field two-level model (`earlier`, key list §5). A field is
**closed**, meaning its slot is selected, or **open**, meaning it is
being edited.

| Situation | Behaviour | Who |
|---|---|---|
| Opening a closed field by key | `Enter` and `o` open in Normal. `i` opens in Insert. On the URL line `a`, `I` and `A` open in Insert, seated after the char, at the first non-blank, or at the end. On a table row `a` adds a row instead (§5.3) | earlier |
| Opening by an add verb (`a` on a table or grid) | Insert | earlier |
| A prompt, command line, picker query, jq bar or search | opens in Insert; cmdlines have no Normal mode | earlier |
| Opening by click | the kind's start mode (Buffer and Body: Normal; Prompt and Cmdline: Insert), with the caret where clicked | earlier |
| Tab, or a click from one open field into another | carries the mode | earlier |
| `Esc` in Insert | back to Normal (the engine) | earlier |
| `Esc` in idle Normal | today's routing: the field closes and keeps its text. The body blurs (`editor.rs:1668`) | earlier |
| `j` `k` in idle Normal, one-line field | `CloseField`, then Down/Up × count. URL: to the content below. Cell: the row cursor moves. Form: the next field is selected. Prompt: aims the button row. The close is its own undo step | you |
| `Enter` in an open one-line field (not a prompt) | today's routing: commit and close | earlier |
| `a` in an open table cell, Normal | vim's append (the engine). vim-mode made it add a row, which made the open cell the one place `a` was not append | mine, accepted 2026-09-27 (reverses earlier) |
| Body search (piece 3 §3.14, tier 2, second wave) | the engine owns `/` `?` `n` `N` `*` `#`. Piece 4 draws `Engine::search_line()` as a prompt on the body pane's bottom row, and the renderer paints the engine's matches. `/` on a list or closed surface keeps its own row (lists: parked note; response: its own search). Amended 2026-10-27 (task #129, `Vim`): in the vim profile that bottom row is the prompt's at all times, blank while no search is open, and the body (edtui, the engine's `viewport_rows`, clicks, the scrollbar, the painters) is the rows above it, as Vim's command line is always a row of its own (`'cmdheight'` default 1; probed in Vim 9.1.0016: `:set ch=0` is refused with E487 "Argument must be positive"). Opening `/` never resizes the body or moves its text, and nothing the body shows sits under the prompt. The row is the body's for every mouse input (the wheel, a sweep, the right button's menu, focus), with one rule: a press there places no caret, so it anchors no sweep, and settles as a press on Vim's command line: a half-typed command (an operator, a count) goes, an open search and Visual go on (`you`, "Step back"; the press rule `Vim`, probed: a click on Vim's command line leaves the cursor where it was, keeps an open `/` line and Visual, drops a pending `d` or count, and dragged up over the text selects nothing). While a search is being typed, a press on the body's own window (its line numbers, the search row, its scrollbar), a divider or a menu row leaves it open, with the operator it is typed for and Visual, as Vim's clicks do (probed: `/li`, a click on the text, `X` types `/liX`), and a paste goes into it, the body menu's Paste included, as Vim's command-line Paste is a `:cmenu` entry (`mine (approved)`). A click on a control (a chip, a button, a tab) is gVim's menu or toolbar item: it cancels the search and a half-typed operator before it acts (`Vim`: gui.txt's `:amenu` table, Command-line mode inserts `<C-C>`; the user's #194, "Yes let's follow vim for mouse interactions as well"). The body pane never has fewer than two rows, so the text always keeps a row above the prompt's (amended 2026-10-27; the user: "Shouldn't we not allow it to be less than 2 rows?"; the split's floor is the mouse-resizable panes spec's E6 amendment); a window too short for two counts the body as minimized, with no text and no prompt. Arrows keeps the pane's full height | you (decided tier 2); drawing mine; the kept row Vim (#129) |

Amended after the round-8 run (2026-10-11; the sweep's backlog items 5–7). `Esc` on the method badge, the closed URL line or a closed table does nothing, as Vim's `Esc` in Normal moves nothing. Arrows' `Esc` there still steps out of the badge or the line and deselects the row (`Vim`; the table and the badge, beyond the item's URL line, `mine`). `cc`, `S` and `C` on the closed URL line open it in Normal and type the keys into the engine, count included, so the change is the engine's: `cc` and `S` keep the indent as the engine's `cc` does, `C` deletes from the line's caret, the old text goes to the unnamed register, `u` in the field takes it back, and `2cc` on the one line fails and leaves the field open in Normal (`Vim`, probed: `2cc` leaves the line and `@"` alone). A query box (the jq bar) keeps its caret where it was when its session ends, so reopening the bar types after the filter, as in arrows; the engine's leave used to step it back one, as leaving Insert does (`mine`; Vim has no Normal for it). `i` on a closed cell seats Insert after the last character, since a cell's caret starts at the end; `Enter` then `i` inserts before it. That is the `Keep` seat the URL line uses, left as it is (`mine`).

### 5.7 Response viewer

These keys work on Tree, Raw and Headers. `gg`/`G` map to ctrl+Home and
ctrl+End here, because the response's bare Home/End scroll sideways
(`earlier`, vim-mode `pane_override`).

| Keys (vim) | Tier | Behaviour | Who |
|---|---|---|---|
| `j` `k` `gg` `G`, counts, `{N}G` | 1 | cursor line; `{N}G` goes to line N | earlier; `{N}G` mine |
| `h` `l`, `0` `$` | 1 | scroll sideways / to line start or end (the named keys main already handles) | earlier |
| `ctrl+d` `ctrl+u` | 1 | scroll the view **and** move the cursor by half a page, keeping the cursor's screen row. Today they only move the cursor (`response.rs:2505–2512`). Fixed in the chord arm, so arrows gets it too | mine, accepted 2026-09-27 |
| `ctrl+f` `ctrl+b` | 2 | the same for a full page | mine |
| `zo` `zc` `za` | 1 | open / close / toggle the container under the cursor (`Action::TreeFold`) on the Pretty view; nothing elsewhere | earlier |
| `zR` `zM` | 2 | open / close every container (`TreeFold(OpenAll/CloseAll)`) | mine |
| `zz` `zt` `zb` | 2 | `Action::ScrollCaretTo(Center/Top/Bottom)` (vim-mode) | earlier |
| `/` `n` `N` | 1 | search, with the match counter main already paints (`response.rs:4024`) | earlier |
| `*` `#` | 2 | search forward / back for the word under the cursor | mine |
| `yy` | 2 | copy the line (Raw), the node's value (Pretty) or the header value (Headers), with the same toast as `c`. Arrows keeps `c` | mine |
| `V` then `j`/`k`, `y` | 2 | line selection (main's `select_line_extend`), then `y` copies and clears it. `v` shows the note "Only line selection (V) here" | mine |

Amended by plan M4a: `ctrl+d`/`ctrl+u` move the view and the cursor by the same half page, and where the view cannot scroll further the cursor still moves, clamped to the first or last line; a view already past the end (the pane grew, or a fold shrank what shows) never scrolls back up on `ctrl+d` (`mine`). A fold is the container the line opens, or else the one it sits in, so `zc` or `za` on a value closes the object around it and puts the cursor on its opening line, as Vim does (`mine`). `/`, `n` and `N` are table rows in both profiles, their count ignored, and arrows' `c` is a row too: the response component keeps named keys only (§4.5; `mine` where the spec is silent).

Amended by plan M5a (2026-10-10). The user decided, against Vim 9.1 probes: the response window follows Vim in both profiles. The view follows the cursor by `update_topline()`, so a far jump centres its line. ctrl+d/ctrl+u are `halfpage()`, and a count sets `'scroll'`. ctrl+f/ctrl+b and PageDown/PageUp are `onepage()`. Searches start from the cursor, and a wrap or a miss shows Vim's message as an Info toast (`you`). The response's `/` is Vim's pattern language in vim and plain text in arrows, both matching case (`you`). `yy` and V `y` fill the engine's unnamed register linewise, not the clipboard, and a closed fold yanks all its lines, as Vim's fold does (`you`; the fold rule follows Vim). This replaces the `yy` and V rows above. Decided by me, open for review (`mine`): the cursor's column is 0 except right after a search lands on a match; folds keep the cursor's real line (`zc` then `zo` returns), replacing M4a's "the cursor on the fold's opening line"; `{N}zo`/`{N}zc`/`{N}za` as Vim counts them; `?` and counted vim `n`/`N` that follow the last direction (arrows' `n`/`N` and the ▼/▲ buttons step down and up); only line Visual, where the window commands, `o`, `y`, `V`, Esc and `v` (a note) are bound and other vim keys are swallowed; the wheel keeps the cursor where it is, and the window commands start from the view's nearest edge; the response keeps its own last search (replaced at the second code review: one pattern, shared with the engine, below). All of these share the engine's `move.c` port (`vim::engine::View` over `Rows`) and its search compiler. The probe record is in plan M5a.

Decisions made while building M5a (`you` = the user ruled a product question; `Vim` = what Vim 9.1 does, the profile's rule; `mine` = my ruling, open for review):
- `you`: arrows' `n`/`N`/▼▲ with no search do nothing, as on main; vim shows Vim's E35 text.
- `you`: a shift+↑/↓ after a drag anchors at the drag's anchor line, as on main, in both profiles.
- `you`: an edge-beeping ctrl+u/ctrl+b/PageUp keeps the line selection in both profiles (main dropped it in arrows).
- `Vim` (2026-10-10, at the code review, replacing plan Deviation 11's "other vim keys are swallowed" for the searches): in vim's V, `/` `?` `n` `N` `*` `#` are motions that extend the selection, as Vim 9.1's Visual does (probed); a search that finds nothing keeps V and the cursor. The anchor is held by buffer line, so a fold the landing opens above it does not move it. Arrows' `/` still drops a shift selection, as on main.
- `mine` (2026-10-10, code review): any focus move off the response (a click, a palette command that moves focus, another screen), not only a window key, ends vim's V, as a window change ends Vim's Visual; an arrows shift selection stays, as on main. Amended at the second code review (`mine`): the jq bar taking the caret ends V too, though the focus stays on the response pane; a dialog or the palette over the response leaves V up, since their commands act on the selection (copy, extract).
- `Vim` (2026-10-10, at the second code review, replacing "the response keeps its own last search" above): Vim has one last pattern for every window, so the response and the text engine share one. `/` in the body is `n`'s in the response and the other way round; the pattern outlives a new response; a response search turns the body's highlight on, as Vim's `hlsearch` shows the last pattern everywhere; a pattern searched elsewhere replaces a committed vim search on the response (its highlight follows), while a box being typed in or a search Esc cleared stay as they are. A dialog's field engine takes the pattern when its session opens and gives it back when it closes, as the registers go (`mine`: a copy, not a trade, so the body under a dialog goes on painting its own) (replaced by M5b below).
- `you` (plan M5b Task 6, 2026-10-10, replacing "a copy, not a trade" above and the response holding the pattern): the last pattern has one owner, `App`'s `SearchMemory` (Vim's last pattern and its `'hlsearch'` state), lent to the response and to each engine for the call that needs it; nothing is copied after the event. Because the app owns it, not the response (which is per open request), the pattern survives a request switch and a project switch. Two visible changes, both Vim's: a search typed in a dialog's field shows in the body's highlight at once, and after `:noh` opening a dialog field no longer brings the response's highlight back (one highlight flag).
- `mine` (2026-10-10, second code review): the response stores a vim pattern before it compiles it, as Vim's `do_search()` and the engine (piece 3 Deviation 5) do, so `n` after a pattern outside the subset repeats its note before and after Esc (probed: `/\(` then `n` repeats E54). Vim's `n` with the search box still open (a palette or footer route) commits what was typed, as the ▼ step does. The footer shows the pattern as stored, as Vim's message line does (probed: `?foo\?` shows `?foo?`, `/a\/b` keeps `\/`). In vim, a shift+↑/↓ selection is V in every respect, a search included.
- `Vim` (2026-10-10, at the code review, replacing plan Deviation 13): Esc on the response clears its search and highlight but keeps vim's last pattern and its direction, as Vim's Esc does, so `n`/`N` and an empty `/` find it again. Arrows is unchanged: its `n`/`N`/▼▲ after Esc do nothing, as on main. The pattern is kept as Vim stores it (`?foo\?` keeps `foo?`), so a search the other way reuses it unchanged. (Vim's Esc clearing the highlight: replaced by the conformance pass below.)
- `mine`: the `"+yy` register is not real (the `"` note stays). ("Esc in the search box is unchanged" was here, replaced at the third code review; the F5 gap, fixed by the conformance pass.)
- `Vim` (2026-10-10, third code review): Esc in vim's search box abandons it, empty or typed, as Vim's Esc abandons a `/` line: the search the box replaced comes back with its highlight, the cursor stays, and the last pattern is untouched (probed: `/bar` Enter, then `/foo` Esc leaves `@/` `bar`, the cursor and `v:hlsearch`). Arrows' box Esc keeps main's field rule (a typed box runs). `{N}yy` with N ≥ 2 on the last row yanks nothing (probed: `3yy` on the last line leaves `@"` alone; one line up it yanks two). PageDown/PageUp on the plain response are counted rows, as ctrl+f/ctrl+b are. `:` in V opens the ex palette over the selection (Vim's `:'<,'>`); V stays while any dialog is up and ends once they close, as Vim's Visual has ended when its `:` line does (`mine`: the closing point). Visual's `u` and ctrl+r stay swallowed.
- `mine`: any move of the shown cursor forgets the hidden fold line: motions, jumps, search landings, a click, `o` in V, a window key's edge pull, and a Space/Enter/click fold toggle (`after_fold`). Only the `z` fold keys (`zo` `zc` `za` `zR` `zM`) keep it; a `G`, `gg` or counted `zt`/`zz`/`zb` that lands on a line a closed fold hides remembers that new line. `%` and `{N}%` open the folds where they land on another line, so they leave no hidden line there; a `%` whose partner is on its own line keeps the one it had (2026-10-26, task #160). The Extend rows mirror the Motion rows on purpose.
- `mine`: the footer gets no new chips for V (the mode word reads `V-LINE`), and `'scroll'` resets when the response pane's height changes, as Vim's `win_comp_scroll()` does on a resize (plan Deviations 18, 19).
- `mine`: the response's search shares the engine's note strings, and a match that starts at a line's end counts one column back (`land_match` follows the engine's rule, Vim's `/$`).
- `mine`: beyond the selection the user ruled on, an edge beep on a page key changes nothing: the cursor, its hidden fold line and its search column stay. A `j`/`k` that beeps at the view's edge keeps the search column too (a selection still drops there, as on main), so a following `n` finds the next match, as in Vim.
- `mine`: on a folded tree, `{N}G`, `{N}gg`, `{N}zt`/`{N}zz`/`{N}zb` and bare `G` count buffer lines, as Vim 9.1 does (final review I1, probes G1–G8): a line a closed fold hides shows on the fold's row, which remembers it. Raw and Headers count rows, which are their lines.
- `mine`: in V, PageDown/PageUp extend like ctrl+f/ctrl+b. (ctrl+Home/End's gap: fixed by the conformance pass.)
- `mine`: `?` `*` `#` `V` `v` are vim-only, as `dd` and `zo` are.
- `mine`: the empty-box re-run of the last query (`/<CR>`) is vim-only, and Esc on an empty box runs nothing in both profiles (vim's puts back the search it replaced: third code review, above).
- `mine`: a search from a cursor whose real line is inside a closed container (including the collapsed row itself) takes the outermost closed one, in both profiles, as Vim 9.1 does. A forward search (`/`, forward `n`, `*`) starts after its closing line; a backward one (`?`, backward `n`/`N`, `#`) starts at its opening line, column 0. `*` and `#` still take their word from the hidden real line. This replaces the plan's Review Focus 1 premise that a search starts on the hidden line (probes X15, X16 cannot tell the two apart).
- `mine`: a keys.toml override of `n` `N` `c` `/` still wins in arrows while a shift selection is up.
- `mine`: the footer chips lose their vim keycap while V is up. (V `y`'s column, V's Enter and Space, and `o`'s column were here: replaced by the conformance pass below.)

**Vim conformance pass (2026-10-10, before the M5a merge).** The vim profile's response keys are compared with Vim 9.1 by a replay: `scripts/vim_oracle/response.py` runs `response_corpus.toml` through Vim's main loop (`response_oracle.vim`: typed keys, not `feedkeys(…, 'x')`, so Vim's between-command work such as `foldAdjustVisual()` happens) and writes `crates/postui/tests/vim_conformance/response_golden.jsonl`; `app/response_conformance_tests.rs` types each case on the vim profile's response and checks the cursor (line and column), the top line, the V anchor (line and column), the closed folds, the unnamed register, the last pattern and its direction, and the last message. 680 cases, none diverging. The Vim the probes run is the distro's 9.1.0016 with patches 647, 678 and 697 (its `halfpage()` is the pre-9.1.0215 one).
- `you`: the response keeps Vim's cursor column without drawing a caret (replacing plan Deviation 7's "column 0 except after a search"): every move sets or keeps it as Vim's does (`w_curswant`, `'startofline'`'s first non-blank after `G` `gg` and the page keys, a tab's last cell, column 0 in a closed fold), so `*` `#` `n` `N` start where Vim's would. `h` `l` `0` `$` and `<Left>` `<Right>` `<Home>` `<End>` move it and still scroll the view sideways as before; a click puts it on the clicked char. A visible caret, and with it charwise `v`, are later scope.
- `you`: in vim, the wheel and the scrollbar drag the cursor into the window (`cursor_correct()`), V extending to it; arrows keeps main's wheel.
- `you`: in vim, Enter is Vim's `+` (counted, first non-blank) and Space Vim's `l` that wraps to the next line (`'whichwrap'` `s`), in V too; arrows keeps main's fold toggle.
- `Vim`: `j` on the last row while the cursor is in a closed fold goes to the fold's last line (probe F5); `ctrl+d`/`ctrl+u` move the cursor one buffer line per row scrolled, then fold by fold, a cursor in a closed fold going to its first line (Vim 9.1.0016's `halfpage()`); ctrl+Home is `gg` and ctrl+End `G$`, counted, extending V; `{N}$`; `0` `$` and a move along a line that moves open the folds at it (`'foldopen'` `hor`), a search landing opens every fold at its line, the one it opens included (`search`), and ctrl+End's `$` opens them too; `2za` closes two levels; a V on a closed fold takes it whole, its far end past the last char (`foldAdjustVisual()`); in V, `zo` `zc` act on every selected line and end the selection, `za` `zR` `zM` keep it; a V `y` (and `zo` `zc`) leaves the cursor where it is when it is the selection's start, else on the anchor's line, column 0; `o` swaps columns too; a yank from a closed fold lands on its first line, column 0; `/$` lands on the line's last char. The pattern compiler gives Vim's message for a pattern Vim refuses too (`Unmatched \(`, `Unmatched \)`, `(NFA regexp) Misplaced +`, `(NFA regexp) Can't have a multi follow a multi`, `Syntax error in \{...}`, and `No previous substitute regular expression` for `~`), in the body as on the response; "pattern not supported" stays for what Vim takes and the subset does not.
- `Vim` (replacing "Esc on the response clears its search and highlight" above): vim's Esc leaves the response's search; `:noh` hides the highlight in every window, the response's too, and any search (or `n`) turns it back on everywhere, as Vim's one `'hlsearch'` state does; while it is on, the response shows the last pattern, a new response included. Arrows' Esc keeps main's clear.
- Known differences left, all scope: no visible caret and no charwise `v` (above); the response has no word or char motions (`w` `b` `e` `f` …, not on the key list); `h` `l` `0` `$` scroll the view a step at a time rather than by Vim's `'sidescroll'`; a horizontal wheel does not drag the hidden column.

**Amended 2026-10-26 (task #160): `%`.** The key list had left `%` out, so the response had none.
- `Vim` (`nv_percent()`): `%` lands on the partner of the bracket under or after the cursor's column on its line (the shared `text::brackets::find_match`, the engine's `%`); `{N}%` lands on the line N percent down, on its first non-blank, and beeps for N over 100. Both count buffer lines on a folded tree, as `{N}G` does, so a match a closed fold hides is found; a landing on another line opens the folds at it (`'foldopen'` `percent`). In V, `%` extends. The oracle's `percent*` groups compare it with Vim.
- `mine`: a `%` that finds nothing changes nothing, a drag selection included, as a page key's edge beep does (not `j`/`k`'s edge drop, which is main's arrows rule). Like a search landing, `%` does not scroll the view sideways (replaced by task #164, below: both now do).
- `mine`: the walk to an unmatched bracket goes to the buffer's end, as Vim's does, reading a line at a time; on a very large response that one keypress costs a walk of every line after the cursor.

**Amended 2026-10-27 (task #164): `%` and search landings scroll sideways.** On a long line (minified JSON on Raw, a long header value) a `%` or a search moved the hidden column out of view, so the key looked like it did nothing.
- `Vim` (`curs_columns()` in a `nowrap` window, `'sidescroll'` and `'sidescrolloff'` 0; probed in 9.1.0016 at 80 columns: `%` to column 231 leaves `leftcol` 191, a `/c` landing still in view leaves it, `/c` from column 30 to 232 makes it 192, `/target` to column 150 of another line 110, `100%` to a first non-blank at 4 puts it back to 0): a `%`, `{N}%` or vim search landing (`/` `?` `n` `N` `*` `#`, the ▼/▲ step) whose char is not wholly in view scrolls the view to put it mid-window, the scroll the column less half the width; a landing in view keeps the scroll, and so does one whose line a closed fold holds, whose row shows the fold's summary.
- `mine`: the scroll never goes past the widest line's end, the view's one sideways clamp, where Vim's window can show blank columns; the cursor's char stays in view all the same. Until task #180 (below), which gave arrows' search landings this rule too: arrows' plain-text search kept main's landing, which left the sideways scroll alone, and the scroll went with the search's kind, as the fold opening does. Other moves keep the scroll as before: Vim keeps its cursor in view after every command, but `h` `l` `0` `$` keep their steps and a move to another line (`j` `k` `G`, the page keys) does not scroll sideways (known differences, scope).

**Amended 2026-10-27 (task #180): arrows' search scrolls sideways too.** Arrows' search box, its steps (`n` `N`, the ▼/▲ step) and its landing on Enter brought the match's row into view but left the sideways scroll, so a match past the right edge stayed off screen.
- `mine`: an arrows search landing takes the vim one's rule above: a match whose first char is not wholly in view is put mid-window, one in view keeps the scroll, never past the widest line's end. A GUI editor's find does the same (it brings a match from out of view to the middle), so the arrows profile needs nothing of Vim's to explain it; and one rule for both kinds means a search's kind no longer decides the scroll. Arrows' search still opens only the match's ancestors, not every fold at the line, so a match in a collapsed container's own key leaves the cursor on that closed fold, which keeps the scroll as any closed fold does, where a vim search opens it and scrolls (a known gap: that collapsed row paints no match highlight either, so its fix is the row's, left to its own task).

### 5.8 Panes and tabs

| Keys (vim) | Arrows | Behaviour | Who |
|---|---|---|---|
| `ctrl+w h/j/k/l` | Tab, shift+Tab, click | by geometry: sidebar left, editor over response. `l` from the sidebar goes to the last right pane. On Manage, `l` goes list → detail and `h` goes back. A direction with no pane does nothing | earlier (2026-09-23) |
| `ctrl+w w` `W` `p` | — | next pane, previous pane, last pane | earlier |
| `ctrl+w` + arrow keys | — | the same as h/j/k/l (tier 2) | mine |
| any `ctrl+w` from an open field in Normal | — | the field closes (commits) first. In Insert, ctrl+w deletes a word back (the engine) | earlier |
| a count before `ctrl+w` | — | dropped | earlier |
| `gt` `gT` | alt+→ alt+← | `CycleTabs(±1)` on the focused pane's strip (editor, response, Manage). The sidebar borrows the editor's strip. Disabled tabs are skipped | earlier |
| `{N}gt` | — | `SelectTab(N)`; a disabled or out-of-range tab does nothing | earlier |
| `{N}gT` | — | back N tabs (Repeat) | mine |
| after a keyboard tab move with the editor focused | — | `FocusEditorContent`: the caret lands in the new tab's content, so `gt a` adds a row. Focus never moves panes | earlier (2026-09-21/22) |

Amended by plan M4a (all `mine`): the window and tab rows apply on navigation surfaces and in a screen field's idle Normal (the URL line, a cell, the body, the Variables form and grid, the Settings field), never in a dialog's field or a query box. Vim's ctrl spellings of the targets (`<C-w><C-w>`, `<C-w><C-h>`, …) work too. In a screen field, `<C-w>` and a non-target are swallowed. On the Manage screens, `l` and `h` move between the list and the detail pane, `w` `W` `p` go to the other half, and Settings has one pane. Pane memory is learned at the start of each key or mouse event, so a click's focus change counts, even two clicks in a row. `{N}gT` steps back N enabled tabs, wrapping, and the editor's cycle steps over the enabled tabs only. A tab step that lands on the tab already showing (`1gt` on tab 1, `12gT`) changes nothing: the table keeps its row, and the body keeps its session and its engine history. Arrows' `alt+←/→` keep the caret where it is; vim's keymap no longer binds them, and in vim they do nothing (below).

A refused `{N}gt` (a disabled or out-of-range tab) changes nothing, and typed in an open field it leaves the field open with the caret where it was (`you`, 2026-10-04, accepting my recommendation). In vim, `alt+←/→` do nothing on the main and Manage screens: they no longer reach the focused list as plain arrows (`you`, 2026-10-05, accepting my recommendation). A refused `<C-w>` direction (no pane there) typed in an open field leaves the field open with the caret where it was; a move closes the field first (`you`, 2026-10-05, accepting my recommendation).

After the M4a code review (all `mine`, following the rulings above): a tab step onto the tab already showing, typed in an open field, leaves the field open too, and with the URL line selected it leaves the caret there; only a key that changes the tab lands the caret. A field that refuses to close (a Settings value that will not parse, a variable edit whose commit fails) keeps the keyboard: the window or tab key does nothing else, so a live edit is never stranded behind another pane or tab. One resolver (`App::tab_target`, the `GoTab` action that replaced `SelectTab`) serves every tab key and arrows' `CycleTabs`, so all of them see the same strip.

After the second M4a code review (all `mine`): on the Manage screen arrows' `alt+←/→` close the tab's field first, as a click on the strip commits it, and a refused close keeps the tab; on the main screen they still keep the caret where it is. A Variables edit left live behind another Manage tab is not that tab's open field (`CloseField`, paste and undo do not reach it). `zc` on a fold already closed closes the one around it, as Vim does, so `zczc` climbs.

**The order every window and tab key follows** (consolidated after the M4a reviews; plan 2026-10-05-vim-profile-m4a-consolidation, `mine`; it restates the rulings above, it does not change them):

1. Where the key goes is settled first. A pane that is not there, a tab that is missing or disabled, or the tab already showing: the key does nothing, and a field it was typed in stays open, caret and all.
2. Then the field it leaves closes, for a key that leaves one (a field row's `<C-w>` and `gt`; arrows' `alt+←/→` on the Manage screen only). A field that refuses to close keeps the keyboard, and the key does nothing else.
3. Then it moves. Only a vim tab key that changed the tab lands the editor caret.

Every `<C-w>` key, `gt`/`gT`/`{N}gt` and arrows' `alt+←/→` take this path (`App::leave_then_go`). After any of them, no edit is live anywhere but in the field with the caret, and the footer's echo is empty. A generated test runs every window and tab input from every start state in both profiles against these rules (`app/key_invariant_tests.rs`).

Amended by plan M5a: each window and tab key is one table row on the navigation surfaces, a screen field's idle Normal and the response's V; the rows carry no `leave` flag, because the app closes a field only when one is open, and on a closed surface none is (`mine`). `ctrl+w` takes the arrow keys as targets (`<C-w><Left>` is `<C-w>h`). A window key from the response's V ends the selection first, as Vim leaves Visual.

### 5.9 The `:` command line

`:` opens the command palette in ex mode (`Action::OpenExPalette`,
vim-mode 9a5acce/0e64dc7/071f292, `earlier`). The query is a Cmdline
field, run by the engine in `Start::InsertOnly` (§3.7 item 2).
Command-line editing works in it:

- ctrl+u clears to the start and ctrl+w deletes a word back. Both are
  the engine's Insert keys, the same as in every other field.
- Backspace on an empty query closes the line (`mine`, as in Vim).
- Esc cancels.
- ctrl+n and ctrl+p move the highlight.
- ↑ and ↓ recall this session's command history (tier 2, `mine`) (replaced by M5b below: the history is kept across launches).

**Rows.** Row 0 is the pinned verb the query resolves to: an exact match
first, otherwise the shortest verb it is a prefix of that resolves on
this surface. Under it are the fuzzy palette matches, where a scattered
match must be dense (071f292). Enter runs the highlighted row (`earlier`).

**Queries that run nothing** (`mine`; key list §8 Out rows):

- A Vim command we don't support. These are named in the table: `s`,
  `substitute`, `g`, `global`, `v`, `vglobal`, `se`, `set`, `sor`, `sort`, `norm`, `normal`, `r`, `read`, `!`, and
  any query that starts with a range (`%`, a digit, `.`, `$`, `'`, `<`).
  The palette shows one muted row, "Not supported: :s", and no fuzzy
  rows. Enter closes the line and runs nothing.
- `noh` and `nohlsearch` are in this list until piece 3's body search
  ships (its §3.14, tier 2, second wave). From then on they are a verb
  that clears the body's search highlight.
- A query that pins nothing and fuzzy-matches nothing. The list is
  empty, and Enter closes the line with the note "Not a command: :xyz".

Before any verb runs, a parked field is closed (committed), so `:w` saves
what is in the URL line (`mine`). A count typed before `:` is dropped.

One table, `keyroute/ex.rs`, holds `(name, abbrev, run, caption)` rows.
`run` is a fixed `Action` or `Verb`. A `Verb` resolves against the
surface under the palette through `OnSelection` (§6.1) (`mine`, from the
review).

| Verb | Runs | Who |
|---|---|---|
| `:w` `:write` `:up` `:update` `:wa` | `SaveRequest`. A never-saved request prompts Save as | earlier |
| `:q` `:quit` `:qa` | `Quit`. Unsaved edits raise the existing dirty gate (`app.rs:2451`), where Vim would refuse with E37 | earlier |
| `:q!` `:qa!` | `ForceQuit`: quit without saving | earlier |
| `:wq` `:x` `:xit` `:wqa` `:xa` | new `Action::WriteQuit`. Clean: quit. Unsaved with a file: `SaveRequestThen(ForceQuit)` (`app.rs:9054`). Never saved: `PromptSaveScratch(ForceQuit)`. A refused or cancelled save does not quit | earlier; resolution mine |
| `:e` `:edit` | `ReloadFromDisk`, which keeps unsaved edits (tier 2) | earlier |
| `:e!` | `DiscardChanges` then `ReloadFromDisk` (tier 2) | mine |
| `:send` `:project` `:manage` `:theme` `:split` `:splitback` | as the palette commands | earlier |
| `:new` `:rename` `:delete` `:move` | `OnSelection(Add/Rename/Delete/Move)` on the surface underneath | earlier |
| `:group` `:fields` `:promote` `:secret` `:clear` `:reveal` `:tls` | the Variable Manager and Manage verbs (§5.4) | earlier |
| `:value` | the options grid's "Edit…" prompt. vim-mode called it `:edit`, which is Vim's reload | mine, accepted 2026-09-27 |
| `:import` `:copycurl` | the palette's curl import and Copy as curl | you, 2026-10-12 |

Amended by plan M4b (all `mine` unless marked): the verb table (`keyroute/ex.rs`) carries every spelling per row, the full name first; the pinned row shows the full name and keycaps use the shortest. A query is refused first (an unsupported spelling, or one starting a range), then matched exactly, then by the shortest name it starts among the verbs that run here; a tie goes to the earlier row (`:re` rename). The refusal is decided by the query's command word (its leading letters), not the whole query, so `:set nu` and `:s/a/b/` are refused; `!` starts a range too, so `:!ls` is refused. `:wq!` and `:x!` are not spellings (deferred). A verb that runs elsewhere but not here (`:fields` on the sidebar) is refused with "Nothing to :fields here", one muted row and no fuzzy rows, exactly as an unsupported one. The scope (the surface and the verbs that resolve there) is read when `:` opens the line. Every pinned row's actions begin with `CloseField` (but `:q!` and `:qa!`'s, amended in §5.11). `:e` and `:e!` ship with the table; `:noh` clears the body's highlight now that body search has shipped. Backspace on an empty line closes it, the box's own key before the engine. `:value` is the grid's edit verb (`you`, 2026-09-27). After the final review (its rulings): `:q` runs `GatedQuit`, which meets the dirty gate even with a dialog under the line (ctrl+c keeps its modal exemption, `:q!` is the line's way out; amended 2026-10-22 by task #85, `2026-10-22-double-ctrl-c-quit-design.md`: no quit runs while a dialog is open, so every quit verb (`:q!` and `:wq` included), the palette's Quit row and ctrl+c are refused over one; Esc closes the dialog first); a `CloseField` the field refuses (a Settings number that does not parse) stops the row or the line there, so `ZZ`, `:w`, `:wq` and `:x` never act on the stale text; `:new` and `:group` open what they make in Insert, as `a` does (§5.6). After the pre-merge code review (`mine`, open for review): `:u`, `:undo`, `:red` and `:redo` are refused, so `:u` never reaches `:up` by prefix and saves; spaces around the query are dropped (`:w ` saves); a verb given an argument (`:w file`, `:e path`) is refused, since none of ours takes one, rather than left to the fuzzy rows; Enter on the line with nothing typed runs nothing, as Vim's `:<CR>` does, unless a row was picked from the list; the footer's `:q` and `:` chips run what they spell on a click (`GatedQuit`, `OpenExPalette`). After the second pre-merge code review (`mine`, open for review): the palette's own Quit row runs `GatedQuit` in both palettes, so picking it on the line over a dialog meets the dirty gate as `:q` does (with no dialog under the palette, the row already met the gate; since task #85 both are refused over a dialog); a click on the pinned `:new`/`:group` row opens what it makes in Insert, as Enter on it does. On the line, Enter runs a fuzzy row only when it was picked (moved to with ctrl+n/ctrl+p, or clicked); typed text no verb spells (`:W`) closes the line with "Not a command: :W", as Vim's E492 does, rather than running whichever row ranked first (`you`, 2026-10-09: "assuming that is what vim would do"; verified against vim 9.1). This narrows "Enter runs the highlighted row" above to the ex line's picked rows; ctrl+p's palette is unchanged.

Amended by plan M5b (2026-10-10). ↑ and ↓ recall the line's history, kept across launches in `ui.toml`'s `[history]` (`you`, 2026-10-09, replacing "this session's"; where it is kept `mine`); a `ui.toml` that does not read is reported, and its `[history]` table is never written over (other app state, such as the palette's usage, may still be saved at quit). The recall follows Vim 9.1 (probes H1–H25): Enter and Esc keep a non-empty line, an equal line moves to the newest place, ↑ finds the next older line starting with what was typed before the first ↑, ↓ past the newest brings that text back, typing after a recall makes the new text the prefix, and 200 lines are kept (`defaults.vim`'s). ctrl+n and ctrl+p keep moving the list (`mine`; Vim's recall). `:w!` `:wq!` `:x!` and their long spellings write over a file changed outside the app without the drift dialog (`Vim`; `:w!` included `mine`), replacing "`:wq!` and `:x!` are not spellings (deferred)" above, and `:new` or `:group` from an open cell opens the new row in Insert (`mine`, the rule above, which the field carry skipped).

Amended 2026-10-12 (curl usability pass). With no verb pinned and no row picked, no row paints as chosen, since Enter would run none of them, and the first ctrl+n picks the first row (the first ctrl+p the last) instead of stepping past a row that was never chosen, as Vim's open wildmenu back at the typed text chooses no match, and its next ctrl+n is the first match and ctrl+p the last (`Vim`, probed on 9.1 2026-10-12: `:A<Tab><C-P><C-N>` gives `Aa`, `:A<Tab><C-P><C-P>` gives `Ac`). The list showing before any Tab, and ctrl+n/ctrl+p moving it rather than recalling history as Vim's do before Tab, stay plan M5b Deviation 14. Before this, row 0 painted highlighted, Enter on it gave "Not a command", and the first ctrl+n landed on row 1. `:import` and `:copycurl` join the verb table (`you`). Their shortest prefixes are `:imp` (Vim 9.1's own `:imp[ort]`) and `:copyc`, since the shorter ones are Vim's `:insert`, `:imap`, `:change` and `:copy`; `:c` keeps meeting `:clear` as before (`Vim`, after the 2026-10-12 code review).

### 5.10 Prompts, pickers and dialogs

| Surface | Vim | Arrows | Who |
|---|---|---|---|
| One-field prompt (name, rename, save as) | opens in Insert. `Esc` goes to Normal, and `Esc` in idle Normal cancels the dialog. `Enter` confirms from Insert or Normal. `j` in idle Normal aims the button row | `Enter` confirms and `Esc` cancels the dialog, changing main's two arms in `modal.rs:1817–1839` and the footer chips. Multi-field forms keep main's behaviour | earlier (vim); mine, accepted as open question 2 (arrows) |
| Multi-field forms (new project, value popup, fields editor) | the field two-level model (§5.6) inside main's form ladder. `Esc` in idle Normal closes the field; the next `Esc` goes to the buttons | unchanged | earlier |
| Pickers (palette, `{{` variables, choosers, file picker) | type to filter; ctrl+n and ctrl+p move (already on main); Enter picks; Esc closes. The footer advertises `^N/^P` in vim | unchanged | earlier |
| Confirm and message dialogs | the answer letters (`y`/`n`, `s`/`d`, …), Esc cancels. `h` `j` `k` `l` `G` become arrows unless the letter is one of the dialog's answers. Prefixes and counts are not taken | unchanged | earlier (d2fb68d) |

The vim prompt rules are table rows on `Surface::Prompt`
(`<CR>` → `ConfirmTopModal`, `<Esc>` in idle Normal → `CancelTopModal`).
`modal.rs` never learns the profile. Main's step 1e (`app.rs:9953`) goes
away once `u` and `:` are vim table rows.

Amended by plan M3b: the rows are `<CR>` on `PROMPT` and `FIELD_PROMPT` (confirm, or the aimed button), `<Esc>` on `FIELD_PROMPT` (cancel, idle Normal), `j k h l` on prompts, forms and dialogs, `G` on dialogs and field-less pickers, `gg` on field-less pickers, and `i a I A o` reopening a selected form field. `modal.rs`'s aliases are gone in both profiles. The `{{` variable picker's option list gained Home and End in both profiles, as the dropdown has them, so vim `gg` and `G` work there (`you`, 2026-10-04); End and `G` land on the last row, the "+ add new option…" row, as the dropdown's End and Down reach it (`mine`). This is a fourth arrows change, additive: nothing arrows already had moves. Down from the new-selector prompt's open name field lands on its toggle, not the button row, in both profiles (`you`, 2026-10-04, final review M-1; a fifth arrows change, which moves arrows' Down in that one prompt; vim `j` already did).

Amended 2026-10-14 (task #6): the theme picker has no filter box (`you`), so it is a field-less picker: `j`/`k`/`gg`/`G` move it, and `h`/`l` join `j`/`k` on field-less pickers as Left/Right, which flip its dark/light set (`mine`, from your ruling that the arrows flip it). The footer reads `j/k navigate` and `h/l toggle` there. On the dropdown and the `{{` option list Left/Right do nothing, so `h`/`l` stay inert there as before.

Amended by plan M1 (Deviations 22, 7): "prefixes and counts are not taken"
holds as written, because a digit builds a count only where a row takes one
(§5.1). `modal.rs` keeps its own `j k h l g G` aliases until M3's prompt
rows, and `keys::opens_field` loses `i`, so `i` no longer reopens a selected
modal field in either profile until M3.

### 5.11 Global keys

| Keys (vim) | Behaviour | Who |
|---|---|---|
| `ZZ` | `:x`, i.e. `WriteQuit` (on Manage, closes it: amended below) | you |
| `ZQ` | `:q!`, i.e. `ForceQuit` (likewise) | you |
| `Z` + any other key | swallowed | earlier |
| `q{reg}` | a muted note "Macros are not supported". It arms the recording flag, and the echo shows `recording @{reg} — not supported` until the next bare `q` in Normal, which is swallowed silently and clears it. `qa x q @a` then runs `x` once, drops the `q`, and notes `@a`. Nothing types into a field and nothing opens | note earlier; closing `q` mine, accepted 2026-09-27 |
| `@{reg}` | the same note, with the register key consumed | earlier |
| `m{a-z}` in an open field, `'x` `` `x `` anywhere | the note "Marks are not supported". On lists `m` stays move | you (shared letters); note mine |
| `"x` on a closed surface | the note "Registers are not supported here". In fields the engine owns `"` | mine |
| `ctrl+o` `ctrl+i` | ctrl+o stays the project chooser; ctrl+i is Tab | earlier |
| `ctrl+v` | paste in both profiles; no block Visual | earlier |
| `u` `ctrl+r` `:` | table rows on every surface except Cmdlines, pickers and dialogs (amended by plan M1, Deviation 26) | earlier; dialogs you |

Amended by plan M4b (`mine`): `ZZ`/`ZQ` and the note rows apply on the navigation surfaces and in a screen field's idle Normal, never on a dialog, a prompt, a picker or a dialog's field. They bind on `Surfaces::NAV` and the screen-field classes; the body pane is reached through its field class (it is always a live field when focused), not through a `Surface::Body` row. `q` followed by a register char (`a`–`z`, `A`–`Z`, `0`–`9`, `"`) arms the recording flag; `q` followed by anything else shows the note only. A mouse press or a profile switch clears the flag along with the pending keys; a field close drops the pending keys but keeps the flag (`mine`; it overrides plan M4b Deviation 5). `"x` on a list consumes only the register key, so a following `p` puts the row register (flagged for review). The quit chip reads `:q` where the line opens and `^C` elsewhere.

Amended after the sweep (2026-10-11; backlog item 4). Manage is drawn over the main screen as Vim's second tab page is over its first. Vim 9.1 closes a tab page that is not the last on `:q`, `:q!`, `:wq`, `:x`, `:close`, `ZZ` and `ZQ`, and writes and discards nothing in the other tab's buffer (probes Q1–Q6). So those verbs (with `:wq!`, `:x!`, `:xit`, `:exit`) are `Action::CloseWindow`: on the main screen and the testbed they quit as before (`GatedQuit`, `ForceQuit`, `WriteQuit`, `ForceWrite { quit: true }`), and on Manage they close an open field, then the screen, and leave the request as it was, saved or not (`Vim`; the tab-page mapping `mine`). The `a` forms (`:qa`, `:qa!`, `:wqa`, `:xa` and their bangs) quit everywhere (`Vim`). On Manage the pinned row reads "Close Manage" and the quit chip is `:qa` (`mine`). `:w` on Manage still saves the request, as before (`mine`; in Vim it would write Manage's own buffer).

Amended 2026-11-05 (task #87, `mine`): `GatedQuit`, named above and in the M4b amendment, is merged into `Quit`, since task #85 made the two act alike (both meet the dirty gate, both are refused over a dialog). `:q` off Manage, `:qa`, the palette's Quit row and the quit chip run `Quit`; the chip's keycap (`:q`, `:qa`, `^C`) is read from the surface, unchanged.

Amended after the vim-backlog code review (2026-10-11). `ZQ`, `:q!` and `:qa!` abandon an open field's text rather than commit it, so a field whose close refuses (a Settings number that does not parse) cannot stop them: on Manage `ZQ` and `:q!` drop the field's edit and close the screen, writing nothing, and `:qa!` quits (`Vim`, probe: a changed buffer in a second tab page, closed by `:q!` or `ZQ`, closes the tab, drops the typed text and writes nothing, the two alike; `:q` refuses with E37 and keeps it all). Their `:` rows have no leading `CloseField`. This replaces the earlier `mine` ruling that `ZQ` commits the field first. `:q`, `ZZ`, `:wq` and `:x` still close the field first, and a refused close still stops them. Which screen the verbs act on is read from the keyboard's surface, as the pinned row's caption and the quit chip read it: a dialog over Manage takes them as one over the main screen does, so they quit (`mine`).

### 5.12 `.` repeats a list change (tier 2)

The router notes the vim `dd`, `{N}dd`, `p`, `P` or `{N}p` a key ran; once the event shows it changed something, it is `.`. `.` replays its keys on whatever surface the cursor is on, as typed there, with a new count if one was typed, which then stays (`you`, 2026-10-09: any surface where it runs, replacing "the same surface class"; the count: Vim, probes D3, D11). Where the keys have no row (the response, a Manage detail pane) `.` does nothing and the change stays for later. Each repeat is its own undo step (`you`).

Following Vim 9.1 (probes D0–D17): undo, redo, moves, yanks and the `:` line's commands leave `.` alone, and with nothing to repeat `.` does nothing and says nothing, replacing the "Nothing to repeat" note (`Vim`). Any other change, which Vim would repeat and a list cannot (a field's edit, a confirmed `a` `r` `m`, a Space toggle, a reorder, a mouse change, a line run over an open field), makes `.` do nothing until the next list change (`mine`). Prompt verbs are not recorded. In a field, `.` is the engine's.

How `.` knows (`mine`): the undo history counts the steps it records (undo and redo do not count), and the change settles right after the event's undo capture, so a change recorded by a later event can never be credited to the `dd` before it. A refused key records nothing and keeps the `.` before it. List verbs on a closed folder act on the folder row, as on main; Vim's whole-fold `dd` and `yy` are not done.

## 6. Integration cleanups

### 6.1 One `OnSelection(Verb)` action

vim-mode added about 20 zero-argument wrappers: `DeleteSelectedTableRow`,
`DeleteSelectedVar`, `DeleteSelectedEntry`, `DeleteSelectedManageRow`,
`PromptRenameSelectedManageRow`, `PromptRenameSelectedVar`,
`StartSelectedOptionNameEdit`, `CopySelectedOption`,
`PasteSelectedOption`, `YankSelectedRequest`, `PutRequest`,
`YankSelectedTableRow`, `PutTableRow`, `DeleteSelectedRequests`,
`PromptNewSelectedManageRow`, `CycleSelectedManageRowTls`,
`PromptPromoteSelectedVar`, `PromptGroupFieldsForSelectedVar`,
`OpenEditSelectedOptionPrompt`, `ToggleSecretForSelectedVar`,
`RemoveSelectedVarEnvValue`. None of these is added. Instead
(`mine`, from the review):

```rust
pub enum Verb { Add, AddAlt, Rename, Move, Delete { count: u32 }, Yank, Put { above: bool, count: usize },
                EditValue, Promote, Fields, Secret, ClearValue, Reveal, Tls }
Action::OnSelection(Verb)
fn App::selection_action(&self, surface: Surface, verb: Verb) -> Option<Action>
```

`selection_action` is the one table from (surface, verb) to main's
existing parameterized action. Examples: `DeleteTableRow(i)`,
`DeleteVar { name }`, `DeleteEntry { .. }`, `DeleteEnv(name)`,
`PromptRenameSpace(name)`. Every guard those actions already have still
runs. `None` means the verb has no meaning there, and nothing happens.

The surface is `App::surface()`, the same function `key_ctx()` uses.
From a palette or ex row it is the surface under the modal stack. Key
and meaning therefore can't drift apart.

Footer chips and palette commands for these verbs carry
`OnSelection(verb)` too, so a chip, its key and its ex verb are one
action. The `yank.rs` register (vim-mode, 65 lines) is copied.

Amended by plan M2 (Deviation 3, `mine`): a chip's *keycap* is `Key::Of(OnSelection(verb))`, spelled from the verb's row, while its *action* stays the concrete one the component's `verb_action` resolves — the same method `selection_action` asks — so a key and its chip still cannot drift, and the hover hints and mouse-parity tests keep their concrete actions.

Main's existing `DeleteSelectedRequest` and
`PromptMoveSelectedRequestToSpace` stay as they are. `selection_action`
returns them, so nothing outside piece 4's scope churns.

### 6.2 One source for key spellings

This is §4.6. The table is the source, and the footer, hints, intents,
the ex table's captions and the reachability test all read it.

### 6.3 Text fields enumerated once

This is §3.3. `FieldId` plus `App::field_caret()` replace the
enumerations at `app.rs:2308–2404`, and vim-mode's third copy in
`App::field_vim_caret`.

Amended by plan M1 (Deviation 6): `field_caret()` is the one enumeration of the field that takes typed keys. The older four functions keep their own question (the paste, undo and close target, which counts a selected form field and never the body), and a test pins where the two agree.

## 7. What is copied from vim-mode, and what is rewritten

| vim-mode | In piece 4 | Why |
|---|---|---|
| `keys.rs` profile split (11808df), first-launch flow and `SetKeyProfile` (a21a167), Settings row (6668bdc) | **copied**, with the renames and no-default changes in §4 | sound; the review kept them |
| `vim/seq.rs` `accumulate_count`, `MAX_COUNT` | **copied** into `keyroute/pending.rs` | small and correct |
| `vim/seq.rs` `Pending`, `PREFIXES`, `is_known` | **rewritten** as the pending machine plus derived prefixes (§3.4–§3.5) | prefixes and known sequences drifted from `dispatch_seq` (the `^` bug) |
| `vim/mod.rs` `Router::resolve` and its 17 arms, `resolve_body`, `resolve_behind_modal`, `macro_or_save_pair`, setters | **rewritten** (§3) | the review's main finding; the `daw` wrong edit |
| `Router::window_move`, `pane_toward`, `pane_override` | **copied** into `keyroute/panes.rs` | the geometry ruling is encoded correctly |
| `vim/focus.rs` `Focus` | **extended** into `Surface` | now names prompts, dialogs, pickers and the URL line |
| `vim/intent.rs` `action_for` | **folded** into table rows plus `App::selection_action` | one table instead of two |
| `vim/ex.rs` `VERBS`, `resolve_ex_query` prefix rule, captions | **rewritten** as one `(name, abbrev, run, caption)` table, adding the unsupported-name rows | the review's finding; `:s` must not pin `send` |
| palette ex mode (`OpenExPalette`, pinned row, dense scattered match, 071f292) | **copied** | the rulings were settled there |
| `vim/normalize.rs` `normalize_open` | **dropped**: `i`/`a`/`A`/`I` become `Intent::Open` rows | one table |
| `note_field_caret` edge semantics, `FieldId`, `FieldKind` | **copied** as `FieldSession` plus `sync`, with `Body` and query fields added to `FieldId` | sound; now one enum |
| per-component letter-arm removal (0bced15, 7599f94) | **redone** on main's current components | same approach, fresh diff |
| shared letters (38353d4, 0b11e69, 83bdf1f), yank/put (684893c, ac03b90), order seeding (571b519) | **copied**: core `duplicate_request_at`, `order_insert_before`, the seed through `order::merge_level`, and `yank.rs`. Footer and hint parts are rewritten to §4.6 | behaviour is right; the spelling plumbing changes |
| two-spelling `FooterChip`, `hint::vim_native_key` | **dropped** for `spell()` | a third copy of the spellings |
| ~20 `*Selected*` actions | **dropped** for `OnSelection` (§6.1) | the review |
| `ScrollCaretTo`, `TreeFold`, `SelectTab`, `FocusEditorContent` actions | **copied**; `TreeFold` gains OpenAll and CloseAll | small, tested |
| prompt changes 9cbfcd1 / d9134ff (Enter confirms, one-Esc cancel, both profiles) | **rewritten**. The vim behaviour is table rows (§5.10). The arrows behaviour is the two-arm change in `modal.rs` (open question 2, decided) | one-field prompts confirm on Enter in both profiles |
| `vim/field.rs`, `line_input.rs` additions, body layer in `editor.rs` | piece 3's | not this piece |
| ~24k lines of tests | **not ported wholesale**. Each behaviour becomes one matrix row (§8) | the matrix covers the key list; old tests pinned intermediate rulings |

## 8. Test plan and acceptance sweep

### 8.1 The key-list matrix

**Row IDs.** Piece 4 adds an ID column to §6–§9 of the key list, e.g.
`L.dd`, `L.Ndd`, `R.ctrl-d`, `P.gt`, `X.wq`, `G.ZZ`, `G.qa`. The same
rows live in `crates/postui/src/keyroute/keylist.rs` as
`KEY_LIST: &[(id, tier, Status::{Ship, Out, Parked})]`. A test checks
that every ID in `keylist.rs` appears in the doc and the doc has none
that `keylist.rs` lacks.

Amended by plan M1 (Deviations 12, 26): `KEY_LIST` rows are
`(id, tier, status, milestone)`, and the coverage test checks the rows
whose milestone is at most `keylist::MILESTONE`. The status `Status::Engine`
stands in for `Parked` (rows that wait on the engine). The harness lands as
`app/key_matrix_tests.rs` without `UndoCheck`, which arrives in M2 with the
first verbs, since no M1 key changes data except `u` and `ctrl+r`.

**Cases.** `crates/postui/src/app/key_matrix.rs` is a new test module.
It is table-driven:

```rust
struct Case {
    id: &'static str,                    // key-list row
    profile: Prof,                       // Vim | Arrows | Both { vim: "dd", arrows: "d" }
    fixture: Fixture,                    // named App state, built from postui_core::fixtures
    keys: &'static str,                  // vim notation: "3j", "<C-w>l", ":wq<CR>", "qa"
    expect: &'static [Expect],           // structured assertions
    undo: UndoCheck,                     // None | RestoresExactly
}
```

**Fixtures** include `SidebarThree`, where requests alpha, beta and gamma
have the cursor on beta; `SidebarFolders`; `TableThreeHeaders`;
`UrlClosed`; `UrlOpenNormal`; `BodyJson`; `ResponseJson200Lines`;
`ManageEnvs`; `ManageSpaces`; `VarList`; `VarGrid`; `RenamePrompt`;
`DirtySaved`; `DirtyScratch`; `ConfirmDialog`; and `PaletteOpen`.

**`Expect` variants** cover:

- rows and selection: `SidebarRows`, `Selected`, `TableRows`;
- focus: `Focus(PaneId)`, `Tab`, `FieldOpen(FieldId)`;
- mode and echo: `Mode`, `Echo`;
- feedback: `Toast(contains)`, `NoToast`, `Modal(kind)`, `NoModal`;
- disk and exit: `DiskUnchanged`, `DiskFile(path, contains)`, `Quit`;
- `Custom(fn(&App))` for anything else.

**Undo check.** `UndoCheck::RestoresExactly` first captures an
`AppSnapshot`. The snapshot holds the project directory's file bytes,
the sidebar listing and cursor, the editor request and the open field.
The case then runs, sends `u` (vim) or ctrl+z (arrows), and asserts the
snapshot is equal (`you`, rule 1).

**Every Out row** gets a negative case: its keys, then `j`. The case
asserts no disk change, no modal, the expected note or none, and that the
`j` moved the cursor, so the next key was not eaten.

The runner builds the App at 160×48, feeds keys through
`App::handle_key`, and renders once after each key, so hit maps and
viewport heights are real. Each failure names the case ID.

### 8.2 Coverage and reachability

- **Coverage.** `every_shipped_key_list_row_has_a_case`: every `Ship`
  row has at least one vim case. Every row whose verb exists in arrows
  has an arrows case. Every `Out` row has a negative case.
- **Reachability.** `every_action_is_keyboard_reachable_in_both_profiles`
  covers, for each profile, every `keys::named_actions()` entry and every
  `(surface, verb)` pair where `selection_action` is `Some` on its
  fixture. Each must be reachable by that profile's keymap, by a table
  row for that profile, or in vim by an ex row. The exception list is
  main's `keyboard_only_navigation` (`app/tests.rs:17144`) and nothing
  else. It walks the real tables, not copies (`you`, rule 4, for the
  arrows half).
  Amended by plan M2 (Deviation 9, `mine`): `main` ships named actions with no default key (`keys.toml`-only), so the named-action half covers the actions an arrows default key reaches, and vim may reach them by keymap, table row, verb row or the palette. Vim's verbs that wait for M4's ex rows are one explicit list (`VIM_UNTIL_M4`), which M4 empties.
- **Spelling.** `every_painted_keycap_resolves_to_its_chip`: for each
  profile and fixture, every footer chip's computed keycap, fed through
  the router, dispatches the chip's action (vim-mode b34df69's idea).

### 8.3 Table invariants (unit tests in `keyroute`)

- `arrows_rows_are_one_key_long`.
- `no_two_rows_collide`: in each profile and surface class, no two rows
  have the same keys, and no complete row is a strict prefix of another.
- `unknown_after_prefix_never_leaks`: for every prefix on every surface
  and every printable ASCII char `c`, feeding the prefix then `c` leaves
  the machine Idle unless `prefix + c` is itself a prefix. A following
  `j` then resolves as a fresh `j`.
- `counts_saturate`: a 30-digit run followed by `j` gives 9 999 Downs,
  the Down replay capped by the surface.

### 8.4 Acceptance tmux sweep

This runs once, at the end of M5, against the merge candidate. It follows
the tmux harness recipe (server held in the background,
`escape-time 0`, `/` sent as `send-keys -H 2f`). Every timing check runs
as one script, because toasts live 3.4 s. A fresh XDG config and a
fixture project are copied from `postui_core::fixtures`.

The brief is fixed and scripted. Each step has one expected observation,
which is screen text and, where marked, a disk check:

- **A. Profile.** First launch shows "Keyboard", and Esc and Enter do
  nothing. `v` gives `NORMAL` in the footer. Settings, then `Arrows`:
  `j` on the sidebar does nothing and ↓ moves. `r` on a request, a new
  name, then one Enter renames it, with no second key (open question 2). Switch
  back to Vim.
- **B. Sidebar.** Run `3j`, `dd` (one row gone, no dialog), `u` (back
  and reselected), `2dd` then `u` (both back in one step), `yy` `p`
  (`beta copy` under the cursor), `P`, `u` `u`, `a` + name + Enter
  (created), `r` Esc Esc (cancelled, name unchanged). Disk: only the
  expected files.
- **C. Table.** Run `gt` to Headers, `a`, type `X-A`, Tab, `1`, Esc, Esc;
  `yy` `p`; `dd`; `u`; `i`, `cw` `Y` Esc; `j` (the cell closes and the
  cursor goes down one row); `3dd` then `u`.
- **D. Panes and command line.** Run `ctrl+w l`, `j`, `k`, `h`, `p`;
  `2gt`; `:w` (saved); `:s` Enter (nothing runs); `:man` Enter (Manage opens); `gt`; `:q` with unsaved edits (the
  dirty gate). Disk: only the `:w` save.
- **E. Response.** Send; `G`; `gg`; `ctrl+d` (the view and the cursor
  both move); `zc` `zo`; `/id` Enter; `n` `N` (the counter changes).
- **F. Unsupported and quitting.** Run `qa` (note), `x`, `q`, `@a`
  (note), `j` (moves). Open the URL, `ma` (note), `j` (the field closes
  and the cursor moves). `ZZ` with unsaved edits: the app exits and disk
  has the save. Relaunch, edit, `ZQ`: the app exits and disk is unchanged.

**Pass criterion:** every scripted step matches its observation, and the
final project-directory diff equals the expected diff, with no data loss
and no wrong edit. Anything the testers find outside the key list goes to
a backlog document for a later round. It is not fixed on the piece-4
branch.

## 9. Milestones

Each milestone is a set of commits on one branch. It lands as a `--no-ff`
merge commit (`you`, rule 6). Tests and clippy are green at every
milestone.

- **M1: profiles and the router spine.** Needs piece 2 on main.
  - `KeyProfile`, `keymap`, the first-launch question, the Settings row,
    per-profile keymaps and keys.toml shadow warnings (§4.1–§4.4).
  - `keyroute/` with `KeyCtx`, `Surface`, `FieldId`/`field_caret`,
    `FieldSession`, the pending machine, the table, `spell`, and
    `Declined` wired into `handle_key_inner`.
  - Letter arms move out of the components (§4.5). List and response
    motions with counts, and `u` `ctrl+r` `:` rows.
  - Footer mode indicator and echo (§3.8), computed keycaps (§4.6), the
    matrix harness (§8.1) and the invariant tests (§8.3).
  - **Shipped** by plan 2026-10-01-vim-profile-m1. Decided there with the user (2026-10-01): the verb letters stay in the components until M2's OnSelection; the first-launch question is built but raised from M3 (an unset keymap runs arrows until then); every footer keycap is computed. The plan's Deviations list the rest: notably the vim keymap keeps ctrl+s, alt+w, alt+←/→ and alt+a until the milestone that gives each its vim key, FieldSession and OpenAs arrive with the engine in M3, and modal.rs's own aliases stay until M3's prompt rows.
  - Also decided 2026-10-02, by you, each accepting my recommendation (`you`): keys.toml letter reach (§4.4, Deviation 21); counts only where a row takes one (§5.1, Deviation 22); a reload with an unparseable config.toml keeps the running keymap (§4.4, Deviation 23); vim `i` opens the field on Manage detail panes (§5.4, Deviation 24); a Settings reset keeps the keyboard profile (Deviation 25); the labelled spec departures (Deviation 26: the `u`/`ctrl+r`/`:` rows leave out dialogs too, the matrix's `Status::Engine` stands in for `Parked`, `KeyCtx.answers` is dropped, and the arrows form chip `u undo` became `^Z undo`); and the pre-flight scan's smaller items: the keyboard dialog shares one layout helper with the config dialogs, the letter/named-key synonym tests drop their letter pairs, and the unused `Profiles::ARROWS` and `FieldCaret: Default` are not added.
  - My rulings during execution (`mine`): hover hints spell their keys from the action, so the arrows copy-URL and jq hints gain `· alt+y` and `· alt+q`; in vim a secret prompt's `ctrl+r reveal` chip is dropped while its field has no caret (the router owns `ctrl+r` there); the early `pub` arrivals (`keys_for`, `display`, `vim_first_chars`, `is_live`) are accepted; `Tok::of` gives no token for a ctrl+shift letter chord; "counts only where a row takes one" is read as navigation surfaces only, your "lists and panes only" (§5.1); a counted `u` or `ctrl+r` stops at the first repeat that steps nothing, each real step keeping its own toast (the final review); the first-launch answer is a config undo step; `g` then `ctrl+r` does nothing (the chord goes on past the dropped prefix, and the vim keymap binds no `ctrl+r`).
- **M2: list and table verbs.**
  - Shared letters `a` `A` `r` `m` in both profiles, `dd`/`d`,
    `{N}dd` (the core `delete_requests` batch, ported from ada2e90 in
    this milestone and recorded through piece 2's `begin_op` /
    `record_project_step`, and `Editor::delete_rows`).
  - `yy`/`y` + `p`/`P`, with core `duplicate_request_at` and the order
    seed.
  - `OnSelection(Verb)` and `selection_action` (§6.1).
  - The Manage and Variable Manager rows (§5.4) and the reachability
    test (§8.2).
  - **Shipped** by plan 2026-10-02-vim-profile-m2. Every component verb letter moved into the table's rows (both profiles); the components keep named keys, Space and their own chords (plan Deviation 1, `you`), and the `q` quit arms and the response's `c` stay in their components until M4 (plan Deviation 2, `mine`). Arrows letters changed as §5.1–§5.4 say: `a` new (was `n`), `A` new selector (was `a`), `r` rename on the Variables list (was `e`; F2 kept), `a` new option on the grid (was `o`, which stays), and `y`/`p`/`P` arrived. Vim gave up `alt+a` (`a` adds a table row). Decided by me, open for your review (`mine`): footer chips keep their concrete action from the same `verb_action` the key resolves through, rather than carrying `OnSelection` (Deviation 3); `Key::OneOf` spells the add-row chip (4); labels unchanged (6); the Variables list's verbs take the chips' header-row rule (7); the grid's rename works on a shared selector with no environment (8); reachability reads "every named action" as every arrows-bound one plus every fixture verb, with vim's wait-for-M4 list explicit (9); a put's count is capped by the surface (10); `ForceDuplicateRequest` carries the anchor (11); no `y`/`p` chips (12); arrows `o` new option stays (13); `{N}dd` refused on the Variables list and grid too (14); the undo snapshot skips `.local/trash/` (15); the non-verb half of §8.2's spelling test is M4's, because every painted keycap is final only once M4's ex and pane rows land (19); a put on a collapsed folder says "Open the folder to put into it" instead (its requests are hidden, not absent, and anchoring into them would expand the folder outside the journal), and a refused counted verb stops at the first refusal so `9p` toasts once (final review).
  - **Amended after M2's code review** (2026-10-03, `you`, each asking what vim would do). A counted put is one action: `Verb::Put` carries its count as `Delete` does (`{N}p` is `Pass`, still capped by the surface, so Deviation 10's cap stands), and each surface makes the N copies as one undo step. The sidebar goes through core `duplicate_requests_at` in one transaction, behind one unsaved-changes gate, and opens the first copy. The table inserts N rows as one editor change. The grid runs N pastes in one `cascade`. Before this, `3p` over unsaved edits made one copy and dropped the rest silently. With no repeated verb left, the router's stop-at-the-first-refusal check is gone; `9p` still toasts once. Deviation 7 is reverted: a Variables-list verb acts only on the row under the cursor, so on a section header Delete, Rename, Secret and Fields (keys and chips alike) have no target, and their chips drop. A table row put keeps its key unless it clashes (§5.3). A failed put empties the register only when the source is gone (`NotFound`), not on a disk error.
  - Decided by you during execution (`you`): matrix fixtures materialise `.local/state.toml` through the project's own serializer before the snapshot, because core writes a missing `state.toml` at the first journaled op and undo leaves it, and the comparison stays byte for byte (Deviation 15, amended); a put creates the copy in the anchor's folder (16); a put on a folder row anchors on that folder's own direct requests (its last for `p`, its first for `P`), and a folder with none refuses with "No request in this folder to put beside" and keeps the register (16a); only a put seeds the order array, and it says so explicitly, so `yyP` on the yanked row itself still lands above: `ForceDuplicateRequest.anchor: Option<String>` (`None` is a plain Duplicate), core `duplicate_request_at` always seeds and `duplicate_request` never does (17, amended); `keys.toml` bare-letter overrides win in arrows too, on the same navigation (NAV) surfaces as vim, under M1 Deviation 21's conditions (18).
  - A pre-existing bug the undo check found, fixed by your decision (`you`, commit dd36f81): `Sidebar::expand_to` queued the slug's space segment as a folder, and `refresh_sidebar` persisted it to `state.toml` outside the undo journal, so an undo did not restore the file exactly. It now queues folders only.
- **M3: engine integration.** Needs piece 3.
  - `engine_glue.rs`, the session edges, the open modes (§5.6), the
    field-Normal lookahead rows (§3.7), and `j`/`k` and the paging
    chords leaving a field.
  - Body routing through the engine in vim, while arrows keeps edtui
    input as today. One app-history step per field session, and the
    body's per-key capture suppressed while a session is live (§3.7).
  - Every query box through the engine in `InsertOnly` (§3.7 item 2).
    If the ex palette (M4) lands first, its query is main's LineInput
    until this milestone switches it.
  - Vim prompt rows (§5.10).
  - **Split** by you (2026-10-03) into M3a and M3b. M3a covers the fields of kind Buffer and Body (the URL line, table cells, the Variables form and grid, Settings fields, the body): the session edges, the open modes, the field lookahead, `j`/`k` and the paging chords leaving a field, one app-history step per session, paste and picked tokens through the engine, and the body search's drawing. M3b covers the rest: modal fields and the query boxes in `Start::InsertOnly`, the vim prompt and dialog rows with `KeyCtx.answers`, the arrows prompt change, removing `modal.rs`'s aliases, the first-launch question, and the key-list rows `D.prompt`, `D.picker` and `D.confirm`.
  - **Shipped (M3a)** by plan 2026-10-03-vim-profile-m3a. Decided by me, open for your review (`mine`): `OpenAs` travels as a step (Deviation 3); the opening seats, with `a` on the URL line one past the caret and a keyboard open clearing a GUI selection (12); paste outside Insert follows Vim's bracketed paste in Normal, and a picked token goes in at the Insert caret or by the same rule (13; in Visual both replace the selection, amended by you); the mode words `NORMAL INSERT REPLACE (insert) VISUAL V-LINE SEARCH` (14); engine notes are Info toasts and `"+y` copies with "Copied to the clipboard" (15); the body search paints matches REVERSED and the landing match REVERSED and BOLD, with the prompt on `panel` (16); Settings' text has one writer (17); keys.toml shadow warnings count navigation rows only (18); the body's state is keyed by the open request's slug (19); and §3.3 and §3.7's amendments above.
  - Decided by you during execution (`you`, 2026-10-03): the field's undo gate counts live engine edits (C1); the body's engine state follows an in-place slug change (C2); a carry from the body lends the real body (C3); `Glue::flush` ends the body state only when the body owns the session, a further way the body history ends; the field caret is not undo state. Rulings by me (`mine`): the extension of C2 to the space rename and the rename and move replay, and the treatment of a save-as undo as a switch; the "esc done" chip closes the field directly (A4-2). All are written out in §3.3 and §3.7.
  - Decided by you at the final review (`you`, 2026-10-03): a paste or a picked token in Visual replaces the selection (Deviation 13 amended); ctrl+c and cmd+c copy a vim field's Visual, so ctrl+c never quits over one (I-2); a one-line field's search echoes its pattern in the footer (I-4); a rebase under Insert ctrl+o re-enters as Insert (Deviation 5 amended). Rulings by me (`mine`): a declined `u` or ctrl+r is the app's only from idle Normal, a count allowed (M-1); the body's Tab and shift+Tab are swallowed under an engine session (I-1); a press-drag that opens a closed field selects (I-3). All are written out in §3.7.
  - **Shipped (M3b)** by plan 2026-10-04-vim-profile-m3b. Decided by you (`you`, 2026-10-04, each accepting my recommendation): the top dialog's field runs on a second engine, the two trading registers so the unnamed register is shared, and a dialog field covered by another dialog comes back in Insert; a query box's own keys win before the engine (the file picker's Backspace on an empty filter, the jq bar's Right and End while a completion is offered; ctrl+h is Vim's backspace in the jq bar); ctrl+r reveals the secret prompt in both profiles, ahead of Send and the engine, which fixes arrows' ctrl+r confirming it; the `{{` variable picker's option list gained Home and End in both profiles, as the dropdown has them, so vim `gg` and `G` work there (a fourth arrows change, additive); Down from the new-selector prompt's open name field lands on its toggle in both profiles (a fifth arrows change). Decided by me, open for your review (`mine`): a dialog session is keyed by the dialog's serial; a dialog field opens in Insert when its dialog appears, on a click and after a cover closes, and in Normal when reopened from the keyboard; keys the engine hands back reach a dialog's or a box's own arms with `LineInput` typing off; leaving a one-line field is `CloseField` then the move; Enter confirms a one-field prompt from anywhere (the key list's D.prompt), a form keeps main's ladder; `KeyCtx.answers` is a `Vec<char>`; a choice field never has the caret; a dialog field's close step reads a mark set at open, and `LineInput::mark_open` keeps an existing mark, so a dialog field uncovered after a cover still records its pre-cover edit as one close step; ctrl+z does nothing in a vim query box; a paste into the file picker keeps its folder jump; the response search runs Insert-only; a carry across Insert-only is a close and an open; the prompt and picker chips; `App::bare` answers the keyboard question for tests; the dialog and picker rows; the jq bar also claims plain Tab and BackTab, its completion menu, before the engine, alongside Right and End (Deviation 5's list); End and `G` in the variable picker's option list land on the last row, the "+ add new option…" row, as the dropdown's End and Down reach it; ctrl+r and ctrl+shift+r both reveal the secret prompt (CONTROL set, ALT not), arrows keeping the ctrl+shift+r it had on main; in vim, any key the engine takes in the jq bar leaves an entered completion-menu row (arrows parity), not only an edit; a dialog session whose dialog is no longer on top (popped or covered) leaves through a ghost buffer, never by resolving the old field id against the new top dialog. A config reset keeps the keymap (M1 Deviation 25, unchanged), so it never raises the first-launch question.
- **M4: panes, tabs, command line, response, globals.** The closed-surface
  half can start before M3.
  - `ctrl+w` geometry; `gt` `gT` `{N}gt` and `FocusEditorContent`.
  - The ex table, the unsupported rows, `WriteQuit`, `ZZ`/`ZQ`, the
    macro, mark and register notes, and the recording flag.
  - Response tier 1: the ctrl+d/ctrl+u fix, `zo` `zc` `za`, `/` `n` `N`.
  - **Split** (`you`, 2026-10-04, accepting my recommendation) into M4a (panes, tabs, the response's tier 1 and its letter rows, `alt+←/→` out of the vim keymap) and M4b (the `:` command line and the ex table, `ZZ`/`ZQ`, the notes and the recording flag, the Manage screens' `q`, `VIM_UNTIL_M4`, the spelling pass, and `ctrl+s`/`alt+w`/`shift+alt+w` out of the vim keymap).
  - **Shipped (M4a)** by plan 2026-10-04-vim-profile-m4a. Decided by you (`you`, 2026-10-04, accepting my recommendation): a refused `{N}gt` in an open field leaves the field open. Decided by you (`you`, 2026-10-05, accepting my recommendation): in vim, `alt+←/→` do nothing on the main and Manage screens; a refused `<C-w>` direction in an open field leaves the field open. Decided by me, open for your review (`mine`): the plan's Deviations 2–14, recorded in §5.7 and §5.8 above. Key-list milestones are an enum with `M4a` and `M4b`. After five code-review rounds, plan 2026-10-05-vim-profile-m4a-consolidation replaced the case-by-case fixes with structure (all `mine`): generated invariants over every window/tab input and every unbound list chord; `screen_field` as the one owner of "which field is open"; one `leave_then_go` path for `PaneMove`, `GoTab` and `CycleTabs`; list arms that take only the chord they name. Step 2b removed.
  - **Shipped (M4b)** by plan 2026-10-07-vim-profile-m4b. Decided by me, open for your review (`mine`): the plan's Deviations 2–25, recorded in §3.7, §4.4, §5.9 and §5.11 above; notably the ex table's shape and resolution order, the "Nothing to … here" refusal, `:e`/`:e!` and `:noh` shipping now, the recording flag's register rule, `"x` consuming only the register key, the Manage screens' `q` reaching Quit through the whitelist (the testbed keeps its own), the computed header-bar keycaps, `SpellCtx`'s field states, and `Key::OrRow` for the prompt's chips. `VIM_UNTIL_M4` is gone: every list verb vim reaches by a row or an ex verb. The key list's `MILESTONE` is `M4b` and `X.e` moved into it. The matrix persists the profile it applies to the test config.toml so `:e` keeps the profile (a fixture concern), and `:promote`'s matrix case is the refused row because the fixture's request overrides nothing. M4 is done.
- **M5: tier 2 and acceptance.**
  - `.`; sidebar folds; `zR` `zM` `zz` `zt` `zb`; `ctrl+f` `ctrl+b` in
    the response; `*` `#`; `yy` and `V`+`y` in the response.
  - `ctrl+w` + arrows; command-line history.
  - Then the acceptance sweep (§8.4). Any tier-2 item that proves costly
    moves to a follow-up and its key-list row is marked Parked.
  - **Split** (`you`, 2026-10-09, accepting my recommendation) into M5a (the row collapse, `ctrl+w` + arrows, the response's tier 2) and M5b (`.`, sidebar folds, command-line history, `:wq!`/`:x!`, `:new` from an open cell), with the §8.4 sweep on main after both. The user's rule for this milestone: everything follows what Vim would do (2026-10-09).
  - **Shipped (M5a)** by plan 2026-10-10-vim-profile-m5a. Decided by you (2026-10-10): the response window follows Vim in both profiles; Vim patterns for the response's `/` in vim, plain text in arrows, both matching case; yanks into the unnamed register. Decided by me, open for your review (`mine`): the plan's Deviations 7–19 and the build-time rulings, recorded in §5.7 and §5.8 above. Key-list milestones are `M5a` and `M5b`.
  - **Shipped (M5b)** by plan 2026-10-10-vim-profile-m5b. Decided by you: `.` runs on any surface where the change runs, and the `:` history is kept across launches (2026-10-09); the one-last-pattern cleanup ships in M5b, and `App` owns the one pattern rather than the response (2026-10-10). Following Vim (probes F, D and H in the plan): the sidebar's folds, `.`, the history's recall and `:w!` `:wq!` `:x!`. Decided by me, open for your review (`mine`): the plan's Deviations 6–8, 10, 12, 14, 16, 17 and 19, recorded in §5.2, §5.7, §5.9 and §5.12 above. The key list's `MILESTONE` is `M5b`; M5 is done, and the §8.4 acceptance sweep is next.
  - **Swept** (2026-10-10, on main at 5635d42): every scripted step of §8.4 matched and the project diff was the expected one. The run, the brief's corrections and the backlog (including §5.2's `h`/`l` comparison with Vim's `'foldopen'`) are in `2026-10-10-vim-profile-acceptance-sweep.md`. Piece 4 is done.

## 10. Open questions (decided 2026-09-27)

The user accepted every recommendation below. Each one stays labelled
`mine`: a decision on that question, not a standing rule.

1. **Do the vim letter aliases leave the arrows profile? Decided: yes.**
   Main binds `j` `k` `h` `l` `g` `G` on lists and the response, `i` to
   open fields, and bare `u` (undo) and `:` (palette) in every profile.
   They leave arrows, as the 2026-09-18 spec planned (`earlier`). Arrows
   keeps `q` quit and the ctrl+d/u/f/b paging chords. The payoff is a
   truly modeless arrows profile, with letters free for the shared verbs
   (§4.4, §4.5).
2. **Should Enter confirm a one-field prompt in the arrows profile too?
   Decided: yes.** Enter confirms and Esc cancels the one-field prompt in
   both profiles. On main, Enter only closes the field, and confirming
   takes Esc, Esc, Enter or ctrl+enter. vim-mode changed this for both
   profiles (9cbfcd1, `earlier`). It is a two-arm change in
   `modal.rs:1817–1839` plus the footer chips (§5.10).
3. **Five choices that change earlier behaviour or extend the key list.
   Decided: all five accepted.**
   - `a` inside an open table cell appends text as Vim does. vim-mode made
     it add a row (`earlier`). `a` adds a row only on the closed row
     (§5.6).
   - `a` on the Manage options grid adds an option, not a variable (§5.4).
   - The closing `q` of `qa…q` is swallowed, with a "recording — not
     supported" echo until then (§5.11; key list §9).
   - The options-grid edit verb is `:value`, because `:edit` is Vim's
     reload (§5.9).
   - `ctrl+d`/`ctrl+u` in the response scroll the view as well as the
     cursor, and the fix applies to the arrows profile's paging too
     (§5.7).

## 11. Out of scope

- The text engine: key list §1–§5, the Vim conformance harness, and the
  body's operator grammar. That is piece 3; this piece only calls it
  (§3.7).
- The undo journal and list-cursor redesign: reselect after undo,
  `land`, the cursor rules. That is piece 2, and piece 4
  depends on it. (The core `delete_requests` batch for `Ndd`, vim-mode
  ada2e90, is NOT in piece 2 — it lands here, in M2, on top of piece 2's
  step recording.)
- `/` search and filter in lists. Parked for a future update (`you`).
- Macros, marks, named registers (`"+` is piece 3's tier 2), the
  jumplist (`ctrl+o`/`ctrl+i`), block Visual (`ctrl+v`), and
  `:s` `:g` `:set`. They are Out: notes only, never another action.
  `:noh` is Out only until body search ships (§5.9).
- `H` `M` `L` and `zz` `zt` `zb` in lists (Out).
- Per-profile sections in keys.toml, and rebinding vim sequences through
  keys.toml.
- The seven app fixes of piece 1, already on main, and any app-wide
  finding from the acceptance sweep (backlog, §8.4).
