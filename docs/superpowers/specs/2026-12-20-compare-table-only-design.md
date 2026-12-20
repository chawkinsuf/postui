# Compare run: the table only — Design

Task #353. Written 2026-12-20, before any code, and **not yet approved**:
four points are open on the ticket (§3). Labels on decisions: **you** is
the user's own words, **mine (approved)** an option I offered that the
user picked, **mine** a call of mine, listed in §8 for veto. Amends the
suite compare design (`2026-12-20-suite-compare-design.md`, "the compare
spec" below) once approved.

## 1. What is asked, and what is there today

The task (you): "I'd like an option to just keep the simple table as the
output instead of including the details of why they differ. Maybe we
could add a short description to the "differs" too, like "3 fields and 1
header differs"." Its title: "Add option to suppress details in final
suite compare view".

Today (compare spec §10, §11, §12):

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

## 2. What the user would see

Today, and without the option:

```
main
  accounts/
    ✓ GET    Get user     ✓ 200  120 ms  │ ✓ 200  131 ms   match
    ✗ GET    List users   ✓ 200   80 ms  │ ✓ 200  310 ms   differs
        header etag differs: "a1" vs "b7"
        body differs at .items[3].email (and 4 more)
    ✗ POST   Create user  ✓ 201  100 ms  │ ✓ 200  110 ms   differs
        status differs: 201 vs 200
        body differs at .id
    ✗ DELETE Remove user  ✗ 404   35 ms  │ ✗ 404   40 ms   match
        v1: check failed: status 404, expected 200
        v2: check failed: status 404, expected 200
    ✗ GET    Stats        ✓ 200   90 ms  │ ! not sent
        v2: connection refused

 FAIL   5 requests · 1 passed · 4 failed · 1.2 s
        v1 0.30 s · v2 0.55 s  (3 requests that passed their checks on both sides)
```

With the option (as proposed in §3: `--brief`, everything under a row
hidden, the description beside `differs`):

```
main
  accounts/
    ✓ GET    Get user     ✓ 200  120 ms  │ ✓ 200  131 ms   match
    ✗ GET    List users   ✓ 200   80 ms  │ ✓ 200  310 ms   differs  1 header, 5 fields
    ✗ POST   Create user  ✓ 201  100 ms  │ ✓ 200  110 ms   differs  status, 1 field
    ✗ DELETE Remove user  ✗ 404   35 ms  │ ✗ 404   40 ms   match
    ✗ GET    Stats        ✓ 200   90 ms  │ ! not sent

 FAIL   5 requests · 1 passed · 4 failed · 1.2 s
        v1 0.30 s · v2 0.55 s  (3 requests that passed their checks on both sides)
```

The plain text with the option:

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

## 3. Open on the ticket

Each has my recommendation first. The rest of this document is written
as if the recommendations stand, and is corrected when the answers come.

1. **The flag's name.** `--brief` (as `diff --brief`: say whether they
   differ, not how), or `--no-details`.
2. **What it hides.** Everything under a row (also a side's failed
   checks and why it was not sent), or only the lines that say what
   differs.
3. **The description beside `differs`.** Only with the option, always,
   or not at all.
4. **`suite -i`.** A row for it in the form, or the flag only.

## 4. Approaches

- **A. A flag that leaves the lines out — proposed.** Nothing is saved,
  and without it the output is what it is today.
- B. A setting in `project.toml` or the config, so it sticks. A project
  file key is a file-format change older postui refuses to read
  (compare spec §9), and how a report prints is not the project's to
  say. #350 (`suite -i` remembers its last settings) is the place a
  sticky choice would come from.
- C. Make the table the default and add a flag that brings the lines
  back. It changes what every compare run prints today; the task asks
  for an option.

## 5. Rules

| # | Rule | From |
|---|---|---|
| T1 | An option makes a compare run print its table only: the rows, without the lines under them | you: "an option to just keep the simple table as the output instead of including the details of why they differ" |
| T2 | The option is the flag `--brief`, with no short letter | open (1); the name: mine |
| T3 | With it nothing is printed under a row: not what differs, not a side's failed checks or send error, not the further lines of a broken file's message (its first line is in the row) | open (2); mine |
| T4 | A row that differs says how much after `differs`: `status`, `N header(s)`, `N field(s)`, in that order, joined with `, ` | you: "Maybe we could add a short description to the "differs" too, like "3 fields and 1 header differs""; the words, the order and the commas: mine |
| T5 | The description is shown only with `--brief`; without the flag every byte printed is as today | open (3); mine |
| T6 | The counts are the ones the lines under the row give: the first line of a kind and its `(and N more)` | mine |
| T7 | A body that isn't compared field by field (text, bytes, JSON on one side only, or a stream with a different number of values and nothing else) reads `body`; a skip entry that couldn't be applied reads `skip error` (`2 skip errors`) | mine |
| T8 | The live view, the plain text and `-o`'s file all follow the flag; the JSON is unchanged and still carries every difference | mine |
| T9 | Compare runs only. On an ordinary run `--brief` is a usage error naming `--against` and `--compare`, as `--select-a` is | mine |
| T10 | `suite -i` gets a `Details` row, `shown` or `hidden`, listed last and only while Compare is on; it starts at what the command line gave | open (4); mine |
| T11 | The description is the last thing on its row, so no column moves. A row still being redrawn that is too wide loses the description first, ending in `…`, then its name. A row printed for good wraps, as today | mine |
| T12 | The finish (totals, per-side times, `written to`, warnings) is unchanged | mine |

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
cap of 100 are counted, as they are in `(and N more)`. Nothing in the
description comes from a response, so there is nothing to mask.

