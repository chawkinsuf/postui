# postui project files

A project is a folder holding these files. Every example below is one
project, and `postui check` passes on it.

```
project.toml                      name, spaces and environments in order, default headers
variables.toml                    every variable and selector, declared once
environments/<env>.toml           one environment's values and selector options
requests/<space>/<path>.toml      one request per file
requests/<space>/<folder>/.folder.toml   a folder's display name: name = "..."
.postui/                          the user's own state and secrets: never touch it
```

**Names.** Space and environment names, and every segment of a request's
path, are `a-z 0-9 - _` (lowercase). A request's slug is its path under
`requests/` without `.toml`: `requests/main/orders/list-orders.toml` is
`main/orders/list-orders`, in space `main`, folder `orders`. Display names
(`name = "..."`) are free text. A folder is its directory, shown even when
empty; its `.folder.toml` holds its display name, and a folder without one
is named by its directory. When you make a folder, write its
`.folder.toml` too, as postui does: git keeps no empty directory, so it
keeps an empty folder. Other names starting with `.` are ignored; any
other invalid name is an error in `check`.

Run `postui check` after every change.

## project.toml

```toml
name = "Orders API"
spaces = ["main", "admin"]
environments = ["local", "staging"]

[default_headers]
X-Client = "postui"

[space.admin]
name = "Admin"

[environment.local]
name = "Local"
tls = "insecure"

[environment.staging]
name = "Staging"
```

- `name`: the project's display name (default: the folder's name).
- `spaces`, `environments`: the order they show in. A space is a folder
  under `requests/`, an environment a file under `environments/`; one that
  isn't listed still counts and comes after the listed ones. A new space or
  environment goes in its list too.
- `[default_headers]`: sent with every request, unless the request sets the
  same header. The value can use `{{variables}}`.
