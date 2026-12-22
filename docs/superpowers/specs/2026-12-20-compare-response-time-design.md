# Compare run: response times compared — Design

Task #355. Written 2026-12-20, before any code. Approved 2026-12-20: the
one question (the default) drew a bare `A` (comment 1578), so R6 is
`factor`, mine (approved); the §8 calls drew no veto and stay mine. Labels on
decisions: **you** is the user's own words, **mine (approved)** an option
I offered that the user picked, **mine** a call of mine, listed in §8 for
veto. Amends the suite compare design (`2026-12-20-suite-compare-design.md`,
"the compare spec" below).

## 1. The ask, and what is there today

The task (you): "Add a comparison of response time to the suite compare."
"I am open to ideas on how to display this information in the table
view." It fits what the user said when the compare run was designed: "i
want to be able to feel how much faster one side is than the other"
(compare spec §1).

Research went to the ticket first (comment 1560: three ideas, a real run,
how hyperfine, benchstat, Criterion.rs and Postman show it). The answers
(comment 1567, 2026-12-20):

1. **Where: A**, a column on each row and a line under the totals. A
   bare pick: mine (approved). Not picked: B, `<` / `>` between the two
   cells; C, the totals line only.
2. **What the column says: "A and B, an option for either or both or none
   i guess"** (you). Both forms exist, the factor (`2.89× slower`) and
   the difference in time (`+231 ms`), and an option shows either, both
   or neither.
3. **When two times count as the same: "why not just always show x times
   slower / fast. if its exactly equal, it could say so."** (you). No
   "about the same" band: every compared row says slower or faster by a
   factor, and `equal` only when the two times are exactly equal.

The research's six "calls of mine, for veto" drew no remark, so they
stand as mine (§8), except where answer 3 overtakes them (the `≈` mark
is gone).

