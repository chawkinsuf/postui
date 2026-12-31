# Using postui

Everything below works with the mouse and from the keyboard.

## Keys

The first launch asks which keys you want: arrows and Enter, or Vim. Either
way, you don't need to learn them from a page:

- the **footer** always shows the keys for whatever has focus;
- the **command palette** (`ctrl+p`) searches every command and shows its key;
- `keys.toml` changes any of them ([configuration](configuration.md)).

This guide names only a few keys: the ones you need to find everything else,
as the arrows profile spells them, and the jq bar's editing keys, which the
footer doesn't list. On macOS, `alt+` keys are `opt+`; for
`opt+` letter keys, turn on your terminal's option-as-alt setting
(`postui --setup` says how).

## Projects and spaces

A project is a folder with a `project.toml`. Run `postui <directory>` to open
one, or to create one there; with no argument postui opens the last project.
The header's project chip switches between the projects you've opened.

Requests are grouped into **spaces**: top-level folders under `requests/`.
One space shows at a time, and each remembers the request you had open; the
header's space chip switches between them. Inside a space, requests can sit in
folders, which fold. "Folder: new" in the palette makes one, as does
`+ Folder` at the top of a wide enough sidebar; a folder's menu renames or
deletes it.

Drag a request or a folder to move it, into and out of folders too; resting
on a closed folder opens it. From the keyboard, the move key picks a row up,
the arrows step it, Enter drops it and Esc puts it back. A request can also be
moved to another space.

The **Manage** screen (`alt+r`) edits a project's variables, environments and
spaces, its name and default headers (the Project tab), and has a Settings tab
for postui itself.

## Editing a request

The URL line holds the method and the URL. Under it are tabs for Headers,
Params, Vars, Checks and Body:

- **Headers and Params** are tables. A row's checkbox switches it off without
  deleting it. The Headers tab also lists the headers postui adds for you,
  such as `Accept` and the project's default headers (sent with every
  request, and edited on the Manage screen's Project tab); the pencil on one copies
  it into the table so you can change its value. A few, like `Host`, belong to
  the HTTP client and can't be changed.
- **Vars** sets values for this request alone, and lists every variable the
  request uses, including those in the project default headers it sends,
  with the value it has now.
- **Checks** says what a good response is: the statuses that pass, as
  codes, ranges and comparisons such as `200, 201-204, < 400` (left
  empty, any code below 400 passes: in `run` and `suite` always, in the app
  once another check is set), limits in
  milliseconds on the time until the first byte and until the last byte (the
  total time, until the response has fully arrived), and jq checks that must
  each give `true`. They are judged each time the request is sent.
- **Body** is a JSON editor that can format or minify the body, or open it in
  your `$EDITOR`.

Send sends, and turns into Cancel while the request is in flight. Saving
writes the request to its file; discarding throws unsaved changes away. A
request can also turn off TLS verification.

Everything undoes: edits, deletes, renames, moves and reorders, including ones
made in another request or on the Manage screen.

If `project.toml`, `variables.toml`, an environment file,
`.postui/secrets.toml` or a folder's `.folder.toml` was edited outside postui
(by a `git pull`, say), the undo or redo that would write over it takes that
edit back instead, as a step of its own, and a warning names the file. Undo and
redo treat that step like any other, so the outside edit can be brought back.

## Environments, variables and secrets

A `{{name}}` in the URL, params or headers is filled in when the request is
sent. In the body it's sent as written until you switch body substitution on
for that request. Values come from:

- **`variables.toml`**, which declares each variable, with an optional
  description and default;
- **`environments/<name>.toml`**, which sets values for one environment. The
  header's environment chip switches environments;
- **secrets**: a variable declared with `secret = true` keeps its value in
  `.postui/secrets.toml`. When postui creates `.postui/` it puts a `.gitignore`
  in it that keeps the whole folder out of git, whatever your repo's own
  `.gitignore` says; delete it if you do want `.postui/` committed. postui asks
  for a secret's value the first time a request needs it.

