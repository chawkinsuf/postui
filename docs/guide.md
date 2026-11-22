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
space, and ends with a total line. `--jobs N` (or `-j N`) runs N requests at
once; the default is one at a time. Requests that depend on each other
(create, then delete) may race when more than one runs at once. `-i` picks
the environment, space, selector options and jobs for that one run, and
saves nothing. Esc or `q` cancels the picker with exit status 1, Ctrl+C
with 130, and nothing is sent. A pipe, `--plain` or `TERM=dumb` gives plain
text instead.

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