Today (compare spec §7, §11, §12, rule C6 "Times are shown, never
compared"): each side's cell shows its time to the last byte
(`elapsed_ms`, whole milliseconds, `postui_core::checks::millis`, which
rounds down, so a local request can take `0 ms`). The finish has a second
line, each side's sum over the requests that passed their checks on both
sides (C9, you). Nothing says which side was faster on a row or by how
much. The JSON has both sides' `elapsed_ms` and `ttfb_ms` per result and
`compared_ms` in the totals.

**What answer 3 costs**, stated beside the rule as asked: each side
sends a request once, so a row's two times carry the network's jitter.
Two identical services read `1.02× slower` on a row in one run and
`1.03× faster` the next with nothing changed, and on a real network
almost no row reads `equal`, so the totals line's "slower on N, faster
on M" is close to a coin toss for two sides that are really the same.
The factor on a row is one sample, not a measurement; the overall factor
(the ratio of the two sums) is the steadiest number a run has. The guide
says so. The rule stands as the user gave it; this spec does not add a
band back.

## 2. What the user sees

With the factor (the column after side B's cell, before `match` /
`differs`):

```
main
  accounts/
    ✓ GET    Health      ✓ 200   83 ms  │ ✓ 200   98 ms   1.18× slower  match
    ✓ GET    Ping        ✓ 200   41 ms  │ ✓ 200   41 ms   equal         match
    ✓ GET    Stats       ✓ 200   42 ms  │ ✓ 200   41 ms   1.02× faster  match
    ✓ GET    Get user    ✓ 200  162 ms  │ ✓ 200  173 ms   1.07× slower  match
    ✓ GET    List users  ✓ 200  122 ms  │ ✓ 200  353 ms   2.89× slower  match
    ✓ GET    Report      ✓ 200  1.4 s   │ ✓ 200  2.6 s    1.83× slower  match
    ✓ GET    Search      ✓ 200  642 ms  │ ✓ 200  191 ms   3.36× faster  match

 OK   7 requests · 7 passed · 0 failed · 3.6 s
        v1 2.53 s · v2 3.54 s  (7 requests that passed their checks on both sides)
        v2 1.40× slower than v1 overall · slower on 4 requests · faster on 2 · equal on 1
```

With the difference:

```
    ✓ GET    Health      ✓ 200   83 ms  │ ✓ 200   98 ms     +15 ms  match
    ✓ GET    Ping        ✓ 200   41 ms  │ ✓ 200   41 ms       0 ms  match
    ✓ GET    Stats       ✓ 200   42 ms  │ ✓ 200   41 ms      -1 ms  match
    ✓ GET    Report      ✓ 200  1.4 s   │ ✓ 200  2.6 s     +1.2 s   match
    ✓ GET    Search      ✓ 200  642 ms  │ ✓ 200  191 ms    -451 ms  match

        v2 1.00 s slower than v1 overall · slower on 4 requests · faster on 2 · equal on 1
```

With both:

```
    ✓ GET    Health      ✓ 200   83 ms  │ ✓ 200   98 ms   1.18× slower    +15 ms  match
    ✓ GET    Ping        ✓ 200   41 ms  │ ✓ 200   41 ms   equal             0 ms  match
    ✓ GET    List users  ✓ 200  122 ms  │ ✓ 200  353 ms   2.89× slower   +231 ms  match
    ✓ GET    Search      ✓ 200  642 ms  │ ✓ 200  191 ms   3.36× faster   -451 ms  match

        v2 1.40× and 1.00 s slower than v1 overall · slower on 4 requests · faster on 2 · equal on 1
```

With `none` the rows and the finish are as they are today.

Rows that get no comparison keep the column's width, blank, so `match` /
`differs` stays in its column:

```
    ✗ GET    List users  ✓ 200   80 ms  │ ✓ 200  311 ms   3.89× slower  differs
        body differs at .items[3].email (and 4 more)
    ✗ DELETE Remove      ✗ 404   35 ms  │ ✗ 404   40 ms                 match
    ✗ GET    Stats       ✓ 200   90 ms  │ ! no response
    ⠹ PUT    Update      ✓ 200  200 ms  │ ⠹      2.1 s
```

The plain text (`--plain`, a pipe, `-o`), the same columns in ASCII, at
the same place, with `both` (some rows left out here):

```
  200  83 ms    200  98 ms    1.18x slower  +15 ms    match  GET  main/accounts/health
  200  41 ms    200  41 ms    equal         0 ms      match  GET  main/accounts/ping
  200  1442 ms  200  2641 ms  1.83x slower  +1199 ms  match  GET  main/accounts/report
  404  35 ms    404  40 ms    -             -         match  GET  main/accounts/remove
    v1: check failed: status 404, expected 200
    v2: check failed: status 404, expected 200

8 requests, 7 passed, 1 failed, 3600 ms
v1 2534 ms, v2 3538 ms over the 7 requests that passed their checks on both sides
v2 1.40x and 1004 ms slower than v1 overall, slower on 4 requests, faster on 2, equal on 1
```

The JSON, whatever the option: each result gains `"faster": "a" | "b" |
"same"` (`null` when not compared), and the totals gain `"faster": {"a":
4, "b": 2, "same": 1}` (side A faster on 4, so side B slower on 4).

## 3. Rules

| # | Rule | From |
|---|---|---|
| R1 | A compare run compares the two sides' times, for display: a column on each row and a line under the totals | you: the task; mine (approved), 2026-12-20, 1: A. Not picked: `<`/`>` between the cells; the totals line only |
| R2 | Both forms exist: the factor (`2.89× slower`) and the difference (`+231 ms`); an option shows either, both or none | you, 2026-12-20: "A and B, an option for either or both or none i guess" |
| R3 | Every compared row says slower or faster by a factor; `equal` only when the two times are exactly equal. No "about the same" band | you, 2026-12-20: "why not just always show x times slower / fast. if its exactly equal, it could say so." Cost in §1: a row's factor flips between runs on jitter alone |
| R4 | "Exactly equal" is equal in whole milliseconds, the unit the times are measured and shown in | mine |
| R5 | The option is `--speed factor\|diff\|both\|none`, for compare runs only; on an ordinary run it is a usage error naming `--against` and `--compare`, as `--select-a` and `--brief` are | mine |
| R6 | The default when `--speed` is not given is `factor` | mine (approved), 2026-12-20, comment 1578, question 1: A. Not picked: `both` (rows 23 columns wider), `diff` (no sense of proportion), `none` (asked for every time) |
| R7 | Display only: the times take no part in `match` / `differs`, in whether a request passes, or in the exit status | mine (research call 1, unopposed) |
| R8 | A row is compared only when both sides passed their checks, the requests the per-side totals already count (C9); every other row's column is blank, its width kept, before `match`, `differs` or `skipped`. A live row with nothing after its cells (still going, a side not sent) gets no column, so no blanks trail it | mine (research call 2, unopposed); the last sentence: mine, at build |
| R9 | Side B is the side described, side A the one compared against: `slower` means side B took longer; the difference is B's time less A's | mine |
| R10 | The factor is the slower time over the faster, from the measured milliseconds, each taken as at least 1 ms; two decimals under 10×, one under 100×, whole from there | mine |
| R11 | The difference is signed, `+` when side B is slower, in the row's time form (`+231 ms`, `+1.2 s`); `0 ms` when equal | mine |
| R12 | The totals line, under the per-side sums: side B against side A over the same requests, by the ratio and the difference of the two sums, as the option says, then how many rows were slower, faster and equal (a count of 0 left out). No line with `none`, or when no request passed its checks on both sides. *Replaced 2026-12-21, task #363:* the ratio and the difference of the sums are in the time column of a total row at the foot of the table, and the counts are only in the JSON (compare spec §11) | mine (approved), 1: A, for the line; its words: mine. #363: mine (approved) |
| R13 | *Amended 2026-12-21, task #362.* In the live view's column the factor's number (`2.89×`) is green when side B is faster and red when it is slower. It is bold, the word `slower` / `faster` after it dim; the difference (`+231 ms`) has the number's colour and is bold too; `equal`, its `0 ms` and a blank column have no colour. The words stay, rather than `+` / `-`, so the column reads the same with `NO_COLOR`. The totals line stays plain (since #363 the total row's number is coloured as a row's). Was: no colour on the column or the line | green and red: you, 2026-12-21: "the number there should be highlighted", then "oh the number can be green and red for faster and slower"; the words kept: mine (you: "im wondering if we should use +/- instead of slower faster?"; I recommended the words, no objection); the bold, the dim word, the difference, `equal` and the totals line: mine. Before: mine (research call 3, unopposed; its `≈` is gone with R3) |
| R14 | The plain text carries the same columns, ASCII (`2.89x slower`), `-` where not compared, and the same totals line; `-o`'s file is the plain text and follows the option | mine (research call 5, unopposed) |
| R15 | The JSON ignores the option: each result's `faster` (`a`, `b`, `same`, or `null`) and the totals' `faster` counts are always there | mine (research call 5, unopposed; the counts' spelling: mine) |
| R16 | The last-byte time only (`elapsed_ms`); the first-byte time is not compared | mine (research call 6, unopposed) |
| R17 | `suite -i` gets a `Speed` row while Compare is on, one value, stepping `factor`, `diff`, `both`, `none`; it starts at what the command line gave, else the last `-i` run's (`.postui/suite.toml`), else the default | mine, following #353's `Details` row (mine (approved) there); remembered: mine, applying #350's L1 ("it should prefill the last settings that were used", you) and L4, as #353 does for `Details` (amended 2026-12-20, at build) |
| R19 | `.postui/suite.toml` keeps the Speed row as `speed = "diff"` (the flag's word), written only when it is not `factor`, so a run that left it writes the file as before; a word that is none of `--speed`'s is passed over (L9) | mine, following #353's `brief` |
| R18 | The header line does not name the option | mine |

C6 in the compare spec, "Times are shown, never compared", becomes:
"Times are compared for display (#355), on each row and in the totals;
they never decide `match`, a pass, or the exit status". §8's opening line
"Times are never compared" becomes "Times are not part of a comparison",
and the non-goal "Judging times" gets the same dated note. The non-goal
of sending each request several times stays.

## 4. Widths and forms

- **Factor:** the number right-aligned in 4 columns (`1.18`, `12.3`,
  ` 123`, `1234`), `×`, a space, `slower` or `faster`: 12 columns, or
  `equal` padded to 12. Past 9999× the number takes the columns it needs
  and that row is wider; it needs 1 ms against 10 s.
- **Difference:** `+`/`-` then the time as a cell shows it (`time()`),
  in 8 columns, lined up on the space before the unit as the cells'
  times are (#368), so an `s` has a blank after it; `0 ms` when equal.
  From 100 s (`+123.4 s`) it takes a column of the gap before it, and
  from 1000 s its space is a column further right. It was right-aligned
  in 7; the column more gives the total row's `+21.86 s` its space in
  line with the rows' (mine). The plain text gives whole milliseconds,
  as its cells do (`+1199 ms`).
- **The column:** two spaces after side B's cell, the factor, two spaces,
  the difference, each only when the option shows it. So a row is 14
  columns wider with `factor`, 10 with `diff`, 24 with `both` (9 and 23
  before #368), as wide as today with `none`.
- **The totals line:** the per-side sums' own form, two decimals of a
  second (`1.00 s`), in the live view; whole milliseconds in the plain
  text. `v2 1.40× slower than v1 overall`, `v2 1.00 s slower than v1
  overall`, `v2 1.40× and 1.00 s slower than v1 overall`, or `v2 and v1
  equal overall` when the sums are equal; then the counts. (Replaced by
  #363's total row, R12.) The labels are
  the side labels (§5 of the compare spec), so two sides of one
  environment read `B 1.40× slower than A overall`.
- **A row too wide** for the terminal: the column never shrinks. It is
  kept as the cells are; the name gives way first, as now (and #353's
  description before the name), and only then is the row cut at the edge.
  *Amended 2026-12-20, review round 1 (mine):* once the name was gone,
  the cut at the edge took `match` / `differs` before any of the time
  column, so the verdict, which decides the pass, went before a column
  that is display only (R7). Now the band leaves the column out, whole
  and on every row alike, when a row with it would be wider than the
  terminal: a row that ends in `differs` or `skipped`, the widest end,
  measured with the rows' shared lead (`paint::band_speed`). Then the
  name gives way, and then the edge, as before #355. A row printed for
  good is not fitted, so it keeps its column. Cost: a terminal a few
  columns short loses the whole column in the band where the name could
  have given those columns; the rows printed for good still have it.
  *Amended 2026-12-20, task #356 (mine (approved)):* every compare row,
  in the band and printed for good, with `--brief` or without, now takes
  #353's `paint::Layout::fit`, whose first column to go is this one, the
  same rule as `band_speed`'s. `band_speed` is gone, and a row printed for
  good on a terminal too narrow for the column leaves it out too.
  *Amended 2026-12-20, #356 review round 2 (mine (approved), asked in
  chat, the user's option "Names shrink first"):* leaving the column out
  before any name was shortened lost it from every row, printed for good
  too, on an ordinary 80-column terminal once names were about 15
  characters or more. Now the names give way first, but only to 12
  columns of name past the widest indent and method
  (`compare/paint.rs` `NAME_MIN`); the column goes only then, and the
  names take back its room. With `--brief` or without. Cost, accepted:
  long names are cut on an 80-column terminal more often.

## 5. Beside the other compare branches

These are in flight and will likely land first; the design sits beside
each without changing it.

- **#353** (`--brief`, a description after `differs`, a `Details` row).
  The time column goes before `match` / `differs`, so the description
  stays last on the row and nothing it does moves. `paint::name_room`
  counts every column of a row but the name; it gains the time column's
  width (0, 9, 14 or 23 by the option), so with `--brief` the name column
  narrows by it and the columns still line up. Its test
  `name_room_is_what_the_rest_of_a_row_leaves` measures `row` against
  `name_room`, and is extended to each option. In the plain text #353's
  description stays the last column, after the slug; the time columns are
  before `match`. In `-i`, `Speed` sits after At once and above
  `Details`: what is on the row, then what is under it. Both are listed
  only while Compare is on, and both go and come back with it the same
  way.
- **#354** (a column header at the head of the band, both cells in one
  column at every depth). The time column has no header line of its own;
  side B's value in a column header line already runs on past side B's
  cell, over where the time column is, and the words `slower` / `faster`
  say what the column is. (*Since task #358* side B's value keeps to its
  cell, so nothing in the column header is over the time column; the
  words still say what it is.) With both cells in one column the time column
  lines up at every depth too. #354's plain text gets a line of side
  labels over each side's status and time; the time columns get no label.
- **#350** (`suite -i` remembers its last settings in
  `.postui/suite.toml`). The `Speed` row is remembered (R17, R19).
  *Amended 2026-12-20, at build:* this read that it was not, as #353's
  `Details` row was not and #350's L4 lists what is remembered row by
  row. #353 then decided its `Details` row is remembered: #350's L1 is
  the user's own "it should prefill the last settings that were used",
  and L4 leaves out only flags that are not rows of the form, so every
  row of the form is remembered. The `Speed` row follows the same rule.
  The last-settings spec's L4 gains the row.
- **#351** (one selected side for the whole `-i` form, moved by Tab).
  `Speed` is a one-value row like At once; Tab has nothing to move there.
- **#356** (rows still going lose their columns on a narrow terminal).
  The time column adds width, so a terminal that holds today's rows may
  not hold these; #356's fix, whatever it is, has the column as one more
  thing kept whole. *Amended 2026-12-20, review round 1:* the band now
  leaves the column out on a terminal too narrow for it (§4), one call
  for all its rows, so #356 meets rows without it there.

Whichever of these merges after another needs `main` merged in first;
`compare/paint.rs`, `compare/mod.rs`, `picker.rs`, `cli/mod.rs` and the
compare spec are touched by all of them. #354 merged first with C25;
this task's row is C26 (#353 also numbers its row C25, so whichever of
the two merges second renumbers).

## 6. Design

- **`postui-core`:** nothing. The comparison of times is display
  arithmetic on two `u64`s and lives with the report.
- **`cli/suite/compare/speed.rs`** (new; at build it took a file of its
  own rather than a part of `mod.rs`): the `Speed` enum (`Factor`,
  `Diff`, `Both`, `Off`, the last spelled `none`), and the pure piece
  that gives a pair of times its verdict (`a`, `b`, `same`), the factor
  and the difference, their text in both forms, and the totals line.
- **`cli/suite/compare/mod.rs`:** `Speed` on `CompareOpts`, the
  `ComparePlan` and the report;
  `CompareResult` gives a row's pair when both sides passed their checks.
  `totals_of` counts the verdicts. `CompareReport::text` adds the columns
  and the totals line; the JSON serializer adds `faster` to each result
  and to the totals.
- **`compare/paint.rs`:** `row` puts the column after side B's cell, as
  segments that do not shrink; `side_totals`' neighbour draws the new
  line. With #353 merged, `name_room` gains the column's width.
  `band_speed` says whether the band's rows have room for the column
  (§4, amended at review round 1).
- **`compare/live.rs`:** passes the option to `row` and draws the line
  at the finish.
- **`cli/mod.rs`:** `--speed <factor|diff|both|none>` for `suite` only,
  the usage error on an ordinary run, `SUITE_USAGE`.
- **`picker.rs`:** the one-value `Speed` row while Compare is on (R17).
- Nothing is removed. No file format changes, no file access.
- **Docs:** `docs/guide.md` (the column, the line, the option, and §1's
  cost in plain words: one sample a side, so a row's factor is an
  indication), `skills/postui/reference.md` (the flag and the JSON's
  `faster`; it repeats "never compared" today), `SUITE_USAGE`, and the
  compare run's `[Unreleased]` Added entry in `CHANGELOG.md` (the compare
  run is not released yet, so it gains a sentence rather than an entry of
  its own).

## 7. Tests

- **The verdict:** equal, B slower, B faster; 0 ms on one side and on
  both; the factor's three roundings and past 9999×; the difference's
  forms (`ms`, `s`, sign, `0 ms`), live and plain.
- **Rows as text,** for each option: a compared row; a row with a side
  that failed its checks, one not sent, one still going and a broken file
  (blank, width kept, `match` / `differs` in its column); `none` is
  today's row byte for byte. On a terminal too narrow for a row with the
  column, the band's rows leave it out and keep the name and the verdict;
  the row printed for good keeps it (amended at review round 1).
- **The finish:** the line for each option, B slower, faster and equal
  overall, a count of 0 left out, one request (`request`, singular), and
  no line with `none` or with nothing compared.
- **Plain text and JSON:** the columns and the line for each option, `-`
  where not compared; `faster` on each result and in the totals, the same
  with every option.
- **Flags:** `--speed` with `--against` and with `--compare`; each value;
  a bad value; alone it is the usage error; given twice.
- **Picker:** the row appears with Compare on and goes with it off,
  starts at the flag's value or the default, steps through the four
  values, and its value reaches the run.
- A tmux check of the live view and the picker before review.

## 8. `mine` choices, for veto

1. The flag's name and values: `--speed factor|diff|both|none` (R5).
   `--times` was set aside because it reads as a repeat count, which is
   the compare spec's non-goal.
2. "Exactly equal" is equal whole milliseconds (R4).
3. Side B is the one described: `slower` and `+` mean side B took longer
   (R9).
4. The factor's rounding: two decimals under 10× (`1.02× faster`), so a
   row 1 ms apart still says which way, and a time under 1 ms counts as
   1 ms so a factor always exists (R10). With R3, two times under 0.5%
   apart read `1.00× slower`: true to the rule, odd to read.
5. The difference reads `0 ms` when equal, not `equal` (R11), so the
   column stays numbers.
6. The totals line's words, its counts with a 0 left out, and that it
   follows the option (R12).
7. Unchanged from the research, unopposed: display only (R7); only rows
   both sides passed (R8); no colour (R13; reversed by task #362 for
   the column); the plain text's ASCII
   columns (R14); the JSON's `faster` (R15), whose totals are spelled
   `"faster": {"a": …, "b": …, "same": …}`; the last-byte time only
   (R16).
8. The JSON ignores `--speed` and always has `faster` (R15), as it
   ignores `--brief` (#353).
9. The column goes before `match` / `differs` in the plain text too, not
   after the slug as #353's description does. The compare run is not
   released, so no script reads these columns yet.
10. The `-i` row and its place, and that `.postui/suite.toml` remembers
    it, written only off the default (R17, R19, §5; changed at build from
    "not remembered", applying #350's L1 and L4 as #353 does).
11. The header line does not name the option (R18).
12. `--speed` is accepted with `--json` and ignored, as `--brief` is.
13. On a terminal too narrow for it, the band leaves the time column out
    whole, on every row, before the name or the verdict gives way (§4,
    amended at review round 1). Set aside: clipping the column with `…`
    (a cut number, and `match` moving a column on rows clipped
    differently), and the name giving way before the column (the name
    is what says which request a time is for).

## 9. Plan

One sequence, tests first at each step:

- [x] Record the answer to question 1 in R6.
- [x] Amend the compare spec (C6, C26,
      §1's non-goal, §8's opening line, §11, §12, §13) with a dated note.
- [x] The verdict and its text forms, pure, with their tests.
- [x] The flag: parse, the usage error, `CompareOpts`, `SUITE_USAGE`.
- [x] Plain text and JSON: the columns, the totals line, `faster`.
- [x] Live view: the row's column and the finish's line.
- [x] Picker: the `Speed` row.
- [x] Docs: `docs/guide.md`, `skills/postui/reference.md`, `CHANGELOG.md`.
- [x] Suite, clippy, fmt; the tmux check.
