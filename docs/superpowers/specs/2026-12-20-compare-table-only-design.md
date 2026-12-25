# Compare run: the table only — Design

Task #353. Written 2026-12-20, before any code. **Approved 2026-12-20:**
the four points that were open are answered on the ticket (§3), and the
rules below carry the answers. Labels on decisions: **you** is the user's
own words, **mine (approved)** an option I offered that the user picked,
**mine** a call of mine, listed in §8 for veto. Amends the suite compare
design (`2026-12-20-suite-compare-design.md`, "the compare spec" below).

2026-12-24: `--brief` is now `--details none`, and the Details row's
`shown` and `hidden` are `summary` and `none` (task #370,
`2026-12-24-compare-details-design.md`). No release had `--brief`.

## 1. What is asked, and what is there today

The task (you): "I'd like an option to just keep the simple table as the
output instead of including the details of why they differ. Maybe we
could add a short description to the "differs" too, like "3 fields and 1
header differs"." Its title: "Add option to suppress details in final
suite compare view".

Before this task (compare spec §10, §11, §12):

- A compare run's row says `match` or `differs`. Under a finished row go
  each side's send error or failed checks, then what differs: the status
  line, the first header line and the first body line, each with
  `(and N more)` (`postui_core::compare::under_lines`,
  `CompareResult::under`).
- At a terminal there is no separate final table. A row is printed for
  good, with its lines under it, as soon as both sides have landed and
  everything above it is final (`compare/live.rs`, `redraw`). What is on
  screen at the end is those prints. So hiding the lines "in the final
  view" means not printing them as each row becomes final; a line that
  has scrolled can't be taken back. Rows still being redrawn never had
  lines under them.
- The plain text (`--plain`, a pipe, `-o`) prints the same lines under
  its rows (`CompareReport::text`). The JSON carries every difference,
  up to 100, and the count of the rest.
- The counts a short description needs are already there: the status
  differs or not, and the header and body lines' `1 + (and N more)`.
  Nothing has to be counted differently.

## 2. What the user sees

Without the option. The description after `differs` is new, and is on
every compare run (T5):

```
main
  accounts/
    ✓ GET    Get user     ✓ 200  120 ms  │ ✓ 200  131 ms   match
    ✗ GET    List users   ✓ 200   80 ms  │ ✓ 200  310 ms   differs  1 header, 5 fields
        header etag differs: "a1" vs "b7"
        body differs at .items[3].email (and 4 more)
    ✗ POST   Create user  ✓ 201  100 ms  │ ✓ 200  110 ms   differs  status, 1 field
        status differs: 201 vs 200
        body differs at .id
    ✗ DELETE Remove user  ✗ 404   35 ms  │ ✗ 404   40 ms   match
        v1: check failed: status 404, expected 200
        v2: check failed: status 404, expected 200
    ✗ GET    Stats        ✓ 200   90 ms  │ ! no response
        v2: connection refused

 FAIL   5 requests · 1 passed · 4 failed · 1.2 s
        v1 0.30 s · v2 0.55 s  (3 requests that passed their checks on both sides)
```

With `--brief`:

```
main
  accounts/
    ✓ GET    Get user     ✓ 200  120 ms  │ ✓ 200  131 ms   match
    ✗ GET    List users   ✓ 200   80 ms  │ ✓ 200  310 ms   differs  1 header, 5 fields
    ✗ POST   Create user  ✓ 201  100 ms  │ ✓ 200  110 ms   differs  status, 1 field
    ✗ DELETE Remove user  ✗ 404   35 ms  │ ✗ 404   40 ms   match
    ✗ GET    Stats        ✓ 200   90 ms  │ ! no response

 FAIL   5 requests · 1 passed · 4 failed · 1.2 s
        v1 0.30 s · v2 0.55 s  (3 requests that passed their checks on both sides)
```

With `--brief` on a terminal too narrow for the rows (here 60 columns),
the name column narrows for every row alike, so the columns still line
up, and a description that has no room is left out; each row stays one
line (T11):

```
    ✓ GET    Get…   ✓ 200  120 ms  │ ✓ 200  131 ms   match
    ✗ GET    List…  ✓ 200   80 ms  │ ✓ 200  310 ms   differs
    ✗ POST   Crea…  ✓ 201  100 ms  │ ✓ 200  110 ms   differs
```

