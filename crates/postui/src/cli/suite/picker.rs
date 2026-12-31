//! The `-i` picker: a small form for the space, environment, selector
//! options and how many requests go at once, drawn in place and run before
//! the suite (spec 2026-11-13 §7). [`Form`] is the model, apart from the
//! terminal, so its keys are tested as text; [`pick`] is the raw-mode loop
//! around it. The project is opened read-only, and the picks become the
//! run's `--env`, `--select`s, `--space` and `--jobs`. On Enter they are
//! also kept in the user's local folder, where the next `-i` starts from
//! them under whatever its command line types (suite last settings spec
//! 2026-12-20; [`form_of`], [`keep`]); nothing the app has open changes.
//!
//! A Compare row on top makes it a compare run's form (suite compare spec
//! 2026-12-20 §13): the Environment and selector rows then hold a value per
//! side, stepped together or a side at a time, and the picks become each
//! side's options as `--against`, `--compare` and the one-side flags would
//! give them. A Speed row is then `--speed` (task #355), and a Details
//! row, the last, `--details` (task #370). At `off` the form is the one
//! above, with a Columns row, `--columns` (task #379), and an Inspect row
//! last, `--inspect` (task #376).
//!
//! With requests named on the command line, the Space row is one that says
//! how many ([`Form::only`], task #366).

use super::compare::{CompareOpts, DETAILS_LIMIT, Details, Speed, on_side};
use super::last::{self, Start, Typed};
use super::live::{put, wipe};
use super::paint::{Seg, Tone, fit, pad_right, paint, printable, width};
use super::{Columns, Which, chosen, space_named};
use crate::cli::read::{displayed, match_env, no_such_space};
use crate::cli::run::{RunOpts, Session, session};
use crate::cli::{CliError, Global};
use crate::ui::cells;
use crossterm::cursor::{Hide, Show};
use crossterm::event::{Event, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::queue;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use futures::StreamExt;
use postui_core::compare::Strictness;
use postui_core::project::{Project, SUITE_TOML};
use postui_core::varmodel::{self, EnvData};
use std::io::Write;
use std::path::{Path, PathBuf};

/// What a selector with no selection shows as its first value.
const NONE: &str = "(none)";
/// What a two-value row shows for a side whose environment lacks the
/// selector.
const LACKS: &str = "–";
/// At once offers 1 to this, then what `--jobs` gave if larger.
const AT_ONCE: usize = 16;
/// The Compare row's values after `off`, in order.
const STRICTNESS: [Strictness; 2] = [Strictness::Exact, Strictness::Shape];
/// The Space row's place: below Compare, whether Compare is on or off, and
/// above the rows that hold a value a side while it is on (task #352).
const SPACE_ROW: usize = 1;

/// A selector's options in one environment (or all of them, if shared) and
/// the option selected for it.
pub(super) struct SelectorChoices {
    pub name: String,
    pub options: Vec<String>,
    pub saved: Option<String>,
}

/// An environment and the non-shared selectors that have options in it, in
/// the model's order.
pub(super) struct EnvChoices {
    pub slug: String,
    pub name: String,
    pub selectors: Vec<SelectorChoices>,
}

/// Everything the form offers, read from the project once.
pub(super) struct Catalog {
    pub project: String,
    pub envs: Vec<EnvChoices>,
    pub shared: Vec<SelectorChoices>,
    /// (slug, display name) of each space, in project order.
    pub spaces: Vec<(String, String)>,
    /// How many requests each space has, in the same order.
    pub counts: Vec<usize>,
    /// The index in `envs` of the one the project opens on.
    pub active_env: Option<usize>,
}

/// `selector`'s option names in `env`, if it has any there.
fn options_in(model: &varmodel::VarModel, env: &EnvData, selector: &str) -> Option<Vec<String>> {
    varmodel::options_of(model, env, selector)
        .map(|options| options.keys().cloned().collect::<Vec<_>>())
        .filter(|options| !options.is_empty())
}

impl Catalog {
    /// What `project` offers: each environment loaded in turn for its
    /// selectors' options, with the selections it holds.
    pub(super) fn of(project: &mut Project) -> Catalog {
        let slugs = project.environments().to_vec();
        let mut envs = Vec::new();
        for slug in &slugs {
            // One that doesn't load offers no options; picking it gets the
            // run's error for it.
            let data = project.load_environment(slug).unwrap_or_default();
            let model = project.variables();
            let saved = project.selections_for(slug);
            let selectors = model
                .selectors
                .iter()
                .filter(|(_, decl)| !decl.shared)
                .filter_map(|(name, _)| {
                    Some(SelectorChoices {
                        name: name.clone(),
                        options: options_in(model, &data, name)?,
                        saved: saved.get(name).cloned(),
                    })
                })
                .collect();
            envs.push(EnvChoices { slug: slug.clone(), name: project.env_name(slug), selectors });
        }
        let model = project.variables();
        let none = EnvData::default();
        let shared = model
            .selectors
            .iter()
            .filter(|(_, decl)| decl.shared)
            .filter_map(|(name, _)| {
                Some(SelectorChoices {
                    name: name.clone(),
                    options: options_in(model, &none, name)?,
                    saved: project.local().shared_selections.get(name).cloned(),
                })
            })
            .collect();
        let spaces: Vec<(String, String)> =
            project.spaces().iter().map(|s| (s.clone(), project.space_name(s))).collect();
        let counts = spaces.iter().map(|(slug, _)| displayed(project, slug).len()).collect();
        let active_env =
            project.active_env().and_then(|active| slugs.iter().position(|s| s == active));
        Catalog { project: project.display_name(), envs, shared, spaces, counts, active_env }
    }
}

/// A key the form answers.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Key {
    Up,
    Down,
    Left,
    Right,
    /// Moves the form's side on: both, B, A.
    Tab,
    Enter,
    Cancel,
    Interrupt,
}

/// How the form ended.
#[derive(Debug)]
pub(super) enum Done {
    Run,
    Cancel,
    Interrupt,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Compare,
    Env,
    Space,
    Selector,
    Jobs,
    Speed,
    /// The last row, there only while Compare is on.
    Details,
    /// There only while Compare is off.
    Columns,
    /// The last row, there only while Compare is off.
    Inspect,
}

/// One side's value on a row: what it steps through and which one shows.
#[derive(Clone, PartialEq)]
struct Cell {
    values: Vec<String>,
    at: usize,
    /// `values[0]` is `(none)`: the selector has no selection.
    none: bool,
}

impl Cell {
    fn plain(values: Vec<String>, at: usize) -> Cell {
        Cell { values, at, none: false }
    }

    /// A selector's value: the last of `selects` that names it with an
    /// option the environment has, else the selected one; with neither,
    /// `(none)` comes first. `last::start` puts the last run's picks before
    /// the typed ones, so a typed one that doesn't fit here leaves the last
    /// run's (suite last settings spec L3).
    fn selector(choice: &SelectorChoices, selects: &[(String, String)]) -> Cell {
        let has = |option: &&String| choice.options.contains(option);
        let fits = |(name, option): &&(String, String)| *name == choice.name && has(&option);
        let given = selects.iter().rfind(fits).map(|(_, o)| o);
        let pick = given.or(choice.saved.as_ref().filter(has));
        let mut values = choice.options.clone();
        let (at, none) = match pick.and_then(|p| values.iter().position(|v| v == p)) {
            Some(at) => (at, false),
            None => {
                values.insert(0, NONE.to_string());
                (0, true)
            }
        };
        Cell { values, at, none }
    }

    fn value(&self) -> &str {
        &self.values[self.at]
    }

    fn unset(&self) -> bool {
        self.none && self.at == 0
    }

    /// The next value, or the one before, wrapping.
    fn step(&mut self, forward: bool) {
        let n = self.values.len();
        self.at = if forward { (self.at + 1) % n } else { (self.at + n - 1) % n };
    }

    /// `values[i]` when it is an option: not the `(none)` placeholder.
    fn option(&self, i: usize) -> Option<&str> {
        (!(self.none && i == 0)).then(|| self.values[i].as_str())
    }

    /// Where option `option` is, the placeholder never matching.
    fn find(&self, option: &str) -> Option<usize> {
        (0..self.values.len()).find(|&i| self.option(i) == Some(option))
    }
}

/// Steps `a` to its next option (or the one before), wrapping in its own
/// order, that `b` has too, and `b` to that option: a two-value row stepped
/// on both, through the options both sides have (spec §13). The `(none)`
/// placeholder is no option. When the two values differ, `b`'s is written
/// over with the option `a` lands on; with no option in common neither
/// moves.
fn step_both(a: &mut Cell, b: &mut Cell, forward: bool) {
    let n = a.values.len();
    for k in 1..=n {
        let i = if forward { (a.at + k) % n } else { (a.at + n - k) % n };
        if let Some(j) = a.option(i).and_then(|option| b.find(option)) {
            (a.at, b.at) = (i, j);
            return;
        }
    }
}

/// The side the form is on: which of a two-value row's values ←/→ step,
/// and are toned on the cursor's row. The form has one for all its rows
/// (task #351, spec §13).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Focus {
    Both,
    A,
    B,
}

impl Focus {
    /// Whether it takes in side `side`, 0 for A.
    fn has(self, side: usize) -> bool {
        match self {
            Focus::Both => true,
            Focus::A => side == 0,
            Focus::B => side == 1,
        }
    }
}

/// One row: its label and its value, or its two.
struct Row {
    label: String,
    kind: Kind,
    /// Side A's value, then side B's. Side B's is there only on a two-value
    /// row: the Environment and selector rows while Compare is on. On a
    /// selector row, a side whose environment lacks the selector has none.
    cells: [Option<Cell>; 2],
}

impl Row {
    fn plain(label: &str, kind: Kind, values: Vec<String>, at: usize) -> Row {
        let cells = [Some(Cell::plain(values, at)), None];
        Row { label: label.to_string(), kind, cells }
    }

    /// The Speed row, at `speed` (#355, R17).
    fn speed(speed: Speed) -> Row {
        let values = Speed::ALL.iter().map(|s| s.as_str().to_string()).collect();
        let at = Speed::ALL.iter().position(|s| *s == speed).unwrap_or(0);
        Row::plain("Speed", Kind::Speed, values, at)
    }

    /// The Details row, at `details` (#370, D14), with the values a run
    /// with this strictness can have.
    fn details(details: Details, strictness: Strictness) -> Row {
        let details = details.with(strictness);
        let at = Details::offered(strictness).position(|d| d == details).unwrap_or(0);
        let values = Details::offered(strictness).map(|d| d.as_str().to_string()).collect();
        Row::plain("Details", Kind::Details, values, at)
    }

    /// The Columns row, at `columns`: the usual ones and all, then `columns`
    /// if they are others (#379).
    fn columns(columns: Columns) -> Row {
        let mut values = vec![Columns::default(), Columns::ALL];
        if !values.contains(&columns) {
            values.push(columns);
        }
        let at = values.iter().position(|c| *c == columns).unwrap_or(0);
        let values = values.iter().map(Columns::to_string).collect();
        Row::plain("Columns", Kind::Columns, values, at)
    }

    /// The Inspect row, at `on` or `off` (triage spec I10).
    fn inspect(on: bool) -> Row {
        let values = ["off", "on"].map(str::to_string).to_vec();
        Row::plain("Inspect", Kind::Inspect, values, usize::from(on))
    }
}

/// The picker's model: rows, the cursor, the side it is on and each side's
/// starting `--select`s.
pub(super) struct Form {
    catalog: Catalog,
    /// Side A's `--select`s, then side B's: what a side's own selector
    /// values are read with when its environment changes. Side B's are the
    /// compare run's given, else side A's.
    selects: [Vec<(String, String)>; 2],
    /// What turning Compare on applies over a copy of side A: the
    /// `--select-b`s and the `--against` environment, as given.
    selects_b: Vec<(String, String)>,
    against: Option<usize>,
    /// The `--speed` the form was given: where the Speed row starts, also
    /// when Compare is turned on (#355).
    speed: Speed,
    /// The `--details` the form was given: where the Details row starts,
    /// also when Compare is turned on.
    details: Details,
    /// Where the Columns row starts, also when Compare is turned off; none
    /// before [`Form::offer_columns`].
    columns: Option<Columns>,
    /// Where the Inspect row starts, also when Compare is turned off; none
    /// when the run can't have it.
    inspect: Option<bool>,
    /// How many requests the command line named, if it named any.
    named: Option<usize>,
    rows: Vec<Row>,
    cursor: usize,
    /// The side ←/→ step on every two-value row: one for the whole form,
    /// so the side selected on one row is still selected on the next (the
    /// user's rule, task #351; spec §13). No row has one of its own.
    focus: Focus,
}

impl Form {
    /// The form for `catalog`, starting at `opts.env` (a slug or a name, as
    /// `--env` takes it) or the project's own, `space` (a slug) or all, the
    /// selections `opts.selects` gives or the saved ones, and `jobs`. With
    /// `compare`, Compare starts at its strictness, side B at its
    /// environment (side A's when it names none) and selections, as the run
    /// takes them, and the Details row at its `--details`.
    pub(super) fn new(
        catalog: Catalog,
        space: Option<&str>,
        opts: &RunOpts,
        compare: Option<&CompareOpts>,
        jobs: usize,
    ) -> Result<Form, CliError> {
        let env_at = match opts.env.as_deref() {
            Some(wanted) => Some(find_env(&catalog, wanted)?),
            None => catalog.active_env.filter(|&at| at < catalog.envs.len()).or(
                // The first, when none is open.
                (!catalog.envs.is_empty()).then_some(0),
            ),
        };
        let b_env_at = match compare.and_then(|c| c.b.env.as_deref()) {
            Some(wanted) => Some(find_env(&catalog, wanted)?),
            None => env_at,
        };
        let against = match compare.and_then(|c| c.against.as_deref()) {
            Some(wanted) => Some(find_env(&catalog, wanted)?),
            None => None,
        };
        let space_at = match space {
            None => 0,
            Some(wanted) => {
                1 + catalog
                    .spaces
                    .iter()
                    .position(|(slug, _)| slug == wanted)
                    .ok_or_else(|| no_such_space(wanted))?
            }
        };
        let mut words = vec!["off".to_string()];
        words.extend(STRICTNESS.iter().map(|s| s.as_str().to_string()));
        let strictness = compare.and_then(|c| STRICTNESS.iter().position(|s| *s == c.strictness));
        let compare_at = strictness.map_or(0, |at| at + 1);
        let mut rows = vec![Row::plain("Compare", Kind::Compare, words, compare_at)];
        let mut spaces = vec!["all".to_string()];
        spaces.extend(catalog.spaces.iter().map(|(_, name)| name.clone()));
        rows.push(Row::plain("Space", Kind::Space, spaces, space_at));
        if !catalog.envs.is_empty() {
            let names: Vec<String> = catalog.envs.iter().map(|e| e.name.clone()).collect();
            let mut row = Row::plain("Environment", Kind::Env, names.clone(), env_at.unwrap_or(0));
            if compare.is_some() {
                row.cells[1] = Some(Cell::plain(names, b_env_at.unwrap_or(0)));
            }
            rows.push(row);
        }
        let mut counts: Vec<String> = (1..=AT_ONCE).map(|n| n.to_string()).collect();
        if jobs > AT_ONCE {
            counts.push(jobs.to_string());
        }
        let at = if jobs > AT_ONCE { AT_ONCE } else { jobs.max(1) - 1 };
        rows.push(Row::plain("At once", Kind::Jobs, counts, at));
        let speed = compare.map(|c| c.speed).unwrap_or_default();
        let details = compare.map(|c| c.details).unwrap_or_default();
        if let Some(c) = compare {
            rows.push(Row::speed(speed));
            rows.push(Row::details(details, c.strictness));
        }
        let b = compare.map_or(opts, |c| &c.b);
        let selects_b = compare.map(|c| c.selects_b.clone()).unwrap_or_default();
        let selects = [opts.selects.clone(), b.selects.clone()];
        // The cursor starts on the row below Compare, Space, and the side
        // on both, whatever the two sides' values are (spec §13, call 1).
        // So with `--against` or `--select-b`, a first ←/→ on a row whose
        // values differ sets side B to side A's next value: one of the
        // costs of the one side that spec §13 lists.
        let (cursor, focus) = (SPACE_ROW, Focus::Both);
        let mut form = Form {
            catalog,
            selects: selects.clone(),
            selects_b,
            against,
            speed,
            details,
            columns: None,
            inspect: None,
            named: None,
            rows,
            cursor,
            focus,
        };
        form.layout(selects.map(Some));
        Ok(form)
    }

    /// Makes it the form of a run of `n` requests named on the command
    /// line: they are what is sent, so a row with that one value stands in
    /// the Space row's place, and the cursor starts below it.
    fn only(&mut self, n: usize) {
        self.named = Some(n);
        self.rows[SPACE_ROW] = Row::plain("Requests", Kind::Space, vec![format!("{n} named")], 0);
        self.cursor = SPACE_ROW + 1;
    }

    /// Offers `--columns`, starting at `columns`.
    fn offer_columns(&mut self, columns: Columns) {
        self.columns = Some(columns);
        if !self.on() {
            self.rows.push(Row::columns(columns));
        }
    }

    /// The Columns row's value, or without the row what it would start at.
    fn columns(&self) -> Columns {
        let row = self.rows.iter().find(|row| row.kind == Kind::Columns);
        let shown = row.and_then(|row| Columns::parse(row.cells[0].as_ref()?.value()));
        shown.or(self.columns).unwrap_or_default()
    }

    /// Offers `--inspect`, starting at `on`.
    fn offer_inspect(&mut self, on: bool) {
        self.inspect = Some(on);
        if !self.on() {
            self.rows.push(Row::inspect(on));
        }
    }

    /// Whether the Inspect row is there and on.
    fn inspecting(&self) -> bool {
        let row = self.rows.iter().position(|row| row.kind == Kind::Inspect);
        row.is_some_and(|row| self.at(row) == 1)
    }

    /// Side A's value on one-value row `row`.
    fn at(&self, row: usize) -> usize {
        self.rows[row].cells[0].as_ref().map_or(0, |cell| cell.at)
    }

    /// The Compare row's strictness: `None` at `off`.
    fn strictness(&self) -> Option<Strictness> {
        self.at(0).checked_sub(1).map(|at| STRICTNESS[at])
    }

    fn on(&self) -> bool {
        self.strictness().is_some()
    }

