# Compare run: `--details` — Design

Task #370. Written 2026-12-24, before any code. **Approved 2026-12-24** in
chat, with two changes, which the text below carries: the `@@` line gives
both sides' paths when they differ, and `--details-limit 0` lifts the cuts
as well as the count. Labels on decisions: **you** is the user's own words,
**mine (approved)** a proposal of mine the user accepted, **mine** a call of
mine, listed in §5 for veto. Amends `2026-12-20-suite-compare-design.md` ("the compare spec")
and replaces the flag of `2026-12-20-compare-table-only-design.md`.

## 1. The problem

The task (you): "I'd like a manual workflow like the agents will use to
compare a single request and get a full report on what differs. But in a
way that is readable on the terminal."

Today, run on a test project whose two answers differ in 1 header and 7
places:

- The text names the first header and the first place in the body, without
  the body's values: `body differs at .total (and 6 more)`. Naming one
  request (`postui suite main/orders …`) already works and prints the same.
- `--json` lists up to 100 differences with paths and values, each value
  cut to 60 characters. Two strings that part after that look the same.
- Arrays compare by position (compare spec §8.1), so one item added at the
  start of a 20-item array gives 41 differences.

The user's answers (chat, 2026-12-24): "should we turn --brief into a
three way switch?"; "is it much harder to default to 100 but make it
adjustable?"; "maybe we implement A and B with an option then?", A being a
list of places and B a git-style diff. Then "looks good" to the form in §2.

### What was checked

**The `similar` crate**, 3.3.0 (2026-12-12), downloaded and run in a
prototype on jaq values:

| | |
|---|---|
| Licence | Apache-2.0 only. postui is MIT; it already depends on Apache-2.0-only crates (`sync_wrapper`, `gethostname`) |
| Minimum Rust | 1.85; ours is 1.97 |
| Dependencies | none required, with its default features |
| Diff of our own line type | yes, `capture_diff_slices_deadline`; `group_diff_ops(ops, 3)` groups changes with 3 lines of context |
| One item added at the start of 20 | shows as that one item |

Time in a release build, for the diff alone:

| Body, each side | 1 item in 1000 differs | nearly every item differs |
|---|---|---|
| 0.4 MB, 50,000 lines | 0.01 s | 0.2 s |
| 4.5 MB, 500,000 lines | 0.2 to 0.3 s | 4.5 s |
| 18 MB, 2,000,000 lines | 1.05 s | over 5 s |

**Its deadline is not a graceful one.** When it passes, what is left is
given as all removed and all added. The 18 MB body with 800 changed lines
gave 3,990,002 changed lines under a 1 s deadline. So a diff that reaches
the deadline is not printed (D12).

**JSON-specific crates.** `json-structural-diff` 0.2.0 (MIT) also aligned
the added item. It works on `serde_json` values, so its idea of equal
numbers would not be jq's, and it brings `difflib` and `regex`. The other
two found (`json_diff_ng`, `serde_json_diff`) last released in 2024 and
2023 and were not run. `similar` stays.

## 2. Rules

