# From a suite's failures to what went wrong — Design

Task #373. Written 2026-12-30 from a brainstorm with the user. Labels on
decisions: **you** is the user's own words, **mine (approved)** something
proposed in the conversation that the user agreed to, **mine** a call made
in this document, open to veto. Approved by the user 2026-12-30, after going
through the three pieces one by one ("good, lets go").

## 1. Intent

"i need to be able to look at the results from a suite and pivot to
investigating specific requests much easier than i can today" (you).

What the user does with a failure (you):

- "if i know what it was i might ignore it";
- "or i might copy the message and tell an agent to investigate";
- "or if there were multiple things, i might give it the whole suite
  command";
- "sometime i want to just take a look myself to see if its even [worth]
  sending to an agent";
- "it would be nice to be able to pop open a request in the main tui
  easily too".

So this is triage: look, then ignore, copy, or dig in. It is not editing.

### What is wrong today (seen by running it, 2026-12-30)

- The suite drops every response body once it has the status and checks
  (`side.rs`: `keep` is false in an ordinary run). To see what a 500 said,
  the request must be sent again.
- `--space S` with a request named is refused, even when the request is in
  `S`. The slug holds the space, so `--space` has to be deleted.
- A folder can't be named: `no request "customer/invoices"`.
- The results show display names (`Get invoice by ID`); the command line
  takes only slugs (`customer/invoices/get-invoice-by-id`).
- `postui requests` prints slug, method, URL, name and file on each row.
  The file is the slug again, and nothing is grouped.

### Goals

- See why a request failed without sending it again.
- Copy one failure, or all of them, as text an agent can start from.
- Go from a failure to that request in the app, response included.
- Name requests to the suite the way the results and the listing show them.

### Non-goals

- Editing requests in the results view. That is the app's job.
- Suites run inside the app.
- Compare runs: their report and `--details` stay as they are.
- Looking through requests that passed. (Reversed 2026-12-31, task #376:
  with `--inspect`, see §5. Without it this still holds.)
- Saving responses to disk, or looking at a run after leaving it.
- Taking a project over from another window. That is task #372.

### Anti-goals

- A run in a pipe, with `--plain` or with `--json`, that waits for a key.
- A printed or copied secret, unless `--show-secrets` was given.

## 2. Approaches

- **A. Errors in the output only.** Enough for a glance, but long errors
  are cut and copying is by mouse.
- **B. A, plus keys after a run with failures, and a small results view.**
  Picked (mine (approved)), with `o` to open the app added by the user.
- **C. Suites inside the app.** The most work, and mostly for editing,
  which triage doesn't need.

This reverses one non-goal of `2026-11-13-suite-live-view-design.md`: "A
full-screen view, scrolling inside the view, or opening a response from the
suite". The live view itself does not change.

Three pieces, built in this order. Each is useful alone.

## 3. Piece 1: naming requests

`postui suite <name>...`, where a name is a request, a folder, or a space.

| # | Rule | From |
|---|------|------|
| N1 | A folder sends every request in it and in its folders | mine (approved) |
| N2 | `--space S` goes with names: they are looked up in `S` only | mine (approved) |
| N3 | A name is tried as (1) a full slug, `customer/invoices`; (2) a path inside a space, `invoices/list-invoices` or `invoices`; (3) a display name of a request, folder or space, `Get invoice by ID`, exact, then ignoring case. The first of these that matches anything decides | order: mine |
| N4 | A name that matches more than one thing at the step that decides is an error listing their full slugs. One exception: a request beats a folder of the same path, as today; a trailing `/` means the folder. A request and a folder that share only a display name are such an error | mine |
| N5 | A name that matches nothing is an error, as today. Nothing is sent if any name fails | as today |
| N6 | Each request is sent once, in sidebar order, however it was named | as today |
| N7 | `postui run <request>` finds its request by the same rules; a folder or space there is an error | mine |
| N8 | `suite -i`'s "same run again" command gives full slugs of what was named (a folder stays a folder) | mine |
| N9 | `--space` takes the space's display name too, wherever it is an option | mine |

`postui requests` as text is grouped like the sidebar:

```
Customer API                 customer
  invoices/
    GET  Get invoice by ID   invoices/get-invoice-by-id
    GET  List invoices       invoices/list-invoices

Admin API                    admin
  GET  Health                health
```