## 6. Design

- **`postui-core`, `compare.rs`:** a function beside `under_lines` that
  gives the description of a `Comparison`, the two sharing how the
  differences are grouped and counted. No change to `Difference`,
  `Comparison` or `compare()`.
- **`cli/suite/compare/mod.rs`:** `Shown` also holds the description.
  `CompareOpts` carries the flag, so it travels through the picker with
  the rest of a compare run's options. `CompareReport::text` leaves out
  the lines under its rows and adds the description as a last column
  when the flag is set. The JSON's serializer is untouched.
- **`compare/paint.rs`, `compare/live.rs`:** `row` puts the description
  after `differs` as a segment that shrinks before the name; the live
  view doesn't print `under` when the flag is set. Both changes are a
  few lines, so they stay small next to #354's (a column header, not
  yet on `main`).
- **`cli/mod.rs`:** the flag, for `suite` only; the usage error of T9
  beside the one-side flags'; `SUITE_USAGE`.
- **`picker.rs`:** a one-value `Details` row after At once while Compare
  is on (T10). No row above it moves when Compare is switched; the count
  and hint lines under the form move down one, as they already do when a
  side's environment brings a selector row.
- Nothing is removed. No file format changes, and no file access.

## 7. Tests

- **Core:** the description for each kind alone and together, singular
  and plural, `shape`, a non-JSON body, JSON on one side, a stream's
  count alone and with field differences, skip errors, and past the cap
  (the count agrees with `under_lines`' `and N more`).
- **Rows as text:** a row that differs with the flag (description after
  `differs`) and without (as today, the existing tests untouched); a
  matching row and a not-sent row with the flag; a band row too wide
  loses the description before the name.
- **Live view:** with the flag, rows print for good with nothing under
  them, for a difference, a failed check, a send error and a broken
  file; the finish is unchanged. Without it, the existing tests pass
  untouched.
- **Plain text** with the flag, as text; **JSON** with the flag equals
  the JSON without it.
- **Flags:** `--brief` with `--against` and with `--compare`; alone it
  is the usage error; given twice.
- **Picker:** the row appears with Compare on and goes with it off,
  starts at what the flag gave, and its value reaches the run.
- A tmux check of the live view and the picker before review.

## 8. `mine` choices, for veto

1. The description's words and order: `status, 1 header, 5 fields`, not
   the task's "3 fields and 1 header differs". The row already says
   `differs`, and the order is the one the comparison reports in.
2. `field` stands for any place in a JSON body that differs, counted as
   the comparison reports it (T6).
3. `body` and `skip error` for what has no fields to count (T7).
4. The plain text and `-o`'s file follow the flag; the description is
   the plain text's last column (T8).
5. `--json` ignores the flag without an error, as it ignores `--plain`.
6. `--brief` on an ordinary run is a usage error (T9). It could instead
   hide an ordinary run's `check failed:` lines; the task asks only
   about compare runs, so it doesn't. The error holds with `-i` too, as
   it does for `--select-a` today: `postui suite -i --brief` needs
   `--against` or `--compare` beside it, and the form's row is the way
   to set it from `-i`.
7. With `-i`, turning Compare off drops the flag, as it drops `--var-a`
   (compare spec §13).
8. A row printed for good with a long description wraps on a narrow
   terminal rather than being cut (T11): the existing rule for final
   rows.
9. The `Details` row is listed only while Compare is on (T10).
10. Nothing at the finish says details were hidden (T12).

## 9. Plan (after approval)

One sequence, tests first at each step:

- [ ] Record the answers in §3 and §5; amend the compare spec (§10 to
      §13, a rules row) with a dated note.
- [ ] Core: the description beside `under_lines`.
- [ ] The flag: parse, the usage error, `CompareOpts`, `SUITE_USAGE`.
- [ ] Plain text: no lines under rows, the last column.
- [ ] Live view: the row's description and no `under`.
- [ ] Picker: the `Details` row.
- [ ] Docs: `docs/guide.md`, `skills/postui/reference.md`, `CHANGELOG.md`
      (Added).
- [ ] Suite, clippy, fmt; the tmux check.
