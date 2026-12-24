# Compare run: `--details` — Design

Task #370. Written 2026-12-24, before any code; waiting for approval.
Labels on decisions: **you** is the user's own words, **mine (approved)** a
proposal of mine the user accepted, **mine** a call of mine, listed in §5
for veto. Amends `2026-12-20-suite-compare-design.md` ("the compare spec")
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
| D5 | A limit for each request, 100 unless given: differences in `list`, printed diff lines (context too) in `diff`. What is left out is counted in a last line | the default and that it is adjustable: you; what it counts, and per request: mine (approved) |
| D6 | The limit's flag is `--details-limit N`; 0 is no limit. It needs `--details list` or `diff` typed, or `-i` | mine |
| D7 | `--json` ignores both flags and still holds at most 100 differences a request | mine |
| D8 | Every output of the text follows `--details`: the live view, `--plain`, a pipe, `-o` | mine |
| D9 | The status line, headers and skip errors come first in `diff` too, as `list` writes them. Headers have their own count of the limit | mine |
| D10 | `diff` compares what the verdict compared: skip paths removed, keys sorted, values equal as jq's `==` | sorting: you, "after sorting the json"; the rest: mine |
| D11 | `--details diff` with `--compare shape` is a usage error that names `list` | mine |
| D12 | A body whose diff takes over 5 seconds is printed as `list`, with a line saying so | mine |
| D13 | Secrets are masked value by value before JSON escaping, and never affect what counts as different | mine |
| D14 | `suite -i`'s Details row offers `none`, `summary`, `list`, `diff`; `diff` only while Compare is at `exact` | the row's values: mine (approved); leaving `diff` out at `shape`: mine |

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
        v1  …ber 12 if nobody answers the door, please"
        v2  …ber 12 if nobody answers the door, thanks"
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
- A value is shown on one line, cut to 200 characters. When both sides
  have a longer value, both are cut to the same window, which starts a
  little before the point where they part, with `…` at a cut end.
- An array longer on one side shows its first 3 extra items, then
  `… 17 more items`. The entry is still one difference, so the count agrees
  with the row's `7 fields`.
- With `shape`, the two lines hold the kinds (`string`, `number`).
- Text that isn't JSON shows the first line that differs from each side.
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
  has. In a stream it starts `value 2: `.
- **Text that isn't JSON** gets the same diff over its own lines, unsorted.
  A last newline on one side only shows as an added empty line. Control
  characters print as escapes (`\r`, `\u{1b}`), so a body can't send
  commands to the terminal.
- **Bytes, or JSON on one side only:** no diff, today's one line.
- **A line over 200 characters** is cut as `list` cuts a value. In a run of
  removed lines followed by added ones, the first pairs with the first, and
  so on.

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

What stays open:

- Text that isn't JSON is masked whole before it is diffed, since a secret
  may span lines. If only the secrets differ, the report says
  `the bodies differ only in masked values`. If something else differs too,
  the difference in the secret isn't mentioned.
- In a path, a key holding an escaped secret is masked as today.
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
parsed bodies: 80 MB a side for an 18 MB body. With `--jobs N` several can
run at once. With `--details-limit 0` all the printed lines are kept until
the end of the run. #347 (a memory cap for held responses) is separate.

### `suite -i`

- The Details row's `shown` and `hidden` become `summary` and `none`, with
  `list` and `diff` after them. Moving Compare to `shape` while the row is
  at `diff` moves it to `list`.
- `.postui/suite.toml` keeps `details = "list"`, left out at `summary`, as
  `speed` is kept. A typed `--details` wins over it. A word it doesn't know
  reads as `summary`.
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
  larger of 100 and the list's limit, or none for 0. The JSON takes the
  first 100 and counts the rest, so its two numbers stay as they are.
- `Difference::Length` also carries up to 3 extra items, and
  `Difference::Text` the two lines. The JSON doesn't use either.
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
| D5, D6 | 3000 differences at 100, 1000 and 0, with the counts left out; `--details-limit` with `summary` refused |
| D7 | `--json` at any `--details` and limit is the same, times aside |
| D8 | `--plain` and `-o` of a live run hold the same lines, with no colour |
| D9 | Status only (200 and 400); headers over the limit with a body that differs |
| D10 | `1` against `1.0`, key order, a repeated key, a skip path, a stream, an item added first and last; a property test that a body differs exactly when its diff has a changed line, for integers under 2^53 |
| D11, D14 | The error; the form's row when Compare moves to `shape` and back |
| D12 | A deadline already passed gives the list and the note |
| D13 | A secret with `"` and `\` in a value, a key and a number, in `list`, `diff` and `--json`; two secrets that differ; a secret over two lines of a text body |
| `-i` | `suite.toml` with `details`, with `brief = true`, with an unknown word; the printed command read back gives the same run |

Then a check of the real terminal through tmux: colours, a narrow terminal,
and a long diff scrolling past the rows still running.

Build order: the switch and its renames; `list`; `diff`; the form and
docs. Each step leaves the suite passing.

## 5. `mine` choices, for veto

1. The flag `--details-limit`, with 0 for no limit (D6). `--limit` alone
   reads as a limit on requests.
2. `--json` stays at 100 differences and 60 characters a value, but masks
   better (D7, D13).
3. `diff` with `shape` is an error (D11). A diff would mark every value
   `shape` ignores. The other choice, printing `list` without saying so,
   gives something that wasn't asked for.
4. Over 5 seconds, the diff gives way to the list (D12).
5. No commas in the diff, and paths in place of line numbers.
6. Values and lines are cut at 200 characters, and an array shows 3 extra
   items.
7. An old `brief = true` in `suite.toml` is ignored.
8. Text that isn't JSON is masked before it is diffed.
9. On a narrow terminal diff lines wrap, and are not cut.