    /// The Environment row, when the project has environments: the one
    /// below Space. The selector rows come after it, or after Space
    /// without it.
    fn env_row(&self) -> Option<usize> {
        (!self.catalog.envs.is_empty()).then_some(SPACE_ROW + 1)
    }

    /// Side `side`'s environment (0 for A), as the Environment row has it.
    fn env_of(&self, side: usize) -> Option<usize> {
        self.env_row().and_then(|at| self.rows[at].cells[side].as_ref()).map(|cell| cell.at)
    }

    /// Whether row `at` holds a value a side: the Environment and selector
    /// rows, with Compare on.
    fn two(&self, at: usize) -> bool {
        self.on() && matches!(self.rows[at].kind, Kind::Env | Kind::Selector)
    }

    /// Side `side`'s selector picks, in row order: those it has, set.
    fn picked(&self, side: usize) -> Vec<(String, String)> {
        self.rows
            .iter()
            .filter(|row| row.kind == Kind::Selector)
            .filter_map(|row| {
                let cell = row.cells[side].as_ref().filter(|cell| !cell.unset())?;
                Some((row.label.clone(), cell.value().to_string()))
            })
            .collect()
    }

    /// Rebuilds the selector rows for each side's environment as the
    /// Environment row has it: side A's own selectors, then those of side
    /// B's that side A lacks, then the shared ones (spec §13). A side given
    /// `fresh` `--select`s reads its own selectors' values afresh: what is
    /// saved in its environment, with those over it. Every other value is
    /// the one its row had, or, with none, read afresh with the side's
    /// `fresh` or else its own `--select`s.
    fn layout(&mut self, fresh: [Option<Vec<(String, String)>>; 2]) {
        let sides = if self.on() { 2 } else { 1 };
        let env = [0, 1].map(|side| {
            (side < sides).then(|| self.env_of(side)).flatten().map(|at| &self.catalog.envs[at])
        });
        let cell = |side: usize, choice: &SelectorChoices, own: bool| {
            let selects = fresh[side].as_ref().unwrap_or(&self.selects[side]);
            if own && fresh[side].is_some() {
                return Cell::selector(choice, selects);
            }
            self.rows
                .iter()
                .find(|row| row.kind == Kind::Selector && row.label == choice.name)
                .and_then(|row| row.cells[side].clone())
                .unwrap_or_else(|| Cell::selector(choice, selects))
        };
        let mut names: Vec<&str> = Vec::new();
        for choice in env.iter().flatten().flat_map(|e| &e.selectors) {
            if !names.contains(&choice.name.as_str()) {
                names.push(&choice.name);
            }
        }
        let own = names.iter().map(|name| {
            let cells = [0, 1].map(|side| {
                let choice = env[side]?.selectors.iter().find(|c| c.name == *name)?;
                Some(cell(side, choice, true))
            });
            (name.to_string(), cells)
        });
        let shared = self.catalog.shared.iter().map(|choice| {
            let cells = [0, 1].map(|side| (side < sides).then(|| cell(side, choice, false)));
            (choice.name.clone(), cells)
        });
        let rows: Vec<Row> = own
            .chain(shared)
            .map(|(label, cells)| Row { label, kind: Kind::Selector, cells })
            .collect();
        let (first, last) = (self.env_row().unwrap_or(SPACE_ROW) + 1, self.jobs_row());
        self.rows.splice(first..last, rows);
    }

    /// The At once row: the one above Columns, or with Compare on above Speed.
    fn jobs_row(&self) -> usize {
        let last = self.rows.len() - 1;
        self.rows.iter().position(|row| row.kind == Kind::Jobs).unwrap_or(last)
    }

    /// Answers `key`; `Some` when the form is over.
    pub(super) fn press(&mut self, key: Key) -> Option<Done> {
        match key {
            Key::Up => self.cursor = self.cursor.saturating_sub(1),
            Key::Down => self.cursor = (self.cursor + 1).min(self.rows.len() - 1),
            Key::Left => self.step(false),
            Key::Right => self.step(true),
            Key::Tab => self.tab(),
            Key::Enter => return Some(Done::Run),
            Key::Cancel => return Some(Done::Cancel),
            Key::Interrupt => return Some(Done::Interrupt),
        }
        None
    }

    /// Moves the form's side on: both, B, A, then both again. B comes
    /// first after both because a value set on both is already side A's,
    /// so the side to change next is B (task #351, spec §13). Only on a
    /// two-value row, where the side shows; the cycle is the same on every
    /// such row, whatever its two sides hold, so the side never depends on
    /// the row.
    fn tab(&mut self) {
        if !self.two(self.cursor) {
            return;
        }
        self.focus = match self.focus {
            Focus::Both => Focus::B,
            Focus::B => Focus::A,
            Focus::A => Focus::Both,
        };
    }

    /// Steps the cursor row's value, wrapping: on a two-value row the
    /// value of the side the form is on, or on both the two together
    /// (`step_both`). A row with a value on one side only (the other lacks
    /// the selector) steps it on both and on that side, and nothing on the
    /// side that lacks it. A side's new environment reads its own
    /// selectors afresh from what is saved there (and its `--select`s that
    /// fit), while the other values keep their picks. Turning Compare on
    /// starts side B as a copy of side A; turning it off leaves side A's
    /// rows.
    fn step(&mut self, forward: bool) {
        let at = self.cursor;
        let was_on = self.on();
        let focus = if self.two(at) { self.focus } else { Focus::A };
        let row = &mut self.rows[at];
        let before = row.cells.clone();
        if let (Focus::Both, [Some(a), Some(b)]) = (focus, &mut row.cells) {
            step_both(a, b, forward);
        } else {
            for (side, cell) in row.cells.iter_mut().enumerate() {
                if let Some(cell) = cell.as_mut().filter(|_| focus.has(side)) {
                    cell.step(forward);
                }
            }
        }
        let changed = [0, 1].map(|side| row.cells[side] != before[side]);
        let kind = row.kind;
        match kind {
            Kind::Compare if self.on() != was_on => self.turn(self.on()),
            Kind::Compare => self.offer_details(),
            Kind::Env if changed.contains(&true) => {
                let fresh = [0, 1].map(|side| changed[side].then(|| self.selects[side].clone()));
                self.layout(fresh);
            }
            _ => {}
        }
    }

    /// The Details row after Compare went between `exact` and `shape`:
    /// `diff` is there only in `exact`, and moves to `list` when it goes
    /// (#370, D14).
    fn offer_details(&mut self) {
        let (Some(strictness), Some(details)) = (self.strictness(), self.details_value()) else {
            return;
        };
        let row = self.rows.iter_mut().find(|row| row.kind == Kind::Details);
        if let Some(row) = row {
            *row = Row::details(details, strictness);
        }
    }

    /// The Details row's value, while there is one.
    fn details_value(&self) -> Option<Details> {
        let row = self.rows.iter().find(|row| row.kind == Kind::Details)?;
        Details::parse(row.cells[0].as_ref()?.value())
    }

    /// Compare turned on or off. On, side B starts as a copy of side A: in
    /// side A's environment, or `--against`'s, with side A's picks and the
    /// `--select-b`s over them (spec §13), and the Speed and Details rows
    /// are listed, last, where the form started them (#355, task #353).
    /// Off, side B and those two rows are dropped, and the Columns and
    /// Inspect rows, which a compare run can't have, are back where the form
    /// started them. Either way the side goes back to both, where the form
    /// opens.
    fn turn(&mut self, on: bool) {
        self.focus = Focus::Both;
        let compares = |kind| matches!(kind, Kind::Speed | Kind::Details);
        let one_side = |kind| matches!(kind, Kind::Columns | Kind::Inspect);
        self.rows.retain(|row| !compares(row.kind) && !one_side(row.kind));
        if let Some(strictness) = self.strictness() {
            self.rows.push(Row::speed(self.speed));
            self.rows.push(Row::details(self.details, strictness));
        } else {
            self.rows.extend(self.columns.map(Row::columns));
            self.rows.extend(self.inspect.map(Row::inspect));
        }
        if let Some(env) = self.env_row() {
            let against = self.against;
            let row = &mut self.rows[env];
            row.cells[1] = row.cells[0]
                .clone()
                .filter(|_| on)
                .map(|cell| Cell { at: against.unwrap_or(cell.at), ..cell });
        }
        let copy = on.then(|| {
            let mut copy = self.picked(0);
            copy.extend(self.selects_b.iter().cloned());
            copy
        });
        self.layout([None, copy]);
    }

    /// The form as styled lines (spec §7) for a terminal of `cols` × `rows`,
    /// drawn as the live band is (final review I2). Each line is fitted to
    /// the width so it takes one line: the key line keeps the hints that fit
    /// whole, the project's name clips, and a row gives up its value's
    /// padding, then the value, then the label. There are no more lines than
    /// the height less one, so the next draw can reach the first (as R13):
    /// the blank lines go first, then the count line, the key line and the
    /// title; then only the rows up to the cursor's show.
    ///
    /// With Compare on, a two-value row draws side B's value after side
    /// A's, `–` for a side that lacks the selector, and every value is
    /// padded to the widest of all so side B's line up (suite compare spec
    /// §13). The cursor row's value on the side the form is on is toned,
    /// or both on both, a `–` too: the tone shows the side, also where
    /// ←/→ has nothing to step. The other side's value there has blanks
    /// for its `‹ ›`.
    pub(super) fn lines(&self, cols: usize, rows: usize) -> Vec<Vec<Seg>> {
        let seg = |text: &str, tone, shrink| Seg::new(text, tone, shrink);
        let title = vec![
            seg("postui suite", Some(Tone::Bold), 0),
            seg("  ", None, 0),
            seg(&printable(&self.catalog.project), Some(Tone::Dim), 1),
        ];
        let label_col = self.rows.iter().map(|r| cells(&printable(&r.label))).max().unwrap_or(0);
        let widest = |values: &mut dyn Iterator<Item = &String>| {
            values.map(|v| cells(&printable(v))).max().unwrap_or(0)
        };
        let all = self.on().then(|| {
            widest(
                &mut self
                    .rows
                    .iter()
                    .flat_map(|r| r.cells.iter().flatten())
                    .flat_map(|c| &c.values),
            )
        });
        let mut form: Vec<Vec<Seg>> = self
            .rows
            .iter()
            .enumerate()
            .map(|(at, row)| {
                let here = at == self.cursor;
                let two = self.two(at);
                let mut line = vec![
                    seg(if here { "▸ " } else { "  " }, None, 0),
                    seg(&pad_right(&printable(&row.label), label_col), Some(Tone::Dim), 3),
                ];
                for (side, cell) in row.cells.iter().enumerate().take(if two { 2 } else { 1 }) {
                    let value = cell.as_ref().map_or(LACKS.to_string(), |c| printable(c.value()));
                    let wide = all.unwrap_or_else(|| {
                        cell.as_ref().map_or(0, |c| widest(&mut c.values.iter()))
                    });
                    let selected = !two || self.focus.has(side);
                    // On the cursor's row the side's values are toned, and
                    // only they keep their arrows, so the side also shows
                    // without colour (`NO_COLOR`). Blanks take the arrows'
                    // place, so nothing moves.
                    let (open, close) =
                        if here && !selected { ("    ", "  ") } else { ("  ‹ ", " ›") };
                    line.extend([
                        seg(open, None, 0),
                        seg(&value, (here && selected).then_some(Tone::Space), 2),
                        seg(&pad_right("", wide.saturating_sub(cells(&value))), None, 1),
                        seg(close, None, 0),
                    ]);
                }
                line
            })
            .collect();
        let n = match (self.named, self.at(SPACE_ROW)) {
            (Some(n), _) => n,
            (None, 0) => self.catalog.counts.iter().sum(),
            (None, at) => self.catalog.counts.get(at - 1).copied().unwrap_or(0),
        };
        let count = vec![seg(&format!("  {n} requests"), Some(Tone::Dim), 0)];
        let mut hints = vec![("↑↓", "move"), ("←→", "change")];
        if self.two(self.cursor) {
            hints.push(("tab", "side"));
        }
        hints.extend([("enter", "run"), ("esc", "cancel")]);
        // As many hints as fit, whole; with not even one, the first, clipped.
        let keys = (1..=hints.len())
            .rev()
            .map(|n| key_line(&hints[..n]))
            .find(|line| width(line) <= cols)
            .unwrap_or_else(|| key_line(&hints[..1]));
        // What shows besides the rows: the blank lines, the count line, the
        // key line and the title, given up in that order (as R13) while the
        // form is taller than the room.
        let room = rows.saturating_sub(1).max(1);
        let mut shown = [true; 4];
        let others = |shown: &[bool; 4]| {
            3 * usize::from(shown[0]) + shown[1..].iter().filter(|kept| **kept).count()
        };
        for at in 0..shown.len() {
            if form.len() + others(&shown) > room {
                shown[at] = false;
            }
        }
        let [blank, count_kept, keys_kept, title_kept] = shown;
        // Still too many rows: those up to the cursor's, as many as fit.
        let fits = room.saturating_sub(others(&shown)).max(1);
        let first = (self.cursor + 1).saturating_sub(fits);
        form.truncate(first + fits);
        form.drain(..first);
        let mut lines = Vec::new();
        if title_kept {
            lines.push(title);
        }
        let gap = || blank.then(Vec::new);
        lines.extend(gap());
        lines.append(&mut form);
        lines.extend(gap());
        if count_kept {
            lines.push(count);
        }
        lines.extend(gap());
        if keys_kept {
            lines.push(keys);
        }
        for line in &mut lines {
            fit(line, cols);
        }
        lines
    }

    /// What the form chose: the space (`None` for all), `opts` with the
    /// environment (when the project has any) and the selections replaced,
    /// how many go at once, and with Compare on the compare run: its
    /// strictness, side B as side A is (from `compare`'s side B, else
    /// `opts`), `compare`'s one-side names, the `--against` (by slug) and
    /// `--select-b`s the form holds, and the Speed and Details rows'
    /// `--speed` and `--details`. Each side keeps the `vars` it was given;
    /// with Compare off, side A keeps only the `--var`s, since a `--var-a`
    /// needs a compare run.
    pub(super) fn picks(
        &self,
        opts: &RunOpts,
        compare: Option<&CompareOpts>,
    ) -> (Option<String>, RunOpts, usize, Option<CompareOpts>) {
        let space = match self.at(SPACE_ROW) {
            0 => None,
            at => Some(self.catalog.spaces[at - 1].0.clone()),
        };
        let side = |side: usize, given: &RunOpts| {
            let mut run = given.clone();
            if let Some(at) = self.env_of(side) {
                run.env = Some(self.catalog.envs[at].slug.clone());
            }
            run.selects = self.picked(side);
            run
        };
        let jobs = self.rows[self.jobs_row()].cells[0].as_ref();
        let jobs = jobs.and_then(|cell| cell.value().parse().ok()).unwrap_or(1);
        let speed = self.rows.iter().find(|row| row.kind == Kind::Speed);
        let speed = speed.and_then(|row| row.cells[0].as_ref()).map(|cell| Speed::ALL[cell.at]);
        let details = self.details_value();
        let given = compare;
        let compare = self.strictness().map(|strictness| CompareOpts {
            strictness,
            b: side(1, given.map_or(opts, |c| &c.b)),
            one_side_vars: given.map(|c| c.one_side_vars.clone()).unwrap_or_default(),
            against: self.against.map(|at| self.catalog.envs[at].slug.clone()),
            selects_b: self.selects_b.clone(),
            speed: speed.unwrap_or(self.speed),
            details: details.unwrap_or(self.details),
            // No row (#370, D14).
            details_limit: given.map_or(DETAILS_LIMIT, |c| c.details_limit),
        });
        let mut a = side(0, opts);
        if let (None, Some(given)) = (&compare, given) {
            // `cli::sides` refuses a name given by both `--var` and a
            // one-side flag, so what is left is the `--var`s.
            a.vars.retain(|(name, _)| !given.one_side_vars.contains(name));
        }
        (space, a, jobs, compare)
    }
}

/// The key line with `hints`: each key bold, what it does dim and the
/// first to clip.
fn key_line(hints: &[(&str, &str)]) -> Vec<Seg> {
    let mut line = vec![Seg::new(" ", None, 0)];
    for (at, (key, what)) in hints.iter().enumerate() {
        line.push(Seg::new(format!(" {key} "), Some(Tone::Bold), 0));
        let gap = if at + 1 < hints.len() { " " } else { "" };
        line.push(Seg::new(format!("{what}{gap}"), Some(Tone::Dim), 1));
    }
    line
}

/// The index of the environment `wanted` names, matched as `--env` is.
fn find_env(catalog: &Catalog, wanted: &str) -> Result<usize, CliError> {
    let envs: Vec<(&str, &str)> =
        catalog.envs.iter().map(|e| (e.slug.as_str(), e.name.as_str())).collect();
    match_env(&envs, wanted)
}

/// What [`pick`] came to.
pub(in crate::cli) enum Picked {
    /// Run with these, as if given on the command line: side A's options,
    /// and side B's with the strictness for a compare run. Boxed, as
    /// `Command::Suite`'s is, for clippy's `large_enum_variant`.
    Run {
        which: Which,
        opts: RunOpts,
        jobs: usize,
        compare: Option<Box<CompareOpts>>,
        columns: Columns,
        inspect: bool,
    },
    /// Nothing is sent: the exit status (1 for Esc or `q`, 130 for Ctrl+C).
    Cancelled(u8),
}

/// The key a terminal event is, if it is one the form answers: arrows and
/// `k j h l`, Tab, Enter, Esc or `q`, Ctrl+C.
fn key_of(key: KeyEvent) -> Option<Key> {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return (key.code == KeyCode::Char('c')).then_some(Key::Interrupt);
    }
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => Some(Key::Up),
        KeyCode::Down | KeyCode::Char('j') => Some(Key::Down),
        KeyCode::Left | KeyCode::Char('h') => Some(Key::Left),
        KeyCode::Right | KeyCode::Char('l') => Some(Key::Right),
        KeyCode::Tab => Some(Key::Tab),
        KeyCode::Enter => Some(Key::Enter),
        KeyCode::Esc | KeyCode::Char('q') => Some(Key::Cancel),
        _ => None,
    }
}

/// Raw mode and a hidden cursor for as long as it lives, so a panic or an
/// early return gives the terminal back.
pub(super) struct RawGuard;

impl RawGuard {
    pub(super) fn new() -> Result<RawGuard, CliError> {
        enable_raw_mode()
            .map_err(|e| CliError::new(format!("could not read keys from the terminal: {e}")))?;
        let mut out = std::io::stdout();
        let _ = queue!(out, Hide);
        let _ = out.flush();
        Ok(RawGuard)
    }
}

