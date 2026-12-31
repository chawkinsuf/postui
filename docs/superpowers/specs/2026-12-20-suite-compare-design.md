# `postui suite` compare run — Design

Task #346. Written 2026-12-20 from a brainstorm with the user. Labels on
decisions: **you** is the user's own words, **mine (approved)** an option
I offered that the user picked, **mine** a call of mine they saw and did
not object to, or one made while writing this (those are listed in §17
for veto).

2026-12-24: what goes under a row is now `--details`' to say (task #370,
`2026-12-24-compare-details-design.md`). Secrets in a body's values are
masked before they are JSON, in the `--json` report too.

## 1. Intent

The user wants to run the same set of requests against two things at
once and see how they compare. Two cases (you):

- "a/b two things that might be runing in the same 'environment' but hit
  different endpoints so its modeled in postui with two environments.
  that would be a true desirect exact match on everything, or maybe we
  could some how define what should be an exact match."
- "a/b two really different things, where we would probably want to
  mostly compare reponse times and maybe response shape more than the
  exact data."

And how it should feel (you): "an option to send them in parallel …
and actually watch the requests come in from both envs like we can for
one suite running"; "two lines moving downwards independantly, each side
going as the requests complete"; "i want to be able to feel how much
faster one side is than the other."

### Goals