| # | Rule | From |
|---|------|------|
| L1 | Spaces, folders and requests nest in sidebar order. The right column is what to type: the space's slug, then each request's path inside it | mine (approved) |
| L2 | The root, the URL and the file leave the text. `--json` keeps every field and doesn't change | URL: you, "the url path makes it look messy and usually the name encodes the url path somehow"; the root and file: mine (approved) |
| L3 | A folder whose directory differs from its display name shows its path in the right column too | mine |
| L4 | A broken request keeps its place, says `broken`, and has its error under it | as today |

## 4. Piece 2: errors under failed rows

```
✗ GET  Get invoice by ID  500   2 ms   71 B
       {"error": "relation \"invoices_v2\" does not exist", "trace": "abc123"}
```

| # | Rule | From |
|---|------|------|
| E1 | A row failed by its status shows the start of its response body under it, in the live view and in plain text | mine (approved) |
| E2 | A row failed only by another check keeps its `check failed:` line and shows no body: the body is not an error message | mine |
| E3 | JSON is put on one line; other text keeps its lines, blank ones dropped. The live view shows at most 3 lines at the terminal's width; plain text at most 10 lines and 1,000 characters. A cut ends in `…` | 3 lines: you, "3 lines is fine"; the rest: mine |
| E7 | `--error-lines <n>` sets how many lines, in the live view and in plain text, which then has no character limit; `0` shows the whole error. `--json` ignores it. With a compare run it is a usage error | an option: you, "maybe make it an option"; its name and details: mine |
| E4 | An empty body says `(empty body)`. A body that isn't text says `(not text)` | mine |
| E5 | The body is masked before it is cut, so no part of a secret survives the cut, and control characters are not printed | mine |
| E6 | `--json` gives each result a new `error_body`: the same text as plain, `null` where E1 shows none | mine |

The extra lines go under a row as `check failed:` lines do today
(`SuiteResult::under`).

## 5. Piece 3: after a run with failures

```
FAIL  3 requests · 1 passed · 2 failed · 9 ms
enter look · c copy failures · r resend failures · q quit
```

| # | Rule | From |
|---|------|------|
| K1 | The line of keys shows after an ordinary live run that finished with a failure, when stdin is a terminal too. Otherwise the command exits as today: all passed, cancelled, `--plain`, `--json`, a pipe, a compare run | mine (approved) |
| K2 | `enter` opens the results view. `c` copies every failure. `r` resends the failures. `q`, `esc` and ctrl+c quit | mine (approved); `esc` and ctrl+c: mine |
| K3 | Quitting erases the line of keys, so the scrollback is as today | mine |
| K4 | `r` reads the project's files again and runs only the failures with the same settings, in a new table of the whole run below the first (T1, T3). The keys then stand for what still fails; if nothing does, the command exits. Ctrl+C stops the resend: a request it didn't finish keeps its earlier result, and the keys come back | mine; the whole table: you, task #375, below |
| K5 | The exit status says how things stand at the end: 1 if any request still fails, else 0. `-o`'s file is written again after a resend (F1), and if the last write failed the status is 1 whatever the resends did | mine; that a resend updates the file: you, task #375, below |
| K6 | The environment and every selector's pick are fixed when the run starts, those that came from what the app had saved included. Resends, `o` and the copied command all use them, so switching environment in the app in between changes none of them | mine |

### The table after a resend

*2026-12-31, task #375.* As first built, `r` printed a small table of the
failures below the first one, leaving the results view showed nothing of the
resends made there, and `-o` kept the first run. The user, after trying it:
"i hit resend from the tui that changed a 400 to a 200. but when it exited,
the row didnt update. couldnt we do that?" Updating the rows where they stand
was built and reviewed, then dropped: a row can have scrolled off, and an
Enter or a resize moves the table without postui knowing. The user: "maybe it
should print a new table entirely", "because when i would really care would be
if i want to copy it and send it somewhere. so not updating rows off the
screen doesnt help much", and, asked whether to go on with it, "yes, always
print a new table".

So after a resend the terminal has one whole table, header to totals, with
every request's latest result, to select and copy. A table already printed is
never written over.

