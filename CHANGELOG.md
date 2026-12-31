# Changelog

Notable changes to postui, newest first. Versions follow
[Semantic Versioning](https://semver.org/); before 1.0, a release may still
change the project file format.

## [0.6.0] - 2026-12-31

`postui suite` can now compare two environments: `--against <env>` sends
every request to both and says where the responses differ. It also takes the
names of the requests to send, shows what the server said when one fails,
and lets you look through the failures and send them again.

postui 0.5.1 and older can't read a `project.toml` or a request file with
the new `[compare]` table, so a team sharing a project should upgrade
together. A file without one reads as before. At a terminal, `postui suite`
now waits for a key when a request failed: a script that runs it under a
terminal needs `--plain`. The suite no longer shows URLs unless `--columns`
asks for them, and prints the start of the response body under a request
whose status failed, so a CI log has it too. `postui requests` prints a new
layout without URLs and files; a script should read its `--json`.

### Added

- A compare run: `postui suite --against <env>` sends every request to two
  sides at once and says whether the two responses match. A side is an
  environment with its own selections and variables (`--select-a`,
  `--select-b`, `--var-a`, `--var-b`). Without `--against`, `--compare
  exact` compares one environment with itself, for two sets of those. A
  request passes only when both sides pass their checks and the responses
  match. Every request is sent twice, so one that creates or deletes
  something does it on both sides.
  - `--compare exact`, the default, compares the status, the headers and the
    body. `--compare shape` compares the status, the media type and the
    body's structure, for two services with different data. Both stop at the
    status when the two codes start with a different digit, such as 200 and
    400.
  - A `[compare]` table in `project.toml` or a request file lists the
    headers (`skip_headers`) and body paths (`skip`) to leave out.
    `postui check` reports a path that doesn't compile.
  - At a terminal the two sides fill in next to each other, under a header
    that says which is which, with a progress bar for each. A side with no
    response says why, such as `! timeout`. `--jobs` counts per side.
  - A row that differs says how much (`status, 1 header, 5 fields`), and
    `--details` picks what goes under it: `none`, `summary` (the default,
    the first header and the first place in the body that differ), `list`
    (every place, with both values) or `diff` (a line diff of the bodies).
    The last two stop at 100 differences or lines a request, or at what
    `--details-limit` says.
  - Each row says how side B's time compares with side A's (`2.89× slower`),
    and a total row compares the sums. `--speed` picks the factor, the
    difference, both or neither. A time never fails a request.
  - `--plain` and `--json` work for it too, and `-i` has Compare, Speed and
    Details rows.
- `postui suite <name>...` sends only what is named, in an ordinary run or a
  compare run, such as the ones that failed: `postui suite users/list
  users/get`. A name is a request, a folder or a space, by its path as
  `postui requests` lists it or by its display name. One that matches
  nothing, or more than one thing, stops the run before anything is sent.
  The report's heading says `requests (named)`, and its JSON has
  `"named": true`.
- `postui run` takes a request's path inside its space or its display name,
  as well as its full slug, and `--space`, on the commands that have it,
  takes a space's display name.
- `postui suite` ends its table with a total row: the response times of the
  requests that passed, added up. The time on the last line is still how
  long the whole run took. The JSON has the sum as `totals.passed_ms`.
- `postui suite` shows the start of the response body under a request whose
  status failed, with each secret's exact value masked. `--error-lines N`
  sets how many lines, 0 for all of it. The JSON has the text as each
  result's `error_body`. A compare run doesn't have this.
- When a request failed, `postui suite` at a terminal now ends with keys and
  waits for one. `--plain`, `--json` and a pipe never wait, nor does a
  compare run.
  - `enter` opens the results: each failed request's whole response, its
    headers and what was sent. There, `o` opens the request in postui, the
    failed response already there. postui switches to the run's environment
    and selections, and stays on them.
  - `c` copies the failures as text, with a command that runs them again.
  - `r` sends them again, then prints a new table of the whole run and
    writes the file from `-o` again.
  - `q` quits. The exit status is 0 once nothing fails.
- `postui suite --inspect` lets you look through every result after a run,
  those of requests that passed too. It waits for a key each time, and keeps
  every response in memory until you quit. `-i` has it as the Inspect row.
- A `postui suite -i` run starts with the command that does the same run
  again without the picker, to copy and paste. A secret given with `--var`
  is left out of it for the shell to fill in, unless `--show-secrets`.
- The agent skill has a recipe for working through the failures of a compare
  run. It has the agent ask you before it leaves anything out of the
  comparison, loosens a check, or repeats a request that changes data.

### Changed

- `postui suite` no longer shows each request's URL, in the table, the plain
  text and the file from `-o`. Long request names get the room instead.
  `--columns` picks what shows: `method`, `time`, `size` and `url` with
  commas between, or `all`, or `none`. `-i` has it as the Columns row.
  `--json` still has the URL.
- `postui requests` is grouped like the sidebar: spaces, folders and
  requests, each with what to type for it on the right. The text no longer
  has the root, URLs or files; `--json` has them, as before.
- `postui suite -i` now starts from what its last run on the project used,
  where it used to start from the environment and selections postui has open.
  An option given on the command line wins over that. The picks are kept in
  `.postui/suite.toml` and never change what postui has open. A run without
  `-i` neither reads nor writes them.
- `postui suite -i` now lists Space above Environment, below the new Compare
  row, and opens with the cursor on Space.
- Times in `postui suite`'s table now line up on the space before `s` or
  `ms`, and a time in seconds always has a decimal point (`12.0 s`, where it
  was `12 s`). `0 failed` is grey instead of red.
- On the request's Checks tab, an empty status check now always reads `any
  code below 400`, and a new jq check's empty input `jq filter that returns
  true, e.g. .id != null`.

### Fixed

- A variable's tooltip no longer closes the moment the mouse slips off it
  and its `{{token}}`, such as across the row beside the token on the way
  to the tooltip's buttons. It stays up for half a second, and moving back
  onto either keeps it open. A click, the wheel or a key closes it at once.
- In the response pane and the variable tooltip, a mouse selection pressed
  past the end of a line and dragged down onto the start of the next line
  selects nothing, as the body editor does. It used to select the line's
  last character.
- The response tree's Pluck field, Where field and Collect into array now
  build on the filter whose tree is on screen, as the tree's other menu
  items do, instead of on the jq bar's text. Collect into array no longer
  rewrites a saved view.
- A selection in the response that covers no text, such as one empty line,
  no longer copies an empty string over the clipboard. In the Vim profile,
  ctrl+c over `V` on one empty line ends the selection, as in Vim.
- The edit button on the tooltip of a variable that isn't defined now asks
  for the new variable's name and creates it. It used to open the insert
  list, which often had nowhere to insert.
- `postui run` and `postui suite` now mask a secret's value in the URL they
  print, and `run` in the request headers, when it got there without the
  secret's own `{{token}}`: inside another variable, such as one given with
  `--var`, or written out in the request. It used to print. The mask looks
  for the exact value, so one that sending the request changes can still
  show: percent-encoded in the URL of a request with `[params]`, in base64
  in the `Authorization` made from a `user:password@` in the URL, or in
  lowercase in a header's name or the `Host` header.

## [0.5.1] - 2026-11-21

A request's `[checks]` status can now name ranges and comparisons, such as
`200-299` or `< 400`, as well as codes. This patch release adds to the file
format: postui 0.5.0 can't read a request file whose status holds a range
or a comparison, so a team sharing a project should upgrade together. A
file of codes only reads as before. The request's Body tab is now last,
after Checks, so `editor_tab_4` (`4gt` in the Vim profile) opens Checks and
`editor_tab_5` (`5gt`) opens Body: a config that bound `editor_tab_5` to
reach Checks needs `editor_tab_4` instead.

### Added

- A `[checks]` status check takes ranges and comparisons as well as codes:
  `200-299` (both ends included), `< 400`, `<= 399`, `> 499` and `>= 500`,
  mixed with codes, in the request's Checks tab (`200-299, 404`) and in the
  file, where a code stays a number and the rest are strings
  (`status = ["200-299", 404]`, `status = "< 400"`). A response passes on
  any of them. `postui run --json` and `postui suite --json` give each in
  `expected` as the file does. postui 0.5.0 can't read a request file whose
  `status` holds a string; a file of codes only reads as before.

### Changed

- The Body tab's label no longer says `vars` while the body's variables
  are on. The body's `substitute` chip still shows whether they are.
- The request's Body tab is now the last tab, after Checks, since it is the
  one tab a request without a body turns off. The tab numbers follow the
  row: `editor_tab_4` now opens the Checks tab and `editor_tab_5` the Body
  tab, and so do `4gt` and `5gt` in the Vim profile.
- A paste of several lines into the response's jq bar keeps its line
  breaks (shown as `^J`), so a filter with a `# comment` runs as written
  instead of turning everything after the comment into comment. Pasted into
  an empty bar, or over all of its text, blank lines at the start and end
  are dropped. Every other one-line field still joins the pasted lines with
  spaces.

### Fixed

- The response tree's menu items that add to the jq filter (Filter to this,
  Count, Pluck field, Where field, Only items where, Collect into array) now
  work on a filter that ends in a `# comment`. What they add used to land
  inside the comment, so Pluck field did nothing and Collect into array gave
  an error. On a filter that holds a `#`, the added part now starts a new
  line.