impl Drop for RawGuard {
    fn drop(&mut self) {
        let mut out = std::io::stdout();
        let _ = queue!(out, Show);
        let _ = out.flush();
        let _ = disable_raw_mode();
    }
}

/// The form [`pick`] shows, started from the command line with the last
/// `-i` run's settings under it ([`last::start`]; suite last settings spec
/// 2026-12-20). What the command line typed is checked by the run's own
/// code, in its words (spec §7; suite compare spec §4): `--env` first, then
/// each side's `--select`s in the environment that side starts in, and
/// `--against` with side B's. Where that environment is the last run's and
/// not the command line's, the error names it ([`in_last`]). Side B is
/// checked only when the command line typed a compare run; on a side B
/// that comes from the last run, a `--select` applies where it fits. A
/// side with no `--select` typed (and, for side B, no `--against`) gets no
/// such check, so an environment from the last run that doesn't load opens
/// the form as any the form offers does ([`Catalog::of`]): running in it
/// gets the run's error (L13).
///
/// The catalog is read from the project as saved, so that one side's
/// `--select`s are only that side's starting picks ([`Form::new`] applies
/// them), never the other side's saved ones.
fn form_of(
    g: &Global,
    space: Option<&str>,
    opts: &RunOpts,
    compare: Option<&CompareOpts>,
    jobs: usize,
    typed: Typed,
) -> Result<Opened, CliError> {
    // An error names its side when the command line typed a compare run.
    let side_a = |e| if compare.is_some() { on_side("A", e) } else { e };
    let saved = RunOpts { selects: Vec::new(), ..opts.clone() };
    let mut s = session(g, &saved).map_err(side_a)?;
    let root = s.root.clone();
    let last = Project::read_suite_picks(&root).map_err(|e| match e {
        // A file that doesn't parse is not started over from nothing, nor
        // written over (L11): the error names it.
        postui_core::project::Error::Parse { file, error } => CliError::at(error, root.join(file)),
        other => CliError::at(other.to_string(), root.join(SUITE_TOML)),
    })?;
    let space = space_named(&s, space)?;
    let catalog = Catalog::of(&mut s.project);
    let start = last::start(last.as_ref(), typed, &catalog, space.as_deref(), opts, compare, jobs);
    // The run's check of `side`, as typed, in `env`, the environment it
    // starts in. The run's words call it "here", so one the command line
    // didn't give is named first.
    let check = |env: &Option<String>, side: &RunOpts| {
        let run = RunOpts { env: env.clone(), ..side.clone() };
        session(g, &run).map(|_| ()).map_err(|e| match env {
            Some(slug) if *env != side.env => in_last(slug, e),
            _ => e,
        })
    };
    if !opts.selects.is_empty() {
        check(&start.opts.env, opts).map_err(side_a)?;
    }
    if let (Some(given), Some(starts)) = (compare, &start.compare)
        && (given.against.is_some() || !given.b.selects.is_empty())
    {
        check(&starts.b.env, &given.b).map_err(|e| on_side("B", e))?;
    }
    let (space, compare) = (start.space.as_deref(), start.compare.as_ref());
    let mut form = Form::new(catalog, space, &start.opts, compare, start.jobs)?;
    form.offer_columns(start.columns);
    if let Some(inspect) = start.inspect {
        form.offer_inspect(inspect);
    }
    Ok(Opened { form, start, root, s })
}

/// `e`, from checking a typed `--select` in environment `slug`, which the
/// last `-i` run chose and the command line did not, saying so (L13).
fn in_last(slug: &str, e: CliError) -> CliError {
    let message = format!("in \"{slug}\", the last -i run's environment: {}", e.message);
    CliError { message, ..e }
}

/// What [`form_of`] opens: the form, the command line it starts from, and
/// the project's root and session.
struct Opened {
    form: Form,
    start: Start,
    root: PathBuf,
    s: Session,
}

/// [`form_of`] for the requests `which` picks. A name that matches nothing,
/// or several things, is the error, before the form shows.
fn form_for(
    g: &Global,
    which: &Which,
    opts: &RunOpts,
    compare: Option<&CompareOpts>,
    jobs: usize,
    typed: Typed,
) -> Result<Opened, CliError> {
    let mut opened = form_of(g, which.space.as_deref(), opts, compare, jobs, typed)?;
    if !which.names.is_empty() {
        let spaces = chosen(&opened.s, which)?.spaces;
        opened.form.only(spaces.iter().map(|space| space.requests.len()).sum());
    }
    Ok(opened)
}

/// What the run sends, and the space to keep for the next `-i`, given the
/// form's `space`. With names on the command line the form has no Space row:
/// they stay what is sent, looked up where the command line said, and the
/// space kept is its `--space`, else still the last run's.
fn sent(which: &Which, space: Option<String>, start: &Start) -> (Which, Option<String>) {
    if which.names.is_empty() {
        (Which { space: space.clone(), names: Vec::new() }, space)
    } else {
        (which.clone(), start.space.clone())
    }
}

/// Keeps what the form chose as the last `-i` run of the project at `root`
/// (suite last settings spec L5), for [`form_of`] to start the next from.
/// It is the suite's one write, to the user's local folder and through
/// `Project`'s own disk; the run's project stays read-only. `Some` is why
/// it couldn't, as a warning for the run to go on under (L12).
fn keep(
    root: &Path,
    space: Option<&str>,
    opts: &RunOpts,
    jobs: usize,
    compare: Option<&CompareOpts>,
    columns: Columns,
    inspect: bool,
) -> Option<String> {
    let picks = last::remembered(space, opts, jobs, compare, columns, inspect);
    let written = Project::write_suite_picks(root, &picks);
    written.err().map(|e| format!("the settings were not kept for the next -i: {e}"))
}