| # | Rule | From |
|---|---|---|
| D1 | `--details none\|summary\|list\|diff` says what goes under a compare run's rows. It replaces `--brief`, which no release has had | the switch: you, "should we turn --brief into a three way switch?"; both forms: you, "maybe we implement A and B with an option then?"; the flag and its words: mine (approved) |
| D2 | `summary` is the default and prints what a run prints today. `none` prints what `--brief` does | mine (approved) |
| D3 | `list` prints every place that differs with both values; `diff` prints a line diff of the two bodies | mine (approved) |
| D4 | Both work for any number of requests, named or not | mine (approved) |
| D5 | A limit for each request, 100 unless given: differences in `list`, printed diff lines (context too) in `diff`. What is left out is counted in a last line. Headers have their own count of it, in both forms | the default and that it is adjustable: you; what it counts, per request, and the headers: mine (approved) |
| D6 | The limit's flag is `--details-limit N`. 0 lifts all three limits: the count, the 200-character cut of values and text lines, and the 3 extra array items in `list`. Any other number changes only the count | what 0 lifts: mine (approved); the flag's name: mine |
| D6a | `--details-limit` needs `--details list` or `diff` typed, or `-i` | mine |
| D7 | `--json` ignores both flags and still holds at most 100 differences a request and 60 characters a value | mine |
| D8 | Every output of the text follows `--details`: the live view, `--plain`, a pipe, `-o` | mine |
| D9 | The status line, headers and skip errors come first in `diff` too, as `list` writes them | mine |
| D10 | `diff` compares what the verdict compared: skip paths removed, keys sorted, values equal as jq's `==` | sorting: you, "after sorting the json"; `1` equal to `1.0`, and key order and spacing not showing: mine (approved); skip paths: mine |
| D11 | `--details diff` with `--compare shape` is a usage error that names `list` | mine (approved) |
| D12 | A body whose diff takes over 5 seconds is printed as `list`, with a line saying so. The 5 seconds have no flag | mine (approved) |
| D13 | Secrets are masked value by value before JSON escaping, and never affect what counts as different | mine (approved) |
| D13a | A secret that is itself JSON is masked only where its exact text appears, like any other secret (Masking, below) | you, 2026-12-24: "just go the simple route that matches existing functionality", picking option C of the question on the ticket |
| D13b | At most `--jobs` comparisons run at once; the rest wait, and the sends don't wait for them (Size and memory, below) | mine, 2026-12-24, review round 1 |
| D14 | `suite -i`'s Details row offers `none`, `summary`, `list`, `diff`; `diff` only while Compare is at `exact`. It is remembered; the limit isn't | mine (approved) |

### What each value prints

The same request each time. The first line is its row; `none` prints the
row alone.

`--details summary` (the default, unchanged):

```
  ✗ GET    orders  ✓ 200  3 ms │ ✓ 200  3 ms  equal  differs  1 header, 7 fields
      header x-served-by differs: a vs b
      body differs at .total (and 6 more)
```

`--details list`:

```
  ✗ GET    orders  ✓ 200  3 ms │ ✓ 200  3 ms  equal  differs  1 header, 7 fields
      header x-served-by
        v1  a
        v2  b
      .total
        v1  120
        v2  118.5
      .items: 2 items vs 3
        v2  [2] {"sku":"C-3","qty":1,"price":0}
      .items[1].price
        v1  40
        v2  38.5
      .customer.phone: only on v2
        v2  null
      .note
        v1  "Leave the parcel with the neighbour at number 12 if nobody answers the door, please"
        v2  "Leave the parcel with the neighbour at number 12 if nobody answers the door, thanks"
      .legacy_id: only on v1
        v1  "ord_991"
      .discount: only on v2
        v2  {"code":"XMAS","amount":1.5}
```

`--details diff` (the body's lines are the prototype's output):

```
  ✗ GET    orders  ✓ 200  3 ms │ ✓ 200  3 ms  equal  differs  1 header, 7 fields
      header x-served-by
        v1  a
        v2  b
      --- v1
      +++ v2
      @@ .customer @@
            "email": "c7@example.com"
            "id": 7
            "name": "Customer 7"
      +     "phone": null
      +   }
      +   "discount": {
      +     "amount": 1.5
      +     "code": "XMAS"
          }
          "items": [
            {
      @@ .items[1] @@
              "sku": "A-1"
            }
            {
      -       "price": 40
      +       "price": 38.5
              "qty": 1
              "sku": "B-7"
            }
      +     {
      +       "price": 0
      +       "qty": 1
      +       "sku": "C-3"
      +     }
          ]
      -   "legacy_id": "ord_991"
      -   "note": "Leave the parcel with the neighbour at number 12 if nobody answers the door, please"
      -   "total": 120
      +   "note": "Leave the parcel with the neighbour at number 12 if nobody answers the door, thanks"
      +   "total": 118.5
        }
```

Past the limit, the last line is one of:

```
      … 2901 more differences (--details-limit 0 for all)
      … 340 more lines (--details-limit 0 for all)
```

### Details of `list`

- Entries come in the order the comparison finds them. The paths are jq
  paths, so one can be pasted into `skip`.
- A value is shown on one line, cut to 200 characters. When either side's
  is longer, both show the same window of 200, which starts a little before
  the point where they part, with `…` at a cut end. A path is never cut.
- An array longer on one side shows its first 3 extra items, then
  `… 17 more items`. The entry is still one difference, so the count agrees
  with the row's `7 fields`.