The plain text with `--brief` (without it, the same rows with the lines
under them):

```
suite  environment v1 / v2  space (all)  compare exact
  200  120 ms  200    131 ms  match    GET     main/accounts/get-user
  200  80 ms   200    310 ms  differs  GET     main/accounts/list-users   1 header, 5 fields
  201  100 ms  200    110 ms  differs  POST    main/accounts/create-user  status, 1 field
  404  35 ms   404    40 ms   match    DELETE  main/accounts/remove-user
  200  90 ms   error          -        GET     main/accounts/stats

5 requests, 1 passed, 4 failed, 1200 ms
v1 300 ms, v2 551 ms over the 3 requests that passed their checks on both sides
```

## 3. Answered on the ticket

Four points were put to the user (comment 1559), each with my
recommendation as A. The answers (comment 1563, 2026-12-20):

1. **The flag's name: A**, `--brief`. A bare pick: mine (approved). Not
   picked: B, `--no-details`, or a name of the user's own.
2. **What it hides: "A, yes it should keep the table format. anything
   that would break that format should be excluded."** Option A,
   everything under a row, a side's failed checks and send error
   included, is mine (approved). Not picked: B, only the lines that say
   what differs. The sentence is the user's own, and is a rule in its own
   right (T3a): with the option the output is a table, one line a
   request, and what would break that is left out. It changes what the
   first draft said of a row too wide for the terminal (T11).
3. **The description beside `differs`: B**, always, with the option or
   without. A bare pick: mine (approved). It is **not** the option I
   recommended, which was A, only with the option; C was to leave the
   description out. B's cost, as the question named it: in every compare
   run a row that differs gets up to about 30 columns wider, so more rows
   wrap on a narrow terminal, and the counts repeat what the lines under
   the row say (`and 4 more`). The first draft's rule that without the
   flag every byte printed is as before is gone (T5).
4. **`suite -i`: A**, a `Details` row, `shown` or `hidden`, the last row,
   listed only while Compare is on. A bare pick: mine (approved). Not
   picked: B, no row, the flag only.

The "Mine, for your veto" list in the same comment drew no remark. Those
stay mine (§8).

## 4. Approaches

- **A. A flag that leaves the lines out — chosen.** The flag saves
  nothing; `-i` keeps its Details row as it keeps its other rows (T10a).
- B. A setting in `project.toml` or the config, so it sticks. A project
  file key is a file-format change older postui refuses to read
  (compare spec §9), and how a report prints is not the project's to
  say. #350 (`suite -i` remembers its last settings) is the place a
  sticky choice would come from.
- C. Make the table the default and add a flag that brings the lines
  back. It changes what every compare run prints; the task asks for an
  option.

## 5. Rules