| # | Rule | From |
|---|------|------|
| T1 | A resend prints a new table of the whole run below what is there, after a blank line. The earlier table stays above as it was | you |
| T2 | Nothing else stands between its header and its totals | you (the goal); the rule: mine |
| T3 | With `r` it prints as a live run: the rows that aren't sent have their results from the start, the others show their progress. While the rows left don't fit on the screen, only those being sent show, under their headers, with `… N more` for the rest: what passed between two failures doesn't hold the second one back from `--jobs` | mine |
| T4 | For resends made in the results view it prints once, finished, when the view is left (`esc`, `q`, ctrl+c). No resend there had a result: no table | mine |
| T5 | A request that a stopped resend didn't finish has its earlier result, and the badge is ` OK ` or ` FAIL `, not ` CANCELLED `: the table still has the whole run | mine |
| T6 | A request deleted since the run keeps its row, with `no request "…"`. With only such requests to send, nothing is sent and no table prints; the note says why | mine |
| T7 | The counts and the total row are the sum of the rows shown. The time on the totals line stays the first run's: a resend of a few requests says nothing of how long the whole run takes | mine |
| T8 | A resend replaces a request's warnings with its result, and the project's own with those it found on opening the project | mine |
| T9 | What the results and the warnings say goes through the mask of the run and its resends together, in the new table and the file. Names from the project (requests, folders, spaces, environments, selectors) print as they are, as in the first table. A resend that finds a new secret has the table printed and the file written even if it was stopped or there was nothing to send (against T4, T6), so the last ones don't show it, nor the start of it where a check's value was cut. One thing can stay: when the new secret is longer than an old one and has it inside, and the old one's own `{{token}}` put it in a URL or a request header beside the rest of the new one, that rest, which came from the request's text or an ordinary variable (2026-12-31, task #374) | mine |

`-o`'s file: "yes, update the -o file too" (you, asked with the first run's
results then gone from it named as the cost).

| # | Rule | From |
|---|------|------|
| F1 | The file is written again each time a new table prints, and at no other time. It has the same results as that table | that it is updated: you; when: mine |
| F2 | A write that fails is a warning, as the first one is. The status and the badge go by the last write: a good one clears an earlier failure. The file is written in place, so a write that fails partway (a full disk) leaves it cut off and the earlier report gone from it. Both tables are still on the terminal. A temporary file renamed over it would replace a symlink, reset the file's permissions and need a folder that can be written to | mine |
| F3 | A send made in the app after `o` changes neither the table nor the file (O4) | mine |
| F4 | A pipe or a device (`/dev/stdout`, a named pipe) gets the first report only: nobody may be reading the pipe any more, and postui would wait for a reader. The new table then has no `written to` line | mine |

Costs, told to the user: the old table with the old result stays above the new
one, and an Enter or a resize while a table prints can leave a stray line in
it, as in any run. While requests are sent the terminal is as in any other
run: what is typed shows, and Ctrl+Z and a kill do what they always do.

### The results view

Full screen, on the alternate screen, so leaving it puts the terminal back;
then the new table prints, if there is one (T4).

```
 2 failures                │ GET http://127.0.0.1:8080/v1/customers/42/invoices/7
                           │ 500 Internal Server Error · 2 ms · 71 B
 ▌500  Get invoice by ID   │
  500  List invoices       │ Response
                           │ {
                           │   "error": "relation \"invoices_v2\" does not exist",
                           │   "trace": "abc123"
                           │ }
                           │
                           │ Response headers
                           │ content-type: application/json
                           │
                           │ Request headers
                           │ accept: application/json
 ↑↓ select · c copy · r resend · o open in postui · esc back
```

| # | Rule | From |
|---|------|------|
| V1 | The list holds the failures only, in sidebar order, the first selected | mine (approved) |
| V2 | The right side shows, in this order: the request line, the status or why nothing came back, failed checks, the response body, response headers, request headers, request body. JSON is indented. Secrets are masked, also one that a resend found, and before a failed check's value is cut, as in T9 (2026-12-31, task #378) | order: mine |
| V3 | `↑` `↓` `j` `k` select; page up and down and the wheel scroll the right side; a click selects a row or presses a key in the bottom line | mine |
| V4 | `c` copies the selected failure; `r` resends it and its row takes the new result. One that now passes stays, marked passed, until the view closes | mine (approved); staying: mine |
| V5 | `esc` or `q` goes back to the line of keys, which counts what still fails | mine |
| V6 | On a terminal under 80 columns the list goes above the detail | mine |