- With `--details-limit 0` values are whole and every extra item shows.
- With `shape`, the two lines hold the kinds (`string`, `number`).
- Text that isn't JSON shows the first line that differs from each side
  (`body, line 12`), of the masked text (Masking, below).
  Other bytes, and JSON on one side only, are today's one line.

### Details of `diff`

- **Numbers.** Two lines are the same when their depth, key and value are,
  the value by jq's `==`. So `1` and `1.0` are not a change, as in the
  verdict. A number prints as it was sent (`1.10` stays `1.10`).
- **Commas** are not printed. Otherwise an item added at the end would mark
  the line before it as changed.
- **A key given twice** in one object has only its last value, as in the
  verdict: both read the same parsed body.
- **A matching pair prints nothing,** also when the raw bytes differ in key
  order, spacing or number form. The verdict decides, not the diff. If the
  body differs and the diff finds no changed line, `list` is printed
  instead (jq's `==` on integers past 2^53 against floats could do it).
- **The `@@` line** names the object or array that holds the first changed
  line, not line numbers: those would be of the sorted text, which nobody
  has. It gives one path when both sides agree, and both when they differ,
  by the side labels: `@@ v1 .items[1], v2 .items[2] @@`. A side that has no
  such line (something was added on the other) gives the object or array the
  addition would go in, so a key only one side has reads `@@ . @@`, not a
  path that side doesn't have. In a stream a path starts `value 2: `, and a
  whole value added or removed reads `value 3`. Text that isn't JSON has
  `line 12` in a path's place.
- **The limit** counts the lines after `+++`, the `@@` lines among them.
- **Text that isn't JSON** gets the same diff over its own lines, unsorted.
  A last newline on one side only shows as an added empty line. Control
  characters print as escapes (`\r`, `\u{1b}`), so a body can't send
  commands to the terminal.
- **Bytes, or JSON on one side only:** no diff, today's one line.
- **A long line** keeps its indent and its key, and a value over 200
  characters after them is cut to 200 (option A of the ticket's question
  after review round 6, 2026-12-24, mine (approved); before, the whole line
  was cut, and the first removed line paired with the first added one). At
  `--details-limit 0` nothing is cut.
  - The cut is around the point where the line parts from the one on the
    other side of the same run of changes that shares its longest start,
    indent and key counted, so a line of another key is never a match.
  - A line with no match, or one that parts early, is cut from its start.
    When two match equally well, both part at the same point.
  - A key over 200 characters is cut with its value, as one text (mine). So
    a line is at most its indent, 200 characters of key and 200 of value.
  - Text that isn't JSON has no indent or key: the whole line is the value.
  - The lines are matched and cut as masked, so a cut can shorten a mask and
    never shows part of a secret (mine).

### Masking

Today a value is turned into JSON text and then masked, so a secret holding
a `"` or `\` is escaped first and not caught (`mask.rs` says so). Longer
values and whole bodies make that worth closing. Each string, number and
key goes through the mask before it is written as JSON. A string is always
one line, so pretty-printing can't split a secret. This also applies to the
`a` and `b` of `--json`, which can only hide more than before.

The diff compares the real values and prints the masked ones. A token that
differs on the two sides prints as `-` and `+` lines that both read `●●●●●●`,
which says that it differs without saying what it is.

A secret that is itself JSON gets no matching of its own. It is masked only
where its exact text appears, like any other secret (you, 2026-12-24: "it
doesnt seem like much of a secret if its being returned in the response. just
go the simple route that matches existing functionality"). Where a report
prints an array or object whole, as compact JSON on one line, and that is the
secret's text, it is masked, also when a value in it is a secret of its own.
Where both sides have an object, `list` and `--json` give the values that
differ in it one by one, and `diff` prints its lines; none of those is the
secret's text. Review rounds 1 and 2 had masked the values in such a secret
one by one under their keys; that was taken out.

A key is masked before it goes into a path, where a `"` or `\` in it is
escaped (round 2, mine). Before, such a secret printed in the paths.

What stays open:

- A secret that is itself JSON is masked only where its exact text appears,
  so if a server sends it back as an object, any report that prints values
  can print the ones in it (you, D13a).
- Text that isn't JSON is masked whole before it is diffed, since a secret
  may span lines. If only the secrets differ, the report says
  `the bodies differ only in masked values`. If something else differs too,
  the difference in the secret isn't mentioned.
- Other data in the responses prints as it came, so it ends up in the
  scrollback or the `-o` file, and in larger amounts than before.

### On the terminal

- Removed lines are red and added ones green, `@@` and the side labels
  dim. The `-` and `+` carry the meaning, so nothing is lost with
  `NO_COLOR`, `--plain`, a pipe or `-o`, which have no colour.
- Lines under a row are printed whole and wrap, as today (compare spec
  C28). On a narrow terminal a wrapped line's rest starts at the left edge,
  without its `-` or `+`. Cutting at the width instead would lose text for
  good, since a printed row can't be redrawn.
- A row's lines print when the row is final, so many requests with `list`
  or `diff` scroll fast. For one request, `| less` works.

### Size and memory

Both bodies are dropped as soon as a request is compared, before anything
is printed. So the list or the diff is made there, in the same background
task, and only the lines to print are kept. Holding the bodies until the
end would cost their full size for every request.

While it runs, a diff needs about 40 bytes a line on each side beside the
parsed bodies: 80 MB a side for an 18 MB body. With `--jobs N` up to N
comparisons run at once, and the rest wait their turn (review round 1,
mine): before, nothing held them back, so with `--jobs 1` dozens of diffs
could run together, use the memory of all of them and push each other past
the 5 seconds. A waiting one holds its two bodies as they arrived, not
parsed. The sends don't wait for it: neither side is ever held back (C4 of
the compare spec, "id rather the requests just keep going", you), and
stopping them for memory is #347's, a separate task (a memory cap for held
responses).