- A press on a `{{token}}`'s tip (its buttons or its text) no longer takes
  the caret out of the response's jq bar.
- In the Vim profile, a paste into the request body outside Insert mode
  (in Normal or Visual) now takes Windows line breaks, and lone carriage
  returns, as line breaks, as a paste in Insert mode does. It used to leave
  hidden carriage returns in the body, which were sent with the request.
- A large response whose Tree finishes loading while another request is
  open now counts toward the last three large responses kept loaded. It
  used to stay loaded outside that count until its request was next opened.
- In the response pane and the variable tooltip, a mouse selection dragged
  down past the end of a one-character line, such as a closing `}`, takes
  that character. A selection dragged up from a line's first character past
  the end of the line above selects nothing, as the body editor does. In
  the response pane scrolled sideways, a selection dragged down past a line
  scrolled out of view leaves that line out, whatever its length.

## [0.5.0] - 2026-11-18

Requests can now say what a good response is, in a `[checks]` table that
`postui run` and `postui suite` evaluate and the app edits on a Checks tab.
`postui suite` shows its run live at a terminal and can send several
requests at once. postui 0.4.1 and older can't read a request file with a
`[checks]` table, or a `project.toml` with `jq_limit_ms`, so a team sharing
a project should upgrade together. `ai_cmd` must now be a single command
(see Changed).