/// Shows the form where the cursor is and reads keys until it is over, then
/// clears it, so the run starts where the form was (spec §7). `color` is
/// false under `NO_COLOR`.
pub(in crate::cli) async fn pick(
    g: &Global,
    which: &Which,
    opts: &RunOpts,
    compare: Option<&CompareOpts>,
    jobs: usize,
    typed: Typed,
    color: bool,
) -> Result<Picked, CliError> {
    let Opened { mut form, start, root, .. } = form_for(g, which, opts, compare, jobs, typed)?;
    let raw = RawGuard::new()?;
    let mut events = EventStream::new();
    let mut out = std::io::stdout();
    let mut drawn = 0;
    let done = loop {
        // The form's old lines wiped a line at a time, as the live band's
        // are (see `wipe`), then the form again, fitted to the terminal as
        // it is now (80×24 if it can't say).
        let mut buf = Vec::new();
        wipe(&mut buf, drawn);
        let (cols, rows) = crossterm::terminal::size().unwrap_or((80, 24));
        let lines = form.lines(usize::from(cols), usize::from(rows));
        drawn = lines.len();
        for line in &lines {
            put(&mut buf, &paint(line, color));
        }
        let _ = out.write_all(&buf);
        let _ = out.flush();
        let key = loop {
            match events.next().await {
                Some(Ok(Event::Key(key))) if key.kind != KeyEventKind::Release => {
                    if let Some(key) = key_of(key) {
                        break Some(key);
                    }
                }
                // A resize: the form is the same, drawn again to the new
                // size.
                Some(Ok(Event::Resize(..))) => break None,
                Some(Ok(_)) => {}
                // The terminal is gone: nothing to pick with.
                Some(Err(_)) | None => break Some(Key::Cancel),
            }
        };
        if let Some(done) = key.and_then(|key| form.press(key)) {
            break done;
        }
    };
    let mut buf = Vec::new();
    wipe(&mut buf, drawn);
    let _ = out.write_all(&buf);
    let _ = out.flush();
    // Out of raw mode before anything else prints: a warning is a line.
    drop(raw);
    Ok(match done {
        Done::Run => {
            let (space, opts, jobs, compare) = form.picks(&start.opts, start.compare.as_ref());
            let (which, space) = sent(which, space, &start);
            let (columns, inspect) = (form.columns(), form.inspecting());
            let (kept, side_b) = (space.as_deref(), compare.as_ref());
            if let Some(warning) = keep(&root, kept, &opts, jobs, side_b, columns, inspect) {
                crate::cli_out::print_err(&format!("postui: warning: {warning}\n"));
            }
            Picked::Run { which, opts, jobs, compare: compare.map(Box::new), columns, inspect }
        }
        Done::Cancel => Picked::Cancelled(1),
        Done::Interrupt => Picked::Cancelled(super::INTERRUPTED),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use postui_core::project::{SuitePicks, SuiteSide};
    use std::time::Duration;

    fn sel(name: &str, options: &[&str], saved: Option<&str>) -> SelectorChoices {
        SelectorChoices {
            name: name.into(),
            options: options.iter().map(|o| o.to_string()).collect(),
            saved: saved.map(str::to_string),
        }
    }

    /// dev (active): customer acme|globex, saved acme. prod: region eu|us,
    /// nothing saved. Shared: locale en|fr, saved fr. Spaces main (6) and
    /// Admin (3).
    fn catalog() -> Catalog {
        Catalog {
            project: "my-api".into(),
            envs: vec![
                EnvChoices {
                    slug: "dev".into(),
                    name: "Dev".into(),
                    selectors: vec![sel("customer", &["acme", "globex"], Some("acme"))],
                },
                EnvChoices {
                    slug: "prod".into(),
                    name: "Prod".into(),
                    selectors: vec![sel("region", &["eu", "us"], None)],
                },
            ],
            shared: vec![sel("locale", &["en", "fr"], Some("fr"))],
            spaces: vec![("main".into(), "main".into()), ("admin".into(), "Admin".into())],
            counts: vec![6, 3],
            active_env: Some(0),
        }
    }

    fn opts(env: Option<&str>, selects: &[(&str, &str)]) -> RunOpts {
        RunOpts {
            env: env.map(str::to_string),
            selects: selects.iter().map(|(s, o)| (s.to_string(), o.to_string())).collect(),
            vars: vec![("v".into(), "1".into())],
            show_secrets: true,
            timeout: Some(Duration::from_secs(7)),
        }
    }

    fn form() -> Form {
        Form::new(catalog(), None, &opts(None, &[]), None, 1).unwrap()
    }

    /// Spec §13's sketch: v1 (open) and v2, each with customer acme|globex
    /// (acme saved) and region, v1's east|west|north (east saved) and v2's
    /// west|north|south (north saved). No shared selector. Spaces main (6)
    /// and Admin (3).
    fn pair() -> Catalog {
        let env = |slug: &str, regions: &[&str], saved: &str| EnvChoices {
            slug: slug.into(),
            name: slug.into(),
            selectors: vec![
                sel("customer", &["acme", "globex"], Some("acme")),
                sel("region", regions, Some(saved)),
            ],
        };
        Catalog {
            envs: vec![
                env("v1", &["east", "west", "north"], "east"),
                env("v2", &["west", "north", "south"], "north"),
            ],
            shared: Vec::new(),
            ..catalog()
        }
    }

    /// The compare run `sides` makes of side A's `a`, `--against env` (or
    /// `--compare` alone with `None`) and `selects_b` as `--select-b`s.
    fn compare_of(a: &RunOpts, env: Option<&str>, selects_b: &[(&str, &str)]) -> CompareOpts {
        let selects_b: Vec<(String, String)> =
            selects_b.iter().map(|(s, o)| (s.to_string(), o.to_string())).collect();
        let mut b = a.clone();
        b.env = env.map(str::to_string).or(a.env.clone());
        b.selects.extend(selects_b.iter().cloned());
        CompareOpts {
            strictness: Strictness::Exact,
            b,
            one_side_vars: Vec::new(),
            against: env.map(str::to_string),
            selects_b,
            speed: Speed::default(),
            details: Details::default(),
            details_limit: DETAILS_LIMIT,
        }
    }

    fn form_with(catalog: Catalog, a: &RunOpts, compare: Option<&CompareOpts>) -> Form {
        Form::new(catalog, None, a, compare, 1).unwrap()
    }

    /// The row labelled `label`'s line, on a terminal with room for it all.
    fn line_of(form: &Form, label: &str) -> String {
        let after_marker = |l: &str| l.chars().skip(2).collect::<String>();
        text(form).into_iter().find(|l| after_marker(l).starts_with(label)).unwrap()
    }

    /// The row labelled `label`'s two values; the second is empty on a
    /// one-value row.
    fn values(form: &Form, label: &str) -> (String, String) {
        let mut parts = value_segs(form, label).into_iter().map(|s| paint(&[s], false));
        (parts.next().unwrap(), parts.next().unwrap_or_default())
    }

    /// The row labelled `label`'s value segments, side A's then side B's:
    /// the ones `lines` gives shrink order 2.
    fn value_segs(form: &Form, label: &str) -> Vec<Seg> {
        segs_of(form, label).into_iter().filter(|s| s.shrink == 2).collect()
    }

    fn pair_of(a: &str, b: &str) -> (String, String) {
        (a.to_string(), b.to_string())
    }

    /// The row labelled `label`'s line as segments, on a terminal with
    /// room for it all.
    fn segs_of(form: &Form, label: &str) -> Vec<Seg> {
        let lines = form.lines(200, 100);
        let starts =
            |l: &&Vec<Seg>| paint(l, false).chars().skip(2).collect::<String>().starts_with(label);
        lines.iter().find(starts).unwrap().clone()
    }

    /// The values the cursor row `label` shows in `Space` tone: the
    /// selected side's, or both.
    fn focused(form: &Form, label: &str) -> Vec<String> {
        segs_of(form, label)
            .iter()
            .filter(|s| s.tone == Some(Tone::Space))
            .map(|s| paint(std::slice::from_ref(s), false))
            .collect()
    }

    /// Which of the cursor row `label`'s two values are in `Space` tone,
    /// side A's then side B's: the side the form is on, told apart when
    /// the two values read the same.
    fn toned(form: &Form, label: &str) -> [bool; 2] {
        let mut values = value_segs(form, label).into_iter().map(|s| s.tone == Some(Tone::Space));
        [values.next().unwrap_or(false), values.next().unwrap_or(false)]
    }

    const BOTH: [bool; 2] = [true, true];
    const LEFT: [bool; 2] = [true, false];
    const RIGHT: [bool; 2] = [false, true];

    /// Puts the cursor on the row labelled `label`.
    fn to(form: &mut Form, label: &str) {
        form.cursor = form.rows.iter().position(|r| r.label == label).unwrap();
    }

    /// The plain text of every line on a terminal of `cols` × `rows`.
    fn text_in(form: &Form, cols: usize, rows: usize) -> Vec<String> {
        form.lines(cols, rows).iter().map(|l| paint(l, false)).collect()
    }

    /// The plain text of every line, on a terminal with room for it all.
    fn text(form: &Form) -> Vec<String> {
        text_in(form, 200, 100)
    }

    /// The row labelled `label`'s value, side A's on a two-value row.
    fn value(form: &Form, label: &str) -> String {
        values(form, label).0
    }

    fn presses(form: &mut Form, keys: &[Key]) {
        for key in keys {
            form.press(*key);
        }
    }

    /// Spec 2026-11-13 §7: the saved environment and selections start the
    /// form, and a `--select` overrides the saved option.
    #[test]
    fn starts_from_saved_values_and_flags() {
        let plain = form();
        assert_eq!(value(&plain, "Environment"), "Dev");
        assert_eq!(value(&plain, "customer"), "acme");
        assert_eq!(value(&plain, "locale"), "fr");
        assert_eq!(value(&plain, "At once"), "1");
        let flagged =
            Form::new(catalog(), None, &opts(None, &[("customer", "globex")]), None, 1).unwrap();
        assert_eq!(value(&flagged, "customer"), "globex");
        // Of a selector given twice, the last, as the run applies it.
        let twice = opts(None, &[("customer", "globex"), ("customer", "acme")]);
        assert_eq!(
            value(&Form::new(catalog(), None, &twice, None, 1).unwrap(), "customer"),
            "acme"
        );
        // An option the environment doesn't have falls back to the saved one.
        let missing =
            Form::new(catalog(), None, &opts(None, &[("customer", "nope")]), None, 1).unwrap();
        assert_eq!(value(&missing, "customer"), "acme");
        // `--env` by slug or by name, as `pick_env` matches them.
        for given in ["prod", "Prod", "PROD"] {
            let form = Form::new(catalog(), None, &opts(Some(given), &[]), None, 1).unwrap();
            assert_eq!(value(&form, "Environment"), "Prod", "{given}");
        }
        assert!(Form::new(catalog(), None, &opts(Some("qa"), &[]), None, 1).is_err());
        let admin = Form::new(catalog(), Some("admin"), &opts(None, &[]), None, 1).unwrap();
        assert_eq!(value(&admin, "Space"), "Admin");
        assert!(Form::new(catalog(), Some("nope"), &opts(None, &[]), None, 1).is_err());
    }

    /// The picker matches `--env` and `--space` through the plain run's own
    /// code, so the errors are the plain run's words (spec §7).
    #[test]
    fn unknown_env_and_space_say_what_the_plain_run_says() {
        let message = |r: Result<Form, CliError>| r.err().unwrap().message;
        assert_eq!(
            message(Form::new(catalog(), None, &opts(Some("qa"), &[]), None, 1)),
            "no such environment \"qa\"; the environments are dev, prod"
        );
        assert_eq!(
            message(Form::new(catalog(), Some("nope"), &opts(None, &[]), None, 1)),
            "no such space \"nope\" in this project"
        );
        let mut bare = catalog();
        bare.envs.clear();
        assert_eq!(
            message(Form::new(bare, None, &opts(Some("qa"), &[]), None, 1)),
            "no such environment \"qa\"; this project has none"
        );
    }

    #[test]
    fn left_right_wrap_and_up_down_stop() {
        let mut form = form();
        // The cursor starts on Space, below Compare; Up on the first row,
        // Compare, stays on it.
        assert!(text(&form)[3].starts_with("▸ Space"));
        presses(&mut form, &[Key::Up, Key::Up]);
        assert!(text(&form)[2].starts_with("▸ Compare"));
        // Down goes to Space, then to Environment.
        form.press(Key::Down);
        assert!(text(&form)[3].starts_with("▸ Space"));
        form.press(Key::Down);
        assert!(text(&form)[4].starts_with("▸ Environment"));
        // Right on Dev (of two) goes to Prod, and wraps back to Dev.
        form.press(Key::Right);
        assert_eq!(value(&form, "Environment"), "Prod");
        form.press(Key::Right);
        assert_eq!(value(&form, "Environment"), "Dev");
        form.press(Key::Left);
        assert_eq!(value(&form, "Environment"), "Prod");
        // Down stops on the last row, At once.
        presses(&mut form, &[Key::Down; 9]);
        assert!(text(&form).iter().any(|l| l.starts_with("▸ At once")));
        // Past the last option wraps to the first.
        form.press(Key::Left);
        assert_eq!(value(&form, "At once"), "16");
        form.press(Key::Right);
        assert_eq!(value(&form, "At once"), "1");
    }

    #[test]
    fn changing_env_rebuilds_its_selectors_and_keeps_shared() {
        let mut form = form();
        // Shared pick moved to en first.
        presses(&mut form, &[Key::Down, Key::Down, Key::Down, Key::Left]);
        assert_eq!(value(&form, "locale"), "en");
        assert_eq!(value(&form, "customer"), "acme");
        presses(&mut form, &[Key::Up, Key::Up, Key::Right]);
        assert_eq!(value(&form, "Environment"), "Prod");
        let rows = text(&form);
        assert!(rows.iter().all(|l| !l.contains("customer")), "{rows:#?}");
        // prod's region has nothing saved.
        assert_eq!(value(&form, "region"), "(none)");
        assert_eq!(value(&form, "locale"), "en");
        // Back to dev: its saved acme again.
        form.press(Key::Right);
        assert_eq!(value(&form, "customer"), "acme");
    }

    /// A `--select` is re-applied in an environment that has its option.
    #[test]
    fn changing_env_reapplies_flags_that_fit() {
        let flags = opts(None, &[("customer", "globex"), ("region", "us")]);
        let mut form = Form::new(catalog(), None, &flags, None, 1).unwrap();
        assert_eq!(value(&form, "customer"), "globex");
        presses(&mut form, &[Key::Down, Key::Right]);
        assert_eq!(value(&form, "region"), "us");
    }

    #[test]
    fn an_unset_selector_offers_none_first() {
        let mut form = Form::new(catalog(), None, &opts(Some("prod"), &[]), None, 1).unwrap();
        presses(&mut form, &[Key::Down, Key::Down]);
        assert_eq!(value(&form, "region"), "(none)");
        let (_, run, _, _) = form.picks(&opts(None, &[]), None);
        assert_eq!(run.selects, [("locale".to_string(), "fr".to_string())]);
        form.press(Key::Right);
        assert_eq!(value(&form, "region"), "eu");
        form.press(Key::Left);
        assert_eq!(value(&form, "region"), "(none)");
        form.press(Key::Left);
        assert_eq!(value(&form, "region"), "us");
    }

    #[test]
    fn a_set_selector_has_no_none() {
        let mut form = form();
        presses(&mut form, &[Key::Down, Key::Down]);
        // acme, globex: two values; a third Right is back at acme.
        presses(&mut form, &[Key::Right, Key::Right]);
        assert_eq!(value(&form, "customer"), "acme");
        form.press(Key::Left);
        assert_eq!(value(&form, "customer"), "globex");
    }

    #[test]
    fn no_envs_no_environment_row() {
        let mut bare = catalog();
        bare.envs.clear();
        bare.active_env = None;
        let form = Form::new(bare, None, &opts(None, &[]), None, 1).unwrap();
        let rows = text(&form);
        assert_eq!(rows[3], "▸ Space    ‹ all   ›");
        assert!(rows.iter().all(|l| !l.contains("Environment")));
        // No environment to name: the run keeps what was given.
        let (_, run, _, _) = form.picks(&opts(None, &[]), None);
        assert_eq!(run.env, None);
        assert_eq!(run.selects, [("locale".to_string(), "fr".to_string())]);
    }

    #[test]
    fn at_once_offers_one_to_sixteen_and_a_bigger_flag() {
        let mut form = Form::new(catalog(), None, &opts(None, &[]), None, 20).unwrap();
        assert_eq!(value(&form, "At once"), "20");
        presses(&mut form, &[Key::Down; 9]);
        form.press(Key::Left);
        assert_eq!(value(&form, "At once"), "16");
        let seen: Vec<String> = (0..16)
            .map(|_| {
                form.press(Key::Left);
                value(&form, "At once")
            })
            .collect();
        assert_eq!(seen[..15], (1..=15).rev().map(|n| n.to_string()).collect::<Vec<_>>());
        assert_eq!(seen[15], "20");
        let small = Form::new(catalog(), None, &opts(None, &[]), None, 16).unwrap();
        assert_eq!(value(&small, "At once"), "16");
    }

    #[test]
    fn picks_become_run_opts() {
        let mut form =
            Form::new(catalog(), Some("admin"), &opts(Some("prod"), &[]), None, 1).unwrap();
        // region eu, jobs 4.
        presses(&mut form, &[Key::Down, Key::Down, Key::Right]);
        presses(&mut form, &[Key::Down, Key::Down, Key::Right, Key::Right, Key::Right]);
        let given = opts(None, &[("ignored", "x")]);
        let (space, run, jobs, compare) = form.picks(&given, None);
        assert_eq!(compare, None);
        assert_eq!(space.as_deref(), Some("admin"));
        assert_eq!(run.env.as_deref(), Some("prod"));
        assert_eq!(
            run.selects,
            [("region".to_string(), "eu".to_string()), ("locale".to_string(), "fr".to_string())]
        );
        assert_eq!((&run.vars, run.show_secrets, run.timeout), (&given.vars, true, given.timeout));
        assert_eq!(jobs, 4);
        // All spaces is no space.
        assert_eq!(form_all().picks(&given, None).0, None);
    }

    fn form_all() -> Form {
        form()
    }

    #[test]
    fn enter_runs_esc_cancels() {
        assert!(matches!(form().press(Key::Enter), Some(Done::Run)));
        assert!(matches!(form().press(Key::Cancel), Some(Done::Cancel)));
        assert!(form().press(Key::Down).is_none());
    }

    #[test]
    fn ctrl_c_interrupts() {
        assert!(matches!(form().press(Key::Interrupt), Some(Done::Interrupt)));
    }

    #[test]
    fn request_count_follows_the_space_row() {
        let mut form = form();
        assert!(text(&form).contains(&"  9 requests".to_string()));
        // The cursor starts on Space.
        form.press(Key::Right);
        assert!(text(&form).contains(&"  6 requests".to_string()));
        form.press(Key::Right);
        assert!(text(&form).contains(&"  3 requests".to_string()));
    }

    /// The form's layout, with its cursor and key line (spec §7). The labels
    /// are padded to the widest of them, so a long selector name still
    /// lines its values up (final review I2).
    #[test]
    fn the_form_is_laid_out_as_the_mockup() {
        let form = form();
        assert_eq!(
            text(&form),
            [
                "postui suite  my-api",
                "",
                "  Compare      ‹ off   ›",
                "▸ Space        ‹ all   ›",
                "  Environment  ‹ Dev  ›",
                "  customer     ‹ acme   ›",
                "  locale       ‹ fr ›",
                "  At once      ‹ 1  ›",
                "",
                "  9 requests",
                "",
                "  ↑↓ move  ←→ change  enter run  esc cancel",
            ]
        );
        let mut long = catalog();
        long.shared[0].name = "a-much-longer-selector".into();
        let rows = text(&Form::new(long, None, &opts(None, &[]), None, 1).unwrap());
        let at = |l: &String| cells(&l[..l.find('‹').unwrap()]);
        let columns: Vec<usize> = rows.iter().filter(|l| l.contains('‹')).map(at).collect();
        assert!(columns.iter().all(|&c| c == 2 + 22 + 2), "{rows:#?}");
    }

    /// The cursor's value is in `Space` tone, the label dim.
    #[test]
    fn the_cursor_value_is_toned() {
        let form = form();
        let lines = form.lines(200, 100);
        let line = &lines[3];
        let at =
            line.iter().find(|s| paint(std::slice::from_ref(s), false).starts_with("all")).unwrap();
        assert_eq!(at.tone, Some(Tone::Space));
        assert_eq!(line[1].tone, Some(Tone::Dim));
        let other = &lines[4];
        assert!(other.iter().all(|s| s.tone != Some(Tone::Space)));
    }

    /// A catalog whose names are all long: the project, an environment, a
    /// selector and its option.
    fn long_catalog() -> Catalog {
        let mut c = catalog();
        c.project = "a project with a rather long name".into();
        c.envs[0].name = "Development, the shared one".into();
        c.envs[0].selectors[0].name = "customer-account".into();
        c.envs[0].selectors[0].options[0] = "acme-corporation-international".into();
        c
    }

    /// Final review I2: every line of the form is one terminal line however
    /// narrow the terminal (review focus 1, 20–40 columns), so the redraw's
    /// count of what it drew is right and nothing is left behind.
    #[test]
    fn the_form_fits_a_narrow_terminal() {
        for form in [form(), Form::new(long_catalog(), None, &opts(None, &[]), None, 1).unwrap()] {
            for cols in [20, 30, 38, 43, 80] {
                for line in text_in(&form, cols, 100) {
                    assert!(cells(&line) <= cols, "{cols}: {line:?}");
                }
            }
        }
        // The key line gives up whole hints from its end; the values clip
        // before the labels do.
        let narrow = text_in(&form(), 38, 100);
        assert_eq!(narrow[11], "  ↑↓ move  ←→ change  enter run");
        let long = Form::new(long_catalog(), None, &opts(None, &[]), None, 1).unwrap();
        let narrow = text_in(&long, 30, 100);
        assert_eq!(narrow[0], "postui suite  a project with…");
        // Padded to `customer-account`, the widest label.
        assert!(narrow[3].starts_with(&format!("▸ {}  ‹ all", pad_right("Space", 16))));
        assert!(narrow[4].starts_with(&format!("  {}  ‹ D", pad_right("Environment", 16))));
        assert!(narrow[4].contains('…'), "{narrow:#?}");
    }

    /// Final review I2, as R13 for the band: the form never draws more lines
    /// than the terminal is high less one. The blank lines go first, then
    /// the count line, the key line and the title; then only the rows around
    /// the cursor's.
    #[test]
    fn a_short_terminal_drops_lines_and_keeps_the_cursor_row() {
        let form = form();
        // Six rows: twelve lines with everything.
        assert_eq!(text_in(&form, 80, 13).len(), 12);
        assert_eq!(
            text_in(&form, 80, 11),
            [
                "postui suite  my-api",
                "  Compare      ‹ off   ›",
                "▸ Space        ‹ all   ›",
                "  Environment  ‹ Dev  ›",
                "  customer     ‹ acme   ›",
                "  locale       ‹ fr ›",
                "  At once      ‹ 1  ›",
                "  9 requests",
                "  ↑↓ move  ←→ change  enter run  esc cancel",
            ]
        );
        assert!(!text_in(&form, 80, 9).iter().any(|l| l.contains("requests")));
        assert!(text_in(&form, 80, 9).iter().any(|l| l.contains("esc cancel")));
        assert_eq!(text_in(&form, 80, 8)[0], "postui suite  my-api");
        assert!(!text_in(&form, 80, 8).iter().any(|l| l.contains("esc")));
        assert!(text_in(&form, 80, 7)[0].starts_with("  Compare"));
        assert!(text_in(&form, 80, 7)[1].starts_with("▸ Space"));
        let mut form = form;
        for rows in 1..=13 {
            for cursor in 0..6 {
                form.cursor = cursor;
                let lines = text_in(&form, 80, rows);
                assert!(lines.len() <= rows.saturating_sub(1).max(1), "{rows}: {lines:#?}");
                assert_eq!(
                    lines.iter().filter(|l| l.starts_with('▸')).count(),
                    1,
                    "{rows} rows, cursor {cursor}: {lines:#?}"
                );
            }
        }
        form.cursor = 5;
        assert_eq!(text_in(&form, 80, 3), ["  locale       ‹ fr ›", "▸ At once      ‹ 1  ›"]);
    }

    /// Final review M5: control characters in the names the form shows are
    /// `?`; the picks keep the names as they are.
    #[test]
    fn control_characters_in_names_show_as_question_marks() {
        let mut c = catalog();
        c.project = "my\napi".into();
        c.envs[0].name = "D\tev".into();
        c.shared[0].name = "lo\u{1b}cale".into();
        let form = Form::new(c, None, &opts(None, &[]), None, 1).unwrap();
        let rows = text(&form);
        assert_eq!(rows[0], "postui suite  my?api");
        assert!(rows.iter().any(|l| l.contains("‹ D?ev")), "{rows:#?}");
        assert!(rows.iter().any(|l| l.starts_with("  lo?cale")), "{rows:#?}");
        assert!(rows.iter().all(|l| !l.chars().any(char::is_control)), "{rows:#?}");
        let (_, run, _, _) = form.picks(&opts(None, &[]), None);
        assert!(run.selects.contains(&("lo\u{1b}cale".to_string(), "fr".to_string())));
    }

    /// The catalog read from a project: each environment's own selectors with
    /// options there (a selector with none in an environment is left out),
    /// the shared ones, the saved picks, the spaces with their request
    /// counts, and the environment the project opens on.
    #[test]
    fn the_catalog_is_read_from_the_project() {
        let dir = tempfile::tempdir().unwrap();
        shop(dir.path());
        let catalog = catalog_of(dir.path(), &[]);
        assert_eq!(catalog.project, "Shop");
        assert_eq!(catalog.active_env, Some(1));
        let envs: Vec<(&str, &str)> =
            catalog.envs.iter().map(|e| (e.slug.as_str(), e.name.as_str())).collect();
        assert_eq!(envs, [("dev", "dev"), ("prod", "Production")]);
        let dev = &catalog.envs[0].selectors;
        assert_eq!(dev.len(), 1);
        assert_eq!(dev[0].name, "customer");
        assert_eq!(dev[0].options, ["acme", "globex"]);
        assert_eq!(dev[0].saved.as_deref(), Some("globex"));
        let prod = &catalog.envs[1].selectors;
        assert_eq!(
            (prod[0].name.as_str(), prod[0].options.clone()),
            ("region", vec!["eu".to_string()])
        );
        assert_eq!(prod[0].saved, None);
        assert_eq!(catalog.shared.len(), 1);
        assert_eq!(catalog.shared[0].options, ["en", "fr"]);
        assert_eq!(catalog.shared[0].saved, None);
        assert_eq!(
            catalog.spaces,
            [("main".to_string(), "main".to_string()), ("admin".to_string(), "Admin".to_string())]
        );
        assert_eq!(catalog.counts, [2, 1]);
    }

    /// The catalog of the project at `root`, read from a session opened
    /// with `selects`, so the selections it holds are those with `selects`
    /// applied. (`pick` itself reads it from a session with none: see
    /// `form_of`.)
    fn catalog_of(root: &std::path::Path, selects: &[(&str, &str)]) -> Catalog {
        let g = Global { project: Some(root.to_str().unwrap().into()), json: false };
        let mut s = session(&g, &opts(None, selects)).unwrap();
        Catalog::of(&mut s.project)
    }

    /// An environment whose file doesn't load is still offered, with no
    /// options, so `-i` opens wherever the run without it does.
    #[test]
    fn an_environment_that_does_not_load_offers_no_options() {
        let dir = tempfile::tempdir().unwrap();
        shop(dir.path());
        std::fs::write(dir.path().join("environments/dev.toml"), "base = [").unwrap();
        let catalog = catalog_of(dir.path(), &[]);
        let envs: Vec<&str> = catalog.envs.iter().map(|e| e.slug.as_str()).collect();
        assert_eq!(envs, ["dev", "prod"]);
        assert!(catalog.envs[0].selectors.is_empty());
        assert_eq!(catalog.envs[1].selectors[0].name, "region");
        assert_eq!(catalog.active_env, Some(1));
    }

    /// A `--select` for this run is the selected option in the catalog.
    #[test]
    fn the_catalog_holds_the_selects_for_this_run() {
        let dir = tempfile::tempdir().unwrap();
        shop(dir.path());
        let catalog = catalog_of(dir.path(), &[("region", "eu"), ("locale", "fr")]);
        assert_eq!(catalog.envs[1].selectors[0].saved.as_deref(), Some("eu"));
        assert_eq!(catalog.shared[0].saved.as_deref(), Some("fr"));
        // Another environment's are as saved.
        assert_eq!(catalog.envs[0].selectors[0].saved.as_deref(), Some("globex"));
    }

    /// A `--select` the run without `-i` would refuse is refused before the
    /// form, in the run's words (spec §7).
    #[tokio::test]
    async fn a_select_the_run_refuses_is_refused_before_the_form() {
        let dir = tempfile::tempdir().unwrap();
        shop(dir.path());
        let g = Global { project: Some(dir.path().to_str().unwrap().into()), json: false };
        let refused = |selects: &[(&str, &str)]| {
            let opts = opts(None, selects);
            let g = &g;
            async move {
                pick(g, &Which::default(), &opts, None, 1, Typed::default(), false)
                    .await
                    .err()
                    .unwrap()
                    .message
            }
        };
        assert_eq!(
            refused(&[("regoin", "eu")]).await,
            "no such selector \"regoin\"; the selectors are customer, region, locale"
        );
        assert_eq!(
            refused(&[("region", "nosuch")]).await,
            "no such option \"nosuch\" for selector \"region\"; the options are eu"
        );
    }

    /// Shop: environments dev and prod (prod open), a selector each with
    /// options there, a shared one, and spaces main (2 requests) and Admin
    /// (1).
    fn shop(root: &std::path::Path) {
        let put = |rel: &str, text: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        put(
            "project.toml",
            "name = \"Shop\"\nspaces = [\"main\", \"admin\"]\nenvironments = [\"dev\", \"prod\"]\n\n\
             [space.admin]\nname = \"Admin\"\n\n[environment.prod]\nname = \"Production\"\n",
        );
        put(
            "variables.toml",
            "[base]\n\n[selectors.customer]\nfields = [\"c\"]\n\n[selectors.region]\n\
             fields = [\"r\"]\n\n[selectors.locale]\nfields = [\"l\"]\nshared = true\n\n\
             [options.locale.en]\nl = \"en\"\n\n[options.locale.fr]\nl = \"fr\"\n",
        );
        put(
            "environments/dev.toml",
            "base = \"d\"\n\n[options.customer.acme]\nc = \"a\"\n\n[options.customer.globex]\nc = \"g\"\n",
        );
        put("environments/prod.toml", "base = \"p\"\n\n[options.region.eu]\nr = \"e\"\n");
        put(
            ".postui/state.toml",
            "environment = \"prod\"\n\n[selections.dev]\ncustomer = \"globex\"\n",
        );
        for slug in ["main/a", "main/b", "admin/c"] {
            put(&format!("requests/{slug}.toml"), "method = \"GET\"\nurl = \"http://x\"\n");
        }
    }

    /// Suite compare spec §13, C24: Compare starts at `off`, and at `off`
    /// every other row, line and pick is today's; Tab does nothing.
    #[test]
    fn compare_starts_off_and_the_form_is_todays() {
        let mut form = form();
        let lines = text(&form);
        assert_eq!(lines[2], "  Compare      ‹ off   ›");
        assert_eq!(lines[3], "▸ Space        ‹ all   ›");
        assert_eq!(lines[4], "  Environment  ‹ Dev  ›");
        assert_eq!(values(&form, "customer"), pair_of("acme", ""));
        assert!(lines.iter().all(|l| !l.contains("tab")), "{lines:#?}");
        form.press(Key::Tab);
        assert_eq!(text(&form), lines);
        let (space, run, jobs, compare) = form.picks(&opts(None, &[]), None);
        assert_eq!((space, jobs, compare), (None, 1, None));
        assert_eq!(run.env.as_deref(), Some("dev"));
    }

    /// Turning Compare on starts side B as a copy of side A: its
    /// environment and its picks, each two-value row holding the same value
    /// twice; the other rows keep one. `off` again is today's form.
    #[test]
    fn turning_compare_on_gives_each_row_two_values() {
        let mut form = form();
        let today = text(&form);
        // customer stepped to globex, then Compare on.
        presses(&mut form, &[Key::Down, Key::Down, Key::Right]);
        presses(&mut form, &[Key::Up, Key::Up, Key::Up, Key::Right]);
        assert_eq!(value(&form, "Compare"), "exact");
        assert_eq!(values(&form, "Environment"), pair_of("Dev", "Dev"));
        assert_eq!(values(&form, "customer"), pair_of("globex", "globex"));
        assert_eq!(values(&form, "locale"), pair_of("fr", "fr"));
        for one in ["Compare", "Space", "At once"] {
            assert_eq!(values(&form, one).1, "", "{one}");
        }
        form.press(Key::Right);
        assert_eq!(value(&form, "Compare"), "shape");
        // Off, customer back to acme, the cursor back on Space.
        presses(&mut form, &[Key::Right, Key::Down, Key::Down, Key::Down, Key::Left]);
        presses(&mut form, &[Key::Up, Key::Up]);
        assert_eq!(text(&form), today);
        // From another environment, side B starts there too.
        let mut form = form_all();
        presses(&mut form, &[Key::Down, Key::Right, Key::Up, Key::Up, Key::Right]);
        assert_eq!(values(&form, "Environment"), pair_of("Prod", "Prod"));
        assert_eq!(values(&form, "region"), pair_of("(none)", "(none)"));
    }

    /// Tab on a two-value row moves the form's side from both to B, then
    /// A, then both again (task #351), and the key line says so on those
    /// rows only.
    #[test]
    fn tab_moves_from_both_to_b_then_a() {
        let a = opts(None, &[]);
        let mut form = form_with(catalog(), &a, Some(&compare_of(&a, None, &[])));
        // Space, where the cursor starts, has one value: no hint, and Tab
        // changes nothing.
        let before = text(&form);
        assert!(before[3].starts_with("▸ Space"), "{before:#?}");
        assert!(!before.last().unwrap().contains("tab"), "{before:#?}");
        form.press(Key::Tab);
        assert_eq!(text(&form), before);
        // Down to Environment. The form is on both, and the first Tab is
        // side B's.
        form.press(Key::Down);
        assert_eq!(toned(&form, "Environment"), BOTH);
        form.press(Key::Tab);
        assert_eq!(toned(&form, "Environment"), RIGHT);
        form.press(Key::Right);
        assert_eq!(values(&form, "Environment"), pair_of("Dev", "Prod"));
        assert_eq!(focused(&form, "Environment"), ["Prod"]);
        form.press(Key::Tab);
        assert_eq!(focused(&form, "Environment"), ["Dev"]);
        form.press(Key::Tab);
        assert_eq!(focused(&form, "Environment"), ["Dev", "Prod"]);
        form.press(Key::Tab);
        assert_eq!(focused(&form, "Environment"), ["Prod"]);
        assert!(text(&form).last().unwrap().contains("  tab side  "));
    }

    /// Without colour (`NO_COLOR`) the side still shows: on the cursor's
    /// row only its values keep their `‹ ›`, the other side's are blanks,
    /// and nothing moves. The row the cursor left keeps both.
    #[test]
    fn the_side_shows_without_colour() {
        let a = opts(None, &[]);
        let c = compare_of(&a, Some("v2"), &[]);
        let mut form = form_with(pair(), &a, Some(&c));
        to(&mut form, "Environment");
        let row = |form: &Form, label: &str| line_of(form, label).trim_end().to_string();
        assert_eq!(row(&form, "Environment"), "▸ Environment  ‹ v1      ›  ‹ v2      ›");
        form.press(Key::Tab);
        assert_eq!(row(&form, "Environment"), "▸ Environment    v1         ‹ v2      ›");
        form.press(Key::Down);
        assert_eq!(row(&form, "Environment"), "  Environment  ‹ v1      ›  ‹ v2      ›");
        assert_eq!(row(&form, "customer"), "▸ customer       acme       ‹ acme    ›");
        form.press(Key::Tab);
        assert_eq!(row(&form, "customer"), "▸ customer     ‹ acme    ›    acme");
    }

    /// The form opens on both, also when the flags give the two sides
    /// different values: both read as selected before any key, and the
    /// first Tab is side B's.
    #[test]
    fn the_form_opens_on_both_whatever_the_flags_give() {
        let a = opts(None, &[]);
        let c = compare_of(&a, Some("v2"), &[("region", "west")]);
        let mut form = form_with(pair(), &a, Some(&c));
        for (row, shown) in [
            ("Environment", ["v1", "v2"]),
            ("customer", ["acme", "acme"]),
            ("region", ["east", "west"]),
        ] {
            to(&mut form, row);
            assert_eq!(focused(&form, row), shown);
        }
        form.press(Key::Tab);
        assert_eq!(focused(&form, "region"), ["west"]);
        form.press(Key::Tab);
        assert_eq!(focused(&form, "region"), ["east"]);
    }

    /// Task #351's rule: the side selected on one row is still selected on
    /// the next, for the right, the left and both, and after rows that
    /// hold one value.
    #[test]
    fn the_selected_side_stays_from_row_to_row() {
        let a = opts(None, &[]);
        let open = || {
            let mut form = form_with(pair(), &a, Some(&compare_of(&a, None, &[])));
            to(&mut form, "Environment");
            form
        };
        // The right: one Tab on Environment, then down a row at a time.
        let mut form = open();
        form.press(Key::Tab);
        form.press(Key::Down);
        assert_eq!(toned(&form, "customer"), RIGHT);
        form.press(Key::Right);
        assert_eq!(values(&form, "customer"), pair_of("acme", "globex"));
        form.press(Key::Down);
        assert_eq!(toned(&form, "region"), RIGHT);
        form.press(Key::Right);
        assert_eq!(values(&form, "region"), pair_of("east", "west"));
        // Through At once, and Space and Compare (stepped to shape): each
        // has one value, Tab does nothing on it, and the side is the right
        // still.
        form.press(Key::Down);
        presses(&mut form, &[Key::Tab, Key::Right]);
        assert_eq!(value(&form, "At once"), "2");
        presses(&mut form, &[Key::Up, Key::Up, Key::Up, Key::Up]);
        presses(&mut form, &[Key::Tab, Key::Right]);
        assert_eq!(value(&form, "Space"), "main");
        presses(&mut form, &[Key::Up, Key::Tab, Key::Right]);
        assert_eq!(value(&form, "Compare"), "shape");
        presses(&mut form, &[Key::Down, Key::Down]);
        assert_eq!(toned(&form, "Environment"), RIGHT);
        form.press(Key::Down);
        assert_eq!(toned(&form, "customer"), RIGHT);
        // The left: two Tabs.
        let mut form = open();
        presses(&mut form, &[Key::Tab, Key::Tab, Key::Down]);
        assert_eq!(toned(&form, "customer"), LEFT);
        form.press(Key::Right);
        assert_eq!(values(&form, "customer"), pair_of("globex", "acme"));
        form.press(Key::Down);
        assert_eq!(toned(&form, "region"), LEFT);
        form.press(Key::Right);
        assert_eq!(values(&form, "region"), pair_of("west", "east"));
        // Both: no Tab, or three.
        for tabs in [0, 3] {
            let mut form = open();
            presses(&mut form, &[Key::Tab; 3][..tabs]);
            form.press(Key::Down);
            assert_eq!(toned(&form, "customer"), BOTH);
            form.press(Key::Right);
            assert_eq!(values(&form, "customer"), pair_of("globex", "globex"));
            form.press(Key::Down);
            assert_eq!(toned(&form, "region"), BOTH);
        }
    }

    /// Task #351, review round 1's case under the one-side rule: after
    /// side B's environment is changed alone, the form is on side B still,
    /// so → on a selector row steps side B alone, on a row that now
    /// differs and on one whose two values are the same.
    #[test]
    fn after_side_bs_environment_changes_the_form_is_on_side_b() {
        let a = opts(None, &[]);
        let mut form = form_with(pair(), &a, Some(&compare_of(&a, None, &[])));
        // Side B's environment to v2: its region is v2's saved north.
        to(&mut form, "Environment");
        presses(&mut form, &[Key::Tab, Key::Right]);
        assert_eq!(values(&form, "Environment"), pair_of("v1", "v2"));
        assert_eq!(values(&form, "region"), pair_of("east", "north"));
        to(&mut form, "region");
        assert_eq!(focused(&form, "region"), ["north"]);
        form.press(Key::Right);
        assert_eq!(values(&form, "region"), pair_of("east", "south"));
        to(&mut form, "customer");
        assert_eq!(toned(&form, "customer"), RIGHT);
        form.press(Key::Right);
        assert_eq!(values(&form, "customer"), pair_of("acme", "globex"));
    }

    /// Review round 2's case: after side A's environment is changed alone,
    /// the form is on side A still, so → on a selector row steps side A
    /// alone, also on a row whose two values are the same.
    #[test]
    fn after_side_as_environment_changes_the_form_is_on_side_a() {
        let a = opts(None, &[]);
        let mut form = form_with(pair(), &a, Some(&compare_of(&a, None, &[])));
        // Side A's environment to v2: its region is v2's saved north.
        to(&mut form, "Environment");
        presses(&mut form, &[Key::Tab, Key::Tab, Key::Right]);
        assert_eq!(values(&form, "Environment"), pair_of("v2", "v1"));
        assert_eq!(values(&form, "region"), pair_of("north", "east"));
        to(&mut form, "region");
        assert_eq!(focused(&form, "region"), ["north"]);
        form.press(Key::Right);
        assert_eq!(values(&form, "region"), pair_of("south", "east"));
        to(&mut form, "customer");
        assert_eq!(toned(&form, "customer"), LEFT);
        form.press(Key::Right);
        assert_eq!(values(&form, "customer"), pair_of("globex", "acme"));
    }

    /// Review round 3's case: an Environment step on both that moves one
    /// value leaves the form on both, so → on a selector row that now
    /// differs steps the two together.
    #[test]
    fn an_environment_step_on_both_leaves_the_form_on_both() {
        let a = opts(None, &[]);
        let c = compare_of(&a, Some("v2"), &[("region", "west")]);
        let mut form = form_with(pair(), &a, Some(&c));
        to(&mut form, "Environment");
        form.press(Key::Right);
        // Side A's went to v2, where side B's was: side A's region is read
        // afresh, v2's saved north, and side B's is its west still.
        assert_eq!(values(&form, "Environment"), pair_of("v2", "v2"));
        assert_eq!(toned(&form, "Environment"), BOTH);
        to(&mut form, "region");
        assert_eq!(focused(&form, "region"), ["north", "west"]);
        form.press(Key::Right);
        assert_eq!(values(&form, "region"), pair_of("south", "south"));
    }

    /// Turning Compare on starts the form on both, whatever side it was
    /// on when Compare was turned off.
    #[test]
    fn turning_compare_on_starts_on_both() {
        let a = opts(None, &[]);
        let mut form = form_with(pair(), &a, Some(&compare_of(&a, None, &[])));
        to(&mut form, "Environment");
        form.press(Key::Tab);
        assert_eq!(toned(&form, "Environment"), RIGHT);
        // Off (from exact, Left), then on again.
        to(&mut form, "Compare");
        presses(&mut form, &[Key::Left, Key::Right]);
        assert_eq!(value(&form, "Compare"), "exact");
        to(&mut form, "Environment");
        assert_eq!(toned(&form, "Environment"), BOTH);
    }

    /// On both, ←/→ steps the two together through the options both sides
    /// have, in side A's order.
    #[test]
    fn both_steps_the_two_through_their_common_options() {
        let a = opts(None, &[("region", "west")]);
        let mut form = form_with(pair(), &a, Some(&compare_of(&a, Some("v2"), &[])));
        to(&mut form, "region");
        assert_eq!(values(&form, "region"), pair_of("west", "west"));
        assert_eq!(focused(&form, "region"), ["west", "west"]);
        form.press(Key::Right);
        assert_eq!(values(&form, "region"), pair_of("north", "north"));
        // Past side A's last, east is skipped: side B has none.
        form.press(Key::Right);
        assert_eq!(values(&form, "region"), pair_of("west", "west"));
        form.press(Key::Left);
        assert_eq!(values(&form, "region"), pair_of("north", "north"));
    }

    /// On both, a row whose two values differ takes side A's lead: side A
    /// goes to its next option that side B has too, and side B is set to
    /// it, written over. Both values read as selected before the key.
    #[test]
    fn both_on_a_row_whose_values_differ_follows_side_a() {
        let a = opts(None, &[]);
        let open = || {
            let mut form = form_with(pair(), &a, Some(&compare_of(&a, Some("v2"), &[])));
            to(&mut form, "region");
            form
        };
        let mut form = open();
        assert_eq!(focused(&form, "region"), ["east", "north"]);
        form.press(Key::Right);
        assert_eq!(values(&form, "region"), pair_of("west", "west"));
        let mut form = open();
        form.press(Key::Left);
        assert_eq!(values(&form, "region"), pair_of("north", "north"));
        // The environments too: v1 and v2 become side A's next, v2.
        let mut form = open();
        to(&mut form, "Environment");
        assert_eq!(focused(&form, "Environment"), ["v1", "v2"]);
        form.press(Key::Right);
        assert_eq!(values(&form, "Environment"), pair_of("v2", "v2"));
    }

    /// On A or B, ←/→ steps that side alone, through all its options.
    #[test]
    fn a_side_steps_alone() {
        let a = opts(None, &[("region", "west")]);
        let mut form = form_with(pair(), &a, Some(&compare_of(&a, Some("v2"), &[])));
        to(&mut form, "region");
        // From both, Tab is side B.
        form.press(Key::Tab);
        form.press(Key::Right);
        assert_eq!(values(&form, "region"), pair_of("west", "north"));
        form.press(Key::Right);
        assert_eq!(values(&form, "region"), pair_of("west", "south"));
        form.press(Key::Tab);
        assert_eq!(focused(&form, "region"), ["west"]);
        presses(&mut form, &[Key::Right, Key::Right]);
        assert_eq!(values(&form, "region"), pair_of("east", "south"));
        // The environment too, on the side the form is on, A: v1 to v2.
        // Then side B alone (Tab to both, Tab to B), back to v1.
        to(&mut form, "Environment");
        assert_eq!(focused(&form, "Environment"), ["v1"]);
        form.press(Key::Right);
        assert_eq!(values(&form, "Environment"), pair_of("v2", "v2"));
        presses(&mut form, &[Key::Tab, Key::Tab, Key::Left]);
        assert_eq!(values(&form, "Environment"), pair_of("v2", "v1"));
    }

    /// A row whose two sides have no option in common does not move on
    /// both; Tab still goes through all three, and each side steps alone.
    #[test]
    fn no_common_option_does_not_move_on_both() {
        let mut c = pair();
        c.envs[0].selectors[1].options = vec!["east".into(), "west".into()];
        c.envs[1].selectors[1].options = vec!["south".into(), "north".into()];
        c.envs[1].selectors[1].saved = Some("south".into());
        let a = opts(None, &[]);
        let mut form = form_with(c, &a, Some(&compare_of(&a, Some("v2"), &[])));
        to(&mut form, "region");
        assert_eq!(values(&form, "region"), pair_of("east", "south"));
        assert_eq!(focused(&form, "region"), ["east", "south"]);
        presses(&mut form, &[Key::Right, Key::Left, Key::Left]);
        assert_eq!(values(&form, "region"), pair_of("east", "south"));
        presses(&mut form, &[Key::Tab, Key::Right]);
        assert_eq!(values(&form, "region"), pair_of("east", "north"));
        assert_eq!(focused(&form, "region"), ["north"]);
        presses(&mut form, &[Key::Tab, Key::Right]);
        assert_eq!(values(&form, "region"), pair_of("west", "north"));
        assert_eq!(focused(&form, "region"), ["west"]);
        form.press(Key::Tab);
        assert_eq!(focused(&form, "region"), ["west", "north"]);
    }

    /// The selector rows are side A's own, then side B's, then the shared
    /// ones; a side whose environment lacks one shows `–` there and sends
    /// no pick for it. The row's one value steps on both and on its own
    /// side; on the side that lacks it ←/→ does nothing, and the `–` reads
    /// as selected, so the row shows where the side is.
    #[test]
    fn a_selector_one_side_lacks_shows_a_dash() {
        let a = opts(None, &[]);
        let c = compare_of(&a, Some("prod"), &[]);
        let mut form = form_with(catalog(), &a, Some(&c));
        let labels: Vec<&str> = form.rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Compare",
                "Space",
                "Environment",
                "customer",
                "region",
                "locale",
                "At once",
                "Speed",
                "Details"
            ]
        );
        assert_eq!(values(&form, "customer"), pair_of("acme", "–"));
        assert_eq!(values(&form, "region"), pair_of("–", "(none)"));
        // On both: each row's one value steps.
        to(&mut form, "customer");
        assert_eq!(focused(&form, "customer"), ["acme", "–"]);
        form.press(Key::Right);
        assert_eq!(values(&form, "customer"), pair_of("globex", "–"));
        to(&mut form, "region");
        assert_eq!(focused(&form, "region"), ["–", "(none)"]);
        form.press(Key::Right);
        assert_eq!(values(&form, "region"), pair_of("–", "eu"));
        // On side B: region's value steps, customer has none there.
        form.press(Key::Tab);
        assert_eq!(focused(&form, "region"), ["eu"]);
        form.press(Key::Left);
        assert_eq!(values(&form, "region"), pair_of("–", "(none)"));
        to(&mut form, "customer");
        assert_eq!(focused(&form, "customer"), ["–"]);
        presses(&mut form, &[Key::Right, Key::Left, Key::Left]);
        assert_eq!(values(&form, "customer"), pair_of("globex", "–"));
        // On side A: the other way round.
        form.press(Key::Tab);
        assert_eq!(focused(&form, "customer"), ["globex"]);
        to(&mut form, "region");
        assert_eq!(focused(&form, "region"), ["–"]);
        presses(&mut form, &[Key::Right, Key::Right, Key::Left]);
        assert_eq!(values(&form, "region"), pair_of("–", "(none)"));
        let (_, run, _, compare) = form.picks(&a, Some(&c));
        assert_eq!(run.selects, [pair_of("customer", "globex"), pair_of("locale", "fr")]);
        assert_eq!(compare.unwrap().b.selects, [pair_of("locale", "fr")]);
    }

    /// Stepping one side's environment reads that side's own selectors
    /// afresh from what is saved there; the other side's values, and the
    /// shared ones, stay as they were.
    #[test]
    fn stepping_one_sides_environment_rebuilds_only_that_side() {
        let a = opts(None, &[]);
        let mut form = form_with(catalog(), &a, Some(&compare_of(&a, None, &[])));
        // Side B's customer to globex; one Tab more, and side A's locale
        // to en.
        to(&mut form, "customer");
        presses(&mut form, &[Key::Tab, Key::Right]);
        to(&mut form, "locale");
        presses(&mut form, &[Key::Tab, Key::Left]);
        assert_eq!(values(&form, "customer"), pair_of("acme", "globex"));
        assert_eq!(values(&form, "locale"), pair_of("en", "fr"));
        // Side A to Prod: the form is on side A still.
        to(&mut form, "Environment");
        form.press(Key::Right);
        assert_eq!(values(&form, "Environment"), pair_of("Prod", "Dev"));
        assert_eq!(values(&form, "customer"), pair_of("–", "globex"));
        assert_eq!(values(&form, "region"), pair_of("(none)", "–"));
        assert_eq!(values(&form, "locale"), pair_of("en", "fr"));
        // Back to Dev: side A's customer is the saved acme again.
        form.press(Key::Left);
        assert_eq!(values(&form, "customer"), pair_of("acme", "globex"));
        // Both (one Tab on from side A) to Prod: both read afresh.
        presses(&mut form, &[Key::Tab, Key::Right]);
        assert_eq!(values(&form, "Environment"), pair_of("Prod", "Prod"));
        assert_eq!(values(&form, "region"), pair_of("(none)", "(none)"));
        assert!(text(&form).iter().all(|l| !l.contains("customer")));
    }

    /// Each side's run options: its environment and picks, the `vars` it
    /// was given, and the compare run's strictness and one-side names.
    #[test]
    fn picks_give_each_side_its_own_run_opts() {
        let a = opts(None, &[]);
        let mut c = compare_of(&a, Some("v2"), &[("region", "west")]);
        c.b.vars = vec![pair_of("v", "2")];
        c.one_side_vars = vec!["v".into()];
        let mut form = Form::new(pair(), Some("admin"), &a, Some(&c), 3).unwrap();
        // customer on both, to globex.
        to(&mut form, "customer");
        form.press(Key::Right);
        let (space, run, jobs, compare) = form.picks(&a, Some(&c));
        assert_eq!((space.as_deref(), jobs), (Some("admin"), 3));
        assert_eq!(run.env.as_deref(), Some("v1"));
        assert_eq!(run.selects, [pair_of("customer", "globex"), pair_of("region", "east")]);
        assert_eq!(run.vars, a.vars);
        let compare = compare.unwrap();
        assert_eq!(compare.strictness, Strictness::Exact);
        assert_eq!(compare.b.env.as_deref(), Some("v2"));
        assert_eq!(compare.b.selects, [pair_of("customer", "globex"), pair_of("region", "west")]);
        assert_eq!(compare.b.vars, c.b.vars);
        assert_eq!((compare.b.show_secrets, compare.b.timeout), (true, a.timeout));
        assert_eq!(compare.one_side_vars, ["v"]);
        to(&mut form, "Compare");
        form.press(Key::Right);
        assert_eq!(form.picks(&a, Some(&c)).3.unwrap().strictness, Strictness::Shape);
        // Turned on in the form with no compare flag: side B sends with
        // side A's options, and no names are one side's.
        let mut form = form_all();
        presses(&mut form, &[Key::Up, Key::Right]);
        let compare = form.picks(&a, None).3.unwrap();
        assert_eq!((compare.b.env.as_deref(), &compare.b.vars), (Some("dev"), &a.vars));
        assert!(compare.one_side_vars.is_empty());
    }

    /// A `--var-a` is side A's in a compare run only: with Compare turned
    /// `off`, the run gets the `--var`s alone, as the flags without
    /// `--against` and `--var-a` would give.
    #[test]
    fn compare_turned_off_drops_side_as_own_vars() {
        let mut a = opts(None, &[]);
        a.vars.push(pair_of("w", "2"));
        let mut c = compare_of(&opts(None, &[]), Some("v2"), &[]);
        c.b.vars.push(pair_of("w", "3"));
        c.one_side_vars = vec!["w".into()];
        let mut form = form_with(pair(), &a, Some(&c));
        let (_, run, _, _) = form.picks(&a, Some(&c));
        assert_eq!(run.vars, [pair_of("v", "1"), pair_of("w", "2")]);
        to(&mut form, "Compare");
        form.press(Key::Left);
        let (_, run, _, compare) = form.picks(&a, Some(&c));
        assert!(compare.is_none());
        assert_eq!(run.vars, [pair_of("v", "1")]);
    }

    /// Task 7's carried point: with no `--against`, side B runs in side A's
    /// environment. After `-i` that is the one the form ends with: stepped
    /// together, or Compare turned on after side A's is stepped, side B's
    /// is side A's; stepped alone, it is side B's own.
    #[test]
    fn with_no_against_side_b_runs_in_the_environment_the_form_ends_with() {
        let a = opts(None, &[]);
        let c = compare_of(&a, None, &[]);
        assert_eq!(c.b.env, None);
        let envs = |form: &Form, c: Option<&CompareOpts>| {
            let (_, run, _, compare) = form.picks(&a, c);
            (run.env, compare.unwrap().b.env)
        };
        let prod = || (Some("prod".to_string()), Some("prod".to_string()));
        let mut form = form_with(catalog(), &a, Some(&c));
        presses(&mut form, &[Key::Down, Key::Right]);
        assert_eq!(envs(&form, Some(&c)), prod());
        let mut form = form_all();
        presses(&mut form, &[Key::Down, Key::Right, Key::Up, Key::Up, Key::Right]);
        assert_eq!(envs(&form, None), prod());
        presses(&mut form, &[Key::Down, Key::Down, Key::Tab, Key::Right]);
        assert_eq!(envs(&form, None), (Some("prod".to_string()), Some("dev".to_string())));
    }

    /// The flags start the form: `--against` and `--select-b` give side B's
    /// values, `--compare` the Compare row, and a side's one-side flag is
    /// that side's alone; a side B environment the project lacks is
    /// refused as `--env` is.
    #[test]
    fn the_flags_start_the_form() {
        let a = opts(None, &[]);
        let c = compare_of(&a, Some("v2"), &[("region", "west")]);
        let form = form_with(pair(), &a, Some(&c));
        assert_eq!(value(&form, "Compare"), "exact");
        assert_eq!(values(&form, "Environment"), pair_of("v1", "v2"));
        assert_eq!(values(&form, "customer"), pair_of("acme", "acme"));
        assert_eq!(values(&form, "region"), pair_of("east", "west"));
        // Without `--select-b`, side B's saved option.
        let saved = form_with(pair(), &a, Some(&compare_of(&a, Some("v2"), &[])));
        assert_eq!(values(&saved, "region"), pair_of("east", "north"));
        let shape = CompareOpts { strictness: Strictness::Shape, ..c.clone() };
        assert_eq!(value(&form_with(pair(), &a, Some(&shape)), "Compare"), "shape");
        // `--compare --select-a region=north`: side B is as saved.
        let a_only = opts(None, &[("region", "north")]);
        let b = CompareOpts { b: opts(None, &[]), ..compare_of(&a, None, &[]) };
        assert_eq!(
            values(&form_with(pair(), &a_only, Some(&b)), "region"),
            pair_of("north", "east")
        );
        let missing = Form::new(pair(), None, &a, Some(&compare_of(&a, Some("v3"), &[])), 1);
        assert_eq!(
            missing.err().unwrap().message,
            "no such environment \"v3\"; the environments are v1, v2"
        );
    }

    /// Spec §13's sketch, unpainted at 80×24: two values on the Environment
    /// and selector rows, each value column as wide as the widest value so
    /// side B's line up, and `tab side` on a two-value row.
    #[test]
    fn lines_draw_two_values_and_the_tab_hint() {
        let a = opts(None, &[]);
        let c = compare_of(&a, Some("v2"), &[("region", "west")]);
        let mut form = Form::new(pair(), None, &a, Some(&c), 3).unwrap();
        to(&mut form, "region");
        assert_eq!(
            text_in(&form, 80, 24),
            [
                "postui suite  my-api",
                "",
                "  Compare      ‹ exact   ›",
                "  Space        ‹ all     ›",
                "  Environment  ‹ v1      ›  ‹ v2      ›",
                "  customer     ‹ acme    ›  ‹ acme    ›",
                "▸ region       ‹ east    ›  ‹ west    ›",
                "  At once      ‹ 3       ›",
                "  Speed        ‹ factor  ›",
                "  Details      ‹ summary ›",
                "",
                "  9 requests",
                "",
                "  ↑↓ move  ←→ change  tab side  enter run  esc cancel",
            ]
        );
        // The form opens on both: both of the cursor row's values are toned.
        assert_eq!(focused(&form, "region"), ["east", "west"]);
    }

    /// #355 (R17): while Compare is on, a Speed row, the last but the
    /// Details row (task #353), with one value stepping factor, diff, both,
    /// none; it goes with Compare off and comes back with it at where the
    /// form started it.
    #[test]
    fn the_speed_row_comes_with_compare() {
        let mut form = form_all();
        let labels = |form: &Form| form.rows.iter().map(|r| r.label.clone()).collect::<Vec<_>>();
        assert!(!labels(&form).contains(&"Speed".to_string()), "{:?}", labels(&form));
        let last_two = |form: &Form| labels(form)[labels(form).len() - 2..].to_vec();
        to(&mut form, "Compare");
        form.press(Key::Right);
        assert_eq!(last_two(&form), ["Speed", "Details"]);
        assert_eq!(value(&form, "Speed"), "factor");
        // On it, Tab has no side to move.
        to(&mut form, "Speed");
        assert!(text(&form).iter().any(|l| l.starts_with("▸ Speed")));
        form.press(Key::Tab);
        assert_eq!(values(&form, "Speed"), pair_of("factor", ""));
        let mut seen = Vec::new();
        for _ in 0..4 {
            form.press(Key::Right);
            seen.push(value(&form, "Speed"));
        }
        assert_eq!(seen, ["diff", "both", "none", "factor"]);
        form.press(Key::Left);
        assert_eq!(value(&form, "Speed"), "none");
        // A side's environment stepped: the selector rows are rebuilt, the
        // Speed row is kept.
        to(&mut form, "Environment");
        form.press(Key::Right);
        assert_eq!(last_two(&form), ["Speed", "Details"]);
        assert_eq!(value(&form, "Speed"), "none");
        // Off and on again: back to where the form started it.
        to(&mut form, "Compare");
        presses(&mut form, &[Key::Left]);
        assert!(!labels(&form).contains(&"Speed".to_string()));
        assert!(text(&form).iter().all(|l| !l.contains("Speed")));
        form.press(Key::Right);
        assert_eq!(value(&form, "Speed"), "factor");
    }

    /// #355 (R17): the Speed row starts at what `--speed` gave, and its value
    /// is the run's `--speed`, At once's still the run's jobs.
    #[test]
    fn the_speed_row_is_the_runs_speed() {
        let a = opts(None, &[]);
        let c = CompareOpts { speed: Speed::Both, ..compare_of(&a, Some("v2"), &[]) };
        let mut form = Form::new(pair(), None, &a, Some(&c), 3).unwrap();
        assert_eq!(value(&form, "Speed"), "both");
        let (_, _, jobs, compare) = form.picks(&a, Some(&c));
        assert_eq!((jobs, compare.unwrap().speed), (3, Speed::Both));
        to(&mut form, "Speed");
        form.press(Key::Right);
        assert_eq!(form.picks(&a, Some(&c)).3.unwrap().speed, Speed::Off);
        to(&mut form, "At once");
        form.press(Key::Right);
        let (_, _, jobs, compare) = form.picks(&a, Some(&c));
        assert_eq!((jobs, compare.unwrap().speed), (4, Speed::Off));
        // Without `--speed`: the default.
        let plain = Form::new(pair(), None, &a, Some(&compare_of(&a, None, &[])), 1).unwrap();
        assert_eq!(value(&plain, "Speed"), "factor");
        // Compare off: an ordinary run, which has no `--speed`.
        to(&mut form, "Compare");
        form.press(Key::Left);
        assert_eq!(form.picks(&a, Some(&c)).3, None);
    }

    /// Review focus 5 for the form: with Compare on, each line is one
    /// terminal line however narrow, and the form never draws more lines
    /// than the height less one, the cursor's row always among them.
    #[test]
    fn a_narrow_or_short_terminal_still_fits() {
        let a = opts(None, &[]);
        let forms = [
            form_with(pair(), &a, Some(&compare_of(&a, Some("v2"), &[("region", "west")]))),
            form_with(catalog(), &a, Some(&compare_of(&a, Some("prod"), &[]))),
            form_with(long_catalog(), &a, Some(&compare_of(&a, Some("prod"), &[]))),
        ];
        for mut form in forms {
            let n = form.rows.len();
            for cursor in 0..n {
                form.cursor = cursor;
                for cols in [20, 30, 38, 43, 80] {
                    for line in text_in(&form, cols, 100) {
                        assert!(cells(&line) <= cols, "{cols}: {line:?}");
                    }
                }
                for rows in 1..=14 {
                    let lines = text_in(&form, 80, rows);
                    assert!(lines.len() <= rows.saturating_sub(1).max(1), "{rows}: {lines:#?}");
                    let marked = lines.iter().filter(|l| l.starts_with('▸')).count();
                    assert_eq!(marked, 1, "{rows} rows, cursor {cursor}: {lines:#?}");
                }
            }
        }
        // The key line keeps the hints that fit whole, `tab side` among them.
        let mut form = form_with(pair(), &a, Some(&compare_of(&a, Some("v2"), &[])));
        to(&mut form, "region");
        assert_eq!(text_in(&form, 38, 100)[13], "  ↑↓ move  ←→ change  tab side");
    }

    /// Task #353 (T10), #370 (D14): while Compare is on, a Details row with
    /// one value of `--details` is the last. It goes when Compare is turned
    /// off, and no row above it moves either way.
    #[test]
    fn a_details_row_is_last_while_compare_is_on() {
        let mut form = form();
        let off = text(&form);
        assert!(off.iter().all(|l| !l.contains("Details")), "{off:#?}");
        // Compare on, from the form.
        presses(&mut form, &[Key::Up, Key::Right]);
        let labels: Vec<&str> = form.rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels.last(), Some(&"Details"));
        assert_eq!(labels.iter().filter(|l| **l == "Details").count(), 1);
        assert_eq!(values(&form, "Details"), pair_of("summary", ""));
        let on = text(&form);
        let row_of = |lines: &[String], label: &str| {
            lines.iter().position(|l| l.chars().skip(2).collect::<String>().starts_with(label))
        };
        for label in ["Compare", "Space", "Environment", "customer", "locale", "At once"] {
            assert_eq!(row_of(&on, label), row_of(&off, label), "{label}");
        }
        // After At once and the Speed row (#355).
        assert_eq!(row_of(&on, "Details"), row_of(&on, "At once").map(|at| at + 2));
        // Down stops on it; ←/→ change it, wrapping; Tab has nothing to move.
        presses(&mut form, &[Key::Down; 9]);
        assert!(text(&form).iter().any(|l| l.starts_with("▸ Details")));
        assert!(!text(&form).last().unwrap().contains("tab"));
        form.press(Key::Left);
        assert_eq!(value(&form, "Details"), "none");
        form.press(Key::Tab);
        assert_eq!(value(&form, "Details"), "none");
        let n = Details::ALL.len();
        let mut seen = Vec::new();
        for _ in 0..n {
            form.press(Key::Right);
            seen.push(Details::parse(&value(&form, "Details")).unwrap());
        }
        assert_eq!(seen[..n - 1], Details::ALL[1..]);
        assert_eq!(seen[n - 1], Details::None);
        // At once, now two rows up, still steps and is still the run's jobs.
        presses(&mut form, &[Key::Up, Key::Up, Key::Right, Key::Right]);
        assert_eq!(value(&form, "At once"), "3");
        assert_eq!(form.picks(&opts(None, &[]), None).2, 3);
        // exact to shape keeps the row; off drops it.
        to(&mut form, "Compare");
        form.press(Key::Right);
        assert_eq!(value(&form, "Details"), "none");
        form.press(Key::Right);
        let lines = text(&form);
        assert!(lines.iter().all(|l| !l.contains("Details")), "{lines:#?}");
        assert_eq!(form.picks(&opts(None, &[]), None).2, 3);
    }

    /// Task #353 (T10), #370 (D14): the Details row starts at what
    /// `--details` gave, and its value is the run's `--details`. Turning
    /// Compare off drops it, and on again starts the row at the flag's
    /// value, as side B starts again.
    #[test]
    fn the_details_row_is_the_runs_details() {
        let a = opts(None, &[]);
        let c = compare_of(&a, Some("v2"), &[]);
        for details in Details::ALL {
            let c = CompareOpts { details, ..c.clone() };
            let mut form = Form::new(pair(), None, &a, Some(&c), 3).unwrap();
            assert_eq!(value(&form, "Details"), details.as_str());
            let (_, _, jobs, compare) = form.picks(&a, Some(&c));
            assert_eq!((jobs, compare.unwrap().details), (3, details));
            to(&mut form, "Details");
            form.press(Key::Left);
            let stepped = Details::parse(&value(&form, "Details")).unwrap();
            assert_ne!(stepped, details);
            assert_eq!(form.picks(&a, Some(&c)).3.unwrap().details, stepped);
            // Off: an ordinary run, which has no `--details`.
            to(&mut form, "Compare");
            form.press(Key::Left);
            assert_eq!(form.picks(&a, Some(&c)).3, None);
            form.press(Key::Right);
            assert_eq!(value(&form, "Details"), details.as_str());
            assert_eq!(form.picks(&a, Some(&c)).3.unwrap().details, details);
        }
    }

    /// #370 (D11, D14): the Details row has `diff` only while Compare is at
    /// `exact`. Moving to `shape` at `diff` moves it to `list`, where it
    /// stays; any other value isn't touched.
    #[test]
    fn details_has_no_diff_in_shape() {
        let a = opts(None, &[]);
        let diff = CompareOpts { details: Details::Diff, ..compare_of(&a, Some("v2"), &[]) };
        let offered = |form: &mut Form| {
            to(form, "Details");
            let mut seen = vec![value(form, "Details")];
            loop {
                form.press(Key::Right);
                let next = value(form, "Details");
                if next == seen[0] {
                    return seen;
                }
                seen.push(next);
            }
        };
        let mut form = Form::new(pair(), None, &a, Some(&diff), 1).unwrap();
        assert_eq!(value(&form, "Details"), "diff");
        to(&mut form, "Compare");
        form.press(Key::Right);
        assert_eq!(
            (value(&form, "Compare"), value(&form, "Details")),
            ("shape".into(), "list".into())
        );
        assert_eq!(form.picks(&a, Some(&diff)).3.unwrap().details, Details::List);
        assert_eq!(offered(&mut form), ["list", "none", "summary"]);
        to(&mut form, "Compare");
        form.press(Key::Left);
        assert_eq!(
            (value(&form, "Compare"), value(&form, "Details")),
            ("exact".into(), "list".into())
        );
        assert_eq!(offered(&mut form), ["list", "diff", "none", "summary"]);
        // Off, then on at `shape`: the form's own `diff` is `list` there.
        to(&mut form, "Compare");
        presses(&mut form, &[Key::Left, Key::Left]);
        assert_eq!(
            (value(&form, "Compare"), value(&form, "Details")),
            ("shape".into(), "list".into())
        );
        // Given both, the form starts at what a run can have.
        let shape = CompareOpts { strictness: Strictness::Shape, ..diff };
        let form = Form::new(pair(), None, &a, Some(&shape), 1).unwrap();
        assert_eq!(value(&form, "Details"), "list");
    }

    /// `-i` on a compare run checks each side as the run does, in its
    /// words, and each side's rows start from its own flags over what is
    /// saved: side A's `--select-a`s are not side B's.
    #[test]
    fn each_side_starts_from_its_own_flags_over_what_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        shop(dir.path());
        let g = Global { project: Some(dir.path().to_str().unwrap().into()), json: false };
        // `--env dev --compare exact --select-a customer=acme
        // --select-a locale=en`.
        let a = opts(Some("dev"), &[("customer", "acme"), ("locale", "en")]);
        let c = CompareOpts { b: opts(Some("dev"), &[]), ..compare_of(&a, None, &[]) };
        let form = form_of(&g, None, &a, Some(&c), 1, Typed::default()).unwrap().form;
        assert_eq!(values(&form, "customer"), pair_of("acme", "globex"));
        assert_eq!(values(&form, "locale"), pair_of("en", "(none)"));
        let refused = |a: &RunOpts, b: RunOpts| {
            let c = CompareOpts { b, ..c.clone() };
            form_of(&g, None, a, Some(&c), 1, Typed::default()).err().unwrap().message
        };
        assert_eq!(
            refused(&a, opts(Some("prod"), &[("region", "nosuch")])),
            "side B: no such option \"nosuch\" for selector \"region\"; the options are eu"
        );
        assert_eq!(
            refused(&opts(Some("qa"), &[]), opts(None, &[])),
            "side A: no such environment \"qa\"; the environments are dev, prod"
        );
    }

    fn side_of(env: &str, picks: &[(&str, &str)]) -> SuiteSide {
        SuiteSide {
            environment: Some(env.to_string()),
            selections: picks.iter().map(|(s, o)| (s.to_string(), o.to_string())).collect(),
        }
    }

    /// Shop, after a `-i` run that compared dev with prod exactly, in
    /// space admin, 3 at once.
    fn shop_after_a_compare_run(root: &std::path::Path) -> Global {
        shop(root);
        let last = SuitePicks {
            compare: Some("exact".into()),
            space: Some("admin".into()),
            jobs: Some(3),
            speed: Some("diff".into()),
            details: None,
            columns: None,
            inspect: false,
            a: side_of("dev", &[("customer", "acme"), ("locale", "fr")]),
            b: Some(side_of("prod", &[("region", "eu"), ("locale", "en")])),
        };
        Project::write_suite_picks(root, &last).unwrap();
        Global { project: Some(root.to_str().unwrap().into()), json: false }
    }

    /// Suite last settings spec L1: with no flags, the form starts where
    /// the last `-i` run was: every row, both sides. The app has prod open
    /// and globex saved for dev's customer; neither shows.
    #[test]
    fn the_form_starts_from_the_last_run() {
        let dir = tempfile::tempdir().unwrap();
        let g = shop_after_a_compare_run(dir.path());
        let form = form_of(&g, None, &opts(None, &[]), None, 1, Typed::default()).unwrap().form;
        assert_eq!(value(&form, "Compare"), "exact");
        assert_eq!(value(&form, "Space"), "Admin");
        assert_eq!(values(&form, "Environment"), pair_of("dev", "Production"));
        assert_eq!(values(&form, "customer"), pair_of("acme", "–"));
        assert_eq!(values(&form, "region"), pair_of("–", "eu"));
        assert_eq!(values(&form, "locale"), pair_of("fr", "en"));
        assert_eq!(value(&form, "At once"), "3");
        assert_eq!(value(&form, "Speed"), "diff");
        // The side is not kept: a compare run the last run left opens on
        // both, as every form does (compare spec §13, task #351).
        assert_eq!(form.focus, Focus::Both);
    }

    /// L2: a flag typed on the command line wins over the last run's
    /// value for its row, and the other rows are still the last run's.
    #[test]
    fn typed_flags_win_over_the_last_run() {
        let dir = tempfile::tempdir().unwrap();
        let g = shop_after_a_compare_run(dir.path());
        let a = opts(None, &[("customer", "globex")]);
        let typed = Typed { jobs: true, ..Typed::default() };
        let form = form_of(&g, Some("main"), &a, None, 1, typed).unwrap().form;
        assert_eq!(value(&form, "Space"), "main");
        assert_eq!(value(&form, "At once"), "1");
        assert_eq!(values(&form, "customer"), pair_of("globex", "–"));
        assert_eq!(value(&form, "Compare"), "exact");
        assert_eq!(values(&form, "Environment"), pair_of("dev", "Production"));
        // `--env prod`: side A's row; its region was never picked there.
        let form =
            form_of(&g, None, &opts(Some("prod"), &[]), None, 1, Typed::default()).unwrap().form;
        assert_eq!(values(&form, "Environment"), pair_of("Production", "Production"));
        assert_eq!(values(&form, "region"), pair_of("(none)", "eu"));
        // `--compare exact --details none`: the Details row, `summary` in
        // the last run.
        let none = opts(None, &[]);
        let form = form_of(&g, None, &none, None, 1, Typed::default()).unwrap().form;
        assert_eq!(value(&form, "Details"), "summary");
        let alone = CompareOpts { details: Details::None, ..compare_of(&none, None, &[]) };
        let typed = Typed { compare: true, details: true, ..Typed::default() };
        let form = form_of(&g, None, &none, Some(&alone), 1, typed).unwrap().form;
        assert_eq!(value(&form, "Details"), "none");
    }

    /// L9: what the last run had and the project no longer has falls back
    /// for its row alone, with no error: here side A's environment (to the
    /// one the app has open), the space (to all) and side B's option (to
    /// none picked).
    #[test]
    fn a_last_value_the_project_lacks_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let g = shop_after_a_compare_run(dir.path());
        let mut last = Project::read_suite_picks(dir.path()).unwrap().unwrap();
        last.a.environment = Some("staging".into());
        last.space = Some("billing".into());
        last.b = Some(side_of("prod", &[("region", "ap")]));
        Project::write_suite_picks(dir.path(), &last).unwrap();
        let form = form_of(&g, None, &opts(None, &[]), None, 1, Typed::default()).unwrap().form;
        assert_eq!(value(&form, "Space"), "all");
        assert_eq!(values(&form, "Environment"), pair_of("Production", "Production"));
        assert_eq!(values(&form, "region"), pair_of("(none)", "(none)"));
        assert_eq!(value(&form, "At once"), "3");
    }

    /// L13: a typed `--select` is checked where its side starts, which is
    /// the last run's environment: dev has `customer`, the open prod does
    /// not. One the run would refuse there is refused in the run's words,
    /// after which environment that was: the command line named none. No
    /// side is named: the command line typed no compare run. With none
    /// typed it is checked on side A only: `customer` is not side B's,
    /// and the form opens.
    #[test]
    fn a_typed_select_is_checked_in_the_environment_its_side_starts_in() {
        let dir = tempfile::tempdir().unwrap();
        let g = shop_after_a_compare_run(dir.path());
        let typed = opts(None, &[("customer", "globex")]);
        let form = form_of(&g, None, &typed, None, 1, Typed::default()).unwrap().form;
        assert_eq!(values(&form, "customer"), pair_of("globex", "–"));
        let refused = |env: Option<&str>, selects: &[(&str, &str)]| {
            let a = opts(env, selects);
            form_of(&g, None, &a, None, 1, Typed::default()).err().unwrap().message
        };
        assert_eq!(
            refused(None, &[("customer", "nosuch")]),
            "in \"dev\", the last -i run's environment: no such option \"nosuch\" for selector \
             \"customer\"; the options are acme, globex"
        );
        // prod, which the app has open, has this one; the form starts in
        // dev.
        assert_eq!(
            refused(None, &[("region", "eu")]),
            "in \"dev\", the last -i run's environment: no such option \"eu\"; selector \
             \"region\" has no options here"
        );
        // `--env` typed: the run's words alone, and the form opens where
        // the option is.
        assert_eq!(
            refused(Some("dev"), &[("region", "eu")]),
            "no such option \"eu\"; selector \"region\" has no options here"
        );
        let typed = opts(Some("prod"), &[("region", "eu")]);
        let form = form_of(&g, None, &typed, None, 1, Typed::default()).unwrap().form;
        assert_eq!(values(&form, "region"), pair_of("eu", "eu"));
    }

    /// L13, side B: `--compare shape --select-b customer=acme` is checked
    /// in prod, the last run's side B, and the error says so after the
    /// side. With `--against dev` the environment is typed.
    #[test]
    fn a_typed_select_b_is_checked_in_the_last_runs_side_b() {
        let dir = tempfile::tempdir().unwrap();
        let g = shop_after_a_compare_run(dir.path());
        let none = opts(None, &[]);
        let typed = Typed { compare: true, ..Typed::default() };
        let select_b = compare_of(&none, None, &[("customer", "acme")]);
        let err = form_of(&g, None, &none, Some(&select_b), 1, typed).err().unwrap();
        assert_eq!(
            err.message,
            "side B: in \"prod\", the last -i run's environment: no such option \"acme\"; \
             selector \"customer\" has no options here"
        );
        let against = compare_of(&none, Some("dev"), &[("customer", "acme")]);
        let form = form_of(&g, None, &none, Some(&against), 1, typed).unwrap().form;
        assert_eq!(values(&form, "customer"), pair_of("acme", "acme"));
    }

    /// L13: a remembered environment whose file no longer loads does not
    /// stop the form, on either side: it shows as the last run's pick,
    /// with no selectors of its own. A typed `--select` is still checked
    /// there, and that is refused naming the file.
    #[test]
    fn a_remembered_environment_that_does_not_load_still_opens_the_form() {
        let dir = tempfile::tempdir().unwrap();
        let g = shop_after_a_compare_run(dir.path());
        let file = dir.path().join("environments/dev.toml");
        std::fs::write(&file, "base = [").unwrap();
        let none = opts(None, &[]);
        let form = form_of(&g, None, &none, None, 1, Typed::default()).unwrap().form;
        assert_eq!(values(&form, "Environment"), pair_of("dev", "Production"));
        assert_eq!(values(&form, "region"), pair_of("–", "eu"));
        // The last run the other way round, and `--compare shape` typed.
        let mut last = Project::read_suite_picks(dir.path()).unwrap().unwrap();
        last.a = side_of("prod", &[]);
        last.b = Some(side_of("dev", &[]));
        Project::write_suite_picks(dir.path(), &last).unwrap();
        let shape = CompareOpts { strictness: Strictness::Shape, ..compare_of(&none, None, &[]) };
        let typed = Typed { compare: true, ..Typed::default() };
        let form = form_of(&g, None, &none, Some(&shape), 1, typed).unwrap().form;
        assert_eq!(value(&form, "Compare"), "shape");
        assert_eq!(values(&form, "Environment"), pair_of("Production", "dev"));
        // `--select-b locale=en`, to check on side B, in dev.
        let select_b = compare_of(&none, None, &[("locale", "en")]);
        let err = form_of(&g, None, &none, Some(&select_b), 1, typed).err().unwrap();
        assert_eq!(err.file, Some(file.canonicalize().unwrap()));
        let said = "side B: in \"dev\", the last -i run's environment: environment \"dev\": ";
        assert!(err.message.starts_with(said), "{}", err.message);
        // `--against dev` types side B's environment, so it is checked too.
        let against = compare_of(&none, Some("dev"), &[]);
        let err = form_of(&g, None, &none, Some(&against), 1, Typed::default()).err().unwrap();
        assert!(err.message.starts_with("side B: environment \"dev\": "), "{}", err.message);
    }

    /// L3, each selector row: the typed `--select` if the side's
    /// environment has its option, else the last run's pick if it has
    /// that, else what is saved there. Here `--select region=east` is
    /// typed; v2 has no east.
    #[test]
    fn a_typed_select_that_does_not_fit_leaves_the_last_runs_pick() {
        let last = SuitePicks {
            compare: Some("exact".into()),
            space: None,
            jobs: Some(1),
            speed: None,
            details: None,
            columns: None,
            inspect: false,
            a: side_of("v1", &[("region", "west")]),
            b: Some(side_of("v2", &[("region", "south")])),
        };
        let typed = opts(None, &[("region", "east")]);
        let start = last::start(Some(&last), Typed::default(), &pair(), None, &typed, None, 1);
        let mut form =
            Form::new(pair(), None, &start.opts, start.compare.as_ref(), start.jobs).unwrap();
        assert_eq!(values(&form, "Environment"), pair_of("v1", "v2"));
        assert_eq!(values(&form, "region"), pair_of("east", "south"));
        // Side A stepped to v2: its last pick, west, not v2's saved north.
        to(&mut form, "Environment");
        form.focus = Focus::A;
        form.press(Key::Right);
        assert_eq!(values(&form, "Environment"), pair_of("v2", "v2"));
        assert_eq!(values(&form, "region"), pair_of("west", "south"));
        // And back: the typed one fits again.
        form.press(Key::Left);
        assert_eq!(values(&form, "region"), pair_of("east", "south"));
    }

    /// L11: a `suite.toml` that doesn't parse refuses the form, naming the
    /// file, and is left as it is.
    #[test]
    fn a_broken_suite_toml_refuses_the_form() {
        let dir = tempfile::tempdir().unwrap();
        shop(dir.path());
        let file = dir.path().join(".postui/suite.toml");
        std::fs::write(&file, "jobs = \"many\"\n").unwrap();
        let g = Global { project: Some(dir.path().to_str().unwrap().into()), json: false };
        let err = form_of(&g, None, &opts(None, &[]), None, 1, Typed::default()).err().unwrap();
        let named = dir.path().canonicalize().unwrap().join(".postui/suite.toml");
        assert_eq!(err.file, Some(named));
        assert!(err.message.contains("invalid type"), "{}", err.message);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "jobs = \"many\"\n");
    }

    /// L5, L8: what the form chose is kept for the next `-i`, which then
    /// starts from it; the app's own state is not touched.
    #[test]
    fn what_the_form_chose_is_kept_and_starts_the_next_form() {
        let dir = tempfile::tempdir().unwrap();
        shop(dir.path());
        let g = Global { project: Some(dir.path().to_str().unwrap().into()), json: false };
        let state = std::fs::read_to_string(dir.path().join(".postui/state.toml")).unwrap();
        let given = opts(None, &[]);
        let Opened { mut form, start, root, .. } =
            form_of(&g, None, &given, None, 1, Typed::default()).unwrap();
        // Compare to shape; space to Admin; side B to dev, its customer to
        // acme; 2 at once; Details to none.
        to(&mut form, "Compare");
        presses(&mut form, &[Key::Left, Key::Down, Key::Left]);
        to(&mut form, "Environment");
        form.focus = Focus::B;
        form.press(Key::Left);
        to(&mut form, "customer");
        form.press(Key::Left);
        to(&mut form, "At once");
        form.press(Key::Right);
        to(&mut form, "Details");
        form.press(Key::Left);
        let (space, a, jobs, compare) = form.picks(&start.opts, start.compare.as_ref());
        let columns = form.columns();
        let kept = keep(&root, space.as_deref(), &a, jobs, compare.as_ref(), columns, false);
        assert_eq!(kept, None);
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".postui/suite.toml")).unwrap(),
            "compare = \"shape\"\nspace = \"admin\"\njobs = 2\ndetails = \"none\"\n\n[a]\n\
             environment = \"prod\"\n\n[a.selections]\n\n[b]\nenvironment = \"dev\"\n\n\
             [b.selections]\ncustomer = \"acme\"\n"
        );
        assert_eq!(std::fs::read_to_string(dir.path().join(".postui/state.toml")).unwrap(), state);
        let next = form_of(&g, None, &given, None, 1, Typed::default()).unwrap().form;
        assert_eq!(value(&next, "Compare"), "shape");
        assert_eq!(value(&next, "Space"), "Admin");
        assert_eq!(values(&next, "Environment"), pair_of("Production", "dev"));
        assert_eq!(values(&next, "customer"), pair_of("–", "acme"));
        assert_eq!(value(&next, "At once"), "2");
        assert_eq!(value(&next, "Details"), "none");
    }

    /// Task #379: the Columns row is below At once while Compare is off. It
    /// steps through the usual columns and all, and what it started at if
    /// that is another list; what it had is where the next form starts it. A
    /// compare run can't have it: the row goes, and is back where it started
    /// when Compare goes off.
    #[test]
    fn the_columns_row_is_there_while_compare_is_off() {
        let dir = tempfile::tempdir().unwrap();
        shop(dir.path());
        let g = Global { project: Some(dir.path().to_str().unwrap().into()), json: false };
        let given = opts(None, &[]);
        let open = |columns: Option<&str>| {
            let columns = columns.map(|columns| Columns::parse(columns).unwrap());
            form_of(&g, None, &given, None, 1, Typed { columns, ..Typed::default() }).unwrap()
        };
        let last_rows = |form: &Form| -> Vec<String> {
            form.rows.iter().rev().take(2).map(|row| row.label.clone()).collect()
        };

        let Opened { mut form, start, root, .. } = open(None);
        assert_eq!(last_rows(&form), ["Columns", "At once"]);
        assert_eq!(value(&form, "Columns"), "method,time,size");
        to(&mut form, "Columns");
        form.press(Key::Right);
        assert_eq!((value(&form, "Columns").as_str(), form.columns()), ("all", Columns::ALL));
        let (space, a, jobs, compare) = form.picks(&start.opts, start.compare.as_ref());
        let columns = form.columns();
        let kept = keep(&root, space.as_deref(), &a, jobs, compare.as_ref(), columns, false);
        assert_eq!(kept, None);
        assert_eq!(value(&open(None).form, "Columns"), "all");

        let mut form = open(Some("url,time")).form;
        let mut stepped = Vec::new();
        to(&mut form, "Columns");
        for _ in 0..4 {
            stepped.push(value(&form, "Columns"));
            form.press(Key::Right);
        }
        assert_eq!(stepped, ["time,url", "method,time,size", "all", "time,url"]);
        to(&mut form, "Compare");
        form.press(Key::Right);
        assert_eq!(last_rows(&form), ["Details", "Speed"]);
        form.press(Key::Left);
        assert_eq!(last_rows(&form), ["Columns", "At once"]);
        assert_eq!(value(&form, "Columns"), "time,url");
    }

    /// Triage spec I10, I11: the Inspect row is last while Compare is off,
    /// and starts where the last run had it. A compare run can't have it:
    /// the row goes, and is back where it started when Compare goes off.
    #[test]
    fn the_inspect_row_is_there_while_compare_is_off() {
        let dir = tempfile::tempdir().unwrap();
        shop(dir.path());
        let g = Global { project: Some(dir.path().to_str().unwrap().into()), json: false };
        let given = opts(None, &[]);
        let typed = |inspect| Typed { inspect, ..Typed::default() };
        let open = |inspect| form_of(&g, None, &given, None, 1, typed(inspect)).unwrap();
        let labels = |form: &Form| -> Vec<String> {
            form.rows.iter().rev().take(2).map(|row| row.label.clone()).collect()
        };

        let Opened { mut form, start, root, .. } = open(Some(false));
        assert_eq!(labels(&form), ["Inspect", "Columns"]);
        assert_eq!((value(&form, "Inspect").as_str(), form.inspecting()), ("off", false));
        to(&mut form, "Inspect");
        form.press(Key::Right);
        assert_eq!((value(&form, "Inspect").as_str(), form.inspecting()), ("on", true));
        let (space, a, jobs, compare) = form.picks(&start.opts, start.compare.as_ref());
        let (columns, inspect) = (form.columns(), form.inspecting());
        let kept = keep(&root, space.as_deref(), &a, jobs, compare.as_ref(), columns, inspect);
        assert_eq!(kept, None);

        let mut form = open(Some(false)).form;
        assert_eq!(value(&form, "Inspect"), "on");
        to(&mut form, "Compare");
        form.press(Key::Right);
        assert_eq!(labels(&form), ["Details", "Speed"]);
        assert!(!form.inspecting());
        form.press(Key::Left);
        assert_eq!(labels(&form), ["Inspect", "Columns"]);
        assert!(form.inspecting());
        // With `--plain` or `--json` there is no such row.
        let mut form = open(None).form;
        assert_eq!(labels(&form)[0], "Columns");
        to(&mut form, "Compare");
        presses(&mut form, &[Key::Right, Key::Left]);
        assert_eq!(labels(&form)[0], "Columns");
        assert!(!form.inspecting());
    }

    /// Task #366: with requests named, the form says how many in the Space
    /// row's place and starts below it; they are what is sent, the command
    /// names them, and the space kept for the next `-i` is the last run's.
    #[test]
    fn named_requests_stay_what_is_sent() {
        let dir = tempfile::tempdir().unwrap();
        let g = shop_after_a_compare_run(dir.path());
        let none = RunOpts { vars: Vec::new(), ..opts(None, &[]) };
        let named = |space: Option<&str>, names: &[&str]| Which {
            space: space.map(str::to_string),
            names: names.iter().map(|name| name.to_string()).collect(),
        };
        let which = named(None, &["main/a", "main/a"]);
        let Opened { mut form, start, .. } =
            form_for(&g, &which, &none, None, 1, Typed::default()).unwrap();
        assert_eq!(value(&form, "Requests"), "1 named");
        let shown = text(&form);
        assert!(!shown.iter().any(|line| line.contains("Space")), "{shown:?}");
        assert!(shown.contains(&"  1 requests".to_string()), "{shown:?}");
        assert!(shown.iter().any(|line| line.starts_with("▸ Environment")), "{shown:?}");
        // The row has the one value; the ones below still step.
        form.press(Key::Up);
        form.press(Key::Right);
        assert_eq!(value(&form, "Requests"), "1 named");
        to(&mut form, "Compare");
        form.press(Key::Left);
        assert_eq!(value(&form, "Requests"), "1 named");

        let (space, a, jobs, compare) = form.picks(&start.opts, start.compare.as_ref());
        let (sends, kept) = sent(&which, space, &start);
        assert_eq!((&sends, kept.as_deref()), (&which, Some("admin")));
        let rerun = super::super::Rerun {
            g: &g,
            which: &sends,
            opts: &a,
            compare: compare.as_ref(),
            jobs,
            output: None,
            plain: false,
            inspect: false,
            error_lines: None,
            columns: Columns::default(),
        };
        let line = rerun.command("postui").unwrap();
        assert!(line.contains("suite main/a main/a -p "), "{line}");

        // Triage spec N2, N9: a typed `--space` is where the names are
        // looked up, and the space kept. Its requests are counted.
        let which = named(Some("MAIN"), &["main"]);
        let Opened { form, start, .. } =
            form_for(&g, &which, &none, None, 1, Typed::default()).unwrap();
        assert_eq!(value(&form, "Requests"), "2 named");
        let (space, ..) = form.picks(&start.opts, start.compare.as_ref());
        assert_eq!(sent(&which, space, &start), (which, Some("main".into())));

        let refused = |which: &Which| {
            form_for(&g, which, &none, None, 1, Typed::default()).err().unwrap().message
        };
        assert_eq!(
            refused(&named(None, &["main/gone"])),
            "no request or folder \"main/gone\"; postui requests lists them"
        );
        assert_eq!(
            refused(&named(Some("Admin"), &["main/a"])),
            "no request or folder \"main/a\" in space \"Admin\"; postui requests lists them"
        );
    }

    /// Triage spec N9: a typed `--space` by its display name starts the form
    /// on that space, and is the run's by its slug.
    #[test]
    fn a_space_typed_by_its_display_name_starts_the_form_there() {
        let dir = tempfile::tempdir().unwrap();
        shop(dir.path());
        let g = Global { project: Some(dir.path().to_str().unwrap().into()), json: false };
        let given = opts(None, &[]);
        let form = |space: &str| form_of(&g, Some(space), &given, None, 1, Typed::default());
        let Opened { form: opened, start, .. } = form("Admin").unwrap();
        assert_eq!(value(&opened, "Space"), "Admin");
        assert_eq!(opened.picks(&start.opts, None).0.as_deref(), Some("admin"));
        assert_eq!(form("nope").err().unwrap().message, "no such space \"nope\" in this project");
    }

    /// A secret's value typed as `--space` is masked in the error, as in
    /// everything else the run prints.
    #[test]
    fn a_secret_typed_as_the_space_is_masked_in_the_error() {
        let dir = tempfile::tempdir().unwrap();
        shop(dir.path());
        let variables = dir.path().join("variables.toml");
        let text = std::fs::read_to_string(&variables).unwrap();
        std::fs::write(&variables, format!("[token]\nsecret = true\n\n{text}")).unwrap();
        std::fs::write(dir.path().join(".postui/secrets.toml"), "[prod]\ntoken = \"hunter22\"\n")
            .unwrap();
        let g = Global { project: Some(dir.path().to_str().unwrap().into()), json: false };
        let error = |show_secrets: bool| {
            let given = RunOpts { show_secrets, ..opts(Some("prod"), &[]) };
            let form = form_of(&g, Some("hunter22"), &given, None, 1, Typed::default());
            form.err().unwrap().message
        };
        assert_eq!(error(false), "no such space \"●●●●●●\" in this project");
        assert_eq!(error(true), "no such space \"hunter22\" in this project");
    }

    /// Task #359: the command printed for what the form chose, pasted into a
    /// shell, is that run: every row is on it, whatever the last run or the
    /// app has saved, as are the `--var`s, which the form doesn't show. With
    /// Compare turned off it is the ordinary run, `--var-b` gone.
    #[test]
    fn the_command_for_what_the_form_chose_is_the_same_run() {
        use crate::cli::Command;
        let dir = tempfile::tempdir().unwrap();
        let g = shop_after_a_compare_run(dir.path());
        // The names the `--var`s below give, or the run would refuse them.
        std::fs::write(
            dir.path().join("requests/admin/c.toml"),
            "method = \"GET\"\nurl = \"http://x\"\n\n[variables]\nv = \"0\"\nw = \"0\"\n",
        )
        .unwrap();
        let sorted = |run: &RunOpts| {
            let mut run = run.clone();
            run.selects.sort();
            run
        };
        // `--var v=1 --compare exact --var-b w='it is'`.
        let a = opts(None, &[]);
        let mut c = compare_of(&a, None, &[]);
        c.b.vars.push(pair_of("w", "it is"));
        c.one_side_vars = vec!["w".into()];
        // `--details-limit 7`, on the line once the form ends at `list`.
        c.details_limit = 7;
        let Opened { mut form, start, .. } =
            form_of(&g, None, &a, Some(&c), 1, Typed::default()).unwrap();
        to(&mut form, "Details");
        form.press(Key::Right);
        for compared in [true, false] {
            let (space, a, jobs, compare) = form.picks(&start.opts, start.compare.as_ref());
            assert_eq!(compare.is_some(), compared);
            let which = Which { space, names: Vec::new() };
            let rerun = super::super::Rerun {
                g: &g,
                which: &which,
                opts: &a,
                compare: compare.as_ref(),
                jobs,
                output: None,
                plain: false,
                inspect: false,
                error_lines: None,
                columns: Columns::default(),
            };
            let line = rerun.command("postui").unwrap();
            let Command::Suite {
                g: g2, which: which2, opts, compare: compare2, jobs: jobs2, ..
            } = super::super::rerun::pasted("sh", &line, &[])
            else {
                panic!("{line}")
            };
            assert_eq!((&g2, &*which2, jobs2), (&g, &which, jobs), "{line}");
            assert_eq!(sorted(&opts), sorted(&a), "{line}");
            let side_b = |c: &CompareOpts| {
                let details = (c.details, c.details_limit);
                (c.strictness, sorted(&c.b), c.one_side_vars.clone(), c.speed, details)
            };
            assert_eq!(compare2.as_deref().map(side_b), compare.as_ref().map(side_b), "{line}");
            let ends = if compared {
                " --space admin --env dev --against prod --select-a customer=acme \
                 --select-a locale=fr --select-b region=eu --select-b locale=en --var v=1 \
                 --var-b w='it is' --jobs 3 --speed diff --details list --details-limit 7 \
                 --timeout 7 --show-secrets"
            } else {
                " --space admin --env dev --select customer=acme --select locale=fr --var v=1 \
                 --jobs 3 --timeout 7 --show-secrets"
            };
            assert!(line.ends_with(ends), "{line}");
            to(&mut form, "Compare");
            form.press(Key::Left);
        }
    }

    /// L12: a save that can't be written is a warning naming the file, for
    /// the run to go on under.
    #[test]
    fn a_save_that_fails_is_a_warning() {
        let dir = tempfile::tempdir().unwrap();
        // The local folder's name is taken by a file.
        std::fs::write(dir.path().join(".postui"), "").unwrap();
        let columns = Columns::default();
        let warning = keep(dir.path(), None, &opts(None, &[]), 1, None, columns, false).unwrap();
        assert!(
            warning.starts_with("the settings were not kept for the next -i: ")
                && warning.contains(".postui/suite.toml"),
            "{warning}"
        );
    }

    /// Ruling R22: turning Compare off and on again starts side B from the
    /// flags as given, carried in from the parse: `--against`'s
    /// environment and the `--select-b`s over a copy of side A. The picks
    /// hand both back as the form holds them.
    #[test]
    fn turning_compare_on_again_applies_against_and_select_b_as_given() {
        let a = opts(None, &[]);
        let c = compare_of(&a, Some("v2"), &[("region", "west")]);
        let mut form = form_with(pair(), &a, Some(&c));
        // Off; side A to v2, its region to south; on again.
        presses(&mut form, &[Key::Up, Key::Left, Key::Down, Key::Down, Key::Right]);
        presses(&mut form, &[Key::Down, Key::Down, Key::Right]);
        presses(&mut form, &[Key::Up, Key::Up, Key::Up, Key::Up, Key::Right]);
        assert_eq!(values(&form, "Environment"), pair_of("v2", "v2"));
        assert_eq!(values(&form, "region"), pair_of("south", "west"));
        let compare = form.picks(&a, Some(&c)).3.unwrap();
        assert_eq!(compare.against.as_deref(), Some("v2"));
        assert_eq!(compare.selects_b, [pair_of("region", "west")]);
        // Compare turned on is on both, though the two regions differ.
        to(&mut form, "region");
        assert_eq!(focused(&form, "region"), ["south", "west"]);
    }

    /// `--env v1 --against v1`: `--against` was given, so side B goes back
    /// to v1 when Compare is turned on again, whatever side A is on.
    #[test]
    fn an_against_naming_side_as_environment_is_still_against() {
        let a = opts(Some("v1"), &[]);
        let c = compare_of(&a, Some("v1"), &[]);
        let mut form = form_with(pair(), &a, Some(&c));
        assert_eq!(values(&form, "Environment"), pair_of("v1", "v1"));
        presses(&mut form, &[Key::Up, Key::Left, Key::Down, Key::Down, Key::Right]);
        presses(&mut form, &[Key::Up, Key::Up, Key::Right]);
        assert_eq!(values(&form, "Environment"), pair_of("v2", "v1"));
    }

    /// `--compare --select-a region=west --select-b region=west`: the
    /// `--select-b` is side B's whatever side A has, so it still applies
    /// when Compare is turned on again after side A's region is stepped.
    #[test]
    fn a_select_b_equal_to_a_select_a_still_applies() {
        let a = opts(None, &[("region", "west")]);
        let c = compare_of(&opts(None, &[]), None, &[("region", "west")]);
        let mut form = form_with(pair(), &a, Some(&c));
        assert_eq!(values(&form, "region"), pair_of("west", "west"));
        presses(&mut form, &[Key::Up, Key::Left]);
        presses(&mut form, &[Key::Down, Key::Down, Key::Down, Key::Down, Key::Right]);
        presses(&mut form, &[Key::Up, Key::Up, Key::Up, Key::Up, Key::Right]);
        assert_eq!(values(&form, "region"), pair_of("north", "west"));
    }

    /// Spec §13, "a row whose two sides have no option in common does not
    /// move on *both*": the `(none)` placeholder is no option, so two
    /// unset selectors with no option in common stay unset on both, and
    /// each side steps alone.
    #[test]
    fn two_unset_selectors_with_no_option_in_common_do_not_move_on_both() {
        let mut c = pair();
        c.envs[0].selectors[1] = sel("region", &["east"], None);
        c.envs[1].selectors[1] = sel("region", &["south"], None);
        let a = opts(None, &[]);
        let mut form = form_with(c, &a, Some(&compare_of(&a, Some("v2"), &[])));
        to(&mut form, "region");
        assert_eq!(values(&form, "region"), pair_of("(none)", "(none)"));
        assert_eq!(toned(&form, "region"), BOTH);
        presses(&mut form, &[Key::Right, Key::Left]);
        assert_eq!(values(&form, "region"), pair_of("(none)", "(none)"));
        presses(&mut form, &[Key::Tab, Key::Right]);
        assert_eq!(values(&form, "region"), pair_of("(none)", "south"));
        presses(&mut form, &[Key::Tab, Key::Right]);
        assert_eq!(values(&form, "region"), pair_of("east", "south"));
        form.press(Key::Tab);
        assert_eq!(focused(&form, "region"), ["east", "south"]);
    }

    #[test]
    fn keys_map_from_terminal_events() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let key = |code, mods| key_of(KeyEvent::new(code, mods));
        let none = KeyModifiers::NONE;
        assert_eq!(key(KeyCode::Up, none), Some(Key::Up));
        assert_eq!(key(KeyCode::Char('k'), none), Some(Key::Up));
        assert_eq!(key(KeyCode::Char('j'), none), Some(Key::Down));
        assert_eq!(key(KeyCode::Char('h'), none), Some(Key::Left));
        assert_eq!(key(KeyCode::Char('l'), none), Some(Key::Right));
        assert_eq!(key(KeyCode::Enter, none), Some(Key::Enter));
        assert_eq!(key(KeyCode::Tab, none), Some(Key::Tab));
        assert_eq!(key(KeyCode::Esc, none), Some(Key::Cancel));
        assert_eq!(key(KeyCode::Char('q'), none), Some(Key::Cancel));
        assert_eq!(key(KeyCode::Char('c'), KeyModifiers::CONTROL), Some(Key::Interrupt));
        assert_eq!(key(KeyCode::Char('c'), none), None);
        assert_eq!(key(KeyCode::Char('x'), none), None);
    }
}