To cut a long line, the other side of its run is written out and sorted
once, and each long line that is printed looks up its match there: a run of
n lines costs n log n, and nothing when none of its printed lines is long.
Two 20 MB bodies of 20,000 long lines that all differ took 0.14 s in a
release build at the default limit, the diff included, and 0.47 s at a limit
that prints them all. At `--details-limit 0` no line is matched.

With `--details-limit 0` every printed line is kept whole until the end of
the run, uncut values and all extra items included: for bodies that differ
everywhere, that is about both bodies' size a request.

### `suite -i`

- The Details row's `shown` and `hidden` become `summary` and `none`, with
  `list` and `diff` after them. Moving Compare to `shape` while the row is
  at `diff` moves it to `list`.
- `.postui/suite.toml` keeps `details = "list"`, left out at `summary`, as
  `speed` is kept. A typed `--details` wins over it. A word it doesn't know
  reads as `summary`.
- `diff` and `shape` don't go together, so when one is typed and the other is
  the last run's, the typed one stays (review round 5, mine): a typed
  `--details diff` starts Compare at `exact`, and a typed `--compare shape`
  starts Details at `list`. Both typed is D11's error. Both from the last
  run, which only a file edited by hand has, is `shape` and `list`.
- An old `brief = true` there is ignored, since unknown keys already are:
  the row starts at `summary`. Only development builds ever wrote it.
- `--details-limit` typed beside `-i` is used if the form ends at `list` or
  `diff`. It has no row and isn't remembered, like `--timeout`.
- The command printed over the run has `--details` when it isn't `summary`,
  and `--details-limit` when it isn't 100 and applies.

## 3. Design

**`postui-core`**

- `compare::compare` takes two more things: a `Detail` (`Summary`,
  `List { limit }`, `Diff { limit }`) and the mask, as a function on text.
  It returns the `Comparison` with the detail's lines beside it, each with a
  kind (`Head`, `Side`, `Same`, `Removed`, `Added`, `Note`) for the colours.
- `Found` gets its cap from the caller in place of `MAX_DIFFERENCES`: the
  larger of 100 and the list's limit, or none for 0, for the headers and
  for the body each. The JSON takes the first 100 and counts the rest, so
  its two numbers stay as they are.
- `Difference::Length` also carries the longer side's extra items: 3 for a
  list, all of them at limit 0, none otherwise. The JSON doesn't use them.
- New `jq/lines.rs`: a parsed body as sorted lines, the diff over them and
  its paths. jaq's types stay inside `jq`. The text diff uses the same
  grouping and cutting.
- New dependency: `similar` 3, default features, in `postui-core` only.

**`postui`**

- `CompareOpts`, `ComparePlan` and `CompareReport` hold `details` (and
  `CompareOpts` the limit) where they held `brief`. `Typed` gains
  `details`.