### Added

- At a terminal, `postui suite` shows each request as it runs, grouped by
  space, in sidebar order, and ends with a total line. `--jobs N` (`-j`)
  sends N requests at once (the default is still one at a time), and `-i`
  picks the environment, space, selector options and jobs for one run
  without saving anything. `--plain`, a pipe or `TERM=dumb` gives the plain
  text as before. The plain heading gains `jobs N` when N is more than 1,
  and the JSON gains `"jobs"`.
- A request file's `[checks]` table says what a good response is: `status`
  lists the codes that pass, `max_ttfb_ms` and `max_elapsed_ms` are time
  limits, and `jq` lists filters that must each give `true`. `postui run`
  and `postui suite` evaluate them and say which failed. A `status` check
  replaces the rule that a status of 400 or more fails.
- The Manage screen has a Project tab for the project's name and its
  default headers, which are edited like a request's headers.
- A request has a Checks tab that edits its `[checks]`: the status codes
  that pass, the time limits until the first byte and until the last byte
  (the total time), and the jq checks. An empty box says what empty means
  (`no limit`; for the status `any code below 400` while another check is
  set, `run and suite: any code below 400` while none is), a new jq
  check's input says it takes a jq filter that must give true, and the
  footer says what goes in
  the input under the pointer or the keyboard cursor. The response has a
  Checks tab, when the request had checks at the send, with
  a line for each check and `✓` or `✗` on the tab for the response as a
  whole. The response shows as soon as it arrives. Until its jq checks
  have run, the tab's mark is a dim `…` and its one line reads `checking…`.
- `editor_tab_5` can be bound to open the request's Checks tab.
- Each jq check in a request's `[checks]` is stopped after 1 second and
  fails with `stopped at the 1000 ms limit`, in `postui run`, `postui
  suite` and the app alike, so a filter that never ends no longer hangs
  them. A filter in the response's jq bar (a saved view's too), `postui
  run --jq` and `--view` stop at the same limit with the same error, so
  such a filter no longer keeps a CPU core busy until postui quits. The jq
  bar's key completion stops there too and offers the keys it found before
  the stop. `jq_limit_ms` in `project.toml` sets another limit.
- A jq bar run the bar no longer needs (the filter was edited or cleared,
  a new response came, another request was opened) is stopped rather than
  left running to the limit beside the run the bar is waiting for. So is a
  key lookup for completion once another lookup, a new response or another
  request replaces it.

### Changed

- Quitting the app no longer waits for work still running in the
  background, such as a jq run, a response's checks or a cancelled send's
  DNS lookup, so it never hangs after the terminal is given back.