A **selector** bundles several variables into named options, so you can switch
them together, such as a region that sets both a host and a key. Its options
can differ per environment or be shared by all.

In the editor, hovering or clicking a `{{token}}` opens a tip with its value
and where it comes from, and selected text can be turned into a new variable.
The tip's text can be selected with the mouse and copied. A token's dialog for
a declared variable's value or a selector's option has a Manage control that
opens that variable or selector on the Manage screen.

## The response

The response pane shows the status, timing and size, with three views: Tree,
Raw and Headers. The tree folds and unfolds, the response can be searched, and
its toolbar copies the body, saves it to a file or opens it in `$EDITOR`.

When the request has checks, a fourth view, Checks, lists each one with a `✓`
or a `✗`, and the tab wears the mark for the response as a whole. Without a
status check, a status of 400 or more fails the response. The response shows
as soon as it arrives; while its jq checks are still running, the view says
`checking…`.

### The jq filter

`alt+q` (or 󰈲 in the response header) opens the jq bar, which filters a JSON
response live as you type. The filter is saved with the request. Leaving the
bar keeps the filter on; the bar's switch turns it off without deleting it, so
the full body shows until you turn it back on. A filter that yields only
`null`, or nothing, keeps the full body on screen and says "invalid filter",
so a half-typed path doesn't blank the response you're reading. Several
outputs run together, one after another, as `jq` prints them. A filter still
running after 1 second is stopped with an error that says so, and a jq check
stopped that way fails; `jq_limit_ms` in `project.toml` sets another limit,
in whole milliseconds from 1 up.

As you type, the bar completes what you're most likely writing: after a `.`,
the keys the filter has reached at that point in the response; otherwise jq's
builtins (`leng` → `length`). By default the candidates are listed under the
bar: `Tab` steps through them, `shift+Tab` steps back, and `Enter` takes the
selected one. `jq_tab = "ghost"` shows the best one after the caret instead,
where `Tab` cycles and `Right` or `End` takes it
([configuration](configuration.md)).
Inside a path, `ctrl+backspace` deletes back to the previous `.`, so
`.data.items[0]` becomes `.data.` and then `.`.
A filter pasted over several lines keeps its line breaks, shown as `^J`, so
a `# comment` in it ends at its line.

**Views** save filters by name, so a request can keep several and switch
between them.

Right-click any line of the tree for filters written for you: Filter to this,
Count, Pluck field…, Where field…, Only items where…. Each replaces the bar's
text with a filter built on the one behind the tree on screen, with no view
picked, so a saved view stays as it was. Pluck field… and Where field… first
ask which field. Where field… leaves the value to compare with for you to type,
with the caret in the bar where it goes. While the filter behind the tree
gives more than one output, these are greyed out and Collect into array
appears; it wraps the outputs in one array, which brings them back.
**Describe a filter…**
(also in the palette) sends the response's *structure*, its key names and
types but never its values, to the command in `ai_cmd` (`claude -p` by
default) and puts the filter it writes in the bar. postui asks before the
first send. Filters run in jaq, the jq engine built into postui, which has no
file or process access, so a filter the AI writes can only reshape the
response on screen.

## curl

Paste a curl command into the sidebar to import it as a new request. Several
commands import one after another, and a `# @name list-users` comment above a
command names it. From the palette, a request can be copied as a curl command,
or have its contents replaced by the curl command on the clipboard.

postui can also tell you when the clipboard holds a curl command, with a
notice in the corner. Its Import button imports the command, as a paste into
the sidebar does, and × closes it. It stays while the pointer is on it, and it
shows once for each new command. It's off by default, because it means reading
the clipboard unasked, which on macOS can bring up the pasteboard privacy
notice. Turn it on with `curl_button` ([configuration](configuration.md)).

## Mouse