- `[space.<name>]`: `name` (display name), and `order`, the sidebar order of
  the space's requests and folders: request slugs relative to the space,
  and folder paths ending in `/` (`["login", "orders/", "orders/list-orders",
  "users/"]`). Each level (the space's root or one folder) shows its
  requests and folders mixed, in `order`'s order. postui keeps every
  request and folder listed: a request file or folder added by hand is
  written in at the end of its level the next time postui's TUI sees it.
  Leave `order` alone unless asked.
- `[environment.<name>]`: `name`, and `tls = "verify"` or `"insecure"` to
  force certificate checks on or off for every request in that environment.
- `jq_limit_ms`: how long each jq run may take, in whole milliseconds, 1 or
  more (default 1000): each jq check in a request's `[checks]`, `run
  --jq`/`--view`, and the TUI's jq bar and its key completion. Quitting the
  TUI doesn't wait for a run still going. A top-level key, above the
  tables. Leave it out unless a filter over a large body needs longer.
- `[compare]`: what a compare run leaves out of every request's comparison,
  `skip_headers` and `skip` ([A compare run](#a-compare-run)). A request
  file's own `[compare]` adds to it.

## variables.toml

```toml
[base_url]
description = "Where the API is served"

[api_version]
default = "v1"

[token]
description = "Bearer token for the API"
secret = true

[selectors.customer]
description = "The customer the requests act as"
fields = ["customer_id", "customer_email"]

[selectors.locale]
fields = ["lang"]
shared = true

[options.locale.en]
lang = "en-US"

[options.locale.fr]
description = "French"
lang = "fr-FR"
```

- A **variable** is a table `[<name>]` with `description`, `default` (used
  when the environment sets none) and `secret` (`true`: its value lives in
  `.postui/secrets.toml`, never in a project file; a secret has no
  `default`). Every `{{name}}` a request uses must be declared here, as a
  variable or a selector's field.
- A **selector** is `[selectors.<name>]` with `fields`, the variables it
  sets together, and `description`. Each of its options gives every field a
  value; the user picks one option per environment (`--select name=option`
  for a run). A field is declared only by its selector, never as a variable
  too, and can't be secret.
- A **shared** selector (`shared = true`) has the same options in every
  environment, written here as `[options.<selector>.<option>]`. Any other
  selector's options live in each environment's file.
- An option is a table of its fields' values plus an optional
  `description` (so no option can be named `description`).
- Variable and selector names are ASCII letters, digits, `_` and `-`, and
  not `options`, `selectors`, `groups` or `entries`.

## environments/\<env\>.toml

```toml
# environments/local.toml
base_url = "http://localhost:8080"

[options.customer.alice]
description = "A customer with orders"
customer_id = "42"
customer_email = "alice@example.com"

[options.customer.bob]
customer_id = "7"
customer_email = "bob@example.com"
```

```toml
# environments/staging.toml
base_url = "https://staging.example.com"
api_version = "v2"

[options.customer.alice]
customer_id = "1001"
customer_email = "alice@staging.example.com"
```

- Top-level keys are values for declared variables (strings).
- `[options.<selector>.<option>]` are a non-shared selector's options in
  this environment: each sets every one of the selector's fields.
- A new environment needs its file and an entry in `project.toml`'s
  `environments`; its display name goes in `[environment.<name>]`.

## requests/\<space\>/\<path\>.toml

```toml
# requests/main/orders/list-orders.toml
name = "List orders"
method = "GET"
url = "{{base_url}}/{{api_version}}/customers/{{customer_id}}/orders"

[params]
limit = "20"
status = { value = "open", enabled = false }

[headers]
Authorization = "Bearer {{token}}"
Accept-Language = "{{lang}}"
```

```toml
# requests/main/orders/create-order.toml
name = "Create order"
method = "POST"
url = "{{base_url}}/{{api_version}}/orders"
substitute_body = true

[headers]
Authorization = "Bearer {{token}}"
Content-Type = "application/json"

[variables]
sku = "SKU-123"

[body]
type = "json"
text = """
{
  "customer": "{{customer_id}}",
  "items": [{ "sku": "{{sku}}", "quantity": 2 }]
}
"""
```

```toml
# requests/admin/health.toml
name = "Health"
method = "GET"
url = "{{base_url}}/health"
jq = ".status"

[checks]
status = 200
max_ttfb_ms = 500
max_elapsed_ms = 2000
jq = [
  '.status == "ok"',
  '.checks | length > 0',
]
```

- `name`: the display name. `method`: `GET` (the default), `POST`, `PUT`,
  `PATCH`, `DELETE`, `HEAD` or `OPTIONS`. `url`: required; it may carry its
  own query string as well as `[params]`.
- `[params]` (query parameters) and `[headers]`: `key = "value"` in order.
  `{ value = "...", enabled = false }` keeps a row but leaves it out of the
  send.
- `{{name}}` in the URL, params and headers is filled in at send. In the
  body it is sent as written unless `substitute_body = true`.
- `[variables]`: values for this request alone. They win over every other
  source, and a name used only here needs no declaration.
- `[body]`: `type = "json"` (the one type) and `text`, the body as written.
  `GET` and `HEAD` keep a body but don't send it. `text` is a TOML string,
  so in a `"""` string each backslash of the JSON is written twice (JSON
  `"\n"` as `"\\n"`, a regex's `\\.` as `\\\\.`). A JSON body holding
  backslashes is easier as a `'''` literal string, which TOML takes exactly
  as written.
- `insecure = true` skips certificate checks for this request (an
  environment's `tls` overrides it).
- `jq`: a filter the response pane applies to the body (view only; nothing
  sent changes). `[[jq_view]]` tables (`name`, `filter`) are saved filters,
  `jq_current` names the one in use, `jq_enabled = false` switches the
  filter off. postui writes these when the user filters in the TUI; you
  may add them too, and `run --view` uses them.
- `[checks]`: what `run` and `suite` require of the response. `status` is
  one term or a list of them, and a response passes on any: a code as a
  number (`404`), a range as a string with both ends included
  (`"200-299"`), or a comparison as a string (`"< 400"`, `"<= 399"`,
  `"> 499"`, `">= 500"`), e.g. `status = ["200-299", 404]`. Any string
  reads as the TUI's status field reads its text, so `"200"` is the code
  200, and postui saves a code back as a number. Every number is a code
  from 100 to 599. Given, it replaces the rule that a status of 400
  or more fails, so `status = 404` tests an error path. postui 0.5.0 can't
  read a file whose `status` holds a string.
  `jq` is a list of filters, separate from the views, that must each give
  `true` and nothing else: a filter giving `false`, no output, any other
  value (`.name` alone, so compare it), or an error fails, and so does a
  body that isn't JSON (a stream is read value by value, as `run --jq`
  does). A filter still running at the project's `jq_limit_ms` (1 s
  by default, counted after the body is read) is stopped and fails with
  `<filter>: stopped at the 1000 ms limit`; the other checks still run.
  Write filters as `'...'` literal strings so their quotes need no
  escaping. `check` reports a filter that doesn't compile. A status term
  or a filter listed twice counts once. The TUI edits them on the request's
  Checks tab and shows each response's results on the response's, whose
  one line reads `checking…` until its jq checks have run.
- `max_ttfb_ms` and `max_elapsed_ms` in `[checks]` are time limits in whole
  milliseconds, each optional; a response passes at or under them, its
  time cut to whole milliseconds as the reports print it (500.9 ms passes
  a 500 ms limit).
  `max_ttfb_ms` holds the time to the response's status and headers (DNS,
  connect, TLS, upload and redirects included; for a streamed reply that is
  usually before the first token), `max_elapsed_ms` the time until the body
  is fully read: the `ttfb_ms` and `elapsed_ms` that `run` and `suite`
  report, and the TUI Checks tab's `first byte (ms)` and `last byte (ms)`.
  A time is measured as the request went: `suite` sends on one
  client per TLS mode (`insecure` or not), so the first request to a host
  in each pays for the connection and later ones reuse it, and `--jobs N`
  runs requests side by side, which can slow each one. A limit never cuts a
  request short; `--timeout` does that.
- `[compare]`: this request's own `skip_headers` and `skip`, added to
  `project.toml`'s ([A compare run](#a-compare-run)).
- postui adds `Accept: application/json` unless the request sets `Accept`,
  and the HTTP client adds `Host`, `Content-Length` and the like.
- Any other key is an error: `check` names the file.

## Where a value comes from

For each `{{name}}`:

- a `--var name=value` on `run` or `suite` wins over everything, for that
  run only;
- the request's own `[variables]` win, when a row is enabled;
- otherwise a selector's field takes the selected option's value (from the
  environment's file, or `variables.toml` for a shared selector);
- a variable takes the environment file's value, else its `default`;
- a secret takes its value from `.postui/secrets.toml`, which the user fills
  in.

A value is used as written: a `{{name}}` inside a value is not filled in.
`base_url = "https://{{host}}"` would send `https://{{host}}`, so postui
refuses to send a request whose URL or query parameters use such a value
(`check` reports it as an error), and `check` warns about every value that
holds a `{{name}}`, on the file it is written in. Give each environment the
whole value instead (`base_url = "https://staging.example.com"`).

`postui vars` shows each variable's source; `postui run <slug> --dry-run`
shows the request filled in.

## A compare run

```
postui suite [<name>...] [--space S]
             [--env E] [--against E] [--compare exact|shape]
             [--details none|summary|list|diff] [--details-limit N]
             [--select SELECTOR=OPTION]... [--select-a …]... [--select-b …]...
             [--var NAME=VALUE]... [--var-a …]... [--var-b …]...
             [--speed factor|diff|both|none] [-j N] [--plain] [--json] [-o FILE] [--timeout SECS]
```

- A `suite` given `--against` or `--compare` sends every request on two
  sides at once. Side A uses `--env` (else the environment postui has open),
  side B `--against` (else side A's environment). `--compare` is `exact`
  (the default) or `shape`.
- `--select` and `--var` set both sides; `--select-a` and `--var-a` side A
  only, `--select-b` and `--var-b` side B only. A selector or variable is
  given once a side: `--select region=east --select-a region=west` is an
  error. A one-side flag needs `--against` or `--compare`. Without flags,
  each side has the user's saved selections for its environment.
- With names (requests, folders or spaces, as in any `suite`), only what they
  name is sent, each request once and in sidebar order; everything else is as
  in a full run. The heading says `requests (named)` in place of the space,
  and the JSON has `"named": true`. A name that matches nothing, or more than
  one thing, sends nothing and exits 2. No name at all is a full run, so
  don't build the list in a script that may come out empty.
- `-j N` is N at once on each side, and neither side waits for the other.
- Every request is sent twice, once a side: a request that creates, changes
  or deletes something does it on both. Two sides on one server share its
  load, so each is timed while the server also serves the other.
- A request passes only when both sides pass their checks and the two
  responses match; two sides that fail alike still fail. Times are compared
  for display only: they never fail a request. Exit 1 when any request
  failed.
- `--speed` says how the text shows side B's time against side A's, on
  each row and in the total row: `factor` (the default, `2.89x
  slower`, `equal` only when the two are the same to the millisecond),
  `diff` (`+231 ms`), `both` or `none`. Only requests that passed their
  checks on both sides are compared. Each side sends a request once, so a
  row's factor is one sample; the total row's is steadier. The JSON
  ignores `--speed`.
- `exact` compares the status, every header (names in any case, a repeated
  header as its values in order) except `date`, `age`, `content-length` and
  `skip_headers`, and the body. A body is JSON only when it is valid UTF-8
  and parses (a stream value by value; SSE by its events' JSON data only,
  so event names, ids and `[DONE]` aren't compared). Two JSON bodies compare
  as values after the `skip` paths are removed: key order doesn't count,
  array order and length do. Two other bodies compare as bytes; JSON on one
  side only differs.
- `shape` compares the status, `content-type`'s media type, and, when both
  bodies are JSON, their structure, never values: an array's items merge
  into one shape (length doesn't count, an empty array matches any), a key
  some items lack counts as there, and a place only null on one side
  matches anything. A key one side never has differs, and so do different
  kinds (a string against a number, or always a string against sometimes a
  number).
- When the two status codes start with a different digit (200 and 400), both
  stop at the status: the headers and body are not compared, and
  `differences` holds the status entry alone. 200 and 201 are compared in
  full.
- `[compare]` (in `project.toml` and request files, added together):
  `skip_headers`, header names, and `skip`, jq paths removed from both JSON
  bodies as jq's `del` removes them:

  ```toml
  [compare]
  skip_headers = ["x-request-id", "etag"]
  skip = ['.timestamp', '.items[].id']
  ```

  A path that finds nothing in a body, or can't apply to it, removes
  nothing. jaq refuses some paths jq accepts, and those remove nothing from
  that body: a slice of a null or missing value (`.items[].tags[1:]` where
  some `tags` is null), and any float index, even `1.0` or `2/2`. A path
  that doesn't compile fails the request's comparison, and `check` reports
  it. Removing is bound by `jq_limit_ms`; one stopped there fails the
  comparison. Any other key is an error. postui 0.5.1 and older can't read
  a file holding the table. Run with two identical sides (`--compare exact`
  alone) to see which fields change between calls: those go in the lists.
- Sides are named by their environments' display names when those differ,
  else `A` and `B`. The text gives a line with each side's name over its
  columns, then a row a request (each side's status and time, the
  `--speed` columns, `-` where not compared, `match`, `differs` or `-`
  when there was no comparison, the method and slug, and after the slug of
  one that differs how much: `status, 1 header, 5 fields`), each side's
  send error or failed checks (`<side>: …`) and what differs under it,
  then a total row: each side's time summed over the requests that passed
  their checks on both sides, the `--speed` columns for the two sums, and,
  where the rows have the slug, `total`, or `total of N` when only N of the
  requests count (no such row when none does). The last line is the totals
  (`6 requests, 4 passed, 2 failed, 2013 ms`, the time the run took).
- `--details` says what the text has under a row: `summary` (the default)
  the failed checks and the first header and first place in the body that
  differ; `none` nothing; `list` every place with both values; `diff` the
  headers so and a line diff of the bodies, keys sorted (`exact` only).
  `list` and `diff` stop at `--details-limit N` differences or lines a
  request (default 100; 0 is all, uncut). They are for a person to read.
  The JSON ignores both flags, and is where you read the differences.
- `--json`:

  ```json
  {
    "compare": "exact",
    "sides": [{"label": "v1", "environment": "v1"}, {"label": "v2", "environment": "v2"}],
    "space": null,
    "named": false,
    "jobs": 3,
    "results": [
      {
        "request": "main/users/list",
        "method": "GET",
        "sides": [
          {"url": "…", "status": 200, "ttfb_ms": 70, "elapsed_ms": 80, "size": 512,
           "error": null, "checks": [], "passed": true},
          {"url": "…", "status": 200, "ttfb_ms": 300, "elapsed_ms": 310, "size": 512,
           "error": null, "checks": [], "passed": true}
        ],
        "match": false,
        "differences": [
          {"kind": "body", "at": ".items[3].email", "a": "\"x@a\"", "b": "\"x@b\"",
           "line": "body differs at .items[3].email"}
        ],
        "more_differences": 0,
        "passed": false,
        "faster": "a"
      }
    ],
    "totals": {"requests": 40, "passed": 32, "failed": 8, "elapsed_ms": 14700,
               "compared_requests": 36, "compared_ms": [14290, 36150],
               "faster": {"a": 20, "b": 15, "same": 1}},
    "warnings": [],
    "output_file": null
  }
  ```

  A result's `sides`, side A first, each hold that side's URL, status,
  times, size, error and checks as an ordinary suite result does, and
  whether that side passed. An ordinary result's `error_body` isn't there: a
  compare run shows no error bodies and refuses `--error-lines` and
  `--columns`. `match` is `null` when a side had no response.
  Each difference has `kind` (`status`, `header`, `body`, `shape` or
  `skip`), `at` (the header name, the body path, `line N` for text, the
  skip entry, or `null`), `a` and `b` (the two values as short text,
  masked and clipped; for a key or header on one side only, that side's
  value and `null` on the other), and `line`, the line the text prints. At
  most 100 are listed; `more_differences` counts the rest.
  `totals.compared_ms` is each side's `elapsed_ms` summed over the
  `compared_requests` that passed their checks on both sides, side A first.
  A result's `faster` is the side with the smaller `elapsed_ms` (`a`, `b`,
  or `same` when equal), `null` unless both sides passed their checks;
  `totals.faster` counts them.

## Working through compare failures

The job: side B should answer as side A does, a full compare run found
requests that don't match, and you are to fix them. Send as little as you
can: one full run at the start, named requests while you work, one full run
at the end. Two rules hold all the way through:

- **Never add a skip or loosen a check just to make a request pass** without
  asking the user. That covers `skip`, `skip_headers`, `--compare shape` in
  place of `exact`, and a removed or wider `[checks]` entry. Say what it
  would hide.
- **Ask before you repeat a request that creates, changes or deletes data.**
  Each check runs it on both systems, and a full run sends every such
  request too. The method is a hint (`POST`, `PUT`, `PATCH`, `DELETE`), but
  a `POST` can be a search: read the request.

1. **Start from one full run.** If the user already ran it, read their
   report instead of running it again; `-o` saves it as text from a live run
   too. Otherwise run it once and keep the JSON, outside the project:

   ```
   postui suite --env a --against b --json -o /tmp/compare.json |
     jq -r '.error // "\(.totals.failed) of \(.totals.requests) failed", .warnings[]?, (.results[]? | select(.passed | not) | .request)'
   ```

   That prints how many failed, any warnings, and the failed requests; the
   file has each one's `error`, `checks` and `differences`. If it prints an
   error instead, nothing was sent; if nothing, the run didn't finish; if a
   `could not write` warning, the file wasn't saved. A file there is then an
   earlier run's: don't read it.

   In a text report, the failures are the rows that say `differs`, the rows
   with `-` where `match` would be (a side had no response, or the file
   can't be read), and the rows that say `match` with `-` before it (one
   side or both failed a check, or both answered 400 or more). The
   `<side>: …` lines under a row say which side failed and why. Count the
   failures against `N failed` in the totals line. If the counts differ
   (`--speed none` leaves out the `-` before `match`), make the full run
   yourself. A `--details none` report has no lines under its rows: run its
   failures by name to see them.

   The heading gives the environments and `--compare`, not `--select`,
   `--var` or their one-side forms. Use the same ones in every later run:
   ask the user for the command if they didn't give it.
2. **Sort the failures by cause before you fix anything.** One cause often
   fails many requests. Each is one of:
   - a real bug in B: yours to fix. A check that only B fails (too slow,
     say), or a request that only B drops or times out on, is one too,
     though its row says `match` or `-`;
   - noise, a value that changes on every call (a timestamp, a request id):
     a candidate for the skip lists, so ask. To see whether a field is
     noise, compare a request with itself: `postui suite <slug> --env a
     --compare exact`. A field that differs there is noise; one that matches
     can still be (a time in whole seconds, say);
   - an intended change: the user's call. Ask;
   - not B's doing: the same failure on both sides, a failure on A alone, an
     unset variable, a file that can't be read, a server that is down. Tell
     the user what it is.

   Give the user the questions together, then go on with the real bugs.
3. **Fix one cause, then check one request it failed:**

   ```
   postui suite main/users/get --env a --against b
   ```

   To see a side's full response, `postui run main/users/get --env b` (`-v`
   for the headers), with that side's `--select` and `--var`. The report
   shows only the first few differences and short values; `--json` lists up
   to 100 a request. For the user to look at one themselves, give them this
   command with `--details list`, or `--details diff` when items moved in an
   array. Restart or redeploy B first if it needs that to pick up your fix.
4. **Run the ones that failed, by name**, once the causes are fixed. Leave
   out those waiting on the user's answer:

   ```
   postui suite main/users/list main/users/get --env a --against b
   ```

5. **One full run at the end**, step 1's command with the first run's
   options, to see that no fix broke a request that matched. Report what
   passes, what still fails and why, and every skip or check the user agreed
   to change.

A skip or a check the user agrees to is an edit of the project: wrap it in
`postui edit begin` and `postui edit end`.
