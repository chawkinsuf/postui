# postui — Stage 7: UI Hardening

*2026-08-22 · Status: approved design. No new capabilities — this stage makes the existing basics rock solid before any feature work. The competition/feature-gap backlog is deliberately out of scope.*

## 1. Goals

Fix every usability defect the user reported, plus the closely related ones found while investigating them:

1. Requests can't be duplicated.
2. Essential actions (saving foremost) aren't mouse-accessible.
3. Clicking a line in the body editor lands on the last character of the document, not the end of the clicked line.
4. The headers actually sent (defaults, auto `Content-Type`, client headers) are invisible.
5. A variable's current value can't be seen from within a request.
6. Header/param row editing is a select-then-edit trap (click selects, click deselects, double-click falls into add-row with no mouse exit).
7. The Variable Manager and group management are unusable — hidden single-key commands, a confusing mega-grid, a confusing group model, and awkward editing flow (all four confirmed by the user).
8. The 2 MiB pretty-print cap is a workaround, not a solution.

**Out of scope:** everything in the competition-research backlog — auth helpers, non-JSON bodies, cookies, curl/Postman/OpenAPI import, history, console, TLS/network settings, scripting. Those resume after this stage.

## 2. Interaction principles (apply everywhere)

- **"Both" style:** primary actions get visible buttons/toolbars next to what they act on; secondary actions (rename, duplicate, delete) live in right-click context menus. Every existing keyboard shortcut survives, but **nothing is reachable only by keyboard**.
- **No trap states:** any click anywhere always does something sensible; `Esc` and click-away always exit an editing state by committing or reverting, never by ignoring the input.

## 3. Variable model & manager redesign (the core of the stage)

### 3.1 Conceptual model

A **group is a set of linked fields with named entries** — records, not an environment-like switcher. Example: a *user* consists of `user_id` + `customer_id`; the *entries* are `user 1`, `user 2`, …; picking an entry fills all its fields at once. Entries **belong to a specific environment**: staging's `user 2` doesn't exist in prod. Single-variable enumerated options are unified into this model as a one-field group — one concept instead of two.

### 3.2 On-disk format (breaking change, with migration)

`variables.toml` — declarations only, no values for groups:

```toml
[base_url]
description = "API root"
default = "https://api.example.com"   # simple vars keep a declaration default

[api_key]
secret = true                          # unchanged: values only in .local/secrets.toml

[groups.user]
description = "Linked user/customer pair"
fields = ["user_id", "customer_id"]   # renamed from `members`; ordered
```

`environments/<env>.toml` — flat values for simple vars (as today) plus that environment's group entries:

```toml
base_url = "https://stg.api.example.com"

[entries.user."user 1"]
user_id = "1001"
customer_id = "cust-77"

[entries.user."user 2"]
user_id = "1002"
customer_id = "cust-91"
```

- Entry names are free-form strings (unlike variable names); each entry must supply every field of its group — missing/extra fields are load-time validation errors with the existing friendly-error style.
- `entries` joins `options`/`groups` as a reserved name.
- Selections (`name → entry name`, per environment) stay in `.local/state.toml`; a selection naming a nonexistent entry degrades to "needs selection" exactly as stale selections do today.
- With no environment active, group fields are unresolved ("need a selection" at send time); simple vars fall back to their declaration default as today. Groups have no declaration-level entries — that's the point of the model.
- Removed syntax: `[options.<key>]` on variables, `[groups.<g>.options.<key>]`, per-env keyed option overrides (`EnvData.options`). `prepare`/resolution keep their public behavior (same `VarMeta` classification, same send-time error classes) with `Enumerated` collapsing into `GroupMember`.

### 3.3 Migration

On loading a project whose files use stage-6 syntax, offer a one-shot migration (confirm modal; writes atomically; a `.bak` copy of each rewritten file is left beside it):

