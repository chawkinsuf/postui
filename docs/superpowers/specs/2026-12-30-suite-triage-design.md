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
- Looking through requests that passed.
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
| K4 | `r` reads the project's files again and runs only the failures with the same settings. The table shows how they go (T1 to T8). The keys then stand for what still fails; if nothing does, the command exits. Ctrl+C stops the resend: a request it didn't finish keeps its earlier result, and the keys come back | mine; the table: task #375, below |
| K5 | The exit status says how things stand at the end: 1 if any request still fails, else 0. `-o`'s file is written again after a resend (F1 to F4), and if the last write failed the status is 1 whatever the resends did | mine; that a resend updates the file: you, task #375, below |
| K6 | The environment and every selector's pick are fixed when the run starts, those that came from what the app had saved included. Resends, `o` and the copied command all use them, so switching environment in the app in between changes none of them | mine |

### The table after a resend

*2026-12-31, task #375.* Until now `r` printed a small table of the failures
below the first one, leaving the results view put the terminal back as it
was, and `-o` kept the first run. The user, after trying it: "i hit resend
from the tui that changed a 400 to a 200. but when it exited, the row didnt
update. couldnt we do that?", and "if i hit resend without opening the tui,
it would update the row right?" So a resend brings the table up to date.

A table too tall for the screen can't be rewritten where it has scrolled
off: "maybe it should print a new table entirely", "because when i would
really care would be if i want to copy it and send it somewhere. so not
updating rows off the screen doesnt help much" (you). So the goal is that
after any resend, one that was stopped included, the terminal and its
scrollback hold **one whole table in one piece**, header to totals, with
every request's latest result, to select and copy. Nothing that isn't part
of it stands inside it.

| # | Rule | From |
|---|------|------|
| T1 | A resend with `r`, and leaving the results view (`esc`, `q`, ctrl+c) after a resend there that landed, brings the row and the lines under it up to date | you |
| T2 | With it go the total row, the counts and the ` OK ` or ` FAIL ` | mine |
| T3 | Every row to redraw is still on the screen, whole (T11), and only postui has written on the terminal since the table was printed (T12): the table is redrawn in place from the first of them down. What is above isn't touched. Every row is one to redraw once there is a secret to hide that wasn't one before (T10) | mine |
| T4 | Otherwise the whole table prints again below, its header included, and what was there stays in the scrollback as it was. Never some in place and some below | printing the whole table: you; the rest: mine |
| T5 | While `r` runs, either way, the rows being sent show their progress as in any live run, and the others have the results they had. While the rows left don't fit on the screen, only those being sent show, under their headers, with `… N more` for the rest: what passed between two failures doesn't hold the second one back from `--jobs` (review round 1). From the view the table is printed once, finished | mine |
| T6 | A request a stopped resend didn't finish has its earlier result in the table, and the badge is ` OK ` or ` FAIL `, not ` CANCELLED ` | mine |
| T7 | Nothing landed in the view: the screen stays as it was, unless there is a new secret to hide (T10) | mine |
| T8 | A request deleted since the run keeps its row, with `no request "…"`. With only such requests to send nothing is sent, so the table stays, but for a new secret (T10), and the note says why | mine |
| T9 | The counts and the total row are of all the rows shown. The time on the totals line stays the first run's, how long the whole run took: a resend of a few requests says nothing of that | mine |
| T10 | A request's warnings go with its result, so a resend replaces them, and the project's own are those of the last resend that landed: one that was dealt with is gone (review round 1). Every result printed again goes through the mask of the run and its resends together, the URL of a request on its way included. A resend that finds a new secret has every row redrawn, since any may show it (review round 3), and that alone is reason enough: it was stopped, or there was nothing to send (review round 4) | mine |
| T11 | A row is on the screen when the terminal, asked where the cursor is, has as many lines over it as the table takes from that row down, counted as they wrapped. What can't be counted for sure counts as gone: text that terminals give different widths, a terminal that draws `…` two columns wide, one that doesn't answer (review round 2) | mine |
| T12 | postui keeps the terminal to itself from the run's start to its end: what is typed while requests are sent isn't echoed, so no key moves the table. When something else had the terminal since the table was printed, the whole of it prints below (T4). That is a new size, which has the terminal lay its lines out again; Ctrl+Z, and the shell; `o`, and the app. With `-o` to a pipe or a device it always does: what reads that may be writing there (review round 2, in place of round 1's list of what may have moved the table). A signal that stops or ends postui does so once the terminal has its modes back, and `fg` takes them away again (review round 3) | mine |

`-o`'s file: "yes, update the -o file too" (you, asked with the first run's
results then gone from it named as the cost).

| # | Rule | From |
|---|------|------|
| F1 | The file is written again whenever the table is printed with another result in it: after each resend with `r` that landed one, a stopped one included, or that found a request deleted (T8), and when the view is left after one that landed. Also after one, either way, that found a new secret (T10), whatever landed. Else it isn't touched | that it is updated: you; when: mine |
| F2 | It holds the whole run with every request's latest result, by the code that wrote it first, so it agrees with the table | mine |
| F3 | A write that fails is a warning, as the first one is. The status and the badge go by the last write: a good one clears an earlier failure | mine |
| F4 | A send made in the app after `o` changes neither the table nor the file (O4) | mine |
| F5 | A pipe or a device (`/dev/stdout`, a named pipe) has the first report only: nobody may be reading the pipe any more, and postui would wait for a reader. The table after a resend then has no `written to` line. A write that fails leaves the file as it was, if postui may read it (review round 1) | mine |