- `postui suite`'s total time (`totals.elapsed_ms` and the plain total) is
  now the run's wall-clock time, not the sum of the requests' times.
- A status code or a jq check listed twice in a request's `[checks]` counts
  once, in the app and in `postui run` and `postui suite`.
- The mark that a body's variables are on is part of the Body tab's label
  (`Body · vars`).
- A text input whose hover text the footer shows, the Manage screen's
  project Name and the Settings tab's text rows among them, shows it too
  when the keyboard selects it, until the mouse is used again. After a key
  or a paste, the footer no longer explains what is under the resting
  pointer.
- `ai_cmd` is now run as `exec env <ai_cmd>`, so it must be a single
  command: nothing after a `;` or `&&` in it runs, and one that starts
  with a shell builtin such as `cd` fails. To run more than one command,
  put them in a script that ends with `exec` and the AI command, and set
  `ai_cmd` to the script. Leading `NAME=value` settings still work, but
  `env` reads them: quote a `$VAR` in a setting's value, and use `$HOME`
  rather than `~`.
- A response now goes when its request goes. A request brought back by
  undoing its delete, or by redoing its create, has an empty response
  pane until it is sent again, and a send still running for a request
  that is deleted is stopped. A renamed or moved request keeps its
  response.

### Fixed

- A request sent before it was saved keeps its response when it is saved
  with a name, and a send still running for it lands on it. Before, the
  response pane went empty at the save, and the next new unsaved request
  showed that response.
- A request sent before it was saved and then discarded, or left for
  another request, no longer leaves its response for the next new
  unsaved request, and a send still running for it stops.
- Cancelling "Describe a filter…", or quitting while it runs, stops the AI
  command. Before, only the shell that started it was stopped, so the
  command could go on running, and spending, with its reply thrown away.
  Esc stops only the program `ai_cmd` names: not the rest of a pipeline,
  and not a tool that a launcher such as `timeout` or `npx` starts.
- When a large response's Tree, or a jq filter's result, finishes loading
  while another of the response's tabs is up, that tab keeps its
  selection, cursor, scroll and search matches. A body that turns out not
  to be JSON no longer moves the view from Headers or Checks to Raw: only
  the Tree tab goes.
- On the Tree tab, while it shows the response's own tree (no filter's
  result is up), a jq filter whose result is `null` or no output, or
  switching the filter off, keeps the selection and sideways scroll, which
  it used to clear.
- On a large response, the jq bar's key completion no longer shows late
  after you open another request while a key lookup is still running. The
  lookup left behind used to throw away the open request's own lookup,
  which then started over.
- A large response opened again after visiting three other large ones keeps
  a selection made on Raw or Headers.
- Going straight back to the first of four large responses opens it at
  once, Tree tab as it was, instead of loading it again.
- A new request named like one deleted earlier no longer opens with the
  deleted request's response. Nor does a duplicate, a request renamed or
  moved to that name, or a request in a space renamed to a deleted
  space's name.

## [0.4.1] - 2026-11-13

Small improvements for variables and the project's default headers.

### Added

- The text of a `{{token}}`'s tip can be selected with the mouse (a
  double click takes a word), and ctrl+c copies it. It copies what the tip
  shows, so a hidden secret copies as dots.
- A `{{token}}`'s dialog for a declared variable's value or a selector's
  option has a Manage control (or `alt+r`) that opens that variable or
  selector in Manage.

### Changed

- The Vars tab also lists the variables in the project's default headers
  that the request sends.

### Fixed

- On the Headers tab, postui's own `Accept` or `Content-Type` is no longer
  listed, struck through, beside a project default header of the same name.

## [0.4.0] - 2026-11-12

Request folders can now be made, renamed and deleted in the sidebar, and
requests and folders moved in and out of them, by mouse or by keyboard.
postui 0.3.0 lists a folder's `.folder.toml` as a broken request, so a team
sharing a project should upgrade together.

### Added

- `+ Folder` in a wide enough sidebar (or `A`) makes a folder, and a folder's
  menu renames and deletes it. Empty folders show and stay. A folder keeps
  its name in a small `.folder.toml`. All of it undoes.
- Requests and folders drag into and out of folders. A closed folder opens
  when the drag rests on it, and where several folders end on one row, the
  pointer's column picks the level.
- A keyboard move: `m` picks up a sidebar row, the arrows step it through the
  places a drag would take it, Enter drops it and Esc puts it back.
