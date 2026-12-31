# `suite -i` remembers its last settings

Task #350, 2026-12-20. Branch `suite-last-settings`.

Approved 2026-12-20: four questions went to the user on the ticket (where
the settings are kept, when they are saved, plain `postui suite`, the
app's own state), each with what is built as option A. The answer was a
bare `A` to each, so L5 to L8 are `mine (approved)`. The other `mine`
rules were listed for veto and drew no comment.

Review round 1, 2026-12-20 (all three `mine`, for veto):

- L13 now says what is checked before the form: only what was typed. As
  first built, side A's remembered environment was loaded on every `-i`,
  so one whose file no longer parsed refused `-i` with no flags, where
  before this task the same command opened the form.
- L3 now says what a selector row shows when a typed `--select` does not
  fit a side's environment: the last run's pick. As first built it
  skipped to what the app has saved.
- L4 and Costs now name a limit: a selector the last run left at `(none)`
  is not remembered as unset. Nothing was built for it.

Review round 2, 2026-12-20 (`mine`, for veto):

- L13's refusal of a typed `--select` now says which environment it was
  checked in when that is the last run's. As built it gave only the run's
  words, `selector "region" has no options here`, and after a run in dev
  with prod open in the app, `-i --select region=eu` read as refused in
  prod, where `postui suite --select region=eu` runs.
- Two other shapes were tried or weighed and not built. Checking in the
  environment the run without `-i` uses (prod, in that example) refuses
  `-i --select customer=globex`, an option of dev's, which is L2's own
  case, and opens the form in dev for a `--select region=eu` that then
  shows on no row.
  Not checking when the environment is the last run's opens the form for
  a mistyped `--select` and drops it. Each lets Enter send a run without
  a `--select` that was typed, so the refusal stays.

## 1. The ask, and what it changes

The ticket, in the user's words:

> If i run `postui suite -i` and run something, if i run that command
> again, it should prefill the last settings that were used. If settings
> are passed in the cli explicitly, those should override the saved value
> from the last run.

Today the picker saves nothing, by an earlier ruling:

- suite live view spec (2026-11-13) non-goals: *Saving anything the picker
  chose: "don't save the picks" (you). The CLI never writes into the
  project, and still doesn't.* And §7: *Nothing is written: picks live for
  this run only.*
- suite compare spec (2026-12-20) §13: *The run that follows is exactly
  the one the matching flags would give. … Nothing is saved.*
- `postui suite --help`: *Nothing is written to the project.* The guide:
  *`-i` picks … for that one run, and saves nothing.*

The ticket reverses that for `-i`, so those rows change (dated notes are
added to both specs). What the earlier ruling protected still holds: the
picks never become the environment or the selections the app has open
(L8).

In the code: `picker::form_of` builds the form from the command line
(`--space`, `RunOpts`, `CompareOpts`, `--jobs`) over a `Catalog` read from
the project; `pick` returns the picks as if they had been flags. Two
things are lost before the form is built and are needed now: whether
`--jobs` was typed (`Command::Suite.jobs` is already defaulted to 1) and
whether `--compare` was typed (`CompareOpts.strictness` is already
defaulted to `exact`). `--env`, `--space` and `--against` are still
`Option`s there.

## 2. Rules

| # | Rule | From |
|---|---|---|
| L1 | After Enter in `suite -i`, the next `suite -i` on that project starts from the settings that run used | you |
| L2 | A setting given on the command line wins over the last run's | you |
| L3 | Row by row: the typed flag, else the last run's value, else today's default. `--compare` is the Compare row, `--space` Space, `--env` side A's Environment, `--against` side B's, `--select` a selector on both sides, `--select-a`/`--select-b` on one, `--jobs` At once. `--against` without `--compare` turns Compare on and keeps the last run's strictness if that was a compare run, else `exact`. A selector row, on each side: the typed `--select` if that side's environment has its option, else the last run's pick if it has that, else what the app has saved there | mine (the selector sentence: review round 1) |
| L4 | What is remembered: Compare (`off`, `exact`, `shape`), Space, each side's Environment, each side's selector picks, At once, a compare run's Speed row (task #355, added 2026-12-20: `speed` when not `factor`; mine, applying L1), and its Details row (task #353, added 2026-12-20: `brief = true` when `hidden`; mine, applying L1). Not `--var`, `--var-a`, `--var-b` (they may be secrets, and the form never shows them), nor `--timeout`, `-o`, `--plain`, `--show-secrets`. Nor that a selector was left at `(none)`: see Costs | mine |
| L5 | Saved when Enter is pressed, whatever the run then does (a failure, a Ctrl+C mid-run). Esc, `q` and Ctrl+C in the form save nothing | mine (approved), 2026-12-20, question 2: A. Not picked: saved only after a run that finishes |
| L6 | Only `-i` reads or writes it. `postui suite` without `-i`, and `postui run`, are as before and write nothing | mine (approved), 2026-12-20, question 3: A, for `postui suite` without `-i` (the ticket is about `-i`). Not picked: plain `postui suite` starts from the remembered settings too. `postui run` was not asked about: mine |
| L7 | Kept per project, in the project's local folder: `.postui/suite.toml`, a file of its own | mine (approved), 2026-12-20, question 1: A. Not picked: the user's config folder, keyed by the project's path |
| L8 | The app's own state is untouched: the picks do not become the environment or selections postui has open. Once a run is remembered, `-i` starts from that run's environment (L1, L3), not from the one the app has open | mine (approved), 2026-12-20, question 4: A. It keeps "don't save the picks" (you, 2026-11-13) for the app's state. Not picked: `-i` always starts from the app's open environment and remembers only the rest |
| L9 | A remembered value the project no longer has falls back for its row alone, with no message: an environment or a space to today's default, a selector's option to what the row would show without it | mine (edge cases get the simple behaviour) |
| L10 | When the last run was not a compare run and Compare is on at the start (a flag turned it on), side B's selector picks start as side A's remembered ones, as turning Compare on in the form copies side A | mine |
| L11 | A `suite.toml` that can't be read or parsed refuses `-i` with an error naming the file; it is not overwritten | mine, applying "we should not use defaults if there is a parse error" (you, 2026-09-05) |
| L12 | A save that fails prints one warning on stderr and the run goes on | mine |
| L13 | The command line is checked as typed, as today: `--select-a` without `--against` or `--compare` is refused even if the last run was a compare run, and a typed `--env`, `--against` or `--select` the project lacks is refused in the run's words. A typed `--select` is checked in the environment its side starts in, which may be the last run's; the error then names it before the run's words (`in "dev", the last -i run's environment: no such option …`, after `side B: ` when a side is named), and `--env` (side A) or `--against` (side B) typed beside the `--select` moves that side's check and its Environment value there. Side B is checked (and an error names a side) only when the command line typed a compare run; on a side B that comes from the last run, a typed `--select` applies where it fits. A side that typed no `--select` (and, for side B, no `--against`) gets no such check, so an environment from the last run whose file no longer loads is shown as that run's pick, with no selectors of its own, as the form shows any such environment, and running in it gets the run's error. Only a typed `--select` that has to be checked in it is refused, with that error | mine (the last two sentences: review round 1; naming the environment: review round 2) |

*2026-12-21, task #366 (mine):* requests named beside `-i` are not kept, and
such a run leaves the remembered Space as it was. The command it prints (§6)
names them, as typed, right after `suite`.

*2026-12-31, task #379 (mine):* an ordinary run's Columns row is remembered
too, as `columns = "all"` or the list, left out at `method,time,size`; a
typed `--columns` wins over it. The command it prints (§6) has `--columns`
when it isn't that default. A compare run has no such row, and keeps and
prints nothing for it.

*2026-12-31, task #376 (mine):* an ordinary run's Inspect row is remembered
too, as `inspect = true` when on. `--inspect` typed after a compare run
starts the form with Compare off (triage spec 2026-12-30, I11).

*2026-12-31, task #379, review round 1 (mine):* that holds for every option
a compare run refuses: `--inspect`, `--columns` and `--error-lines`. Typed
after a compare run, each starts the form with Compare off, since the run
would drop it without a word (L2). Turning Compare on in the form still
drops it.

A remembered selector pick acts as a `--select` typed first: it applies
where its option exists in the side's environment (also after the
environment is stepped in the form), and a typed `--select` for the same
selector wins where its option exists there too. The form reads one list
for a side, the last run's picks and then the typed ones, and shows the
last entry for a selector whose option the environment has. That is also
how it now reads a selector typed twice (`--select` and `--select-b`, or
`--select` given twice) once the environment is stepped to one the later
option is not in: the earlier one shows, where it used to be what the app
has saved.

### Costs

- One small file write per `-i` run that starts (never for a cancelled
  form, never without `-i`).
- On a project the app has never opened, the first `-i` run creates
  `.postui/` (with the `.gitignore` that keeps it out of git). The file
  shows in `git status` only for a user who deleted that `.gitignore` to
  commit the folder.
- An older postui never reads `suite.toml`; the file changes nothing for
  it.
- `-i` then Enter, nothing changed, used to send what `postui suite`
  sends. Now it sends what the last `-i` run sent, apart from what the
  project no longer has (L9) and the `(none)` limit below. The environment
  the app has open no longer sets where `-i` starts once a run is
  remembered.
- A selector that had no selection, given one in the form, no longer
  offers `(none)` on the next `-i` (as after a typed `--select`).
- A selector left at `(none)` is not remembered as unset. The form offers
  `(none)` only while the app has no selection saved for the selector
  there, and a run always sends with a saved one. So if an option is
  picked for it in the app afterwards, the next `-i` starts that row at
  the app's option, not at `(none)`, and Enter then sends a different run
  from the last. Remembering it would need a run that can unset a saved
  selection, which nothing has asked for (review round 1, mine).
- Enter in a remembered environment whose file does not load saves that
  form, which has none of the environment's own selector rows, so the
  picks remembered for them are gone once the file is mended (review
  round 1, mine).
- No flag turns Compare off or picks all spaces; after a compare run those
  are changed in the form.
- A `--select` typed without `--env` has to fit the environment the last
  run was in, not the one the app has open, so a command line that
  `postui suite` accepts can be refused with `-i`. The error names the
  environment (review round 2, mine).

## 3. Design

**The file.** `.postui/suite.toml`, written whole on each save:

```toml
compare = "exact"   # left out for an ordinary run
space = "admin"     # left out for all
jobs = 3
speed = "diff"      # a compare run's Speed row, left out at factor (task #355)
brief = true        # a compare run's Details row at hidden (task #353)
columns = "all"     # an ordinary run's Columns row, left out at method,time,size (task #379)

[a]
environment = "v1"

[a.selections]
customer = "acme"
region = "east"

[b]                 # only for a compare run
environment = "v2"

[b.selections]
customer = "acme"
region = "west"
```

Its own file, not a table in `state.toml`: a postui that has the project
open writes `state.toml` whole from memory (and journals it for undo), so
a table the CLI added would be dropped at the app's next save. The user's
config directory was the other candidate; per-project local state already
has a home in `.postui/`, which moves with the project and is ignored by
git, so it goes there.

**Layers.**

- `postui-core`, new `project/suite_picks.rs`: `SuitePicks { compare,
  space, jobs, a, b }`, `SuiteSide { environment, selections }`,
  `SUITE_TOML`, and two functions that take a root and open no project,
  as the edit flag's do: `Project::read_suite_picks(root) ->
  Result<Option<SuitePicks>, Error>` (a `peek`) and
  `Project::write_suite_picks(root, &SuitePicks)` (through
  `Project::disk_for`, so the local folder's rules apply). The suite's own
  `Project` stays read-only; neither the edit flag nor the TUI lock is
  read or taken, and the file is not one the app watches.
- `cli/mod.rs`: `Command::Suite` gains `typed: suite::Typed { jobs,
  compare }`, set by the parser. `SUITE_USAGE` is reworded.
- `cli/suite`, new `last.rs`: `start(last, typed, catalog, space, opts,
  compare, jobs)` gives the command line the form starts from (L3, L9,
  L10), and `remembered(space, opts, jobs, compare)` makes the
  `SuitePicks` of what the form chose.
- `cli/suite/picker.rs`: `form_of` reads the file, builds the catalog,
  calls `start`, checks each side's typed `--select`s in the environment
  it starts in, and builds the form from the result; `pick` saves on Enter
  through `keep` (after raw mode ends, so a warning prints as a line).
  `Form` itself is unchanged.

Nothing changes in the run, the app, or `state.toml`.

## 4. Tests

- Core: a round trip through the two functions; a missing file is
  `None`; a broken file is a `Parse` error naming it and is left as it
  is; the write creates `.postui/` with its `.gitignore`; an ordinary
  run's file has no `compare` and no `[b]`; `SUITE_TOML` joins the pinned
  on-disk names.
- `start`: nothing remembered gives the command line back (L1's base
  case); each row from the last run (L1); each typed flag over it (L2,
  L3), `--jobs 1` and `--compare exact` included, which equal the
  defaults; `--against` alone keeps the last strictness, or `exact` after
  an ordinary run; a compare run remembered with no compare flag typed
  starts as one; stale environment, space, option and `jobs = 0` (L9);
  side B from side A after an ordinary run (L10).
- `remembered`: an ordinary run and a compare run.
- Picker, on a project on disk: the form starts from a `suite.toml`; a
  broken one is refused naming the file (L11); a typed `--select` is
  checked in the remembered environment, on either side, and the refusal
  names it; with `--env` or `--against` typed it is the run's words alone
  (L13); a remembered environment
  that does not load opens the form on either side, and refuses only a
  typed `--select` to check there (L13); the save writes what the form
  chose and leaves `state.toml` alone (L8).
- Picker, on a catalog: a typed `--select` whose option one side's
  environment lacks leaves the last run's pick on that side, at the start
  and after the environment is stepped (L3).
- Parser: `typed` for `--jobs` and `--compare`.
- tmux: `suite -i` run twice in a scratch project; then with a flag.

## 5. `mine` choices, for veto

L3, L4 and L9 to L13 above. L5 to L8 were put to the user as questions
and are `mine (approved)` (2026-12-20, a bare `A` to each); they stay
listed here because a pick approves a proposal without making it the
user's own.

Approved:

1. Where it is kept: `.postui/suite.toml` (L7).
2. Saved at Enter even when the run then fails or is cancelled (L5).
3. Only `-i` runs are remembered and only `-i` starts from them (L6).
4. The app's open environment and selections are never changed, and no
   longer set where `-i` starts once a run is remembered (L8).

Still `mine`, the ones a user would notice first:

1. `--against v2` after a `shape` run starts as `shape` (L3).
2. A broken `suite.toml` stops `-i` until it is fixed or deleted (L11).
3. `(none)` is no longer offered for a selector the last run picked an
   option for (Costs).
4. `--var` values, `--timeout`, `-o`, `--plain` and `--show-secrets` are
   never remembered (L4).
5. A selector left at `(none)` is not remembered as unset (L4, Costs).
6. A remembered environment whose file is broken still opens the form,
   and the error comes when a run is started in it (L13).
7. A `--select` typed without `--env` is checked in the last run's
   environment, and refused there by name, even where the environment the
   app has open would take it (L13).

## 6. The command to run it again (task #359, 2026-12-21)

"If a suite run is started with interactive mode, it should give a line at
the top of the results that the user can copy-paste to run it again
directly." (you). `cli/suite/rerun.rs` makes the line; `cli/mod.rs` prints
it between the form and the run. The rules below are `mine`, for veto.

| # | Rule |
|---|---|
| P1 | Only a run started with `-i` prints it: the first line, then a blank line, then the run's output as before. It is alone on its line with no label, so picking up the whole line picks up the command |
| P2 | It is complete by itself: every row of the form, each selector's pick included even when it is the one the app has saved, and every flag typed beside `-i` (`-p`, `--var`s, `--timeout`, `-o`, `--plain`, `--show-secrets`, `--json`), without `-i`. What equals the command line's own default is left out (`--jobs 1`, `--speed factor`, `--timeout 30`, `--compare exact` beside `--against`) |
| P3 | A pick or variable both sides have is one `--select` or `--var`; one side's is `--select-a`, `--var-b` and so on. A variable a one-side flag gave stays one, even with the same value on both sides, since the run's header names those |
| P4 | It is never cut or broken into lines: a terminal wraps a long one, and copying a wrapped line gives it whole. Values are quoted for a POSIX shell; one with a control character is in `$'…'` (bash, zsh), escaped |
| P5 | A secret is not printed, as nowhere else in the output. A `--var` for a variable declared secret, or any value the run's mask would change, is `--var token="${postui_token:?}"`: the shell fills it in, and refuses to run the command while it has no such variable. A masked value would be sent as if it were the secret. `--show-secrets` prints it. Other `--var` values are printed: the command needs them, and they were typed on the command line. *Review round 1 (`mine`):* a one-side flag's variable has its side, `--var-a token="${postui_token_a:?}"`; one whose name is taken gets a number, `postui_token_2`, so no two hidden texts read the same variable. Any other text the mask would change (a path, an environment, a space, a name) is left to the shell the same way, `--output "${postui_output:?}"`. *Review round 2 (`mine`):* every such variable starts with `postui_`. Without it a secret called `USER` or `PATH` read the shell's own variable, which is always set, and the wrong value was sent. The cost is a longer name to set |
| P6 | It starts with what postui was called as (`postui`, or a path), and a relative `-p` or `-o` stays as typed; without `-p` none is added. So it is for the same directory |
| P7 | It prints with `--brief` too. "it should keep the table format" (you, task #353) is about the table's rows; this line stands above the run's header line, which `--brief` keeps as well |
| P8 | On stdout, with the results; with `--json` on stderr, so stdout is the JSON alone. `-o`'s file does not have it: it holds the report, the same as without `-i` |
| P9 | A run that can't start (an environment that doesn't load, a misspelt `--var`) prints its error and no command, with `--show-secrets` too. *Review round 2:* the run and the line set up through the same function, `set_up`, which makes every check there is before the first request |

It does not touch when the compare table's header gets its copy (task
#358): that counts screen rows from the header down, and this line is above
it, however many rows it wraps to.

Limits: a selector left at `(none)` has no flag, so the command follows the
app if an option is picked there later, as L4 has it for the next `-i`. The
run is set up once more for the line, a read of the project a side.

Tests: a table of command lines, each turned into its line, read by a real
`sh` and parsed by the real parser to the same settings; the same from the
form's own picks, with Compare on and then off; quoting, control characters
and hidden values.