Every control clicks: the header's chips open their choosers (the keycap pill
beside each cycles it), sidebar rows open requests, the method opens its
dropdown, Send sends, tabs switch, the JSON tree folds, and footer chips run
their action. Drag the dividers between panes to resize them, and drag
scrollbars. Clicking outside a chooser or most dialogs closes them; the few
that need an answer, like the first launch's keys question, stay. Right-click
a sidebar row, a table row or the response tree for its menu.

Mouse capture turns off your terminal's own drag-to-select. To select text for
your terminal to copy, hold `Shift` while dragging; most terminals bypass
capture for that.

## Command line

Outside the app, `postui` is also a command for scripts and coding agents: it
lists a project's requests and variables, checks the project, and sends one
request or all of them. The README's [command line](../README.md#command-line)
section has examples, and `postui help` lists every command.

At a terminal, `postui suite` shows each request as it runs, grouped by
space. The list ends with a total row, the times of the requests that passed
added up, then a line with the counts and how long the whole run took:

```
  total of 5              1.54 s

  FAIL   6 requests · 5 passed · 1 failed · 2.0 s
```

`total of 5` says how many requests are in the sum, and it is just `total`
when every request passed. There is no total row when none did.

`--columns` picks what the table shows beside each request's name and
status: `method`, `time`, `size` and `url`, with commas between, or `all`, or
`none`. Without it you get `method,time,size`, which leaves long names room:

```sh
postui suite --columns all          # the URL too
postui suite --columns time         # only the time
```

The plain text and the file from `-o` have the same columns. Without `time`
there is no total row. `--json` always has everything, and a compare run,
which has columns of its own, doesn't take `--columns`.

At a terminal, why a request couldn't be sent is at the end of its row, or on
the line under it when it doesn't fit there. A request that failed on its
status has the start of the response body under its row:

```
  ✗ GET    Get invoice by ID  500    2 ms    71 B
      {"error": "relation \"invoices_v2\" does not exist", "trace": "abc123"}
```