- Variable `options` → a one-field group of the same name (the variable becomes the group's single field).
- Group `members` → `fields`.
- Declaration-level option values → `[entries.…]` in **every** environment file, with per-env keyed overrides applied on top. If the project has no environments, create `environments/default.toml` to hold the entries and say so in the confirm modal.
- Existing selections in `.local/state.toml` carry over unchanged (option keys become entry names).
- Declining the migration leaves files untouched and variables inert (sidebar-error style, project still loads); there is no dual-format support in the model code.
- Migration lives in `postui-core` with unit tests, including a fixture matching the user's real project layout.

### 3.4 Manager UI (master-detail)

Full-screen manager (`alt+v` / header chip, as today), replacing the grid:

```
┌ Variables ──────────┬────────────────────────────────────────┐
│ Environment: staging ▾            [+ Variable] [+ Group]     │
├─────────────────────┼────────────────────────────────────────┤
│ VARIABLES           │  Group: user            [+ Entry] [Edit fields]
│  base_url           │  entry     user_id   customer_id       │
│  api_key      🔒    │  ● user 1   1001      cust-77          │
│ GROUPS              │  ○ user 2   1002      cust-91          │
│ ▶ user (user 2)     │  ● = selected for staging              │
└─────────────────────┴────────────────────────────────────────┘
```

- **Left:** flat list — variables (secret badge, unresolved marker), then groups (current selection shown inline). Click to open in the detail pane; right-click for Rename / Duplicate / Delete.
- **Right, variable selected:** a small form — description, secret toggle, declaration default, and this environment's value (masked + reveal for secrets). Buttons for the operations that exist today as `p`/`P` (promote/demote between request/project/env scope) where applicable.
- **Right, group selected:** the entries table — rows = entries, columns = fields, leading radio column sets this environment's selection. `[+ Entry]` appends an empty in-place row; `[Edit fields]` opens a small field-list editor (add/rename/reorder/remove a field; removing warns that the column's values are deleted). Right-click an entry row: Duplicate entry, Delete entry.
- Environment switcher at the top swaps the whole value/entry layer.
- All current single-letter commands remain as shortcuts of the corresponding visible controls.
- Writes stay per-cell atomic-on-commit as today; a failed write keeps the text in the editor with a toast.
- The **var picker** (`ctrl+v` / `{{`) keeps its role; group fields show `grp` badges and previews resolve through the active entry selection. "New variable…" ghost-row flow is unchanged.
- The request-level `[variables]` tab is unaffected by the format change (simple name/value overlay, highest precedence).

## 4. In-place table editing

Applies to params/headers/request-vars tables and the new entries tables. The select-then-edit model is removed.