### What copying gives

One failure:

```
GET http://127.0.0.1:8080/v1/customers/42/invoices/7
500 Internal Server Error
request: customer/invoices/get-invoice-by-id
file: /home/me/billing/requests/customer/invoices/get-invoice-by-id.toml

{"error": "relation \"invoices_v2\" does not exist", "trace": "abc123"}

Run it again:
postui suite customer/invoices/get-invoice-by-id -p /home/me/billing --env dev --plain
```

| # | Rule | From |
|---|------|------|
| C1 | All failures: a block like that for each, then one command that reruns just those | mine (approved) |
| C2 | The command is the one `suite/rerun.rs` builds, with these differences: the project's absolute path, the environment and the selector picks (K6) are always given, so it does the same thing from anywhere and at any time; `--plain` is always given, so an agent's run never waits for a key; `-o` and `--show-secrets` are left out, so it can't overwrite the user's report or print secrets | mine |
| C3 | Failed checks are in the block, masked as in V2. Bodies are masked, and cut at 20,000 characters for one failure and 4,000 each for all; a cut says so | mine |
| C4 | Copying goes through the app's `Clipboard` and its settings. The bottom line says `copied`, or why it couldn't | mine |
| C5 | What was copied must still paste after postui exits. On X11 and Wayland the clipboard belongs to a live process, so the builder must check this and handle it | mine |

### Opening the app: `o`

| # | Rule | From |
|---|------|------|
| O1 | `o` opens the full app in the same terminal, on the selected request, with the failed response already in the response pane. Nothing is sent | mine (approved) |
| O2 | The app switches to the run's environment and selector options, and remembers them as if picked there, so it is still on them the next time it opens | mine (approved) |
| O3 | A `--var` has no place in the app. If the run had any, a toast names them, since a resend there won't have them | mine |
| O4 | Quitting the app comes back to the results view, on the same row. Its results stand until resent | mine (approved) |
| O5 | If the project is open in another window, or an agent is editing it, `o` says so in the bottom line and opens nothing | mine (approved: "fine for now"); the agent case: mine |

### Looking through every result: `--inspect`

*2026-12-31, task #376.* The user, after trying the above: "what about an
option to allow the tui to be brought up for 200s as well", and to the design
below "yes, file the ticket and build --inspect". It reverses the non-goal
"Looking through requests that passed". Without the flag nothing changes, and
every rule above holds; with it these come on top.

| # | Rule | From |
|---|------|------|
| I1 | `postui suite --inspect` keeps the request and response of every request, not only of the failures | the wish: you; the rest: mine (approved) |
| I2 | The line of keys always shows at the end, also when everything passed. Then it is `enter look · q quit` (against K1, and K4's exit once nothing fails) | mine (approved) |
| I3 | A run stopped with Ctrl+C, or one that had no request to send, still ends without the keys | mine |
| I4 | The view lists every request in sidebar order, and starts on the first failure, or on the first request when there is none (against V1). Going back to the line of keys drops none of them | mine (approved); the last sentence: mine |
| I5 | The list's heading says how many failed of how many: `1 of 6 failed` | mine |
| I6 | In the view `c`, `r` and `o` work on a request that passed as on one that failed: copied, resent, or opened in the app with its response there and nothing sent | mine (approved) |
| I7 | On the line of keys `c` and `r` go for the failures only. While nothing fails they aren't on it and do nothing | mine (approved); that they do nothing: mine |
| I8 | A request that passed and fails on a resend is a failure like any other from then on: in the counts, for `c` and `r`, in the new table, in `-o`'s file and for the exit status, which is 0 when nothing fails, else 1 | mine (approved) |
| I9 | `--plain`, `--json`, a pipe or a file on either end, a terminal that can't show the live view (`TERM=dumb`) and a compare run refuse it with a usage error before anything is sent, so nothing waits for a key there | mine (approved); `TERM=dumb` and that a compare run is refused with `-i` too: mine |
| I10 | `suite -i` has an `Inspect` row, `off` or `on`, below At once. As Speed and Details are there only while Compare is on, Inspect is there only while it is off, and comes back at the value the form started with | a checkbox: mine (approved); that it is a row like the others, and with Compare: mine |
| I11 | `-i` remembers it, as `inspect = true` in `.postui/suite.toml`, when an ordinary run had it. `--inspect` typed beside a last run that compared starts the form with Compare off: what is typed wins | mine |
| I12 | The run-again line has `--inspect`. The command in a copy doesn't: it is for an agent, and has `--plain` (C2) | mine (approved); the copy: mine |

## 6. How it is built

- **Names:** one resolver, used by `suite`, `run` and the `-i` picker's
  count, from the project's listings. `Which` becomes a scope (a space or
  all) and the resolved targets (request or folder paths).