JSON is put on one line. Other text keeps its lines, without the blank ones.
At a terminal that is 3 lines at most, in plain text 10 lines and 1,000
characters, and a cut ends in `…`. `--error-lines N` shows N lines instead,
with no limit on characters, and `--error-lines 0` the whole body. An empty
body says `(empty body)`, one that isn't text `(not text)`. Secrets are
masked, [within limits](#secrets-in-the-output). A request that failed only
another check has that check's line and no body. `--json` has the same text
as plain text does, in each result's `error_body`, whatever `--error-lines`
says. A compare run has none of this: it has `--details`.

When something failed, a run at a terminal ends with a line of keys and
waits:

```
enter look · c copy failures · r resend failures · q quit
```

- `enter` opens the results: the failed requests in a list, and beside it (or
  under it, in a terminal narrower than 80 columns) the whole response, its
  headers, and what was sent.
- `c` copies every failure as text: the request, its status or why there is
  no response, the checks that failed, its file and the start of the response
  body, then a command that runs them again. You can paste it to a coding
  agent.
- `r` sends the failed requests again, to the environment and options the run
  used. It reads the project's files again, so what you fixed in them counts.
- `q`, `Esc` or Ctrl+C quits. The exit status is 1 if anything still fails,
  and 0 once nothing does.

In the results, `↑`/`↓` or a click select a request, and `PgUp`/`PgDn` or the
mouse wheel scroll its details. `c` and `r` copy and resend the selected
request; one that passes now gets a ✓ and stays until you leave. `Esc` goes
back to the line of keys.

A resend prints a new table below the old one, with the latest result of
every request in the run, ready to copy. From the line of keys it prints as
the requests are sent; from the results it prints once, when you leave them.
The time on its last line stays that of the first run. A file from `-o` is
written again with the same results. A pipe or a device, such as
`/dev/stdout`, gets the first report only.

`o` opens the selected request in postui, the failed response already there.
Nothing is sent. postui switches to the run's environment and selector
options and stays on them the next time you open it. A variable you gave with
`--var` isn't set there, and a message names it. Quit postui and you are back
in the results. `o` says so and opens nothing while the project is open in
another postui window, or while an agent is editing it.

Secrets are masked in the results and in what you copy, unless the run had
`--show-secrets`. A secret in another form, such as percent-encoded in a URL,
can [still show](#secrets-in-the-output), so look before you paste a copy
somewhere public. After `o`, postui shows the response as it came, secrets
included. A send in postui changes neither the table nor the file from `-o`.
If that file couldn't be written the last time, the exit status is 1.
There are no keys after a compare run, a run you stopped, or one with
`--plain` or `--json`, or when the input or output isn't a terminal.

`--inspect` lets you look through every result, not only the failures. The
keys then show after every run, also when everything passed:

```
enter look · q quit
```

The results list every request in the sidebar's order, start on the first
failure, and say how many failed (`1 of 6 failed`). There, `c`, `r` and `o`
work on a request that passed as on one that failed. One that fails when you
resend it counts as a failure from then on. On the line of keys, `c` and `r`
are still for the failures only. postui keeps every response in memory until
you quit, however large. `--inspect` is an error with `--plain`, `--json` or
a compare run, or when the input or output isn't a terminal.

`--jobs N` (or `-j N`) runs N requests at
once; the default is one at a time. Requests that depend on each other
(create, then delete) may race when more than one runs at once. `-i` opens
a picker for the environment, space, selector options and jobs before the
run. Its Columns row is `--columns` and its Inspect row `--inspect`; a
compare run has neither. The picker starts from what the last `-i` run on
the project used, and an option given on the command line wins over that:
one a compare run doesn't take, such as `--columns`, opens it with Compare
off.
The picks are kept in `.postui/suite.toml`; they never change the
environment or selections the app has open, and a run without `-i` neither
reads nor writes them. Esc or `q` cancels the picker with exit status 1,
Ctrl+C with 130, and nothing is sent or kept. A pipe, `--plain` or
`TERM=dumb` gives plain text instead.

`postui requests` lists the requests grouped like the sidebar, with what to
type for each on the right:

```
Customer API                 customer
  invoices/
    GET  Get invoice by ID   invoices/get-invoice-by-id
    GET  List invoices       invoices/list-invoices

Admin API                    admin
  GET  Health                health
```

A folder has a path there too when its directory's name differs from its
own. `--json` lists each request's full slug, URL and file.

Name requests, folders or spaces to send only those, for example the ones
that failed:

```sh
postui suite invoices/list-invoices "Get invoice by ID" --env v1 --against v2
```

A name is a path from that list, with or without the space in front
(`customer/invoices`), or a display name. A folder sends everything in it,
and a `/` after its path tells it from a request with the same path. A name
that matches more than one thing is an error that lists them. `--space`
takes a space's slug or display name, and looks names up in that space
only. The requests go out in the sidebar's order whatever order you name
them in, each once. A name that matches nothing stops the run before
anything is sent. Names work in an ordinary run and a compare run, and with
`-i`, where a Requests row takes the Space row's place. The report's heading
says `requests (named)` in place of the space, so it isn't taken for a full
run. `postui run` takes a request's name the same way, but has no `--space`:
where a name matches more than one request, give it the full slug.

A run started from the picker begins with the command that does the same
again, to copy and paste:

```sh
postui suite --env dev --select region=eu --jobs 4
```

It names what the picker chose and every option typed beside `-i`, so it
gives that run whatever is picked later in `-i` or in the app. Paste it in
the same directory: a `-p` or `-o` path is as you typed it. A secret given
with `--var` is not printed. The command has
`--var token="${postui_token:?}"` instead, which takes the shell variable
`postui_token` and refuses to run without it; `--show-secrets` prints the
value. For `--var-a` and `--var-b` the variables are `postui_token_a` and
`postui_token_b`. Anything else on the line that holds a secret, such as the
`-o` path, is left to a shell variable too.

A request fails the suite on a status of 400 or more. To test more than the
status, give the request file a `[checks]` table: `status` names the
statuses that pass (codes, ranges or comparisons) in place of that rule (so a
request can expect a 404),
`max_ttfb_ms` and `max_elapsed_ms` limit the time in milliseconds to the
first byte and to the last, and `jq` lists filters that must each give
`true`:

```toml
[checks]
status = 200
max_elapsed_ms = 2000
jq = ['.items | length > 0', '.items[0].id == 42']
```

`status` takes a code as a number, and a range (both ends included) or a
comparison (`<`, `<=`, `>`, `>=`) as a string, one or a list of them:
`status = ["200-299", 404]` or `status = "< 400"`. A response passes on any
of them. Any string reads as the request's Checks tab reads its text, so
`"200"` is the code 200, and postui saves a code back as a number. postui
0.5.0 can't read a request file whose `status` holds a string.

`postui suite` and `postui run` both evaluate them and say which failed. In
the app, the request's Checks tab edits them and the response's Checks tab
shows how the last send did.

A compare run sends every request to two sides at once and says, for each,
whether the two responses match. A side is an environment with its selector
picks and variables, so the two sides can be two environments, or one
environment with different picks:

```sh
# two environments, compared exactly
postui suite --env v1 --against v2
# one environment, two options of a selector
postui suite --compare exact --select-a region=east --select-b region=west
# two different services: status, media type and structure only
postui suite --env legacy --against rewrite --compare shape
```

Side A uses `--env` (or the environment postui has open), side B uses
`--against`, or side A's environment without it. `--select` and `--var` set
both sides; `--select-a`, `--select-b`, `--var-a` and `--var-b` set one. Each
side works down the list on its own, `--jobs N` at a time, and never waits
for the other. At a terminal, each row shows both sides' mark, status and
time, then `match` or `differs`. A row that differs says how much
(`status, 1 header, 5 fields`) and has what differs under it. A bar for
each side shows how far it has got; the screen stays with the slower side.
A header at the top of the table says which side is which: the two
environments, or `A` and `B` when both sides use one, then each selector
whose pick differs and each variable only one side was given (`set` under
that side, never its value). It has five lines at most. Its `│` stands over
the one in the rows, side A's values end at it and side B's start after it,
and the names are on the far left:

```
  env            staging-eu-west-blue │ staging-eu-west-green
  region                         east │ west
main
  ✓ GET    Request 01  ✓ 200   52 ms  │ ✓ 200  502 ms   9.65× slower  match
```

A value can be longer than its side's column. Side A's has the room left of
the `│`, which follows the request names. When that is too little, the `│`
and both sides' columns move right, at most ten columns, if the terminal has
them to spare. With `--details none`, the room for how much differs is not spare.
Side B's has the room up to the terminal's edge. A value that doesn't fit is
cut in the middle, its start and end kept (`customer-port…staging-blue`). The
first line of the run names each of them in full, side A left of each `↔`.
Once the header scrolls off the screen, or resizing the terminal moves the
rows' `│` away from the header's, a copy with a blank line above and below it
stays over the rows still to finish.

The table ends with a total row, each side's time summed under its column:

```
  total of 5                 1.54 s   │       1.90 s    1.23× slower

  FAIL   6 requests · 4 passed · 2 failed · 2.0 s
```

Only requests that passed their checks on both sides are counted.
`total of 5` says how many those are, and it is just `total` when every
request counts. There is no total row when none does. The time on the last
line is how long the whole run took.

Between side B's cell and `match`, each row says how side B's time compares
with side A's: `2.89× slower`, `3.36× faster`, or `equal` when the two are
the same to the millisecond. `--speed diff` shows the difference instead
(`+231 ms`), `--speed both` shows the two, and `--speed none` neither. The
number is green when side B is faster and red when it is slower. A row
where a side failed its checks gets no comparison. The total row says the
same of the two totals. Times are only
shown: they never make a request fail. Each side sends a request once, so
one row's factor carries the network's jitter and can tip the other way on
the next run with nothing changed; the total row's factor is the steadiest
number a run gives.

A side with no response says how it ended in place of its status and time,
with the full reason under the row:

- `! timeout`: nothing arrived for as long as `--timeout` allows (30 seconds
  unless you change it), before the response or partway through its body.
- `! no response`: the connection was refused or dropped, or couldn't be
  made at all (an unknown host or an untrusted certificate, for example).
- `! redirect`: the server answered with a redirect that can't be followed:
  a loop, or one to an address that isn't `http` or `https`.
- `! not sent`: the request never went out, for example because a
  `{{variable}}` has no value on that side.

On a terminal too narrow for the rows they don't wrap, and their columns
still line up: how much differs is left out first, then the names are
shortened, all alike, to about 12 characters, then the time column is
left out, then the names are shortened further, then side B's column is
left out, then side A's, and a line under the header says which are
hidden. The total row leaves out the same columns.
Past that the end of each row is cut. A row printed stays as it was when
the terminal is widened later. The lines under a row are printed whole.
`--plain` and `-o` always have the whole row.

In `-i`, the Compare
row turns a compare run on, and the rows with two values change on both
sides at once. Tab on such a row moves to side B alone, then side A alone,
then both again, and the other rows follow: the side stays as you move
between them, until the next Tab. On the cursor's row, the value on that
side, or both, is highlighted and keeps its `‹ ›` arrows. On both, a row whose two values differ takes side A's
next value on both sides. A Speed row, after At once, picks what `--speed` does.

`--details` says what goes under each row that failed:

- `summary`, the default: a failed check, the full reason a side has no
  response, and the first header and the first place in the body that differ,
  each with how many more there are.
- `none`: nothing, so the run is one line a request.
- `list`: every place that differs, with what each side has there.
- `diff`: the headers as `list` has them, and a line diff of the two bodies.

`list` and `diff` are for looking into one request, or a few, by name:

```sh
postui suite main/orders --env v1 --against v2 --details list
```

```
    header x-served-by
      v1  a
      v2  b
    .total
      v1  120
      v2  118.5
    .items: 2 items vs 3
      v2  [2] {"sku":"C-3","qty":1,"price":0}
    .customer.phone: only on v2
      v2  null
```

The places are jq paths, so one can go into `skip` as it is (below). Arrays
compare by position: an item added at the start of one makes every item
after it differ. `diff` shows it as the one item:

```
    --- v1
    +++ v2
    @@ .items[0] @@
      {
        "items": [
          {
    +       "id": 0
    +       "name": "n0"
    +     }
    +     {
            "id": 1
            "name": "n1"
          }
```

A diff is of what was compared: the `skip` paths are left out, an object's
keys are sorted, and `1` and `1.0` are the same. It has no commas. An `@@`
line gives the path of the object or array its first change is in, both
paths when the sides' differ. Bodies that aren't JSON are compared line by
line. `diff` needs `--compare exact`, and a body whose diff would take over
5 seconds is listed instead.

Both print up to 100 differences, or lines of a diff, for each request, and
up to 100 headers, then say how many are left. `--details-limit 1000` prints
more and `--details-limit 0` all of them, with the values and lines of text
that are otherwise cut to 200 characters whole, and every extra item of a
longer array, not the first 3. Secrets are masked,
[within limits](#secrets-in-the-output), but the rest of the two responses
prints as it came, into the `-o` file too. A secret that is itself JSON is
masked only where its exact text appears, so if a server sends it back as an
object, any report that prints values can print the ones in it.
`--json` has its own list and ignores both flags. In `-i`, the Details row picks between the
four, `diff` only while Compare is at `exact`.

A request passes only when both sides pass their checks and the two
responses match, so two sides that fail alike still fail. A request that is
meant to fail says so in its checks (`status = 404`), and then both sides
pass.

`exact`, the default, compares the status, every header but the skipped
ones (names compare without case), and the body. A JSON body compares as
values: key order and whitespace don't count, array order and length do,
and a stream compares value by value. A body counts as JSON only when it is
valid UTF-8 and parses; any other body compares as bytes, and a JSON body
against one that isn't differs.

`shape` is for two services with different data: it compares the status,
the media type of `content-type`, and the body's structure, never its
values. An array's items merge into one shape, so its length doesn't count
and an empty array matches any array; a key some items lack still counts as
there, and a key one side never has differs. A null is data: a place where
one side has only nulls matches whatever the other side has there. Other
kinds must agree, so a string against a number differs, and so does a field
that is always a string on one side and sometimes a number on the other.
Unless both bodies are JSON, `shape` compares nothing in them.

When the two status codes start with a different digit, such as 200 and 400,
the comparison stops there, for `exact` and `shape` alike: an answer and an
error have little in common, so nearly everything else would differ too. The
row says `status`, and the line under it says the headers and body were not
compared. Codes with the same first digit, such as 200 and 201, are compared
in full.

A `[compare]` table says what a comparison leaves out:

```toml
[compare]
skip_headers = ["x-request-id", "etag"]
skip = ['.timestamp', '.items[].id']
```

It can go in `project.toml`, for every request, and in a request file, for
that one; the two lists add together. `skip_headers` names headers not to
compare, beside `date`, `age` and `content-length`, which never are. `skip`
lists jq paths removed from both JSON bodies first, as jq's `del` removes
them; a path that finds nothing in a body, or can't apply to it
(`.items[]` where `items` is a string), removes nothing from it. A path
that doesn't compile fails the request's comparison, and `postui check`
reports it. Each removal is bound by the jq time limit (`jq_limit_ms`), and
one stopped at it fails the comparison. A run with two identical sides
shows what changes from one call to the next, which is what goes in these
lists. An ordinary run ignores the table, but postui 0.5.1 and older can't
read a file that has one.

Two known limits. A server-sent events stream is compared by its events'
JSON data only: event names, ids, comments and events whose data isn't JSON
(`[DONE]`) are not compared. And jaq, the jq engine postui uses, refuses some
skip paths that jq accepts, and such a path removes nothing from that body: a
slice of a value that is null or missing (`.items[].tags[1:]` where some
item's `tags` is null), and any float index, even a whole one like `1.0` or
a computed `2/2`.

Every request is sent twice, so a request that creates or deletes something
does it on both sides. And two sides on one server share its load: each is
timed while the server is also serving the other.

### Secrets in the output

`postui run` and `postui suite` print `●●●●●●` in place of a secret's value,
unless you give `--show-secrets`. They look for the exact value, so a secret
in another form can still show:

- **In a response**, when the server sends the secret back changed, such as in
  base64, percent-encoded or JSON-escaped, or when a jq filter changes it. A
  secret that is itself JSON can show in parts.
- **In the request**, when the secret is inside another variable or written
  out in the request, and sending the request changes it. It is
  percent-encoded in the URL of a request with `[params]`, in base64 in the
  `Authorization` made from a `user:password@` in the URL, and in lowercase in
  a header's name and the `Host` header.

In those places in the request, a secret put in by its own `{{token}}` is
hidden. A secret shorter than 4 characters isn't looked for, and
`postui check` warns about it. `postui run -o` without a filter writes the
body to the file as it came, secrets included.

`postui vars` masks only the variable declared secret, not another variable or
a selector option that holds the same value. The other commands mask nothing:
they print names, URLs and jq filters as your project files have them. An error
about a `project.toml`, `variables.toml` or environment file that doesn't
parse quotes the line as it is, also from `run` and `suite`. One about
`.postui/secrets.toml` quotes nothing.