- A `postui suite` run with **two sides**. A side is an environment plus
  its selector picks and `--var` values, so the two sides may be two
  environments, or one environment with different picks or variables
  ("we should be able to pass the same environment with different
  selections", you).
- Both sides run at once, each as its own run down the list, each with
  its own `--jobs` limit.
- Each request shows both sides' status, time and checks, and whether
  the two responses **match**: `exact` (status, headers, body, minus a
  skip list) or `shape` (same fields and types, values ignored).
- A skip list, in the project file and in request files, says what an
  exact match leaves out.
- At a terminal, a live view with both columns filling in and a progress
  bar per side. Plain text and JSON for agents.

### Non-goals

- Judging times. They are shown, never compared ("show only", mine
  (approved)). Each side's own `max_ttfb_ms` / `max_elapsed_ms` checks
  still apply. *2026-12-20, #355:* times are now compared for display
  ("Add a comparison of response time to the suite compare", you), on
  each row and in the totals; they still never decide `match`, a pass or
  the exit status, so judging them stays a non-goal. The rules are in
  `2026-12-20-compare-response-time-design.md`.
- Sending each request several times, medians, or a "slower than"
  threshold. A later addition if wanted.
- One side's whole run followed by the other's ("lets start with always
  both at once", you).
- A jq filter both bodies pass through before comparing (reordered
  arrays, rounding). `[compare]` leaves room to add a `jq` key later.
- Showing or editing `[compare]` in the app. The app carries it unseen
  (§9); a tab for it is a later task.
- Comparing with `postui run`, more than two sides, or anything in the
  TUI.
- An option that passes a request when both sides fail alike (§7).

### Anti-goals

- Any change to an ordinary `postui suite` run: its flags, live view,
  plain text and JSON stay byte for byte as they are when no compare
  flag is given.
- More sends in flight on one side than `--jobs` allows ("make sure its
  3 thread for each environment so we dont get 6 requests at the same
  time on one", you).
- One side waiting on the other. Neither side's sends are ever held back
  because of where the other side is ("id rather the requests just keep
  going", you).
- A value from either side's secrets printed unmasked.

## 2. What exists today

- `cli/suite/mod.rs`, `suite()`: builds one `Session` (`run::session`:
  opens the project read-only, applies `--env`, `--select`, `--var`,
  builds the mask, the prepare context and the clients), lists the
  requests in sidebar order, and runs one loop. Preparing is inline and
  in order (it needs `&mut Session`); each send is its own task in a
  `JoinSet`, at most `--jobs` at once. The send task also evaluates the
  request's `[checks]` and then drops the body.
- A `Watch` hears `begin(plan)`, `started(index, url)`,
  `finished(index, result)` and ticks. `Live` (`live.rs`, `board.rs`,
  `paint.rs`) is the terminal view: rows above the first unfinished
  request are printed for good, the rest is a band redrawn in place, and
  `may_start` holds new requests back when the band would outgrow the
  screen. `Quiet` is the watch for plain text and JSON.
- `SuiteResult` holds a request's method, URL, status, `ttfb_ms`,
  `elapsed_ms`, size, error and checks; `passed()` is "sent, and its
  status and every check passed".
- `http::RawResponse` has the status, the response headers
  (`Vec<(String, String)>`) and the body bytes.
- `picker.rs` is the `-i` form: Environment, Space, a row per selector,
  At once.
- Selectors: a selector is `shared` (options in `variables.toml`, one
  saved pick for every environment) or per-environment (options in each
  `environments/<env>.toml`, a saved pick per environment). So a
  per-environment selector may have different options on each side.
- `[checks]` lives in the request file (`model::Checks`,
  `deny_unknown_fields`); the app carried it unseen through every save
  path before it got a tab (suite checks spec 2026-11-14, R10).
  `project.toml` (`project/meta.rs`, also `deny_unknown_fields`) holds
  project-wide settings such as `jq_limit_ms` and the default headers.
- `postui_core::jq` runs filters with a time limit (`jq_limit`);
  `JqDocument::parse` reads a JSON body, an NDJSON stream or an SSE
  stream as one or more values. `jq/shape.rs` already walks a document
  into a structure-only outline for the AI prompt.

## 3. Approaches

**How the skip list is written.** The user picked A ("keep A", mine
(approved)).

- **A. Plain lists — chosen.** `[compare]` with `skip_headers` and
  `skip` (body paths), in `project.toml` and in a request file, added
  together. Reads at a glance and is easy to give a tab later. It can't
  cope with the same items in a different order, or numbers that need
  rounding.
- B. A jq filter both bodies pass through before comparing. Handles
  reordering and rounding, but differences are then reported against the
  filtered output, a filter that errors on one side is one more way to
  fail, and a project filter and a request filter don't add together as
  two lists do.
- C. Both. The most to build and explain. B's `jq` key can be added to
  the same table later without changing what A wrote.

**What the live view shows when one side is more than a screen ahead.**
A line that has scrolled off the top of a terminal can't be changed, so
a row can't scroll away half-filled. The user picked 1 after watching a
throwaway animation of it ("ok lets see how the first option looks",
then "good"; mine (approved)).

- **1. The screen stays with the slower side, and a progress bar per
  side shows the race — chosen.** Rows print for good once both sides
  have landed, so scrollback is a complete record. Until the gap passes
  a screen, both columns move down independently.
- 2. A full-screen view while running that follows the faster side, with
  the whole list printed to the normal terminal at the end. A second
  kind of view to build, and the slower side goes out of sight.

**How the two sides run.** Two full runs at once, each with its own
queue and `--jobs` limit (you). Considered and dropped: sending the two
sides of each request as a pair (mine; the user's picture was two
independent runs), and one side's whole run then the other's (you).

## 4. The command line

```
postui suite [--env <env>] [--against <env>] [--compare exact|shape]
             [--select <sel>=<opt>]... [--select-a …]... [--select-b …]...
             [--var <name>=<value>]... [--var-a …]... [--var-b …]...
             [-j <n>] [-i] [--plain] [-o <file>] [--timeout <secs>]
             [--show-secrets] [--json] [-p <dir|name>] [--space <space>]
```

- **A compare run** is one given `--against` or `--compare` (mine).
  Side A's environment is `--env` (or the saved one, as today). Side B's
  is `--against`; without it, side B uses side A's environment.
  `--compare` without a value is not allowed; without the flag the
  strictness is `exact`.
- **`--select` and `--var` set both sides** (mine). A `--select` whose
  selector or option is missing on either side is the error it is today,
  and the message says which side.
- **`--select-a`, `--select-b`, `--var-a`, `--var-b` set one side**
  (mine; spelling mine). A selector or variable may be given once per
  side: `--select region=east --select-a region=west` is "given twice",
  as two `--select region=…` are today.
- A one-side flag without `--against` or `--compare` is a usage error
  naming those two flags.
- The two sides may come out identical (same environment, picks and
  variables). That is allowed: it shows which fields vary from one call
  to the next, which is what goes in the skip list.
- **`--jobs N`** is N in flight **per side** (you).
- `--space`, `--timeout`, `--show-secrets`, `--plain`, `--json`, `-o`
  and `-i` apply to the run as a whole. Which output a run gets is
  decided as today (live view spec §4).
- **Exit status:** 1 when any request failed (§7) or `-o` could not be
  written, 130 on Ctrl+C, else 0.

## 5. The two sides

- Each side has its own environment, selections, `--var` values, prepare
  context and mask, built the way one run's session is built today.
  Nothing is written to the project.
- **No requirement that picks be the same** (mine). Without flags each
  side starts from its own saved picks, as an ordinary run of that
  environment would: a shared selector has one saved pick, so both sides
  get it; a per-environment selector has a pick per environment.
- The list of requests is read once and is the same for both sides.
  *2026-12-21, task #366:* requests named on the command line narrow it, for
  both sides alike; the report, exit status and skip lists are a full run's.
  The rules are in `2026-10-28-cli-for-agents-design.md`, under
  `postui suite`.
- `check_vars` (a `--var` no request or variable file knows) runs for
  each side before anything is sent.
- **Side labels.** Where output names a side, it uses the environments'
  display names when the two environments differ, else `A` and `B`
  (mine).
- **Every string printed goes through both sides' masks** (mine): a
  difference line can hold values from either body.

## 6. The run

- Each side works down the list in sidebar order with at most `--jobs`
  of its sends in flight, exactly as one run does today, and
  independently of the other side: a side starts its next request as
  soon as it has room. The live view never holds a side back (§11).
- A request that can't be read is both sides' result at once. A request
  one side can't prepare (a variable with no value there) or can't send
  is that side's result; the other side still sends it.
- *2026-12-20, review round 1 (mine):* each side reads a request's file
  when it comes to it, so the file can change between the two reads. A
  file that can't be read is both sides' result only when the other side
  hasn't read it yet, and the other side then doesn't read it. Once the
  other side has read it, the read that failed is only its own side's
  result, and the request has no comparison.
- Each side's result is what an ordinary run would give: status, times,
  size, error, and its `[checks]`.
- **When both sides of a request have a response, the two are
  compared** (§8). The comparison runs off the async loop, as checks do.
  A side with no response (not sent, send error) means no comparison.
- **Cost, accepted (mine):** a response's headers and body are kept
  until the other side's response for that request lands, so a side that
  is far ahead holds that many bodies in memory. No cap in this version;
  #347 is the later task for one ("a memory cap to pause requests if its
  hit", you).
- Ctrl+C: nothing more starts on either side, sends in flight are
  dropped, a request without both sides finished is skipped, exit 130,
  as today.
- The run's `elapsed_ms` is its wall-clock time.

## 7. What passes

| Both sides passed their checks | Comparison | The request |
|---|---|---|
| yes | match | **passes** |
| yes | differs | fails |
| no (either side) | match, differs, or none | fails |

- "a request should only be a 'match' if both sides actually passed
  their checks. meaning if both sides failed with the exact same thing,
  we shouldt then count that as a pass" (you). The comparison is still
  worked out and shown when both sides got a response, so a row can read
  `✗ 404 │ ✗ 404  match` and fail.
- "i suppose maybe that choice could be an option" (you). Left out
  (mine): a request that is meant to fail can say so with
  `status = 404` in its `[checks]`, and then both sides pass.
- A side "passed its checks" by today's rule: it was sent, and its
  status and every check passed.
- **Per-side time totals** at the end "should only include requests
  where the request passed its checks on both sides" (you): for each
  side, the sum of its `elapsed_ms` over those requests, whether or not
  they matched.

## 8. What is compared

Times are not part of a comparison. (*2026-12-20, #355:* this read "Times
are never compared". They are now compared for display, §11 and §12, and
take no part in `match`.)

*2026-12-21, task #364:* when the two status codes start with a different
digit (200 and 400, 404 and 500), the comparison stops at the status, in
`exact` and `shape` alike: neither the headers nor the body is compared, and
no skip path is read. Codes with the same first digit (200 and 201, 400 and
422) are compared in full, as below. The task asked: "Does it make sense to
compare the response body when the status code is different? It seems like it
would add noise, especially in non-brief mode." (you). Where it stops, that the
headers stop too, and that `--json` follows: mine (approved), 1: A, 2: A,
3: A. Not picked: stopping whenever the codes differ at all, or never;
stopping the body only; a JSON that still lists everything. What it costs:

- 404 and 500 error bodies are not compared, and a header that hints at the
  cause (`www-authenticate` on a 401) is not mentioned.
- What else differs on such a request is in no output, the JSON included.
- A skip path that doesn't compile (§8.3) is not reported on such a request;
  the status fails it already, and `postui check` still reports the path.

`match`, what passes (§7), the totals and the exit status are as they would
be without this: a different status differs either way.

### 8.1 `exact`

- **Status:** the two codes are equal.
- **Headers:** every response header, minus the skip list ("all of them
  minus a skip list", mine (approved)). Names compare without case;
  values compare as the strings shown. A header sent more than once
  compares as its list of values in order. The skip list is `date`,
  `age` and `content-length` (built in), plus `skip_headers` from
  `project.toml` and from the request file. (`content-length`: mine. The
  body comparison covers it, and a skipped body path would otherwise
  make it differ.)
  *2026-12-20, post-merge review round 1 (mine):* values compare as the
  bytes that arrived, as a body that isn't UTF-8 does (R14); the strings
  shown are lossy, so two different non-UTF-8 values would both show
  U+FFFD and match. `shape`'s media type is compared the same way. A
  difference line still shows the lossy text.
- **Body:**
  - Both bodies read as JSON (`JqDocument::parse`, so NDJSON and SSE
    streams count, as a sequence of values): the skip paths are removed
    from every value on both sides, then the values must be equal as
    JSON values. Key order and whitespace are not compared; numbers
    compare as jq's `==` does; array order and length are (mine). A
    stream must have the same number of values, compared in order.
  - **An SSE body is compared by its events' JSON data only** (mine,
    from the builder check): that is what `JqDocument::parse` keeps.
    Event names, ids, comments and events whose data isn't JSON
    (`[DONE]`) are not compared, so two streams that differ only there
    match. A known limit, named in the guide; no second comparison path
    for SSE in this version.
  - Neither reads as JSON: the bytes are equal.
  - One reads as JSON and the other doesn't: differs.
  - Skip paths apply only to JSON bodies.

### 8.2 `shape`

- **Status:** equal (mine).
- **Headers:** only `content-type`, and only its media type
  (`application/json`), not its parameters (mine).
- **Body:** both read as JSON: after removing the skip paths, the two
  have the same shape. Otherwise nothing more is compared (mine).
- **Shape** is loose about nulls and gaps (mine (approved), from the
  builder check; "more like a javascript == instead of ===", you). Two
  services with different data should match unless their structure
  differs, and a null is data.
  - An array is the merged shape of its items: its length is not
    compared, and an empty array matches any array. A stream's values
    merge as an array's items do.
  - At each position a side has the set of kinds seen there across the
    merged items: boolean, number, string, object, array. Null is not a
    kind.
  - **Kinds:** a position where either side saw only nulls matches
    whatever the other side has. Otherwise the two sets of kinds must be
    equal: a string against a number differs, and so does "always a
    string" against "a string in some items, a number in others".
  - **Keys:** an object's keys are every key seen in any of the merged
    items, so a key that some items lack still counts as present. A key
    one side has and the other never has differs.
  - Objects and arrays seen on both sides are compared inside in the
    same way.

### 8.3 Skip paths

- A `skip` entry is a jq path expression such as `.timestamp` or
  `.items[].id`, removed from a value as jq's `del` removes it, by the
  jq engine. No new path language.
- An entry that finds nothing in a body, or that jq can't apply to that
  body (`.items[]` where there is no `items`, or it is a string),
  removes nothing from it and is no error (mine). Before building this,
  probe how jaq's `del` behaves on such paths; the rule is the
  requirement, the jq spelling that gets it is the builder's.
- Each removal is bound by the project's jq limit (`jq_limit`). One that
  is stopped at the limit fails the comparison with a line saying so.
- An entry that doesn't compile is not a read error (as a `[checks]` jq
  filter that doesn't compile is not, suite checks R5): `postui check`
  reports it, and in a compare run the request's comparison fails with a
  line naming the entry (mine).

## 9. `[compare]` in the files

```toml
[compare]
skip_headers = ["x-request-id", "etag"]
skip = ['.timestamp', '.items[].id']
```

- The table may sit in `project.toml`, for every request, and in a
  request file, for that request. The two add together (mine
  (approved), approach A).
- Both keys are optional lists of strings. Any other key, or a value
  that isn't a list of strings, refuses the read, as the rest of both
  files does. Entries are trimmed; one listed twice reads once.
- An ordinary run never looks at it.
- **The app carries it unseen** (mine (approved)): every path that
  writes a request file or `project.toml` keeps the table as read
  (save, rename, move, duplicate, undo and redo, the project settings
  screen's whole-file write, `postui edit`'s paths). The suite checks
  spec's R10 and its tests are the pattern.
- **Cost, accepted (mine (approved)):** postui 0.5.1 and older can't
  read a request file or a `project.toml` that has the table (unknown
  keys are refused).

## 10. Saying what differs

"ideally we can say something about what differs" (you). The lines
(mine), each a single line, values masked and clipped as a failed
check's are:

| Difference | Line |
|---|---|
| Status, the same first digit | `status differs: 201 vs 200` |
| Status, a different first digit (#364) | `status differs: 404 vs 204, headers and body not compared` |
| A header's value | `header cache-control differs: no-store vs max-age=60` |
| A header on one side | `header etag only on v1` |
| JSON value, `exact` | `body differs at .items[3].email (and 4 more)` |
| A key on one side | `body differs at .total: only on v2` |
| Array length, `exact` | `body differs at .items: 5 items vs 7` |
| Shape, kinds | `shape differs at .items[].id: string vs number` |
| Shape, a key on one side | `shape differs at .items[].email: only on v1` |
| Text that isn't JSON | `body differs from line 12` |
| Other bytes | `body differs (1.2 KB vs 1.3 KB)` |
| JSON on one side only | `body differs: JSON on v1, not on v2` |
| A skip entry | `compare: skip '.x[' doesn't compile: <jq's message>` |

- Under a row: the status line if any, the first header line with
  `(and N more)` when there are more, and the first body line with its
  count. The JSON report carries the list (§12).
- Side names in these lines are the side labels (§5).
- *2026-12-20, task #353:* a row that differs also says how much, after
  `differs`: `status, 1 header, 5 fields`, the counts being these lines'
  (mine (approved): on every compare run). And `--brief` prints the rows
  without the lines under them (you: "an option to just keep the simple
  table as the output"). The rules are in
  `2026-12-20-compare-table-only-design.md`.
- *2026-12-21, task #364:* a row whose status codes start with a different
  digit reads `differs  status`, with the status line alone for what differs
  (§8); a side's failed checks and send error still show. The line's
  `, headers and body not compared` keeps a bare `status` from reading as
  "the rest matched" (mine). It is the JSON entry's `line` too.

## 11. The live view

```
postui suite  env v1 ↔ v2  space all  compare exact  · 40 requests · 3 at a time each side

main
  accounts/
    ✓ GET    Get user      ✓ 200  120 ms │ ✓ 200  131 ms  match
    ✗ GET    List users    ✓ 200   80 ms │ ✓ 200  310 ms  differs
        body differs at .items[3].email (and 4 more)
    ✗ DELETE Remove user   ✗ 404   35 ms │ ✗ 404   40 ms  match
        v1: check failed: status 404, expected 200
        v2: check failed: status 404, expected 200
    ✗ GET    Stats         ✓ 200   90 ms │ ! no response
        v2: connection refused
    ⠹ PUT    Update user   ✓ 200  0.2 s  │ ⠹      2.1 s
    · GET    Search        ✓ 200   60 ms │ ·
    … 31 more

 v1  ██████████████░░░░░░  34 of 40 ·   4.9 s
 v2  ███████░░░░░░░░░░░░░  17 of 40 ·   4.9 s
```

- **Header line:** as today's, with `env <A> ↔ <B>` (one name when both
  sides use the same environment), `compare exact|shape`, and
  `N at a time each side` (or `one at a time each side`). After the
  space it names every selector whose pick differs between the sides
  with both options (`region east ↔ west`), every variable given by a
  one-side flag by name only, and, as today, a pick both sides share
  that differs from the saved one (mine).
- *2026-12-20, #354* (you: "Can we add a header to the columns when the
  suite compare is running so it's more clear which side is which
  settings."; the form below: mine, reshaped after review round 3 by the
  user's answer, quoted where it applies and whole at the end of this
  block). **A column header** heads the rows still going: one line for
  each thing that differs between the sides, its name on the left, side
  A's value over side A's cells, `│`, side B's value over side B's.
  (Since #358 it is no longer at the head of the band, and since #361 its
  `│` is over the rows' with side A's value right-aligned up to it: the
  last block of this section.)

  ```
  postui suite  env v1 ↔ v2  space all  region east ↔ west  var model  compare exact · 40 requests · 3 at a time each side

  main
    accounts/
      ✓ GET    Get user  ✓ 200  120 ms  │ ✓ 200  131 ms   match
                    env  v1             │ v2
                 region  east           │ west
              var model  set            │ –
    ⠹ GET    Health      ✓ 200   80 ms  │ ⠹       2.1 s
    · GET    Search      ·              │ ·
    … 37 more

   v1  █░░░░░░░░░░░░░░░░░░░   2 of 40 ·   0.4 s
   v2  █░░░░░░░░░░░░░░░░░░░   1 of 40 ·   0.4 s
  ```

  - **Its lines,** in this order. The side labels (§5), in bold: an `env`
    line when the labels are the environments' names; a `side` line with
    `A` and `B` when they are not, followed by an `env` line if the two
    environments still differ. Then a line for each selector whose pick
    differs, named by the selector, with each side's option (`(none)`
    where a side has no pick). Then a line for each variable a one-side
    flag gave, named `var <name>`: `set` under a side that was given it,
    `–` under one that wasn't. The value is not printed, as before.
  - **At most five lines** (you: "Let's just set a limit for how many
    rows we show as a table header. Maybe 3 or 5?"; five, and what shows
    past it: mine). When more than five things would be listed, the
    first four are, and a fifth line says `… N more` for the rest. The
    header line has them all.
  - **The header line is as it was** before #354, the bullet above (you:
    "leave the full header at the top even if it might repeat something
    in the table headers"): `env <A> ↔ <B>`, every pick that differs with
    both options and every one-side variable by name are on it in full,
    so what the column header clips or leaves out past its five lines is
    still on screen. Each is then said twice.
  - *Review round 1 (mine):* whether the sides use one environment is
    the environments' own (their slugs), not their display names. Two
    environments given one display name in `project.toml` are two sides:
    the header line reads `env Prod ↔ Prod`, and the column header's
    `env` line shows the name under each side. Their labels are both
    that name, as before (§5).
  - **Both sides' cells start in one column on every row,** whatever
    folder the request is in and whatever its method: a row's name is
    padded out to where the widest row's ends, a row's indent, method and
    name counted together. Before, each level of nesting pushed a row's
    cells two columns right, and no header could stand over them. Only
    the compare view changes; an ordinary run's rows are as they were
    (C24). *Review round 1 (mine):* the method counts too. `OPTIONS` is a
    column wider than the six a method is padded to, so its name starts a
    column later, as in an ordinary run, and its cells no longer do.
  - **Where it is** (you: "then we don't have to worry about them
    scrolling off"; the reading and the form: mine). The column header is
    the head of the band in every run: redrawn with it, right above the
    rows still going, whatever the list's height and whatever has been
    printed under earlier rows. A row printed for good goes above it, its
    cells in the same columns. It is never printed above the list, so it
    is never on screen twice and nothing has to decide whether a printed
    copy has scrolled away. **At the finish it stays where it was:**
    printed once, for good, under the last rows and over the blank line
    and the totals, cut to the terminal's width.

    ```
      ✓ GET    Request 14  ✓ 200   52 ms  │ ✓ 200  502 ms   match
      ✓ GET    Request 15  ✓ 200   51 ms  │ ✓ 200  502 ms   match
                      env  v1             │ v2

      FAIL   16 requests · 10 passed · 6 failed · 8.0 s
            v1 0.83 s · v2 8.03 s  (16 requests that passed their checks on both sides)
    ```

    The cost of this form: the finished table has its column header
    under it, not over it. Over it would take the copy above the list
    back, and with it the rule for when the band has one. Dropping it at
    the finish instead would leave a quick run's header on screen for a
    fraction of a second and the finished table with none.
    (Replaced by #358, the last block of this section: this form was
    mine, and the user had not approved it.)
  - **A short terminal** (you: "If someone has a 5 row terminal, let them
    scroll off."). The column header takes the lines the terminal has
    past the ones the band keeps: a row, `… N more`, the blank line and
    the two bars. A terminal of six rows or fewer shows none of it, and a
    slightly taller one its first lines. Nothing else is done for it.
  - **A run with no request** has no cells to head and no column header.
  - **Widths,** in display columns (you: "For the length of names, just
    use an ellipsis if it's too long."). Side A's value is clipped to its
    cell's 14 columns and the name to the room left of the cells, each
    ending in `…`. Side B's value comes last, so it can run on; it is
    clipped to the terminal's width. (Replaced by #358, H7 of the last
    block of this section, you: "why are we looking at the table columns
    widths at all?": a value has the room on its side of the `│`, not its
    cell's.) A
    column header line never wraps. On
    a terminal narrower than the rows, a band row's name is clipped as
    before, so there the rows no longer stand under the header. (Replaced
    by #356, the task #356 bullet of this section: the rows line up under the
    header at every width.)
  - *What review rounds 1 to 3 found, and what was taken out* (#354,
    2026-12-20). The first form printed the column header once above the
    list, drew a second copy at the head of the band only when the list
    was taller than the terminal, and moved `env <A> ↔ <B>`, the
    differing picks and the one-side variables off the header line so
    nothing was said twice. Round 1: an `OPTIONS` row's cells stood a
    column right of the header (fixed: the lead counts the method).
    Round 3: the printed header scrolled away mid-run when rows had
    lines under them, because the rule counted the list only; names and
    side A's value were clipped with their full text no longer anywhere
    on screen; a run with no request got `si…  A │ B`; a header of 17 or
    more lines crowded out the rows (dismissed). The user's answer, in
    full: "Let's just set a limit for how many rows we show as a table
    header. Maybe 3 or 5? then we don't have to worry about them
    scrolling off. If someone has a 5 row terminal, let them scroll off.
    For the length of names, just use an ellipsis if it's too long. And
    leave the full header at the top even if it might repeat something
    in the table headers." Taken out: the copy printed above the list,
    the rule for when the band has one, the all-or-nothing check for a
    short terminal, and the shortened header line.
- **A row:** the request's icon, method and name as today, then side
  A's cell, `│`, side B's cell, then `match` (green) or `differs` (red)
  once both sides have a response. No URL (mine: there are two).
- **A side's cell** ("we probably need to indicate if either side
  failed its checks as well as the match status", you): `·` waiting; a
  spinner and the running time in flight; `✓` or `✗` for that side's
  checks, then its status and time, colored as today (the time red when
  `max_elapsed_ms` failed); a label for how it ended when it has no
  response, with the reason under the row.
- *2026-12-21, task #365* (you: "what does "! not sent" mean? it seems to
  come up when a request is taking a while, but it sure seems like it was
  sent"). **A side with no response** used to read `! not sent` whatever
  the cause. It now says how it ended:

  | Label | When | From |
  |---|---|---|
  | `! timeout` | nothing arrived for as long as `--timeout` allows | the word: you, "so it should say "! timeout"?"; what it covers: mine (approved) |
  | `! no response` | the connection was refused or dropped | mine (approved) |
  | `! redirect` | the server answered with a redirect that can't be followed: too many, or to a URL the client can't send to | mine |
  | `! not sent` | the request never went out: a variable with no value, a URL or header that can't be sent | mine (approved) |

  A response that starts and then stalls partway through its body is
  `! timeout`, and one whose connection drops partway is `! no response`:
  such a side has no whole response to show or compare (mine). A failed
  host lookup or TLS handshake and a reply that isn't HTTP are
  `! no response` too (mine). A redirect gets its own label because the
  server did answer, and with `--brief` the label is all there is. The kind
  comes from the send itself (`http::SendError`), not from the error's
  text. `--plain` and `-o` keep `error` with the reason under it, and the
  JSON has no new key (mine).
- **The row's icon:** `·` until either side starts, a spinner until
  both sides have landed, then `✓` when the request passes (§7), else
  `✗`. A broken request file is one `!` row with its error, as today.
- **Under a final row,** in this order: each side's send error or
  failed checks, prefixed with the side label, then the difference lines
  (§10).
- **What is final** (mine (approved), approach 1): a row is printed for
  good once both sides have landed, and so is every line above the first
  request either side hasn't finished. The band is from there down. It
  is never taller than the screen: rows that don't fit are left out and
  `… N more` stands for them, whatever state they are in. A row the
  faster side finished below the band shows already filled when the band
  reaches it.
- **No throttle.** The compare view never asks a side to wait.
- **The bars** (mine (approved), from the animation): one line per side
  under the band: the side label, a bar of its finished requests,
  `N of M`, and that side's wall-clock time so far, which stops and
  reads `done` when the side finishes.
- **The finish:**

  ```
   FAIL   40 requests · 32 passed · 8 failed · 14.7 s
          v1 14.29 s · v2 36.15 s  (36 requests that passed their checks on both sides)
  ```

  The badge and first line as today (wall-clock time). The second line
  is the per-side totals of §7. Then `written to <file>` and the
  warnings, as today. (Replaced by #363, the last block of this section:
  the per-side totals are a row of the table, over the badge's line.)
- *2026-12-20, #355* (where: mine (approved), 1: A; both forms and the
  option: you, "A and B, an option for either or both or none i guess";
  `equal` only when exactly equal: you, "why not just always show x times
  slower / fast. if its exactly equal, it could say so."; the default
  `factor`: mine (approved)). **A time column** after side B's cell,
  before `match` / `differs`, says how side B's time compares with side
  A's: a factor (`2.89× slower`), a difference (`+231 ms`), both, or
  none, by `--speed` (default `factor`). It is blank, its width kept, on a
  row where a side failed its checks, and is not drawn on a row with
  nothing after its cells. **A third finish line** gives side B against
  side A over the per-side sums and the counts:
  `v2 1.40× slower than v1 overall · slower on 4 requests · faster on 2 · equal on 1`.
  (Replaced by #363's total row, the last block of this section.)
  No colour on either (*since 2026-12-21, task #362*, the column's
  numbers are green when side B is faster and red when it is slower: you,
  "oh the number can be green and red for faster and slower"). The rules,
  widths and costs are in `2026-12-20-compare-response-time-design.md`.
- Ctrl+C, `NO_COLOR`, the hidden cursor, clipping a band row to the
  width and wrapping a final row's lines: as the ordinary live view.
  (Since #356 a final row is fitted as a band row is, and only the lines
  under it wrap; the task #356 bullet of this section.)
- *2026-12-20, task #353* (`2026-12-20-compare-table-only-design.md`):
  a row that differs reads `differs  1 header, 5 fields`, the
  description last on the row and the first thing a row too wide gives
  up. With `--brief` nothing is printed under a final row, a final row
  is one line, not wrapped, and on a terminal too narrow the name column
  narrows for every row alike so the columns still line up: "it should
  keep the table format. anything that would break that format should be
  excluded." (you).
- *2026-12-20, task #356* (the pick: mine (approved), asked in chat, the
  user's option "Same as --brief"; the user's own words, on #353,
  comment 1580: "i think of how the duckdb client always makes the table
  fit and just leaves out info if it has to. we can put a warning or
  something like, note some columns are hidden for width. honestly, i
  might want that even without —brief." (you)). **A narrow terminal,
  with `--brief` or without:** every compare run's rows are laid out as
  #353's T11 lays out `--brief`'s (`paint::Layout::fit`), in the band and
  printed for good alike. On a terminal too narrow for the rows, the
  description gives way first, ending in `…`; then the names narrow,
  every row's alike, to 12 columns of name past the widest indent and
  method; then the time column is left out; then the names narrow to the
  widest indent and method; then side B's cells and then side A's are left out,
  the names taking back the room; and the column header ends in
  `hidden for width: …`. Each row is one line, its cells under the
  column header's at every width. (Since #358 the column header keeps
  both values; its `│` (#361) and its note follow the rows' layout: H7.) Before, a band row's name was cut by
  itself, so the `│` drifted from row to row, and a final row wrapped.
  - **What it costs:** a row printed for good is cut, not wrapped, so the
    time column, the description, a long name or side B's cells left out
    on a narrow terminal stay out of the scrollback, as with `--brief`.
    The plain text, `-o`'s file and the JSON have the whole row.
  - **A broken file's message** (mine, review round 1): its row ends in
    `…` when the message's first line doesn't fit, and then the whole
    message goes under the row, its first line too, so it is printed whole
    somewhere. A row it fits shows the first line, and only the lines
    after it go under. With `--brief` nothing goes under (T11).
  - **The lines under a row** (mine): they are printed whole and wrap, as
    before. They are text, not columns, and are where what a narrow row
    left out of its description is said in full.
  - **The order** (mine): the same as `--brief`'s, one rule for both.
    *Amended 2026-12-20, #356 review round 2* (mine (approved), asked in
    chat, the user's option "Names shrink first"): the time column used
    to go before any name was shortened, so on an ordinary 80-column
    terminal every row lost `2.89× slower` once names were about 15
    characters or more, rows printed for good included, where before
    #356 those had kept it. Now the names shrink first, to 12 columns of
    name past the floor (`paint::NAME_MIN`), and the time column goes
    only then, its room going back to the names; the order above. The
    note names only whole columns, as before. The cost, accepted: long
    names are cut on an 80-column terminal more often.
  - **The header line and the totals** (since #363 the badge's line; the
    total row follows the rows' layout) still wrap on a narrow terminal
    (mine): the header line has in full what the column header clips
    (#354, "leave the full header at the top"), and fitting either is not
    what the user picked.
  - Removed: #355's separate band rule for the time column
    (`paint::band_speed`), and the name a row too wide shortened by
    itself.
- *2026-12-21, task #358.* The user, in full: "I don't like how the
  headers move with the requests as both sides complete. One, they are a
  little hard to see. Two, it makes the spacing weird because the left
  side gets a tiny bit of text that fits into the response column while
  the right side pushes the differs column way out showing all its text.
  Just put a header at the top of the table. I'm not sure how it ended up
  in the middle f the rows but I don't think I approved that. I assume it
  was done because the header could get pushed off the top of the
  screen. But in that case just write a new header line or something
  that sticks. And put some space around it so you can actually see it
  in the middle of the rows." (you). They are right: the column header at
  the head of the band was mine (#354's "Where it is" bullet above, item
  16 of §18), my reading of "then we don't have to worry about them
  scrolling off". It is reversed here.

  ```
  postui suite  env v1 ↔ v2  space all  compare exact · 40 requests · 3 at a time each side

    env                              v1 │ v2
  main
    ✓ GET    Request 01  ✓ 200   52 ms  │ ✓ 200  502 ms  9.65× slower   match
    …
    ✓ GET    Request 14  ✓ 200   52 ms  │ ✓ 200  502 ms  9.65× slower   match

    env                              v1 │ v2

    ⠹ GET    Request 15  ✓ 200   51 ms  │ ⠹      0.3 s
    · GET    Request 16  ·              │ ·
    … 24 more

   v1  ████████████░░░░░░░░  24 of 40 ·   1.2 s
   v2  ███████░░░░░░░░░░░░░  14 of 40 ·   1.2 s
  ```

  | # | Rule | From |
  |---|---|---|
  | H1 | The column header is printed once, for good, at the top of the table: under the header line and its blank line, over the list's first line. A run with no request has none, as before | you: "Just put a header at the top of the table" |
  | H2 | While that header is on screen the band has no column header: the rows still going are right under the rows printed for good. Except where H4 can't tell whether it is still on screen: then the copy comes early | you: "I don't like how the headers move with the requests"; the exception: mine (review round 4) |
  | H3 | Once it has scrolled off the screen, a copy heads the band for the rest of the run, with a blank line above it and one below | you: "just write a new header line or something that sticks. And put some space around it so you can actually see it in the middle of the rows"; the copy being the whole column header, one blank line each side: mine |
  | H4 | Off the screen means it may be off: the screen rows from the top header's first line down, through the lines printed for good and the band about to be drawn, could be more than the terminal's rows less the cursor's line; or the terminal is narrower than a width lines were printed at. A line fitted to the width (a row, a column header line, a band line) is one row. A line under a row that wraps counts the most rows it could take at the width it was printed at: an ASCII character a column, any other two. Once off, it stays off: what scrolled away does not come back when the band shrinks. The count errs early: the copy can come while the top header is still on the screen (review round 4, the dated note under this table). A terminal made wider brings the copy too, for the rest of the run, when that moves the rows' `│` (#361, H7) | mine |
  | H5 | A short terminal: the copy's two blank lines give way together first, then its lines from the last, on the lines the band has past a row, `… N more`, its blank line and the bars (#354's rule) | mine |
  | H6 | At the finish the copy goes with the band. Nothing is printed under the rows: the blank line and the totals follow them | mine, from "Just put a header at the top of the table" |
  | H7 | The column header's `│` is in the screen column of the `│` in the table rows drawn with it, on every line of the header at the top and of the copy. Side A's value is right-aligned up to it, side B's left-aligned after it, and the lines' names are a left-aligned column at the far left, starting in column 2. The bar's place comes from the rows' layout. A value is not held to its cell: side A's has all the room left of the bar but its own line's name, side B's all the terminal has right of it. The room left of the bar follows the request names as the rows show them. Where a line's name and side A's value need more, the rows' cells and the bar move right together by what is needed, at most ten columns and only into spare width (with `--brief` a description's room is not spare; without, it is); the blank columns go between the request name and side A's cell, which keeps its gap to the bar. The header changes nothing else in the table's layout: no column is hidden, no request name shortened. Only where a side's room is still too little is anything cut, each line by itself: left of the bar the name first, down to a third of the room, at its end, then the value. A value, side A's or side B's, is cut with one `…` in its middle, its start and end kept. Over rows with no `│` (side B's cells hidden for width) the lines have the same form, cut the same way, around one bar of their own. Both sides' values show whatever columns the rows leave out; the `hidden for width` note still says which. The five-line cap and `… N more`, in the names' column, stay | you (#361): "clearly the \| in the header should be aligned with the \| in the table", "the left column should be right aligned and the right column should be left aligned", "but before you align then, the \| has to be lined up", and the names "like a label column", "to the left"; the move: you (#361), "maybe we could move the center line over just a bit too if there is room", and the cell "should probably stay right aligned if it moves"; ten columns and what counts as spare: mine; the cut in the middle: mine (approved), #361, "A"; you (#358): "there is no reason to take the columns into account at all for size or pushing anything", "just make the header rows full width" (reversed by #361 for the one bounded move); column 2, what is cut first, the form over rows with no `│` and the place of `… N more`: mine. Was: laid out on its own terms, the bar where its own values put it (mine, reversed by #361), and before that side B's value cut to its cell (mine, reversed by #358) |
  | H8 | The plain text and the JSON are unchanged: the plain text's label line was already over its rows, and nothing in it scrolls | mine |

  - *2026-12-21, #358, the answer to review block 1* (comment 1590 asked
    where a cut value's `…` should go). The user, in chat, in full: "cutting
    both sides at 14 columns? why would you do that? the problem was the
    left side was not showing enough characters. this is on a line all of
    its own, why are we looking at the table columns widths at all?" and
    then "well they were both problems. you could barely see any of the
    text on the left side and the right side pushed the columns out. but
    there is no reason to take the columns into account at all for size or
    pushing anything. just make the header rows full width" (you). So H7
    is rewritten above. The H7 it replaces, side B's value cut to its
    cell's 14 columns, was mine and is reversed. So is the cut of side A's
    value and the name to the cells, from #354 (the "Widths" bullet of
    that block: my reading of "just use an ellipsis"): the user's
    ellipsis was for a value too long for the screen, not for the table's
    cells. Options 1A to 1C of comment 1590 are dropped. The table's
    layout (`paint::Layout::fit`, #356's give-way order) is sized from the
    rows alone, as it was; the column header never took part in it. (Since
    #361 it can move the rows' cells a few columns right into spare width:
    the next paragraph.)

    (The sample that stood here had the header's `│` where its own values
    put it. #361, the next paragraph, has the layout as it is.)

  - *2026-12-21, task #361: the header's `│` lines up with the rows'.*
    #358's first H7 read "just make the header rows full width" as a
    header that ignores the rows altogether, so its `│` stood wherever its
    own values put it. The user, in chat: "lol you still missed the mark
    with the last header update. while i said dont worry about the column
    sizes or shift columns, clearly the | in the header should be aligned
    with the | in the table"; then "the left column should be right
    aligned and the right column should be left aligned"; "but before you
    align then, the | has to be lined up"; and on the names, a "label
    column", "to the left" (you). H7 is rewritten above. What #358 asked
    for holds, but for the one bounded move below: the header never hides,
    widens or narrows the table's columns, and no value is cut to its
    cell's 14 columns.

    ```
    postui suite  env staging-eu-west-blue ↔ staging-eu-west-green  space all  region east ↔ west  compare exact · 40 requests · 3 at a time each side

      env            staging-eu-west-blue │ staging-eu-west-green
      region                         east │ west
    main
      ✓ GET    Request 01  ✓ 200   52 ms  │ ✓ 200  502 ms  9.65× slower   match
    ```

    - **The room left of the bar** (mine) is what the names' indent of two
      columns and a gap of at least two leave. Each line shares it out by
      itself: a long name on one line takes nothing from a long value on
      another. A line's own name and value that don't both fit there: the
      name is cut first, but keeps a third of the room, then the value.
      The header line has both in full.
    - **A side A value too long for that room** (2026-12-21). With requests
      one level deep named like `req-00`, the `env` line leaves side A 26
      columns, two short of `customer-portal-staging-blue`, on a terminal
      of any width. Review rounds 2 and 3 raised it, and comment 1604 asked
      whether to cut the middle (A), cut the end (B) or give the label a
      line of its own (C). The user, in chat, in full: "A. maybe we could
      move the center line over just a bit too if there is room". The cut
      in the middle is mine (approved); moving the line is the user's
      (you), and reverses #358's "there is no reason to take the columns
      into account at all for size or pushing anything" for this one
      bounded case. At 90 columns the `│` moves two and the value is
      whole; at 73 nothing is spare and it is cut:

      ```
        env  customer-portal-staging-blue │ customer-portal-staging-green
        ✓ GET    req-00    ✓ 200   52 ms  │ ✓ 200  502 ms   9.65× slower  match

        env  customer-port…staging-blue │ customer-portal-staging-green
        ✓ GET    req-00  ✓ 200   52 ms  │ ✓ 200  502 ms   9.65× slower  match
      ```

      - **How far** (`paint::Layout::shifted`): what the longest name and
        side A value on one shown line need past the room there is, at most
        ten columns (mine, for "just a bit"), and at most what is spare. A
        value that needs more gets that much and is cut for the rest.
      - **Where the blank columns go:** between the request name and side
        A's cell, on every row alike, nested ones too. The user, in chat:
        "i think the "✓ 200   52 ms" should probably stay right aligned if
        it moves?" (you). So the cell keeps its gap to the `│` in every
        state.
      - **What is spare** (mine): columns past what the rows show at that
        width through `differs`, and past side B's longest value in the
        header. So the move hides no column, shortens no name, and takes
        nothing from side B's value. With `--brief`, room for a description
        as wide as `status, 10 headers, 10 fields` is kept after `differs`
        as well, since there it is on no other line.
      - **The widths** (amended in review round 4, mine; before, the
        description kept its room without `--brief` too, and nothing moved
        under 105 columns). With names like `req-00` and the values above,
        the `│` starts to move at 74 columns and the value is whole from
        75; with `--brief`, from 105 and 106. Without `--brief` it also
        moves at 66 to 72 columns, where the time column is already left
        out for width; at 73 that column is back and takes the room.
      - **The cost:** a description, or a broken file's message, can be cut
        up to ten columns sooner. Without `--brief` what differs, and a
        message that was cut, are under the row once it is printed for
        good; a finished row still in the band waits for that. With
        `--brief` only a description longer than the one above, or a
        message, is cut sooner.
      - **None** when the values fit, or over rows with no `│`. The plain
        text, `-o`'s file and the JSON have no such layout and are as they
        were.
      - It is worked out from the request list, what the header lists,
        `--speed`, `--brief` and the terminal's width, so the top header, the copy,
        the band's rows and the rows printed for good agree, and nothing
        that lands moves it.
    - **The cut in the middle** is measured in display columns between
      graphemes, the start getting the odd column. The names (`env`,
      `region`), the request names and the rest of a row are cut at the end
      as before (mine). The cost: two values that differ only in the middle
      can read alike when both are cut, as `acme-production-blue-eu-west-1-primary`
      and its `teal` twin do at 60 columns. Side B's is cut only at the
      terminal's edge, so that takes long names on a narrow terminal, and
      the header line has both in full. No check for it (mine, review
      round 4).
    - **Side B's value** is cut at the terminal's edge alone.
    - **Rows with no `│`** (mine): on a terminal so narrow that side B's
      cells are hidden there is nothing to line up with. The lines keep
      the same form around one bar of their own, and share the room left
      of it the same way. The bar stands after the longest name and the
      longest side A value side by side. Where side B's values need some
      of that, it moves left until the fullest line's own name and value
      just fit, and past that only as far as leaves a name and half of the
      rest: 46 columns wide, the `env` line alone reads
      `  env  staging-e…est-blue │ staging-e…st-green`.
    - **When the rows' bar moves.** The rows' layout depends only on the
      run's requests, what the header lists, `--speed`, `--brief` and the
      terminal's width, all known before the header is printed, so nothing
      that lands later moves the bar. Resizing the terminal can. The copy
      is drawn with the band, from the same layout, so it always agrees
      with the band's rows. Made narrower, the terminal brings the copy at
      once (H4). Made wider, it brings the copy when that moves the rows'
      bar, or gives them one (mine, review round 4; before, no copy came).
      The header at the top and the rows already printed stay as they were,
      so for a while both headers can show. When only the hidden columns
      change and the bar stays, no copy comes: the top header's
      `hidden for width` note is then the one for the width it was printed
      at.

  - **Where on the screen the run began doesn't matter** to H4. Until
    the output reaches the screen's bottom nothing has scrolled and the
    count is within the screen; after it, the top header's row is the
    screen's height less the count. So the view needs no cursor query.
  - **A list taller than the screen** gets the copy on the first
    redraw: the band alone fills the screen (§11, "What is final"), so
    the header at the top is pushed off at once. A list that fits gets
    it once enough rows, with what is under them, have printed for good;
    #354's first form counted the list only and missed the lines under
    the rows (its review round 3), which H4 counts.
  - **Not taken: a header pinned to the screen's top.** It needs a
    scroll region under it, and xterm and the terminals that follow it
    keep no scrollback for lines scrolled out of a region that doesn't
    start at the top line, so the finished rows would be lost.
  - **What it costs:** the header at the top is laid out for the width at
    the start, as every line printed for good keeps the width it was
    printed at. On a long run the finished screen shows no column header;
    the table's is at its top, in the scrollback.
  - *2026-12-21, #358 review round 4: the count errs early, never late.*
    Rounds 1, 2 and 4 each found a line the count took as fewer screen
    rows than the terminal gave it (a wide character on the last column,
    a tab, a ZWJ family on a terminal that draws by the character, and
    lines printed before the terminal was made narrower,
    which Ghostty, kitty and iTerm2 wrap again). Too few rows counted
    means the top header leaves the screen with no copy yet, which H3
    exists to prevent. The view can't see how a terminal draws or wraps
    again, so H4 no longer tries to count exactly (mine):
    - A line under a row counts the most rows it could take: two columns
      for every character past ASCII, the most a terminal gives one, and
      one for an ASCII character, which every terminal gives one. A line
      of ASCII is counted exactly.
    - A terminal made narrower than a width lines were printed at brings
      the copy at the next redraw, for the rest of the run. Made wider,
      nothing printed takes more rows than before, so the count stands
      (since #361 the copy comes all the same if the rows' `│` moves).
    - A line fitted to the width (a row, a line of the column header, a
      band line) counts one row, as the band's redraw does when it moves
      back up over the band: a terminal that drew those wider would break
      the band first.
    - *Review round 5* asked for those to be counted as a line under a row
      is. Kept (mine). tmux 3.4 draws a ZWJ family, an emoji with VS16 or
      a skin tone, and a flag two columns wide, as `cells` measures them.
      On a terminal that draws a ZWJ family by the character, the band's
      redraw, the same on main, leaves a line behind at each redraw, and
      those lines push the top header off whatever the count says. And
      a row cut to the width, with a `✓` or `│` in it, would count two
      rows: the copy would come early in a plain ASCII run.

    Cost: the copy can come while the header at the top is still on the
    screen, so for a while both show: a run whose lines under the rows
    hold non-ASCII text gets it a little early, and so does one whose
    terminal is made narrower, even one that doesn't wrap again (xterm
    cuts the lines instead). Not taken: a cursor position query (DSR)
    after each redraw. It needs stdin read while the run goes, and an
    answer from every terminal on every tick, and it gives the cursor's
    row, not where the top header went: once a terminal has wrapped
    again, that row says nothing about the lines above it.
  - **Tests:** `the_column_header_is_at_the_top_of_the_table` (H1, H2,
    H6), `a_copy_heads_the_band_once_the_top_one_scrolls_off` (H3, H4),
    `lines_under_rows_count_the_rows_they_wrap_to` and
    `screen_rows_wrap_as_a_terminal_does` (H4, a wide character on a
    row's last column going to the next row, two columns past ASCII),
    `lines_under_rows_count_at_least_the_rows_a_terminal_takes` and
    `a_narrower_terminal_brings_the_copy` (H4, review round 4),
    `a_short_terminal_shows_the_copy_it_has_lines_for` (H5),
    `the_column_header_shows_its_values_in_full`,
    `the_column_headers_bar_is_the_rows_bar`,
    `the_column_header_shares_the_room_left_of_the_bar`,
    `the_column_headers_own_bar_leaves_no_line_room_unused`,
    `the_copys_bar_is_the_rows_bar_through_a_resize`,
    `rows_line_up_at_every_width`,
    `the_column_header_keeps_to_a_narrow_terminal` (H7); its move:
    `a_long_side_a_value_moves_the_bar_into_spare_width`,
    `the_shift_takes_only_spare_width`,
    `a_shifted_cell_keeps_its_gap_to_the_bar`,
    `the_column_header_moves_the_rows_only_into_spare_width`,
    `a_shift_cuts_only_a_description_said_under_its_row`,
    `a_wider_terminal_that_moves_the_bar_brings_the_copy` and
    `a_shifted_bar_is_in_one_column_all_run_long`; its cut:
    `clip_middle_keeps_both_ends` and
    `a_value_too_long_for_the_shift_is_cut_in_the_middle`.

- *2026-12-21, task #363.* The user: "The summary output is cluttered and
  doesnt have any formatting." (you). Three layouts went to the ticket
  (comment 1610) and the answer was `1: A, 2: A` (comment 1613), bare
  picks. **The finish is a total row at the foot of the table, then the
  badge's line** (mine (approved), 1: A; not picked: a block of a line a
  side under the badge's line, and one short line there):

  ```
    ✓ GET    health      ✓ 200   85 ms  │ ✓ 200   99 ms   1.16× slower  match
    ✗ GET    list-users  ✓ 200  124 ms  │ ✓ 200  355 ms   2.86× slower  differs  1 field
    ✓ GET    search      ✓ 200  644 ms  │ ✓ 200  193 ms   3.34× faster  match

    total of 5                 1.54 s   │       1.90 s    1.23× slower

    FAIL   6 requests · 4 passed · 2 failed · 2.0 s
  ```

  - **The row** (mine (approved)): bold, each side's total of §7 under its
    own column, side B's against side A's in the time column, its number
    green or red as in the rows. `total of 5` says how many requests are
    counted, those that passed their checks on both sides; it is `total`
    when they are all of the run's. The costs named with the option: the
    screen no longer says why only 5 count (the guide does), a column
    hidden for width hides its total too, and after a long run the header
    naming the sides may have scrolled off.
  - **The counts are gone** from the text, `slower on 4 requests · faster
    on 1` (mine (approved), 2: A): each row says it. The JSON keeps them.
  - `0 failed` is grey, not red, on an ordinary run's line too, and on the
    line an ordinary run shows while it goes (mine; the ticket named the
    finish's line only).
  - `--speed` decides what the row compares, as it does for the rows, and
    `--brief` has the same finish (mine).
  - **The place** (mine): each sum's space before its unit is in the
    column of its rows' (#368, below), and the `│` is the rows', shifted
    or not. The word `slower` is bold, not dim as in the rows; the `│` is
    dim.
  - **The form** (mine): seconds to two decimals; whole milliseconds when
    both sums are under a second. The difference has the same unit.
  - **No row** (mine) when no request passed its checks on both sides, or
    when the terminal is too narrow for either side's column. The line
    `(no request passed its checks on both sides)` is gone.
  - **An interrupted run** (mine): the row counts what both sides
    finished, out of all the run's requests, the number the `CANCELLED`
    line gives.

- *2026-12-21, task #368.* **Times line up on the space before their
  unit** (you: "I think it will look better if the times between s and ms
  are aligned on the space"), in both sides' cells, while a request runs
  too, in the total row, in the difference column and on the two
  progress lines:

  ```
    ✓ GET    health      ✓ 200   85 ms  │ ✓ 200  4.1 s   48.2× slower  match
    ✓ GET    report      ✓ 200 12.0 s   │ ✓ 200  644 ms  18.6× faster  match
  ```

  The rest is mine. A cell is as wide as before and a time in `ms` stays
  where it was: an `s` has the blank after it, and a time from 10 s takes
  a column of the gap before it. From 100 s the space is a column further
  right, and another for each digit more, since the status keeps one
  blank after it; the `│` and all after it stay in line up to 10000 s. A
  difference in the total row has its space in line under 100 s. The
  plain text is all `ms` and unchanged.

## 12. Plain text and JSON

Only a compare run gets these; an ordinary run's output is unchanged.
(*2026-12-24, task #369:* an ordinary run has a total row of its own since,
in the live view and the text: `2026-11-13-suite-live-view-design.md` §5.3
and §6.)

**Plain text** (mine; exact columns are the builder's):

```
suite  environment v1 / v2  space (all)  compare exact  jobs 3
200    120 ms  200    131 ms  match    GET     main/users/get
200    80 ms   200    310 ms  differs  GET     main/users/list
    body differs at .items[3].email (and 4 more)
404    35 ms   404    40 ms   match    DELETE  main/users/remove
    v1: check failed: status 404, expected 200
    v2: check failed: status 404, expected 200
200    90 ms   error          -        GET     main/stats
    v2: connection refused

40 requests, 32 passed, 8 failed, 14700 ms
v1 14290 ms, v2 36150 ms over the 36 requests that passed their checks on both sides
```

No URL or size columns (they are in the JSON).

*2026-12-31, #379 (mine):* `--columns`, which picks the columns of an
ordinary run's table, is refused with a compare run, as `--error-lines` is.

*2026-12-20, #354 (mine):* the rows are headed by one line with each
side's label (§5) over that side's status and time, so the text's columns
are named as the live view's are:

```
suite  environment v1 / v2  space (all)  compare exact  jobs 3
  v1           v2
  200  120 ms  200  131 ms  match    GET     main/users/get
```

A run with no result prints no such line. The text does not list the
picks that differ or the one-side variables; it never did, and the JSON's
shape is unchanged.

*2026-12-20, task #353* (`2026-12-20-compare-table-only-design.md`): a
row that differs has a last column after the slug, its description
(`1 header, 5 fields`), and `--brief` leaves out the lines under the
rows; the label line stays over them. The JSON is as it was, with the
flag or without.

**JSON** (mine):

```json
{
  "compare": "exact",
  "sides": [
    {"label": "v1", "environment": "v1"},
    {"label": "v2", "environment": "v2"}
  ],
  "space": null,
  "named": false,
  "jobs": 3,
  "results": [
    {
      "request": "main/users/list",
      "method": "GET",
      "sides": [
        {"url": "…", "status": 200, "ttfb_ms": 70, "elapsed_ms": 80,
         "size": 512, "error": null, "checks": [], "passed": true},
        {"url": "…", "status": 200, "ttfb_ms": 300, "elapsed_ms": 310,
         "size": 512, "error": null, "checks": [], "passed": true}
      ],
      "match": false,
      "differences": [
        {"kind": "body", "at": ".items[3].email", "a": "\"x@a\"", "b": "\"x@b\""}
      ],
      "more_differences": 4,
      "passed": false
    }
  ],
  "totals": {
    "requests": 40, "passed": 32, "failed": 8, "elapsed_ms": 14700,
    "compared_requests": 36, "compared_ms": [14290, 36150]
  },
  "warnings": [],
  "output_file": null
}
```

- Each entry of a result's `sides` holds what an ordinary result holds
  for that side. `match` is `null` when there was no comparison.
- `differences` holds at most 100 entries, `more_differences` the count
  of the rest. `kind` is `status`, `header`, `body`, `shape` or `skip`;
  `a` and `b` are the two values as short text (`null` for the side that
  lacks it), masked and clipped as a failed check's text is.
- `compared_ms` is the per-side totals of §7, side A first.
- *2026-12-20, #355 (mine):* the plain text has the time columns of §11
  before `match`, in ASCII (`2.89x slower`, `+1199 ms`, `-` where a row is
  not compared), and the third line under the totals. The JSON ignores
  `--speed`: each result has `"faster": "a" | "b" | "same"` (`null` when
  not compared), and `totals` has `"faster": {"a": …, "b": …, "same": …}`.
- *2026-12-21, #363:* the plain text has §11's total row in place of the
  two lines under the totals: a row of the same table after a blank line,
  each sum under its side's times, the time columns, and `total` or `total
  of N` where the rows have the slug (the same content without colour:
  mine; the label's place: mine). The totals line is then the last line
  before `written to`. The JSON is unchanged.

  ```
    200  80 ms    200  310 ms   3.88x slower  differs  GET     main/users/list    5 fields
    404  35 ms    404  40 ms    -             match    DELETE  main/users/remove

         1540 ms       1900 ms  1.23x slower                   total of 5

  6 requests, 4 passed, 2 failed, 2013 ms
  ```

## 13. The picker: `-i`

```
postui suite  my-api

  Compare       ‹ exact      ›
▸ Space         ‹ all        ›
  Environment   ‹ v1         ›  ‹ v2         ›
  customer      ‹ acme       ›  ‹ acme       ›
  region        ‹ east       ›  ‹ west       ›
  At once       ‹ 3          ›

  9 requests

  ↑↓ move  ←→ change  tab side  enter run  esc cancel
```

- A **Compare** row is added at the top: `off`, `exact`, `shape`
  (mine). It starts at what the command line gave, `off` without
  `--against` or `--compare`. At `off` the form is today's.
- With Compare on, the Environment row and every selector row hold two
  values, side A's and side B's ("a way to set them for both at once if
  they are the same or to test them individually if needed", you). The
  selector rows are those of either side's environment; a selector one
  side doesn't have shows `–` on that side.
- **Both at once or one side:** the form has one selected side: *both*,
  *B* (the right column) or *A* (the left). Every two-value row follows
  it as the cursor moves, and it stays until Tab is pressed again (you,
  task #351, below). Tab on a two-value row moves it on: *both* → *B* →
  *A* → *both* (the order: you, task #351). On *A* or *B*, ←/→ steps
  that side's value on the cursor's row. On *both* it steps the two
  values together through the options both sides have. The rest is mine
  (listed in the task #351 paragraph below): where the side starts, what
  *both* does on a row whose two values differ, a row one side lacks,
  and how the side shows.
- Changing a side's environment rebuilds that side's selector values, as
  changing the environment does today.
- The run that follows is exactly the one the matching flags would give.
  `--var`, `--var-a` and `--var-b` pass through as given. Nothing is
  saved.
- *2026-12-20, post-merge review round 1 (mine):* with Compare turned
  `off`, the run gets the `--var`s only. `--var-a` and `--var-b` need a
  compare run, and the form doesn't show them, so neither reaches an
  ordinary run, as `--against` and `--select-b` don't. A `--select-a`
  pick does: it is side A's value on its row, which the form shows.
- *2026-12-20, task #352:* the Space row moved up, to sit right below
  Compare: "When doing a compare, Space can only be set once but it is
  sandwiched between two settings that can be set on either side. Move
  Space up to after Compare. It's actually probably the first thing I
  would want to set anyway." (you). The rows are now Compare, Space,
  Environment, the selector rows, At once, and the drawing above shows
  them so. Two calls with it (mine): the order is the same with Compare
  `off`, so no row moves when Compare is switched; and the cursor still
  starts on the row below Compare, which is now Space.
- *2026-12-20, task #350:* "Nothing is saved" no longer holds. On Enter
  the form's settings, Compare and each side's among them, are kept in
  `.postui/suite.toml` and start the next `-i`, under whatever the
  command line gives: "it should prefill the last settings that were
  used. If settings are passed in the cli explicitly, those should
  override the saved value from the last run." (you). So a Compare row
  that starts on a remembered compare run is no longer `off` without
  `--against` or `--compare`. The file and the save on Enter are mine
  (approved), 2026-12-20: the user answered a bare `A` to each question.
  `--var`, `--var-a` and `--var-b` are not kept (mine). The rules are in
  `2026-12-20-suite-last-settings-design.md`.
- *2026-12-20, task #351:* from *both*, Tab now goes to *B*, the right
  column, where it went to *A*: "It defaults to editing both sides at
  the same time and now the first tab takes you to the left column.
  However, the first tab should take you to the right column as I am
  basically setting the left side when I am setting both if I plan to
  change one side." (you). So Tab goes *both* → *B* → *A* → *both*,
  where it went *both* → *A* → *B*.

  The same task replaced how the side is held. Until it, each two-value
  row had a side of its own (mine), and a row started on *both* when its
  two values were the same, else on a side. Three review rounds each
  found another case of which side such a row should start on: after
  the new Tab order, after one side's environment was changed alone, and
  after an Environment step on *both* that moved one value. Each fix had
  the form guess, from what was changed last, which side was being
  worked on, so the per-row side and its start rules were taken out. The
  rule now: "If I have the right side selected on one row and I move to
  the next row, I expect the right side to still be selected. The same
  goes for the left side and both sides." (you). The form holds one
  side, Tab changes it, and no row has one of its own, so nothing starts
  over when an environment changes.

  Three costs of the one side were put to the user before the ruling
  and stay: after one Tab to *B*, a row whose two values are the same
  changes on side B only, and setting both needs Tab, Tab; on *both*,
  ←/→ on a row whose two values differ sets both sides to one value,
  writing over side B's, also on a form opened with `--against`; and a
  row whose two sides have no option in common does not move on *both*.

  The calls the ruling leaves open (mine):
  1. The side is *both* when the form opens, also when the flags or the
     last run's settings (task #350) give the two sides different
     values (`--against`, `--select-b`), and
     each time Compare is turned on from `off`. The ticket: "It defaults
     to editing both sides at the same time". Stepping Compare between
     `exact` and `shape` keeps the side.
  2. On *both*, the two values step from side A's: side A goes to its
     next option that side B has too, and side B to that option. So a
     row whose two values differ takes side A's lead, as the ticket has
     it ("I am basically setting the left side when I am setting both").
  3. A selector one side lacks (`–`) has one value. It steps on *both*
     and on its own side; on the other side ←/→ does nothing there.
  4. The side shows on the cursor's row, before any key is pressed: the
     selected side's values, or both on *both*, are toned, and only they
     keep their `‹ ›`; the other side's have blanks in their place, so
     nothing moves. A `–` on the selected side is toned and keeps its
     `‹ ›` too, so the row shows where the side is even where ←/→ has
     nothing to step. The arrows were added in review round 1 of the
     rework, so the side shows under `NO_COLOR` too, where tones are
     dropped.
  5. Tab changes the side only on a two-value row, where it shows, and
     always goes through all three, whatever the row holds. Compare,
     Space and At once ignore the side, and moving through them keeps
     it.
  6. No Shift+Tab is added to step back, and the side is not kept from
     one run to the next: `.postui/suite.toml` (task #350) holds the
     values, not the side.
- *2026-12-20, task #355 (mine):* while Compare is on, a **Speed** row
  comes last, under At once: one value, `factor`, `diff`, `both`, `none`,
  starting at `--speed`, else the last `-i` run's (`.postui/suite.toml`
  keeps it when not `factor`), else `factor`. It goes with Compare off
  and comes back at where the form started it.
- *2026-12-20, task #353* (mine (approved)): while Compare is on, a
  `Details` row, `shown` or `hidden`, is the last row, below At once (and
  below #355's Speed row since the two merged: mine). It is `--brief`
  from the form, and has one value, so it ignores the side as At once
  does. Like the other rows it starts at the typed `--brief`, else the
  last `-i` run's value, else `shown` (mine, applying #350's L1).

## 14. Layers that change

- **`postui-core`:** a `[compare]` table (`skip_headers`, `skip`) on the
  request model and on the project meta, carried by every writer of
  those files. A new compare module, pure and without I/O: given the
  strictness, the two statuses, header lists and bodies, and the skip
  lists, it gives match or the list of differences. The skip step and
  the shape walk use the jq engine and its limit; whether the shape walk
  shares code with `jq/shape.rs` is the builder's call.
- **`cli/suite`:** the run gains a two-side form: two sessions, two
  queues, one loop, and a comparison when a request's second side lands.
  The ordinary run's behaviour must not change; how much of the loop the
  two forms share is the builder's call. The report types gain the
  compare report (§12). The live view gains the two-column rows, the
  rule for what is final, and the bars. The picker gains the Compare row
  and two-value rows.
- **`cli/mod.rs`:** the new flags for `suite` only, the usage text, and
  the dispatch.
- **`cli/check.rs`:** `postui check` reports a `skip` entry that
  doesn't compile, in `project.toml` and in request files.
- File access: none new. `[compare]` comes in through `Project`.

The work splits into pieces that can land in order (mine): the core
module and the file table; the two-side run with plain text and JSON;
the live view; the picker; the docs.

## 15. Docs

- `README.md`: a short line beside the suite's.
- `docs/guide.md`: the compare run, `exact` and `shape`, the `[compare]`
  table, and two warnings: every request is sent twice, creating and
  deleting requests included; and two sides that hit the same server
  share its load, so each is timed while it serves the other.
- The skill (`skills/postui/SKILL.md` and `reference.md`, the one
  source `postui skill install` copies): the flags, the JSON's shape,
  and that a compare run doubles every request's side effects.
- `CHANGELOG.md`: an Added entry, naming the file-format cost (§9).
- `SUITE_USAGE` in `cli/mod.rs`.

## 16. Tests

- **Ordinary run unchanged:** the existing suite tests pass untouched;
  one new test pins that a project with `[compare]` tables runs an
  ordinary suite exactly as before.
- **Core compare,** as a table of cases: `exact` and `shape` over
  status, headers (case, repeats, the built-in skips, `skip_headers`
  from both files), JSON bodies (key order, numbers, arrays, streams),
  non-JSON bodies, mixed, skip paths that match, match nothing, don't
  apply and don't compile, and the jq limit. Each difference line of
  §10.
- **Shape:** merged array items and stream values; empty arrays; a
  position that is null, or only null, on one side matches any kind; a
  key some items lack still counts; a key one side never has differs;
  a string against a number differs; mixed kinds on one side against
  one kind on the other differs.
- **`[compare]` in files:** read and written back by every writer; bad
  keys and values refuse the read; lists add together.
- **The run,** against a test server with two base URLs: each side keeps
  to `--jobs` (never more in flight on one side); a slow side doesn't
  delay the other's starts; a side that can't prepare or send still lets
  the other go; the pass table of §7; the per-side totals count only
  requests whose checks passed on both sides; both masks apply to
  difference lines; a cancel.
- **Flags:** `--against`, `--compare`, the one-side flags, "given
  twice", a one-side flag without a compare, a `--select` missing on one
  side naming the side.
- **Plain text and JSON** of a compare run, as text.
- **Live rows as text** for each cell state, with and without color and
  at a few widths; **what is final** as results land out of order on
  each side; a band taller than the screen with one side far ahead;
  the bars; the finish.
- **Picker model:** the Compare row, two-value rows, Tab from both to
  B to A, the selected side kept from row to row and through an
  environment change, stepping both through common options, an
  environment change on one side.
- A tmux check of the real live view and picker before merge.

## 17. Rules table

| # | Rule | From |
|---|---|---|
| C1 | Two sides, each an environment plus its picks and variables; the two may share an environment | you: "we should be able to pass the same environment with different selections" |
| C2 | Both sides run at once, each its own run down the list | you: "two lines moving downwards independantly, each side going as the requests complete"; "lets start with always both at once" |
| C3 | `--jobs N` is N in flight per side | you: "make sure its 3 thread for each environment" |
| C4 | Neither side ever waits on the other | you: "id rather the requests just keep going" |
| C5 | Strictness is per run: `exact` or `shape`; default `exact` | mine |
| C6 | Times are compared for display (#355), on each row and in the totals; they never decide `match`, a pass, or the exit status | mine (approved): "show only"; amended 2026-12-20 by #355 (you: the task) |
| C7 | A request passes only when both sides pass their checks and the responses match | you |
| C8 | No option to pass when both sides fail alike | mine (the user: "maybe that choice could be an option") |
| C9 | Per-side time totals count only requests whose checks passed on both sides | you |
| C10 | A row shows each side's checks mark and the match status | you |
| C11 | `exact` compares every header minus a skip list | mine (approved): "all of them minus a skip list" |
| C12 | Built-in header skips: `date`, `age`, `content-length` | `date`, `age`: mine (approved); `content-length`: mine |
| C13 | `exact` JSON bodies compare as values: key order and whitespace don't count, array order and length do | mine |
| C14 | `shape`: status, `content-type`'s media type, and the body's shape (§8.2) | mine |
| C14a | Shape is loose about nulls and gaps: a null matches any kind, a key some items lack counts as present; different kinds, or a key one side never has, differ | mine (approved); you: "more like a javascript == instead of ===" |
| C15 | Skip lists in `[compare]`, in `project.toml` and request files, added together | mine (approved): "keep A" |
| C16 | A skip path that doesn't apply removes nothing; one that doesn't compile fails that request's comparison and is a `check` error | mine |
| C17 | The app carries `[compare]` unseen; older postui can't read such files | mine (approved) |
| C18 | Rows and reports say what differs (§10) | you: "ideally we can say something about what differs"; the lines: mine |
| C19 | The live view stays with the slower side; a bar per side shows progress and wall-clock time | mine (approved), after the animation: "good" |
| C20 | `--select`/`--var` set both sides; `--select-a/-b`, `--var-a/-b` set one; no requirement that picks be the same | mine |
| C21 | A compare run is one given `--against` or `--compare`; side B defaults to side A's environment | mine |
| C22 | Side labels are the environments' names when they differ, else `A` and `B` | mine |
| C23 | The picker gets a Compare row and two-value rows stepped together or one side at a time; one selected side for the whole form, moved by Tab: both, B, A | you: "set them for both at once if they are the same or to test them individually if needed"; the one side and Tab's order: you (task #351, §13); the rest of the form: mine |
| C24 | An ordinary run is unchanged | mine |
| C25 | A column header over the two sides' cells says which side has which settings (#354) | you: "add a header to the columns when the suite compare is running so it's more clear which side is which settings"; at most a few lines ("set a limit for how many rows we show as a table header. Maybe 3 or 5?"), long names clipped ("just use an ellipsis if it's too long"; since task #358 a value is not held to its cell: "just make the header rows full width"; since task #361 the header's `│` is in the rows' column: "clearly the \| in the header should be aligned with the \| in the table", H7), the header line unchanged ("leave the full header at the top even if it might repeat something in the table headers"): you; its lines, five as the limit and the plain text's label line: mine. Its place (task #358, §11 H1 to H8): at the top of the table, and a copy at the head of the band once that one has scrolled off, with a blank line each side (you: "Just put a header at the top of the table … just write a new header line or something that sticks. And put some space around it"; how scrolled off is told, the copy's form and nothing at the finish: mine); was the head of the band and under the rows at the finish (mine, not approved) |
| C26 | A time column on each row and the total row (#363; was a line under the totals) compare side B's time with side A's: a factor, a difference, both or none by `--speed`, default the factor; `equal` only when exactly equal (#355) | where: mine (approved), 1: A; both forms and the option: you, "A and B, an option for either or both or none i guess"; no band: you, "why not just always show x times slower / fast. if its exactly equal, it could say so."; the default: mine (approved), 1: A; the rest: mine (`2026-12-20-compare-response-time-design.md`) |
| C27 | A row that differs says how much (`status, 1 header, 5 fields`); `--brief` prints the table only (task #353, `2026-12-20-compare-table-only-design.md`, T1 to T12) | you: "an option to just keep the simple table as the output instead of including the details of why they differ"; the rest as that spec's table says |
| C28 | On a narrow terminal every compare run's rows line up, one line each, with `--brief` or without: what doesn't fit is left out whole, with a `hidden for width` note, as #353's T11 (task #356, §11). Names shrink to 12 columns of name before the time column is left out (amended 2026-12-20, #356 review round 2; cost: long names cut more often at 80 columns) | the rule for both: mine (approved), "Same as --brief"; you, on #353: "honestly, i might want that even without —brief."; names before the time column: mine (approved), "Names shrink first"; the 12: mine; the lines under a row left whole, the rest of the order and leaving the header line and totals as they are: mine |
| C29 | Status codes that start with a different digit are the only difference reported: headers and body are not compared, in every output, `exact` and `shape` alike; the status line says so (task #364, §8, §10) | that comparing the bodies there adds noise: you; the different first digit, the headers too, `--json` too: mine (approved), 1: A, 2: A, 3: A; the line's words: mine |
| C30 | The finish is a bold total row at the foot of the table, each side's total under its column, then the badge's line; `total of N` when not every request counts (task #363, §11) | you: "The summary output is cluttered and doesnt have any formatting."; the row, and dropping the slower and faster counts: mine (approved), 1: A, 2: A; the rest: mine |

## 18. `mine` choices, for veto

Calls made while writing this that the user has not seen:

1. The flag names: `--against`, `--compare`, `--select-a`, `--select-b`,
   `--var-a`, `--var-b` (C20, C21).
2. `--compare` alone compares an environment with itself, and two
   identical sides are allowed (§4).
3. `content-length` joins `date` and `age` as a built-in header skip
   (C12).
4. An `exact` JSON body compares as values, not bytes: key order and
   whitespace don't count (C13).
5. `shape` also requires the same status, compares only the media type
   of `content-type`, and compares nothing in a body that isn't JSON
   (C14). In the loose rule (C14a), my reading of where it stops: kinds
   other than null still have to agree, so a string against a number
   differs, and so does one kind against a mix of kinds.
6. A skip path that doesn't compile fails that request's comparison
   rather than refusing the file (C16).
7. Responses wait in memory for their other side, with no cap (§6).
8. No URL in a compare row or in the plain text; the JSON has both
   (§11, §12).
9. The picker's Compare row, so `suite -i` can turn a compare on, and
   Tab to move between both, B and A (C23). Task #351 made the order
   and the one side for the whole form the user's; the calls left to me
   there are the six listed in §13.
10. Side labels fall back to `A` and `B` when both sides use one
    environment (C22).
11. An `exact` run compares an SSE body by its events' JSON data only;
    event names, ids, comments and non-JSON events are not compared
    (§8.1).

Added with #354's column header (§11, §12), 2026-12-20. Items 13, 16
and 17 were answered by the user after review round 3 (§11) and are no
longer mine alone:

12. The header is one line per thing that differs (side labels, picks,
    one-side variables), not one line of labels alone.
13. Withdrawn (you: "leave the full header at the top"): the header line
    keeps `env <A> ↔ <B>`, the differing picks and the one-side
    variables. Was: they left it for the column header.
14. A one-side variable shows as `set` or `–` a side, never its value.
15. Both sides' cells start in one column at every folder depth and for
    every method, in the compare view only.
16. Replaced. Was: printed once above the list, and redrawn at the head
    of the band only for a list too tall for the screen. Now, my reading
    of "then we don't have to worry about them scrolling off": the
    column header is the head of the band in every run and is never
    printed above the list. At the finish it is printed once where it
    was, under the last rows. Its cost: the finished table has its
    column header under it, not over it. The other form that needs no
    rule is to drop it at the finish; a run that takes a third of a
    second would then never really show it. Replaced again by task #358
    (you: "Just put a header at the top of the table … I don't think I
    approved that"): at the top of the table, and a copy at the head of
    the band once that one has scrolled off (§11, H1 to H8).
17. Reversed by task #358 (H7, you: "why are we looking at the table
    columns widths at all?"). Was: side A's value clipped to 14 columns
    and a name to the room left of the cells (my reading of "just use an
    ellipsis"), and for a while side B's too. Now each value has the room
    on its side of the `│`, and is cut with `…` only where that is too
    little (H7); a line is still never wrapped.
18. The plain text gets a line of side labels over its rows, and nothing
    about picks or variables.
19. Two environments with one display name are shown as two sides, the
    name under each, not as one environment (review round 1). The
    restored header line follows it: `env Prod ↔ Prod`, where before
    #354 it read `env Prod`.
20. The limit is five lines, of the user's "3 or 5": the side labels and
    up to four settings.
21. Past the limit: the first four lines and `… N more`, not the first
    five alone, so the header never looks complete when it is not.
22. A short terminal shows as much of the column header as it has lines
    for past a row, `… N more`, the blank line and the bars, down to
    none. The bars and a row stay, as before #354.
23. A run with no request has no column header.

Added with task #358 (§11, H1 to H8), 2026-12-21:

24. The copy at the head of the band is the whole column header, not its
    first line alone, with one blank line above it and one below (H3).
25. The top header counts as scrolled off once the screen rows from its
    first line through the band could be more than the terminal's rows
    less one, a line under a row counted at the most rows it could take
    (two columns for each character past ASCII), or once the terminal is
    narrower than a width lines were printed at; and it stays off (H4).
    No cursor query. Cost: the copy can come while the top header is
    still on the screen, so both show for a while (review round 4).
26. On a short terminal the copy's blank lines go first, both together
    (H5).
27. Nothing is printed under the rows at the finish (H6).
28. Reversed (H7, you). Was: side B's value keeps to its cell, as side
    A's.
29. Over rows with no `│`, when the column header's lines don't fit the
    terminal, their one bar moves left for side B's values, but no
    further than the fullest line's name and side A value need, or than
    leaves a name (at most a third of the room past the gaps) and half of
    the rest, so two values that start alike still read apart (H7).
30. Reversed by task #361 (H7, you: "clearly the | in the header should
    be aligned with the | in the table"). Was: the names right-aligned,
    side A's values padded, and the `│` in one column on the header's own
    lines but not over the rows'.
31. The column header shows both sides' values whatever columns the rows
    leave out on a narrow terminal; only its `hidden for width: …` note
    and its `│`'s place come from the rows' layout (H7).

Added with task #361 (§11, H7), 2026-12-21:

32. The names' column starts in display column 2, where the icon of a row
    one level in is, and `… N more` stands in it.
33. Left of the `│`, a name and a value on one line that don't both fit:
    the name is cut first, down to a third of the room, then the value.
    What the other lines hold doesn't count.
34. Over rows with no `│` the lines keep the same form around a bar of
    their own.
35. A terminal made wider mid-run that moves the rows' `│` away from the
    header already printed at the top brings the copy for the rest of the
    run. Was: no copy (changed in review round 4).
36. The rows' cells and the `│` move right at most ten columns for a long
    side A value ("just a bit").
37. Only spare width is used for that: the rows through `differs`, and side
    B's longest value, keep their room first; with `--brief` so does a
    description as wide as `status, 10 headers, 10 fields`. Cost: without
    `--brief` the description on a row can be cut up to ten columns sooner
    (what differs is under the row); with it, with short names nothing
    moves on a terminal under 105 columns. (Changed in review round 4. Was:
    the description's room kept without `--brief` too.)
38. A value cut in the middle keeps as much of its end as of its start, the
    odd column going to the start. Names keep the cut at the end. Two
    values that differ only in the middle can read alike when both are cut.

Added with task #364 (§8, §10, C29), 2026-12-21:

39. The status line ends `, headers and body not compared` where the
    comparison stopped at the status.

## 19. Left to the builder

- How the two-side run shares code with the ordinary one, and the shape
  of the watch it reports to.
- The jq spelling of the skip step, after probing jaq (§8.3).
- Column widths, the bar's width on a narrow terminal, and what a very
  short terminal drops first.
- The plain text's exact columns and the JSON field order.
- The header line's exact wording for picks and variables that differ.
- How array differences are listed past a length mismatch.
- The order the pieces of §14 land in, and the plan's task split.