| # | Rule | From |
|---|---|---|
| T1 | An option makes a compare run print its table only: the rows, without the lines under them | you: "an option to just keep the simple table as the output instead of including the details of why they differ" |
| T2 | The option is the flag `--brief`, with no short letter | mine (approved), 2026-12-20, 1: A. Not picked: `--no-details` |
| T3 | With it nothing is printed under a row: not what differs, not a side's failed checks or send error, not the further lines of a broken file's message | mine (approved), 2026-12-20, 2: A. Not picked: only the lines that say what differs |
| T3a | With it the output is a table, one line a request; anything that would break that format is left out | you, 2026-12-20: "yes it should keep the table format. anything that would break that format should be excluded." |
| T4 | A row that differs says how much after `differs`: `status`, `N header(s)`, `N field(s)`, in that order, joined with `, ` | you: "Maybe we could add a short description to the "differs" too, like "3 fields and 1 header differs""; the words, the order and the commas: mine |
| T5 | The description is on every compare run's rows that differ, with `--brief` or without | mine (approved), 2026-12-20, 3: B. Not the option I recommended (A: only with `--brief`); C was no description. Cost: such a row is up to about 30 columns wider in every compare run, so more rows wrap on a narrow terminal, and the counts repeat the lines under the row |
| T6 | The counts are the ones the lines under the row give: the first line of a kind and its `(and N more)`. Past the cap each kind counts its own; when the headers fill the cap the body's read as a last `N more` (amended, review round 1) | mine |
| T7 | A body that isn't compared field by field (text, bytes, JSON on one side only, or a stream with a different number of values and nothing else) reads `body`; a skip entry that couldn't be applied reads `skip error` (`2 skip errors`) | mine |
| T8 | The live view, the plain text and `-o`'s file all follow the flag, and all three carry the description; the JSON is unchanged, has no description and still carries every difference | mine |
| T9 | Compare runs only. On an ordinary run `--brief` is a usage error naming `--against` and `--compare`, as `--select-a` is | mine |
| T10 | `suite -i` gets a `Details` row, `shown` or `hidden`, listed last and only while Compare is on | mine (approved), 2026-12-20, 4: A. Not picked: no row, the flag only |
| T10a | Like the form's other rows, the Details row starts at a typed `--brief`, else at the last `-i` run's value, else `shown`, and Enter keeps it in `.postui/suite.toml` (`brief = true`, written only when `hidden`) | mine (amended, review round 2), applying #350's L1 (you: "it should prefill the last settings that were used") and L3 |
| T11 | The description is the last thing on its row, so no column moves. ~~Without `--brief` nothing else changes: a row still being redrawn that is too wide loses the description first, ending in `…`, then its name, then is cut at the edge, and a row printed for good wraps.~~ (Since #356, the rest of this rule holds without `--brief` too, the lines under a row printed whole; §5, "Amended … #356".) With `--brief` every row is one line and its columns line up at every width, under the column header. On a terminal too narrow: the description gets the room left after `differs`, ending in `…`, or is left out; then the rows' lead narrows for every row alike, a longer name ending in `…`, but never below the widest indent and method a row has (the deepest row's, or an `OPTIONS` row's), where that row has no name; then whole columns are left out, side B's cells and then side A's, and the lead takes back the room they leave; a line under the column header says what is hidden (`hidden for width: v2`). A terminal too narrow even for that cuts every row at its edge, at the one lead (amended, review round 3) | you, 2026-12-20, comment 1580: "I think it would be best of we made them line up. i think of how the duckdb client always makes the table fit and just leaves out info if it has to. we can put a warning or something like, note some columns are hidden for width." The floor at the widest indent and method: mine (approved), option A of comment 1579. Which columns go and in what order, the note's place and words, and the cut past that: mine |
| T12 | The finish (totals, per-side times, `written to`, warnings) is the one without `--brief` (since #363 with a total row in the table) | mine |

### The description (T4, T6, T7)

| What differs | Reads |
|---|---|
| The status codes | `status` |
| Headers: a value, or a header on one side only (`shape`: the media type) | `1 header`, `3 headers` |
| Places in a JSON body: a value, a key on one side only, an array's length; in `shape` a kind or a key | `1 field`, `5 fields` |
| A body not compared by field | `body` |
| A skip entry that doesn't compile, or the removal stopped at the limit | `skip error`, `2 skip errors` |

A count is of the differences the comparison reports, so an object one
side lacks is one field, not one per value in it. Differences past the
cap of 100 are counted with their own kind: the headers' with the
headers, the body's with the body's. Nothing in the description comes
from a response, so there is nothing to mask.

*Amended 2026-12-20, review round 1.* The first version counted the
differences past the cap with the last kind listed, as `(and N more)`
does. When the headers fill the cap, that last kind is the headers, so
a body that differs too was counted as headers and `fields` never
appeared: 150 headers and 50 fields read `status, 200 headers`. Now the
comparison records how many of those past the cap are headers. When the
headers fill the cap, no body difference is kept to say what kind the
body's are, so they read as a last `N more`: `status, 150 headers, 50
more` (mine). The line under the row is unchanged: it names no kind, so
`(and 199 more)` on the header line still counts them all.

### A row too wide (T3a, T11)

The user's rule says what breaks the table is left out. Two things break
it on a terminal too narrow for a row: a row that wraps onto a second
line, and rows whose columns no longer line up. So with `--brief`:

- The name column is as wide as the widest name, as before, but no wider
  than leaves room for the rest of a row through `differs` (51 columns
  plus the row's indent). It is one width for every row of a level, so
  each side's cell and the `match`/`differs` word keep their columns. A
  name that doesn't fit ends in `…`.
- The description comes after `differs` in what room is left, ending in
  `…`, or is left out when there is none. It is last, so cutting it
  moves nothing.
- On a terminal narrower than those 51 columns and the indent there is
  no name column, and each row is cut at the terminal's edge. (Amended in
  review round 3, below: whole columns are left out first.)
- The rows still being redrawn are laid out the same way, so a row does
  not shift when it is printed for good.

*Amended 2026-12-20 while building.* The first version fitted each row
by itself (`paint::fit`, as the rows still being redrawn are fitted
without `--brief`): a row gave up only what it had to, so a `match` row
kept more of its name than a `differs` row and the cells stopped lining
up. The tmux check showed it at 60 columns. That is the second way of
breaking the table, so the name column narrows for all rows alike
instead. `fit` still cuts the description and the row's end.

What that costs: a printed row can't be redrawn, so what was cut stays
cut in the scrollback when the terminal is widened afterwards. The
description is the first to go; names are then shortened, on every row
of the level and not only the widest; on a terminal narrower than the
other columns the names are gone, and then the end of each row: the
`match`/`differs` word and side B's cell (since review round 3: whole
columns go first, below). The plain text, `-o`'s file
and the JSON always hold the whole row.

Without `--brief` the lines under a row are printed, the output is not a
table, and a wide row wraps as before; T5's cost stands there.

*Amended 2026-12-20, review round 2, merging #354 (the column header).*
#354 gives every row one lead (indent, method and name together), so the
cells start in one column at every depth, under a column header. With
`--brief` it is that lead that narrows to what the terminal leaves
(`paint::lead_room`: 45 columns through `differs`), for every row alike
rather than per level, and the column header is drawn for the same lead,
so its `│` stays over the rows' (mine). ~~Where the lead is narrower than a
row's indent and method, that row has no name and is cut at the edge,
and its cells no longer line up with the header's; that is the terminal
narrower than the other columns, above.~~ Struck by review round 3
(below): the lead had no floor, so rows at different depths, or an
`OPTIONS` row beside `GET`s, left each other's columns on terminals where
all of them could still have lined up. The plain text's label line
(#354) stays over its rows with `--brief`: it is the table's heading.

*Amended 2026-12-20, review round 3, on the user's answer (comment
1580).* Round 3 found the rows coming apart below the deepest row's
width, and that `fit` still shortened a row's name on a row too wide but
not on a `match` row beside it. Asked whether the rows should always line
up (A) or the spec be reworded (B), the user wrote (you): "I think it
would be best of we made them line up. i think of how the duckdb client
always makes the table fit and just leaves out info if it has to. we can
put a warning or something like, note some columns are hidden for width.
honestly, i might want that even without —brief." The last sentence,
rows without `--brief`, is #356's, not this task's. So with `--brief`
(`paint::Layout`):

- The lead narrows as before, but no further than the widest indent and
  method of any row (its floor: the deepest row's, or one column more for
  an `OPTIONS` row), where that row has no name (mine (approved), A).
- Past that, whole columns are left out, as the duckdb client leaves
  them out: side B's cells first, then side A's (mine). Each time, the
  lead takes back what room the column leaves, up to the names' own
  width, so the names may grow again. `match`/`differs`, the icon and the
  method stay: the first two say how the request did, and are what is
  left last. The column header leaves out the same columns; with neither
  side's cells there is nothing for it to stand over, and it has no line
  but the note (mine).
- When a column is left out, the column header ends in a dim line
  `hidden for width: v2` (or `v1, v2`), the side labels of the cells left
  out, in the band and in the header the finish prints (mine; since task
  #358 the header is at the top of the table, with a copy at the head of
  the band once that one has scrolled off, and the finish prints none). A
  description cut or left out, and names shortened, are not counted: a
  row still has them, or `differs` says there is more. On a terminal too
  short for the whole column header the note is its last line, so it goes
  first.
- A terminal too narrow for the lead's floor and `match`/`differs` cuts
  every row at its edge (mine). The lead is one width for every row, so
  what is left still lines up.
- `fit` no longer shortens a name with `--brief`: the lead is the only
  thing that sets it, so every row's cells start in one column whatever
  the row's end. What `fit` cuts is the description, a broken file's
  message, or the end of the row.
- The columns that can go are one list in order (`paint::GIVE_WAY`),
  which a later column (#355's time) can join.

*Amended 2026-12-20, on merging #355 (the response-time column) into
this branch.* #355 puts a time column after side B's cells, before
`match`/`differs`, and without `--brief` the band leaves it out whole
when a row with it would not fit (`paint::band_speed`), while a row
printed for good keeps it. With `--brief` it joins `paint::GIVE_WAY` as
its first entry (mine):

- ~~It goes before the lead narrows: when a row with it and every name
  whole doesn't fit, it is left out, as #355's band leaves it out before
  a name or the verdict gives way.~~ (Since #356 review round 2 the lead
  first narrows to 12 columns of name past the floor; below.) Then the
  lead narrows to its floor, then side B's cells go, then side A's.
- The note names it `speed`, after the side labels, in the order a row
  has them: `hidden for width: speed`, `v2, speed`. At `--speed none`
  there is no column and nothing to name.
- A row printed for good with `--brief` is laid out as the band is, so
  the time column a narrow terminal leaves out stays out of the
  scrollback too, as everything else `--brief` leaves out does.

What it costs: below about 51 columns plus 2 a level of the deepest
row's indent, the rows show one side's cells, then neither, and a row
can no longer be read across the two sides; the plain text, `-o`'s file
and the JSON still hold the whole row. A terminal resized during a run
leaves the rows already printed as they were.

*Amended 2026-12-20, task #356.* Asked in chat whether a compare run
without `--brief` should fit a narrow terminal the same way, the user
picked my recommended "Same as --brief" (mine (approved)), after writing
on this task (comment 1580, you): "honestly, i might want that even
without —brief." So without `--brief` the band and the rows printed for
good take this same `paint::Layout::fit`: the same order of what goes,
the same lead and floor, the same note, a final row one line fitted to
the width. The lines under a row still print, whole, and wrap: they are
text, not columns (mine). A broken file's row cut short has its whole
message under it, the first line too (mine, #356 review round 1). What
`--brief` changes is now only whether they print. "Without `--brief` the lines under a row are printed, the output
is not a table, and a wide row wraps as before" (above) no longer holds
for the row itself. Removed with it: `Layout::whole` outside tests,
#355's `paint::band_speed` and `row_width`, and `Layout`'s `fixed` (a
name is never shortened by `fit` on any compare row now).

*Amended 2026-12-20, #356 review round 2.* Round 2 found that without
`--brief`, rows printed for good on an ordinary 80-column terminal lost
#355's time column (`2.89× slower`) once request names were about 15
characters or more: the order left the time column out as soon as a row
with it and every name whole didn't fit, and before #356 those rows had
kept it. Asked in chat whether names should shrink before the time
column is dropped, the user picked my recommended "Names shrink first"
(mine (approved)). So the order of what gives way, one
`paint::GIVE_WAY` for both modes, is now: the description; the names, to
12 columns of name past the floor (`paint::NAME_MIN`), never below the
floor; the time column; the names, to the floor; side B's cells; side
A's; then each row cut at the edge. Once the time column is out, the
lead takes back the room it leaves, as it does for a side. The note
still names only the whole columns left out; shortened names bring
none. Why 12: 11 characters and `…` keep a short name such as `Create
user` whole, and at 80 columns with the default factor column the time
column stays while no request is more than a folder deep (59 columns
through `differs` with it, plus 8 of indent and method and 12 of name).
What it costs, which the user accepted: long names are cut on an
80-column terminal more often, where before the time column went and
they stayed whole.

The plain text is never fitted. A pipe and a file have no width, and
`--plain` at a terminal prints the bytes a pipe would get, so a long
slug or description there wraps if the terminal is narrow.

## 6. Design

- **`postui-core`, `compare.rs`:** `summary`, beside `under_lines`,
  gives the description of a `Comparison`; the two share how the
  differences are grouped and counted. `Comparison` gains
  `more_headers`, how many of `more` are headers, which `compare()`
  records once the headers are compared (amended, review round 1). No
  change to `Difference`.
- **`cli/suite/compare/mod.rs`:** `Shown` also holds the description.
  `CompareOpts` carries `brief`, so it travels through the picker with
  the rest of a compare run's options, and the report keeps it for its
  text. `CompareReport::text` adds the description as a last column, and
  leaves out the lines under its rows when the flag is set. The JSON's
  serializer is untouched.
- **`compare/paint.rs`, `compare/live.rs`:** `row` puts the description
  after `differs` as a segment that shrinks before the name; with the
  flag the live view doesn't print `under`, gives `row` and the column
  header a lead no wider than the terminal leaves (`paint::lead_room`,
  the row's other columns counted in one place; `paint::name_room` per
  level before #354 merged), and fits each line it prints for good to
  the width. The description stays the last thing on the row: #355's
  proposed time column goes before `match`/`differs`, and `lead_room` is
  where its width would be added. *Review round 3:* `lead_room` becomes
  `paint::Layout`, the lead and which columns are left out, which `row`
  and the column header both take; `Layout::whole` without the flag,
  `Layout::fit` with it. The columns that can go are `paint::GIVE_WAY`,
  in order, and the room a row needs through `differs` is counted from
  the columns shown, in one place. *On merging #355:* the layout also
  carries the time column's `Speed`, `row` takes it from there, and
  #355's `row_width` is counted by the same `Layout::rest`.
- **`cli/mod.rs`:** the flag, for `suite` only; the usage error of T9
  beside the one-side flags'; `SUITE_USAGE`.
- **`picker.rs`:** a one-value `Details` row after At once while Compare
  is on (T10). No row above it moves when Compare is switched; the count
  and hint lines under the form move down one, as they already do when a
  side's environment brings a selector row. At once is no longer always
  the last row, so the two places that took the last row for it find it
  by kind.
- **`cli/suite/last.rs`, `project/suite_picks.rs`** (amended, review
  round 2, after #350 merged): `SuitePicks` gains `brief`, written only
  when true; `start` gives the form the typed `--brief`, else the last
  run's, and `remembered` keeps the form's. An older postui passes the
  key over, as it does any key it doesn't know.
- Nothing is removed. No project file format changes, and no new file
  access.

## 7. Tests

- **Core:** the description for each kind alone and together, singular
  and plural, `shape`, a non-JSON body, JSON on one side, a stream's
  count alone and with field differences, skip errors, and past the cap
  (headers alone, the body kept after the headers, and the headers
  filling the cap with a body that differs too).
- **Rows as text:** a row that differs carries the description after
  `differs` (the tests that pinned the old row get the new one); a
  matching row and a not-sent row have none; a row too wide loses the
  description before the name.
- **Live view:** without the flag a row that differs prints with its
  description and its lines under it. With the flag, rows print for good
  with nothing under them, for a difference, a failed check, a send
  error and a broken file; on a narrow terminal each is one line no
  wider than the terminal and the `│` of every row of a level is in one
  column; the finish is unchanged. Review round 3: rows at several depths
  with an `OPTIONS` row among them, at every width from 20 to 70: each
  row one line no wider than the terminal, every row's cells and
  `match`/`differs` in one column, the column header's values over the
  cells, and the note exactly when a side's cells are left out. On
  merging #355 the sweep runs to 100 for each `--speed`: the time column
  in one column too, gone before any name is shortened, and named in
  the note.
- **Plain text** without the flag (the description as a last column, the
  lines under the rows) and with it (no lines); **JSON** with the flag
  equals the JSON without it.
- **Flags:** `--brief` with `--against` and with `--compare`; alone it
  is the usage error; given twice.
- **Picker:** the row appears with Compare on and goes with it off,
  starts at what the flag gave, and its value reaches the run. It is kept
  in `suite.toml` and starts the next form; a typed `--brief` wins over
  a last run at `shown` (T10a).
- A tmux check of the live view and the picker before review.

## 8. `mine` choices, for veto

1. The description's words and order: `status, 1 header, 5 fields`, not
   the task's "3 fields and 1 header differs". The row already says
   `differs`, and the order is the one the comparison reports in.
2. `field` stands for any place in a JSON body that differs, counted as
   the comparison reports it (T6).
3. `body` and `skip error` for what has no fields to count (T7).
4. The plain text and `-o`'s file follow the flag; the description is
   the plain text's last column, after the slug, so no column a script
   reads by position moves (T8).
5. `--json` ignores the flag without an error, as it ignores `--plain`,
   and has no description: its `differences` and `more_differences`
   already say more.
6. `--brief` on an ordinary run is a usage error (T9). It could instead
   hide an ordinary run's `check failed:` lines; the task asks only
   about compare runs, so it doesn't. The error holds with `-i` too, as
   it does for `--select-a`: `postui suite -i --brief` needs `--against`
   or `--compare` beside it, and the form's row is the way to set it
   from `-i`.
7. With `-i`, turning Compare off drops the flag, as it drops `--var-a`
   (compare spec §13). Turning it on again starts the Details row where
   the form started it (T10a), as side B starts again from `--against`
   and the `--select-b`s.
8. With `--brief` a row printed for good is cut to the terminal's width
   rather than wrapped, and the name column narrows for every row of a
   level alike so the columns keep lining up (T11, from T3a). Its cost
   is in §5: what is cut stays cut in the scrollback, and on a narrow
   terminal every name of the level is shortened, not only the longest
   row's. (Since #354 one lead for every row, and since review round 3
   with a floor and whole columns left out; items 15 to 18.)
9. The plain text is never fitted to a width, with `--brief` or without
   (§5).
10. With `--brief`, the plain text's row for a request whose file
    couldn't be read, or that a side didn't send, says `error` and
    nothing of why; the live view's row for a broken file keeps the
    first line of its message, which was already in the row.
11. The description is dim, as an ordinary row's URL is; `differs` stays
    red.
12. A broken file's message on a row too wide now ends in `…` before the
    name gives way, as the ordinary view's does; it used to be cut with
    no `…` after the name had gone.
13. The `Details` row is listed only while Compare is on (T10), and is
    remembered like the other rows (T10a). There is no flag for `shown`,
    so after a run at `hidden` the next `-i` starts at `hidden` and the
    form is the way back, as it is for turning Compare off.
14. Nothing at the finish says details were hidden (T12).
15. With `--brief`, past the lead's floor, side B's cells are left out
    first and then side A's; `match`/`differs`, the icon and the method
    stay to the last (§5, review round 3). Leaving out both sides at once
    would be one step fewer, and lose side A's status a step early.
16. Once a side's cells are left out, the lead takes back the room they
    leave, so the names may be longer on a narrower terminal than on one
    just wide enough for both sides.
17. The note is the column header's last line, `hidden for width:` and
    the labels of the sides left out, dim. A description cut or names
    shortened bring no note.
18. A terminal too narrow for the lead's floor and `match`/`differs`
    cuts every row at its edge, at the one lead.
19. On merging #355: with `--brief` the time column is the first column
    left out, ~~before the names narrow~~, and the note calls it `speed`
    (§5). *Amended 2026-12-20, #356 review round 2 (mine (approved)):*
    the names first narrow to 12 columns of name past the floor, and the
    time column goes only then; the order is below §5's "Amended … #356".

## 9. Plan

One sequence, tests first at each step:

- [x] Record the answers in §3 and §5; amend the compare spec (§10 to
      §13, a rules row) with a dated note.
- [x] Core: the description beside `under_lines`.
- [x] The flag: parse, the usage error, `CompareOpts`, `SUITE_USAGE`.
- [x] Plain text: the last column; no lines under rows with the flag.
- [x] Live view: the row's description; with the flag no `under`, the
      name column narrowed to the terminal, and final rows fitted.
- [x] Picker: the `Details` row.
- [x] Docs: `docs/guide.md`, `skills/postui/reference.md`, `CHANGELOG.md`
      (Added).
- [x] Suite, clippy, fmt; the tmux check.
- [x] Review round 3's adjustment: the lead's floor, whole columns left
      out with the note, `fit` leaving names alone with `--brief`; the
      guide's paragraph.