Where the table is on the screen only the terminal knows. Round 1 left it
free to move the table and listed the ways it could, and round 2 found more
of them. So postui now takes the echo away, is told of the two things left (a
new size and Ctrl+Z are signals), and asks for the cursor's line. T12 is
coarser than it could be, on purpose: a new size may have moved nothing, and
the app may have written nothing. The cost is a second table where the first
would have done; drawing over the wrong lines would leave the old row beside
the new one.

The echo is off for the whole run, and not every shell brings it back by
itself after a job: dash doesn't, nor does bash after a script. So Ctrl+Z,
`kill`, a hang-up and `Ctrl+\` wait until postui has given the terminal back, and then
do what they do to any program, the exit status included. Tried under dash,
bash and zsh, with postui run by hand and by a script. A script that runs
postui stops before postui does, and the shell may have the terminal by then:
postui still gives it back, if the shell has left it as postui had it. What
ends postui at once leaves the echo off: `kill -9`, and an abort, as from a jq
check that overflows the stack (#282). So does killing the app or the `-i`
form, as before. `reset` or `stty sane` brings it back.

What this doesn't cover:

- A resize, or Ctrl+Z, while requests are sent leaves a line of the rows in
  progress in that table. The table of the next resend is whole.
- Another program that writes on the terminal by itself, such as a job in the
  background, isn't noticed.
- A terminal that doesn't answer holds each resend up for 0.6 s, and always
  has the whole table printed below. One that answers later than that, over a
  very slow link, has its answer typed at the prompt if postui has ended by
  then, as when the app is quit there.

### The results view

Full screen, on the alternate screen, so leaving it puts the terminal back;
then the table is brought up to date (T1).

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
| V2 | The right side shows, in this order: the request line, the status or why nothing came back, failed checks, the response body, response headers, request headers, request body. JSON is indented. Secrets are masked | order: mine |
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
| C3 | Failed checks are in the block. Bodies are masked, and cut at 20,000 characters for one failure and 4,000 each for all; a cut says so | mine |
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

## 6. How it is built

- **Names:** one resolver, used by `suite`, `run` and the `-i` picker's
  count, from the project's listings. `Which` becomes a scope (a space or
  all) and the resolved targets (request or folder paths).
- **Listing text:** from the same outline the live view uses
  (`suite/outline.rs`).
- **Keeping responses:** `SideRun` keeps a response only for a failed
  result, and only when the keys can show; elsewhere only the cut text of
  E3 is kept. Kept in memory with no cap, as compare runs are.
- **Results view:** a new module under `cli/suite/`, the model apart from
  the terminal as `picker.rs` has it, drawn with ratatui. It doesn't embed
  the app's response pane, which works by `App`'s actions.
- **Opening the app:** `app()` in `main.rs` gains a start: the request, the
  environment, the selections, the response. The CLI reaches it without
  starting a second process, so the response stays in memory.
- **Files:** `clipboard` settings come from `Config`, project files through
  `Project`. No new file access.
- **The table after a resend** (task #375): the live view's `finish` gives
  back a `Table`: the run's list, and how many lines of the screen each line
  of it took. `Live::again` takes it up for a resend, every other row
  already final, to draw over it or below. `Triage` has the whole run's
  report, without the error bodies: those are read again from the kept
  responses when the table or the file needs them, so a large one isn't
  held twice and the newest mask is on all of it.

## 7. Costs to know about

- An agent that runs `suite` in a pseudo-terminal, without `--plain`, now
  waits for a key when something fails. The skill already says to pass
  `--plain`; it will say why.
- An agent reading `postui requests` as text loses the URL and file. The
  skill will point at `--json`.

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
  text, on a stand-in terminal that wraps and scrolls. Left by each key; `r`
  that passes, fails again, is stopped; wrapped rows; error lines that come
  and go; a row on the screen's top line and one line above it; one of two
  rows scrolled off; a new size, and one there and back; each case of T12,
  and what was typed or stopped, which is none; failures far apart in a
  tall table; a secret found by the resend, in the row sent and in one above
  it, and one found when nothing landed. The file after each kind of resend, after a failed write and
  then a good one, and after a write the disk had no room for; a pipe.
- The terminal's modes (#375): a shell with job control on a terminal of its
  own, and postui stopped, continued, ended by each signal, and run by a
  script.
- By hand in tmux before merge: the run, the view, `o` and back, and
  pasting after quitting.

## 9. Docs

`README.md`, `docs/guide.md`, the usage texts, `skills/postui/SKILL.md`,
`CHANGELOG.md`; and a dated note in the 2026-11-13 spec on the non-goal
reversed.

## 10. Left to the builder

Colors, spacing, the wording of messages, module layout, how the clipboard
outlives the process (C5), and how the list and detail share the width.