- **Listing text:** from the same outline the live view uses
  (`suite/outline.rs`).
- **Keeping responses:** `SideRun` keeps a response only for a failed
  result, and only when the keys can show; elsewhere only the cut text of
  E3 is kept. Kept in memory with no cap, as compare runs are. With
  `--inspect` (task #376) it keeps every result's. The kept list is then the
  whole run, so what asks whether a request failed asks its result, never
  whether it is in the list.
- **Results view:** a new module under `cli/suite/`, the model apart from
  the terminal as `picker.rs` has it, drawn with ratatui. It doesn't embed
  the app's response pane, which works by `App`'s actions.
- **Opening the app:** `app()` in `main.rs` gains a start: the request, the
  environment, the selections, the response. The CLI reaches it without
  starting a second process, so the response stays in memory.
- **Files:** `clipboard` settings come from `Config`, project files through
  `Project`. No new file access.
- **The table after a resend** (task #375): a second live view of the run's
  own list, in which the rows that aren't sent are done from the start.
  `Triage` has the whole run's report, without the error bodies: those are
  read again from the kept responses for each new table, so a large one isn't
  held twice and the newest mask is on all of it. A failure's checks are made
  again too, from what their filters gave, which is kept beside the response:
  the mask has to see a value before it is cut. A filter that gives most of a
  large body has that kept as well.

## 7. Costs to know about

- An agent that runs `suite` in a pseudo-terminal, without `--plain`, now
  waits for a key when something fails. The skill already says to pass
  `--plain`; it will say why.
- An agent reading `postui requests` as text loses the URL and file. The
  skill will point at `--json`.
- With `--inspect` (task #376, told to the user) every response stays in
  memory until postui quits, with no cap, and a run where everything passed
  doesn't return to the shell by itself. That is why it is a flag.

## 8. Tests

- Names: each step of N3, each error of N4, folders inside folders, names
  with `--space`, a request and folder of one path, `run` with a folder.
- Listing: the text for a project with two spaces, nested folders, a folder
  with a display name, and a broken request. JSON unchanged.
- Errors: JSON, HTML, empty, binary, long; `--error-lines` at 0, 1 and
  unset, and refused with `--compare`; a secret across the cut; a row
  failed only by a jq check; `error_body` in JSON.
- Keys line: when it shows, as a table over K1's cases; exit status after a
  resend that passes and one that doesn't.
- Results view: the model's keys as text, both layouts, a resend landing.
- Copy: the text for one and for all, masked and cut; its command after a
  run with no flags names the environment and picks, and has no `-o`.
- Fixed settings: the app's saved environment changes between the run and a
  resend, and the resend still goes to the first one.
- App start: request, environment, selections and response in place;
  refused while locked or flagged.
- The table after a resend (#375): the whole screen and its scrollback as
  text, on a stand-in terminal that wraps and scrolls, on screens lower and
  higher than the table. Left by each key; `r` that passes, fails again, is
  stopped; no resend; failures far apart in a tall table; a deleted request;
  warnings that went; a new secret, with and without a result, and one that a
  check's value was cut in. The file after
  each, after a failed write and then a good one, and a pipe.
- `--inspect` (#376): the keys after a run that all passed, and its exit
  status; the view's list and where it starts; `c`, `r` and `o` on a request
  that passed, one that fails on a resend included; its secrets masked in the
  view and the copy; each refusal, with nothing sent; the form's row, what it
  remembers and the run-again line.
- By hand in tmux before merge: the run, the view, `o` and back, and
  pasting after quitting.

## 9. Docs

`README.md`, `docs/guide.md`, the usage texts, `skills/postui/SKILL.md`,
`CHANGELOG.md`; and a dated note in the 2026-11-13 spec on the non-goal
reversed.

## 10. Left to the builder

Colors, spacing, the wording of messages, module layout, how the clipboard
outlives the process (C5), and how the list and detail share the width.