- `CompareResult::under` returns lines with kinds. The live view maps them
  to colours; the plain text joins them.
- `Details` is a small type with `parse` and `as_str`, like `Speed`.
- The parser, usage text, form row, `last.rs`, `rerun.rs` and
  `SuitePicks` follow.
- Removed: `--brief` and every `brief` field of the compare run.

**Docs:** the guide, README if it names the flag, the `[Unreleased]` entry
(rewritten, since `--brief` was never released), and the skill's
`reference.md`: its flag list, the `--brief` remark, and `--details list` in
"Working through compare failures" for a person. Agents keep `--json`. The
two earlier specs get a dated note pointing here.

## 4. Tests

| Rule | Test |
|---|---|
| D1, D2 | Parsing the four words, a wrong word, `--brief` unknown; today's `--brief` and default outputs pinned again under `none` and `summary` |
| D3 | The three outputs above, from the real binary against two test servers |
| D4 | Two named requests with `diff`, one matching: nothing under it |
| D5, D6 | 3000 differences at 100, 1000 and 0, with the counts left out; at 0 a long value, a long line and 20 extra items whole, and cut at 1000; the headers' own count; `--details-limit` with `summary` refused |
| D7 | `--json` at any `--details` and limit, 0 included, is the same, times aside |
| D8 | `--plain` and `-o` of a live run hold the same lines, with no colour |
| D9 | Status only (200 and 400); headers over the limit with a body that differs |
| D10 | `1` against `1.0`, key order, a repeated key, a skip path, a stream, an item added first and last; a property test that a body differs exactly when its diff has a changed line, for integers under 2^53 |
| The `@@` line | One path when the sides agree; both when they differ; a stream, a whole value added to it; an object and an array only one side has; text lines |
| A long line | A key only one side has, on either side; two long fields of one object; an item removed; an object added before the one that changed; text; 120 levels deep; no match; a key over 200 characters; a secret at either edge of the cut |
| D11, D14 | The error; the form's row when Compare moves to `shape` and back |
| D12 | A deadline already passed gives the list and the note |
| D13 | A secret with `"` and `\` in a value, a key and a number, in `list`, `diff` and `--json`; the same in a key in the paths, `shape`'s and the `@@` line's too; two secrets that differ; a secret over two lines of a text body |
| D13a | A JSON secret echoed whole, as a value, inside one and as an extra item, is masked in `list` and `--json`, also when a value in it is a secret too; `diff` prints its values |
| D13b | Three slow comparisons at `--jobs 1` take the time of three, and every send lands before the first is over |
| `-i` | `suite.toml` with `details`, with `brief = true`, with an unknown word; the printed command read back gives the same run |

Then a check of the real terminal through tmux: colours, a narrow terminal,
and a long diff scrolling past the rows still running.

Build order: the switch and its renames; `list`; `diff`; the form and
docs. Each step leaves the suite passing.

## 5. `mine` choices, for veto

Not named when the spec was approved:

1. The flag's name, `--details-limit` (D6). `--limit` alone reads as a limit
   on requests.
2. `--json` stays at 100 differences and 60 characters a value (D7).
3. Paths, not line numbers, on the `@@` line.
4. Text that isn't JSON is masked before it is diffed.
5. `--details-limit` without `list` or `diff` is an error (D6a).
6. At most `--jobs` comparisons at once, without holding the sends (D13b).
7. With `-i`, a typed `--details diff` starts Compare at `exact`, also when
   the last run was by `shape`.
8. In `diff`, a key over 200 characters is cut with its value.

Mine (approved), 2026-12-24, after going through them with the user:

- In `diff`, a long line keeps its indent and key, and is cut against the
  line that starts most like it (after review round 6).
- 0 lifts all three limits (D6), and the cuts at 200 characters and 3 extra
  items otherwise.
- `diff` with `shape` is an error (D11). A diff would mark every value
  `shape` ignores.
- Over 5 seconds, the diff gives way to the list, with no flag for the 5
  seconds (D12).
- No commas in the diff, and both paths on the `@@` line when they differ.
- Masking value by value, in `--json` too; masked secrets that differ show
  as `-` and `+` lines (D13).
- `-i` remembers Details and not the limit; an old `brief = true` in
  `suite.toml` is ignored.
- On a narrow terminal diff lines wrap, and are not cut.