- Click a cell → caret in that cell, type immediately. Click another cell → commit, edit there. Click outside the table → commit and leave.
- `Enter` commits the row; `Esc` reverts the active cell to its pre-edit value (and exits editing); `Tab`/`Shift-Tab` move between cells, wrapping to the next/previous row. *Amended 2026-10-27 (task #188, the user's report: "Tab in option editor should continue to description"):* in the Variable Manager's option grid every column is a cell of the walk, the trailing description column too (name, field 1..n, description), so `Tab` from an option's last field goes to its description and then to the next option's name, and `Shift-Tab` runs the same way back. The walk had been written before the grid gained its description column, and skipped it. Its ends are unchanged: nothing is before the first option's name, and the + Add row's empty name goes no further.
- The "+ Add" ghost row is an always-present empty row: clicking into it starts editing; committing with any non-empty key creates the row; leaving it empty discards it silently. *Amended 2026-10-25 (task #68, `mine (approved)`):* its value cell never opens: a click on it, or any key that would open it (Enter with the cursor on that column, Tab, vim's keys), puts the caret in its name, so the name comes first. A value typed before the name had nowhere in the request to live, and was lost at quit, at open, and on a name that already exists. The value cell draws blank and never takes the cursor-cell lift (`mine`); a name that already exists makes no row and says `'<name>' already exists — no row added` (`mine`).
- Checkbox and per-row `✕` keep single-click behavior; double-click is no longer meaningful (no distinct action to reach).
- Keyboard navigation (arrows between rows, `Enter` to start editing the focused cell) is preserved for parity.

## 5. Mouse-accessibility pass

- **New shared component: context menu** — a popup action list anchored at the pointer, painted above everything, closed by selection, `Esc`, or click-away. A click-away only closes the menu and is swallowed — it never also activates what was under it (one click, one effect). Items can be disabled with a reason. Right-click events are routed through `HitMap` like left-clicks.
- **Editor pane toolbar** (always visible while a request is open): `[Save]` (dirty-state indicator), `[Format]` `[Minify]` (body tab), `[{{vars}} on/off]` (body substitution toggle), `[$EDITOR]`. Save is no longer footer-only.
- **Response pane:** clickable search icon opening the search input (in addition to `/`), ▲/▼ next/previous match buttons beside it. View tabs already click.
- **Context menus:** sidebar request row (Open, Duplicate, Rename, Delete), folder row (New request here, Expand/Collapse), broken-file row (Show error), table row (Duplicate row, Delete row, Extract value to variable), manager left-list and entry rows (§3.4).
- **Sweep of remaining keyboard-only actions:** var picker gets a click affordance (the `{{ }}` toolbar toggle area / palette), the Vars editor tab gets its missing `alt+4` binding, extract-to-variable is reachable from the table context menu. Acceptance check: every `Action` variant reachable by keybinding is also reachable by mouse (button, menu, or palette-with-clickable-launcher), verified against the `Hit` enum during review.

## 6. Request headers — computed view

The editor's Headers tab gains a read-only **auto section** below the editable rows, separated by a divider, showing exactly what `prepare` + the HTTP client will send: project `[default_headers]` (struck through when suppressed by an override), the auto-added `Content-Type: application/json`, and client-generated headers (`Host`, `Content-Length`). Values render with `{{vars}}` resolved against the current environment (secrets masked, existing reveal toggle applies); unresolved tokens show red as in §7. Rows are greyed/dimmed and uneditable; a per-row copy icon matches the response headers tab. The section recomputes live as the request or environment changes.

*Amended 2026-10-18 (task #21, `2026-10-18-auto-headers-one-source-design.md`):* the section, `prepare`, the response's sent section and curl export now all read one list, core's `header_rows`, so they can't disagree. Before, `Host` kept a default port and userinfo the wire drops, and the client's `Host`/`Content-Length` showed beside a typed one. The user's rule (R3a): `Host` and `Content-Length` are the client's. A request or default row naming either is allowed but never sent, the client's row always is and is never struck through, and the request row draws in the error colour with `not sent · the client sets Host` (the highlight is the user's; its form and wording are `mine (approved)`). The copy icon copies the real value even while the row shows masked, as the response tab's does (`mine (approved)`).

*Amended 2026-10-18 (task #22):* the client-generated rows now also include the `Authorization: Basic …` reqwest derives from the URL's userinfo, and `Content-Length` shows only for a non-empty body (an empty one goes out with none). `Transfer-Encoding` joins `Host` and `Content-Length` as the client's: a typed one is never sent (`mine (approved)`). Details in the auto-headers spec's task #22 section.

*Amended 2026-10-18 (task #59):* a client-owned row no longer carries an inline note. It is struck through in the error colour, and the footer says `Host cannot be set manually` while the row is hovered or under the table's cursor (`you`; details in the auto-headers spec's §7).

## 7. Inline variable value preview

- Every `{{token}}` in the URL bar, table cells, and body editor is highlighted: tinted when it resolves, red when unresolved/needs-selection/missing-secret.
- Hovering a token (mouse-motion events; already captured for hover states) or resting the caret inside one for a tick pops a small tooltip: `name = value` (masked for secrets), plus the source scope (request / env / default / group "user → user 2"). *Amended 2026-09-04:* the tooltip holds while the pointer is over it and carries a `copy` control (always the real value, a secret's included) and, for secrets, a `reveal`/`hide` toggle that resets when the tooltip closes — reversing the original "no reveal anywhere" ruling. *Amended 2026-10-14 (task #11):* the description word-wraps within the tooltip's max width instead of being cut (the task's ask). The user's rulings: ~~a selector field's tooltip shows its selected option's own description in place of the selector's, falling back to the selector's when the option has none~~ (superseded by #19 below: both, stacked); the value and the description each sit behind a blank row; with too little room, the value gives up rows before the description (each keeping one); a terminal too short for that shows no tip rather than one over its token; an empty value keeps its blank row. The implementer's choices: the selector's description also stands when the request overlay fills the field (no option is in play); a blank description is none; a description is prose, its newlines folded; value and description wrap at the max width or the screen's room, whichever is narrower; a tip too tall for its room is cut to the roomier side of its token, sitting flush against it. *Amended 2026-10-14 (task #19):* the user's ruling: the value moves to the top row and carries the pills, the name and its source follow it, then the description. The implementer's choices: the value wraps a pill strip narrower so its rows stay clear of the pills; a token with no value keeps the name row on top, beside the pills. The variable picker describes a selector field by its selector, and the parser drops a blank description for every reader. The user then reversed #11's first ruling: a selector field's tooltip shows both descriptions, stacked — the selector's, then the selected option's, each wrapped on its own with no row between (the option's still left out under a request override); the picker's one-line row keeps the selector's alone. Short of room, each description keeps a row and the selector's gives way before the option's (the implementer's choice). *Amended 2026-10-16 (task #33):* the user's rulings: the source names an environment and a selector's option bare (`base_url  qa`, `uid  user 2`, no `env = ` / `option = ` prefix), and a declaration's default reads `default value`, so it can't be taken for an environment called `default`; the request's Vars tab shows the same labels. The pointer over the tooltip's panel is the terminal's arrow, its pills keep the hand (the task's ask). The environment is named as the header names it, by its display name, never its slug (the implementer's, from review); the user then folded #34 in, so the Vars tab's `overrides` hint, the unresolved-variables toast and the send-time secret prompt's title say the display name too (the slug stays the key `SecretValue` writes under; the remaining slug sites went to a task of their own). The implementer's choices: the Vars tab's referenced row shares its room between the value and its `(source)`, measured in cells — both whole when they fit, else a side no wider than half keeps its width and the other takes the rest, else half each, and a source with no room for `(x)` is dropped — so a long or wide display name never pushes the value out; an option or environment display name written exactly like a fixed source (`this request`, `default value`, `needs selection`, `missing secret`, `not defined`) reads like it, and is left so — the common case, the auto-created environment `default`, no longer collides. *Amended 2026-10-17 (task #35):* those remaining sites say the display name as well: the selector pick toast, the add-new-option toast, the env-value removal toasts, the promote dialog's `Env value (…)` choice, both secret-flip confirm bodies, and the Manage selector grid's `◉ = selected for …` legend (the slug stays the key each one writes under). The user widened the task to the add-new-option toast, and ruled that a shared selector's pick toast reads `(all environments)`, as its add-new-option toast already did, since the choice holds in every environment. The user also chose that the App, not the picker, makes the pick and its toast (a picker-only `PickOption` action, in the environment active when it lands); Manage's own selection paths stay silent. *Amended 2026-11-01 (task #233):* a hovered token's tooltip no longer opens on the next frame: the pointer must rest on one drawn instance of the token for 500 ms first, as the caret rests (its dwell stays 200 ms). The user's words: "lets try having a longer delay first" (before #231's option to turn hover off). The implementer's choices: 500 ms; a token is a name at a drawn place, so the dwell restarts on another token, on the same name drawn at another place, and when a token moves out from under a still pointer (one of the same name drawn into the very same cells counts as the same token: its tip says the same thing); a pointer that leaves its token, even between two ticks, waits again when it comes back; the pointer rests on nothing under a dialog, and on the tip's own token while it is on the tip, whatever the tip covers; a pointer that leaves its token still closes the tip on the next frame; until a pointer's dwell is done, a caret tip already up stays up. *Amended 2026-11-13 (task #294):* the tip's text is selectable. The user's words: "There is currently no way to copy any of the text that is shown but the var value." The implementer's options the user picked (`mine (approved)`): a drag over the panel selects with the app's text-selection sweep, as on the response text, and ctrl+c / cmd+c copies it, mouse only, the copy pill and alt+n as before; the tip stays open while the button is held after a press on it, even off it, and once released away from it closes as usual, the selection going with it; a selection copies what is shown, so a masked secret copies as its dots; only what the tip already shows is selectable (the value, the name and source row, the descriptions). The implementer's choices (`mine`): the sweep follows the response view's rules (inclusive chars, the ragged-edge boundaries, a double click takes the shared mouse word and a drag after it grows by words); rows copy joined as they read: a wrapped value's rows with nothing, a description's with the space the wrap took (nothing inside a word broken across rows), every other row on a line of its own, the blank rows included; a press anywhere off the tip drops its selection, and so does any key (ctrl+c and cmd+c after copying it), so while one is up ctrl+c copies it before any other; the selection drops when the tip's painted text or place changes under it (a reveal, a changed value); the panel keeps the arrow pointer of #33. *Amended 2026-12-21 (task #360):* a tip the pointer has just moved off stays up for a grace, replacing #233's close on the next frame. The user's words: "it should not close the popup for a brief move off the popup"; they left the mechanism open. The implementer's choices (`mine`): a time, not a larger hover area, which would keep the tip up for as long as the mouse is parked beside the token and still close it on any path outside the margin; 500 ms from the moment the pointer leaves, not restarted by further motion; back on the token or the panel in that time, the tip stays with no new wait; a token crossed on the way starts its own 500 ms wait at once, and the first tip stays up over that wait; the grace holds for bare motion only, so a press, a release, a drag, the wheel, a key, a paste or a dialog closes a tip the pointer is off at once, as does its token moving or leaving the screen. What it costs: a tip the user is done with covers the text under it for half a second longer (up to a tick, 100 ms, more), and a revealed secret stays readable for as long.
- ~~Clicking a token still opens the var picker prefiltered to it.~~ *Amended 2026-11-21 (task #332):* a token's click now places the caret (2026-09-14), and the tooltip's edit pill ("Define this variable") on a name defined nowhere no longer opens that picker: it opens the New variable prompt, filled with the name, and confirming it declares the variable and inserts nothing, since the token is already in the text. The picker's picks went in at the caret, so with no text field open every one, the create included, ended in "nowhere to insert", and with the caret elsewhere, or at the token's edge, or over a selection, a pick added a second token. The prompt opens wherever the caret is, so nothing has to guess where a pick would land. What it gives up: picking another variable from the pill to replace the token; `alt+v` with the caret inside the token still does that (#149) (mine (approved): the user picked option A on #332, 2026-11-21, over the picker only when a pick would replace this token (B) and the picker whenever a field holds the caret (C); this reverses their earlier "B" on #135's first branch, whose replace moved to alt+v in #149).

## 8. Small fixes

- **Body editor click** (§goal 3): clicking past the end of a line places the caret at that line's end; clicking below the last line goes to the end of the last line. Fixed in our edtui forwarding layer with a regression test.
- **Duplicate request** (§goal 1): sidebar context menu, palette entry ("Request: duplicate"), and a rebindable action. Creates `<slug>-copy` (then `-copy-2`, …) beside the original via the existing atomic save path and opens it.

## 9. Async pretty-print (remove the 2 MiB cap)

`MAX_PRETTY_BYTES` and the forced-Raw gate are removed. `JsonTree::parse` runs on a background task (same pattern as sends: generation-tagged, reported over the mpsc channel; stale results dropped). While parsing, the Pretty tab shows the braille spinner; Raw and Headers are available immediately. Small bodies (< ~256 KiB) parse synchronously to avoid a one-frame flicker. A parse superseded by a new response or request switch is abandoned. The existing 2 MiB integration test flips from "asserts capped" to "asserts Pretty eventually renders".

## 10. Testing

- `postui-core`: unit tests for the new model parsing/validation errors, entry resolution, selection staleness, and the migration (including the no-environments case and a real-layout fixture).
- `postui`: component tests for in-place table editing state machine (commit/revert/ghost-row), context-menu routing, computed-header section, tooltip resolution, duplicate-slug generation, async-parse lifecycle.
- Manual tmux-driven sweep (per the established recipe) of every mouse path before review, checked against the §5 acceptance list.

## 11. Risks / notes

- The variables format change touches `varmodel`/`vars`/`varedit`/`varmanager` (~9k lines) — the largest single piece; the manager rewrite should shed code, not grow it.
- Mouse-motion hover tooltips depend on motion events reaching us in all supported terminals; the caret-resting fallback covers terminals where they don't.
- `to_toml_string()` ordering rule (model.rs) applies to all new writers.
- Existing single-letter manager keys are kept, but any that conflict with in-place editing (typing into a cell) yield to text input — commands act only when no cell edit is active.