- jq filters and the Tree tab read a server-sent events body (as streamed AI
  replies use) one event at a time, as they do NDJSON.

### Changed

- The opt-in curl import button (`curl_button`) is now a notice in the
  corner, with an Import button, the paste key and a close. It shows once per
  command, and not for curl that postui copied itself.
- Requests and folders share one order in each folder, so they can be mixed.
  `postui requests` and `postui suite` follow it.
- A new request or folder usually goes right after the selected row; "New
  request here…" and "New folder here…" put it last in that folder. A curl
  import, or a request moved to another space, goes last.
- The New request prompt and a request's Rename prompt take a name only: a
  `/` typed there is part of the name. A curl import's `# @name` can still
  put it in a folder.
- Manage's "Move all requests…" moves the folders too.
- `alt+↑`/`alt+↓` no longer move sidebar rows; `m` and the row menu's Move
  up and Move down do. Move to space is now `M`.
- A click on a request row opens it when the button comes up, so dragging a
  row never asks about unsaved edits.
- An undo or redo that would write over `project.toml`, `variables.toml`, an
  environment file, `.postui/secrets.toml` or a `.folder.toml` edited outside
  postui (by a `git pull`, say) no longer does so silently: that press takes
  the outside edit back, as a step of its own, with a warning, and undo and
  redo can bring it back like any other step.
- jq and `postui run --jq` treat a body with comments or NaN as not JSON,
  as the Tree tab does.

### Fixed

- Many fixes for project files changed outside postui: reordering the
  sidebar or the environments, and creating, renaming or deleting an
  environment, no longer write over an order changed outside; creating or
  reordering spaces re-reads the project first, so a space directory made by
  hand shows with its requests.
- Undoing or redoing a request rename changes only the name, so later edits
  to the request stay.
- A body nested deeper than 256 levels no longer crashes postui when jq reads
  it.
- After a lost mouse release, the next click no longer starts a drag.
- A menu or dropdown on top closes when postui re-reads changed project
  files, so a row menu can't act on whatever took its row.
- A crash after a trip to `$EDITOR` restores the terminal once, not once per
  trip.

## [0.3.0] - 2026-11-02

postui now works from the command line too, so scripts and coding agents can
read a project, send its requests and check them.

### Added

- Commands for the shell: `projects` lists the projects postui knows; `show`,
  `requests` and `vars` list what a project holds; `check` validates its
  files and variables; `init` starts one; `run` sends a request and prints
  the response; `suite` sends every request and reports status and timing.
  Output is text; most commands print JSON with `--json`. `postui help`
  gives each command's usage and options.
- `postui edit begin` and `postui edit end` mark an agent's edit of a project,
  and `postui edit status` shows it. An edit needs the project closed in
  postui; while one is in progress, postui won't open the project and shows
  "Updates in progress" until it ends. `edit end` checks the project first;
  `--force` ends the edit anyway, for one that is no longer running.
- `postui skill install` installs a Claude Code skill that teaches an agent
  postui's commands and project files, and `postui skill show` prints it.
- Sidebar folders reorder among their siblings, by drag or `alt+↑`/`alt+↓`.
  Their order is saved with the requests' in the space's `order` list in
  `project.toml`, as `"name/"` entries.
- jq filters run over every value of a streamed (NDJSON) body. An error ends
  only that value's run, as in jq.
- A pasted curl command with a `# @name` comment, and nothing to ask about,
  imports without the name prompt. Replace with curl renames the request
  from it.

### Changed

- A project opens in one postui window at a time: a second window refuses
  it with "it is open in another postui window".
- Every request asks for JSON (`Accept: application/json`), a GET included,
  unless a header or project default sets `Accept`.
- The variable tooltip waits until the pointer rests on a token for half a
  second.
- A click on an auto header or a referenced variable row moves the table
  cursor to it.
- A curl import takes at most 50 commands at a time.

### Fixed

- Many fixes to the Variable Manager, request renames, the response pane,
  the footer and the Vim profile.
- The value dialog no longer writes an empty value when confirmed untouched.
- A curl import and Replace with curl stop while a Variable Manager or
  Settings input holds a value it can't save.

## [0.2.0] - 2026-10-27

The first public release. postui is a terminal HTTP client where everything
works by mouse or by keyboard, and requests are plain TOML files in a project
folder, so they diff cleanly and live in the repo they belong to. The
[README](https://github.com/chawkinsuf/postui#readme) covers what it does and
how to install it.
