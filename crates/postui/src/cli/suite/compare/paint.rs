//! The compare live view's header, column header, rows, the lines under a
//! final row, the two progress bars and the finish's total row, as
//! styled segments (suite compare spec 2026-12-20 §11). A row is the
//! ordinary view's icon, method and name, then each side's cell and whether
//! the two match, and after `differs` how much does (task #353); the cells
//! start in one column on every row. The column header has its `│` in the
//! rows' column, and moves it a few columns right only for a long value of
//! side A's and only into spare width ([`Layout::shifted`], #361). No row
//! shows a URL: there are two. Nothing here touches a terminal.

use super::super::super::checks::total_failed;
use super::super::outline::Line;
use super::super::paint::{
    METHOD_COL, NAME_CAP, SPINNER, STATUS_COL, Seg, TIME_SPACE, Tone, clip, clip_middle, line_row,
    pad_left, pad_right, plain, printable, requests_words, seg, space_words, status_tone, time,
    to_space, toned, total_label, width,
};
use super::board::Cell;
use super::speed::{self, Speed, Times};
use super::{ComparePlan, CompareResult, Details};
use crate::http::Failure;
use crate::ui::cells;
use postui_core::compare::LineKind;
use postui_core::model::Method;
use std::time::{Duration, Instant};

/// A side's cell is this wide in every state, so the `│` and side B's cell
/// keep their column.
const CELL_COL: usize = 14;
/// Where the space in a cell's time is: after its mark, its status and the
/// time's number ([`cell`]).
const CELL_SPACE: usize = 1 + 1 + STATUS_COL + TIME_SPACE;
/// The bar's cells.
const BAR_COL: usize = 20;

/// The most lines the column header has ([`head_lines`]).
const HEAD_CAP: usize = 5;

/// The line above the list: the run, both sides, and how many go at once
/// on each. It has in full what the column header ([`head_lines`]) cuts
/// or leaves out past its cap.
pub(super) fn header(plan: &ComparePlan) -> Vec<Seg> {
    let name = |name: &Option<String>| name.clone().unwrap_or_else(|| "(none)".to_string());
    let [a, b] = &plan.envs;
    // One name when both sides use one environment.
    let env = if plan.one_env { name(a) } else { format!("{} ↔ {}", name(a), name(b)) };
    let mut row = vec![toned("postui suite", Tone::Bold), toned("  env ", Tone::Dim), plain(env)];
    row.extend(space_words(plan.space.as_deref(), plan.named));
    for (selector, a, b) in &plan.differing {
        row.push(toned(format!("  {selector} "), Tone::Dim));
        row.push(plain(format!("{} ↔ {}", name(a), name(b))));
    }
    for (var, _) in &plan.one_side_vars {
        row.push(toned("  var ", Tone::Dim));
        row.push(plain(var));
    }
    for (selector, option) in &plan.changed {
        row.push(toned(format!("  {selector} "), Tone::Dim));
        row.push(plain(option));
    }
    row.push(toned("  compare ", Tone::Dim));
    row.push(plain(plan.strictness.as_str()));
    let at_once = if plan.jobs > 1 {
        format!("{} at a time", plan.jobs)
    } else {
        "one at a time".to_string()
    };
    let sent = requests_words(plan.total, plan.named);
    row.push(toned(format!(" · {sent} · {at_once} each side"), Tone::Dim));
    row
}

/// A request's method as its row shows it: padded to the ordinary view's
/// [`METHOD_COL`], which `OPTIONS` is a column wider than.
fn method_text(method: Option<Method>) -> String {
    pad_right(method.map_or("", Method::as_str), METHOD_COL)
}

/// The rows' lead: the widest a request's indent, method and name get
/// together over `lines`, a name counted to its cap. [`row`] pads each name
/// out to it, so both sides' cells start in one column whatever folder a
/// request is in and whatever its method. The ordinary view pads every name
/// alike, so its columns step right with each folder.
pub(super) fn lead(lines: &[Line]) -> usize {
    widest(lines, |name| cells(&printable(name)).min(NAME_CAP))
}

/// The narrowest lead the rows of `lines` can have and still line up: the
/// widest indent and method of any row, the name left out. A narrower lead
/// would push that row's cells out of the others' column.
pub(super) fn floor(lines: &[Line]) -> usize {
    widest(lines, |_| 0)
}

/// The widest indent, method and `name` (its width) of the requests in
/// `lines`; 0 with none.
fn widest(lines: &[Line], name: impl Fn(&str) -> usize) -> usize {
    lines
        .iter()
        .filter_map(|l| match l {
            Line::Request { depth, method, name: text, .. } => {
                Some(depth * 2 + cells(&method_text(*method)) + name(text))
            }
            _ => None,
        })
        .max()
        .unwrap_or(0)
}

/// A column the compare view can leave out whole on a terminal too narrow
/// for it (task #353, T11; without `--details none` too since #356).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Column {
    /// The time column after side B's cells (#355).
    Time,
    /// A side's cells: side A's at 0, side B's at 1.
    Side(usize),
}

/// The columns the compare view leaves out, in the order they go: a layout
/// leaves out the first few. `match`/`differs` and the request's icon and
/// method are not here: they go last, cut at the edge.
pub(super) const GIVE_WAY: [Column; 3] = [Column::Time, Column::Side(1), Column::Side(0)];

/// How many of [`GIVE_WAY`], from its start, go while the names are at
/// [`NAME_MIN`] or wider: the time column goes once the names are down to
/// it; the sides' cells only once the names are at their floor.
const BEFORE_NAMES: usize = 1;

/// The columns of name a row keeps, at the widest indent and method,
/// before the time column is left out (#356 round 2): 11 characters and
/// `…`, room for a short name like `Create user` whole. At 80 columns the
/// factor column stays while no request is more than a folder deep.
const NAME_MIN: usize = 12;

/// The most columns the rows' cells move right for the column header
/// ([`Layout::shifted`]).
const SHIFT_MAX: usize = 10;

/// The width [`Layout::shifted`] keeps after `differs` with `--details none`
/// for how much does: as wide as this one.
const DESCRIPTION: &str = "  status, 10 headers, 10 fields";

/// How the rows are laid out: the rows' lead, how far their cells are moved
/// right of it, what the time column shows, and which columns are left out.
/// The column header takes the place of its `│` and its note from it
/// ([`head_lines`]). The lead alone sets each name's width, so whatever a
/// row's end, every row's cells start in one column.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Layout {
    pub lead: usize,
    /// The blank columns between the lead and the cells' own gap, on every
    /// row ([`shifted`](Self::shifted)).
    shift: usize,
    /// What the time column shows when it is drawn (#355).
    speed: Speed,
    /// How many of [`GIVE_WAY`] are left out, from its start.
    hidden: usize,
}

impl Layout {
    /// Every column, at `lead`, the time column as `speed` says.
    #[cfg(test)]
    pub(super) fn whole(lead: usize, speed: Speed) -> Layout {
        Layout { lead, shift: 0, speed, hidden: 0 }
    }

    /// The layout on a terminal `cols` wide, for rows whose [`lead`] is
    /// `lead` and [`floor`] is `floor`, the time column as `speed` says: the
    /// band's and the rows printed for good, with `--details none` or without
    /// (task #353, T11; #356). The lead narrows to what the terminal leaves
    /// after the rest of a row through `differs`. The time column is left
    /// out only when a row with it doesn't fit at [`NAME_MIN`] columns of
    /// name past `floor` (#356 round 2), and the lead then takes back the
    /// room it leaves. Then the lead narrows again, but never below
    /// `floor`. When even `floor` doesn't fit, the next column of
    /// [`GIVE_WAY`] is left out, and the lead takes back the room it
    /// leaves, up to `lead`. With every column left out and still too
    /// narrow, the lead is `floor`, and [`fit`] cuts each row at the edge.
    pub(super) fn fit(cols: usize, lead: usize, floor: usize, speed: Speed) -> Layout {
        let mut layout = Layout { lead: floor, shift: 0, speed, hidden: 0 };
        let shortest = lead.min(floor + NAME_MIN);
        // At `none` the time column has no width: nothing to leave out.
        while layout.hidden < BEFORE_NAMES
            && layout.speed() != Speed::Off
            && cols < layout.rest() + shortest
        {
            layout.hidden += 1;
        }
        while layout.hidden < GIVE_WAY.len() && cols < layout.rest() + floor {
            layout.hidden += 1;
        }
        let room = cols.saturating_sub(layout.rest());
        Layout { lead: room.min(lead).max(floor), ..layout }
    }

    /// This layout on a terminal `cols` wide with every row's cells, and so
    /// the `│`, moved right for the column header of `lines` ([`heads`]):
    /// by what its longest name and side A's value on one line need left of
    /// the `│`, at most [`SHIFT_MAX`] (#361, you: "maybe we could move the
    /// center line over just a bit too if there is room"). The blank
    /// columns go between the name and side A's cell, so the cell keeps its
    /// gap to the `│` (you: it "should probably stay right aligned").
    ///
    /// What the rows show through `differs` and side B's longest value in
    /// the header keep their room, so it hides no column and shortens no
    /// name. With `--details none` a [`DESCRIPTION`] after `differs` keeps its
    /// room too: it is on no other line. Without, the differences are under
    /// the row, and the shift can cut the description. All of it is known
    /// before the run starts; only the terminal's width can change it. None
    /// over rows with no `│`.
    pub(super) fn shifted(
        self,
        lines: &[(String, [String; 2])],
        cols: usize,
        details: Details,
    ) -> Layout {
        let Some(bar) = self.bar() else { return self };
        let (listed, _) = listed(lines);
        let [indent, gap, _] = HEAD_GAPS.map(cells);
        let a = listed.iter().map(|(what, [a, _])| cells(what) + cells(a)).max().unwrap_or(0);
        let b = listed.iter().map(|(_, [_, b])| cells(b)).max().unwrap_or(0);
        // A space each side of the `│`.
        let needed = (indent + a + gap + 1).saturating_sub(bar);
        let description = if details == Details::None { cells(DESCRIPTION) } else { 0 };
        let used = (self.lead + self.rest() + description).max(bar + 2 + b);
        Layout { shift: needed.min(cols.saturating_sub(used)).min(SHIFT_MAX), ..self }
    }

    /// Whether `column` is drawn. The time column at `none` is drawn with
    /// no width, and is never counted as left out.
    pub(super) fn shows(&self, column: Column) -> bool {
        !GIVE_WAY[..self.hidden].contains(&column)
    }

    /// What the rows' time column shows: `none` when it is left out.
    fn speed(&self) -> Speed {
        if self.shows(Column::Time) { self.speed } else { Speed::Off }
    }

    /// The sides whose cells are drawn, side A's first.
    fn sides(&self) -> impl Iterator<Item = usize> + '_ {
        (0..2).filter(|side| self.shows(Column::Side(*side)))
    }

    /// The columns left out that a row would otherwise draw, in the order
    /// the row has them: side A's cells, side B's, the time column.
    fn left_out(&self) -> impl Iterator<Item = Column> + '_ {
        [Column::Side(0), Column::Side(1), Column::Time]
            .into_iter()
            .filter(|column| !self.shows(*column))
            .filter(|column| *column != Column::Time || self.speed != Speed::Off)
    }

    /// The display column of the `│` between the two sides' cells, on every
    /// row that has them; `None` when a side's are left out.
    pub(super) fn bar(&self) -> Option<usize> {
        let both = self.sides().count() == 2;
        // The divider's space comes before its `│`.
        both.then(|| self.lead + self.shift + ROW_GAPS + cells(SIDE_GAPS[0]) + CELL_COL + 1)
    }

    /// What [`row`] draws besides its lead and its shift, through `differs`, the widest a
    /// row gets before its description: the icon with a space after it, the
    /// space after the method, each side's cells shown with the gap before
    /// them, the time column, then `differs` and its gap.
    fn rest(&self) -> usize {
        let sides: usize =
            self.sides().enumerate().map(|(nth, _)| cells(SIDE_GAPS[nth]) + CELL_COL).sum();
        let time = width(&speed::column(None, self.speed()));
        ROW_GAPS + sides + time + "  differs".len()
    }
}

/// The columns [`row`] draws before its cells besides the lead: the icon,
/// the space after it and the one after the method.
const ROW_GAPS: usize = 3;

/// The gap before the first side's cells a row shows, and before the
/// second's.
const SIDE_GAPS: [&str; 2] = ["  ", " │ "];

/// What the column header lists for `plan`, at the top of the live view's
/// table and at the head of its band once that one has scrolled off (§11,
/// #354, #358): one line for each
/// thing that differs between the sides, its name, then side A's value and
/// side B's. [`head_lines`] draws them. None for a run with no request:
/// there are no cells to head.
///
/// The side labels come first: as an `env` line when they are the
/// environments' names, else as a `side` line, with an `env` line after it
/// if the sides are not on one environment all the same (a side without
/// one). Whether they are is the plan's `one_env`, not the names: two
/// environments can show one name. Then each selector whose pick differs,
/// and each variable a one-side flag gave: `set` under a side given it,
/// never its value.
pub(super) fn heads(plan: &ComparePlan) -> Vec<(String, [String; 2])> {
    if plan.total == 0 {
        return Vec::new();
    }
    let name = |name: &Option<String>| name.clone().unwrap_or_else(|| "(none)".to_string());
    let [a, b] = &plan.envs;
    let envs = [name(a), name(b)];
    let mut lines: Vec<(String, [String; 2])> = Vec::new();
    // The `env` line would say the labels over again when they are the
    // environments' names.
    if plan.one_env || plan.labels != envs {
        lines.push(("side".to_string(), plan.labels.clone()));
    }
    if !plan.one_env {
        lines.push(("env".to_string(), envs));
    }
    for (selector, a, b) in &plan.differing {
        lines.push((selector.clone(), [name(a), name(b)]));
    }
    let given = |given: bool| if given { "set" } else { "–" }.to_string();
    for (var, sides) in &plan.one_side_vars {
        lines.push((format!("var {var}"), sides.map(given)));
    }
    lines
}

/// What a column header line has before its name, which puts the names
/// where a row's icon is one level in; the gap between a name and side A's
/// value, at its least; and the divider between the two values.
const HEAD_GAPS: [&str; 3] = ["  ", "  ", " │ "];

/// The first of `lines` ([`heads`]) the column header shows, as it prints
/// them, and how many it leaves out: past [`HEAD_CAP`] its last line is the
/// count of those.
fn listed(lines: &[(String, [String; 2])]) -> (Vec<(String, [String; 2])>, usize) {
    let shown = if lines.len() > HEAD_CAP { HEAD_CAP - 1 } else { lines.len() };
    let listed = lines
        .iter()
        .take(shown)
        .map(|(what, values)| (printable(what), values.each_ref().map(|v| printable(v))))
        .collect();
    (listed, lines.len() - shown)
}

/// The column header of `lines` ([`heads`]) on a terminal `cols` wide:
/// each line's name on the left, then side A's value, `│` and side B's. At
/// most [`HEAD_CAP`] lines: with more to list, the last counts the ones
/// left out, which the header line ([`header`]) has.
///
/// The `│` comes first (#361, you: "clearly the | in the header should be
/// aligned with the | in the table"): it is in the column of the rows' `│`
/// as `layout` draws them, and the names and values are fitted around it.
/// Side A's values are right-aligned up to it, side B's left-aligned after
/// it, and the names left-aligned in a column of their own at the far left.
/// A value is not held to its side's cell (#358): side A's has the room left
/// of the bar but its own line's name, side B's all the terminal has after
/// it. One that doesn't fit there is cut in the middle, since two
/// environments often differ only at the end of their names. Two that
/// differ only in the middle can read alike when both are cut; the header
/// line ([`header`]) has both in full. The room left
/// of the bar comes from the rows' lead and `layout`'s shift, so with short
/// request names a side A value too long for both is cut on a wide terminal
/// too.
///
/// Over rows with no `│`, side B's cells left out for width, the lines have
/// the same form around one `│` of their own ([`own_left`]). Both sides'
/// values show whatever `layout` leaves out; the note, the last line, says
/// which of the rows' columns are left out, by the sides' `labels`. None
/// with no `lines`: a run with no request.
pub(super) fn head_lines(
    lines: &[(String, [String; 2])],
    layout: Layout,
    labels: &[String; 2],
    cols: usize,
) -> Vec<Vec<Seg>> {
    if lines.is_empty() {
        return Vec::new();
    }
    let (listed, more) = listed(lines);
    let [indent, gap, divider] = HEAD_GAPS.map(cells);
    // What each line's name and side A's value have between them, and what
    // side B's value has. The divider's space before the `│` is left of the
    // rows' bar.
    let left = match layout.bar() {
        Some(bar) => bar.saturating_sub(indent + gap + 1),
        None => own_left(&listed, cols.saturating_sub(indent + gap + divider)),
    };
    let b_col = cols.saturating_sub(indent + gap + left + divider);
    let mut head: Vec<Vec<Seg>> = listed
        .iter()
        .enumerate()
        .map(|(at, (what, [a, b]))| {
            // The name gives way first, but keeps at least a third.
            let name = cells(what).min(left.saturating_sub(cells(a)).max(left / 3));
            let a_col = cells(a).min(left - name);
            let name_col = left - a_col;
            // The first line is the side labels.
            let tone = (at == 0).then_some(Tone::Bold);
            vec![
                toned(
                    format!("{}{}", HEAD_GAPS[0], pad_right(&clip(what, name_col), name_col)),
                    Tone::Dim,
                ),
                plain(HEAD_GAPS[1]),
                seg(pad_left(&clip_middle(a, a_col), a_col), tone, 0),
                toned(HEAD_GAPS[2], Tone::Dim),
                seg(clip_middle(b, b_col), tone, 1),
            ]
        })
        .collect();
    if more > 0 {
        head.push(vec![toned(format!("{}… {more} more", HEAD_GAPS[0]), Tone::Dim)]);
    }
    let left_out: Vec<String> = layout
        .left_out()
        .map(|column| match column {
            Column::Side(side) => printable(&labels[side]),
            Column::Time => "speed".to_string(),
        })
        .collect();
    if !left_out.is_empty() {
        head.push(vec![seg(
            format!("hidden for width: {}", left_out.join(", ")),
            Some(Tone::Dim),
            1,
        )]);
    }
    head
}

/// How much of `room`, a line's columns less its gaps, the column header
/// lines have left of a `│` of their own, over rows with none: the longest
/// name and the longest side A value side by side. When side B's values
/// need some of that, the bar moves left, as far as the fullest line's own
/// name and value allow; past that, as far as leaves a name (at most a
/// third of the room) and half of the rest, so both sides' values stay on
/// screen however long the other is.
fn own_left(listed: &[(String, [String; 2])], room: usize) -> usize {
    let most = |of: fn(&(String, [String; 2])) -> usize| listed.iter().map(of).max().unwrap_or(0);
    let name = most(|(what, _)| cells(what));
    let a = most(|(_, [a, _])| cells(a));
    let b = most(|(_, [_, b])| cells(b));
    let fullest = most(|(what, [a, _])| cells(what) + cells(a));
    let kept = name.min(room / 3);
    let least = fullest.min(kept + (room - kept) / 2);
    (name + a).min(room.saturating_sub(b).max(least))
}

/// The column header for `plan` on a terminal `cols` wide, with the note
/// for rows of `layout`.
#[cfg(test)]
pub(super) fn columns(plan: &ComparePlan, layout: Layout, cols: usize) -> Vec<Vec<Seg>> {
    head_lines(&heads(plan), layout, &plan.labels, cols)
}

/// One side's cell, [`CELL_COL`] wide: `·` waiting, a spinner and the time
/// in flight, `✓` or `✗` for that side's checks with its status and time,
/// `–` skipped. A side with no response says how it ended (#365):
/// `! timeout`, `! no response` for a connection refused or dropped,
/// `! redirect` for one that can't be followed, or `! not sent` for a
/// request that never went out.
fn cell(cell: &Cell, now: Instant, frame: usize) -> Vec<Seg> {
    let rest = |used: usize| plain(" ".repeat(CELL_COL.saturating_sub(used)));
    match cell {
        Cell::Waiting => vec![toned("·", Tone::Dim), rest(1)],
        Cell::Skipped => vec![toned("–", Tone::Dim), rest(1)],
        Cell::Running { since } => {
            let ms = now.saturating_duration_since(*since).as_millis() as u64;
            let mut cell = vec![
                toned(SPINNER[frame % SPINNER.len()], Tone::Spin),
                plain(" ".repeat(1 + STATUS_COL)),
            ];
            cell.extend(to_space(&time(ms), TIME_SPACE, Some(Tone::Spin)));
            cell.push(rest(width(&cell)));
            cell
        }
        Cell::Landed(r) => {
            let Some(status) = r.status else {
                let text = match r.failure {
                    Some(Failure::Timeout) => "! timeout",
                    Some(Failure::NoResponse) => "! no response",
                    Some(Failure::Redirect) => "! redirect",
                    Some(Failure::NotSent) | None => "! not sent",
                };
                return vec![toned(text, Tone::NotSent), rest(cells(text))];
            };
            let mark = if r.passed() { ("✓", Tone::Ok) } else { ("✗", Tone::Bad) };
            let ms = r.elapsed_ms.map(time).unwrap_or_default();
            let time_tone = if total_failed(&r.checks) { Tone::Bad } else { Tone::Dim };
            let mut cell = vec![
                toned(mark.0, mark.1),
                plain(" "),
                toned(format!("{status:>STATUS_COL$}"), status_tone(status, &r.checks)),
            ];
            cell.extend(to_space(&ms, TIME_SPACE, Some(time_tone)));
            cell.push(rest(width(&cell)));
            cell
        }
    }
}

/// One line of the list. `cells` and `done` are `None` for a space or
/// folder line; `done` is the request once it is finished, and `skipped`
/// says the run ended before it was. `layout` has the rows' lead
/// ([`lead`]): the name is padded to what the row's indent and method
/// leave of it, then by the layout's shift. The side cells it leaves out are not drawn. `now` and
/// `frame` drive the running times and spinners. On a row too wide
/// [`fit`](super::super::paint::fit) shortens what follows `differs`, or a
/// broken file's message, then cuts the end; never the name, which the
/// layout's lead alone sets. The layout's speed says what the time column
/// after the cells shows (#355): it stands before `match`, `differs` or
/// `skipped`, blank on a row not compared, so those keep their column; a
/// row with none of them has no column. It never shrinks: on a narrow
/// terminal it is left out whole ([`Layout::fit`]).
pub(super) fn row(
    line: &Line,
    cells: Option<&[Cell; 2]>,
    done: Option<&CompareResult>,
    skipped: bool,
    layout: Layout,
    now: Instant,
    frame: usize,
) -> Vec<Seg> {
    let Line::Request { depth, method, name, .. } = line else {
        return line_row(line, None, Default::default(), now, frame);
    };
    let method_text = method_text(*method);
    let name_col = layout.lead.saturating_sub(depth * 2 + crate::ui::cells(&method_text));
    let waiting = [Cell::Waiting, Cell::Waiting];
    let sides = cells.unwrap_or(&waiting);
    // A file that can't be read: one result for both sides, as the
    // ordinary view shows it.
    let broken = match sides {
        [Cell::Landed(a), Cell::Landed(b)] if a.method.is_none() && b.method.is_none() => Some(a),
        _ => None,
    };
    let icon = if skipped {
        ("–", Tone::Dim)
    } else if broken.is_some() {
        ("!", Tone::NotSent)
    } else if let Some(done) = done {
        if done.passed() { ("✓", Tone::Ok) } else { ("✗", Tone::Bad) }
    } else if matches!(sides, [Cell::Waiting, Cell::Waiting]) {
        ("·", Tone::Dim)
    } else {
        (SPINNER[frame % SPINNER.len()], Tone::Spin)
    };
    // A row neither side has started, or one skipped, is dim up to its cells.
    let dim = matches!(icon.0, "·" | "–");
    let dimmed = dim.then_some(Tone::Dim);
    let method_tone = method.map(Tone::Method).filter(|_| !dim).or(dimmed);
    let mut row = vec![
        seg("  ".repeat(*depth), dimmed, 0),
        seg(icon.0, Some(icon.1), 0),
        seg(" ", dimmed, 0),
        seg(method_text, method_tone, 0),
        seg(" ", dimmed, 0),
        seg(pad_right(&clip(&printable(name), name_col), name_col + layout.shift), dimmed, 0),
    ];
    if let Some(broken) = broken {
        let first = broken.error.as_deref().and_then(|e| e.lines().next()).unwrap_or("");
        row.push(plain(SIDE_GAPS[0]));
        row.push(seg(first, Some(Tone::NotSent), 1));
        return row;
    }
    for (nth, side) in layout.sides().enumerate() {
        row.push(if nth == 0 { plain(SIDE_GAPS[0]) } else { toned(SIDE_GAPS[1], Tone::Dim) });
        row.extend(cell(&sides[side], now, frame));
    }
    let tail = if skipped {
        vec![toned("  ", Tone::Dim), toned("skipped", Tone::Dim)]
    } else {
        match done.and_then(CompareResult::matched) {
            Some(true) => vec![plain("  "), toned("match", Tone::Ok)],
            Some(false) => {
                let mut tail = vec![plain("  "), toned("differs", Tone::Bad)];
                // How much differs (task #353), last on the row so no
                // column moves. Its gap is its own, so a description
                // clipped away leaves no trailing spaces.
                let summary = done.and_then(|d| d.comparison.as_ref()).map(|c| c.summary.as_str());
                if let Some(summary) = summary.filter(|s| !s.is_empty()) {
                    tail.push(seg(format!("  {summary}"), Some(Tone::Dim), 1));
                }
                tail
            }
            None => Vec::new(),
        }
    };
    if !tail.is_empty() {
        let times = done.and_then(CompareResult::times).filter(|_| !skipped);
        row.extend(speed::column(times, layout.speed()));
        row.extend(tail);
    }
    row
}

/// The lines under a final row, each indented 4 more than the row (`depth`
/// levels in): each side's send error or failed checks, its label first,
/// then what differs (§11), a list's places bold and its side labels dim,
/// a diff's removed lines red and its added ones green (#370). A file that
/// can't be read gives its message after the first line, which its row
/// shows, or all of it when its row was `cut` to the terminal's width
/// (#356).
pub(super) fn under(
    done: &CompareResult,
    labels: &[String; 2],
    depth: usize,
    cut: bool,
) -> Vec<Vec<Seg>> {
    let indent = " ".repeat(depth * 2 + 4);
    let (skip, failed) = match done.method {
        None => (usize::from(!cut), Tone::NotSent),
        Some(_) => (0, Tone::Bad),
    };
    let lines = done.under_lines(labels).into_iter().skip(skip);
    lines
        .map(|line| {
            let tone = match line.kind {
                None => Some(failed),
                Some(LineKind::Head) => Some(Tone::Bold),
                Some(LineKind::Side(_) | LineKind::Same) => None,
                Some(LineKind::Removed) => Some(Tone::Bad),
                Some(LineKind::Added) => Some(Tone::Ok),
                Some(LineKind::Note) => Some(Tone::Dim),
            };
            vec![toned(format!("{indent}{}", line.lead), Tone::Dim), seg(line.text, tone, 0)]
        })
        .collect()
}

/// A side's progress line: its label padded to `label_col`, a bar of the
/// `done` of `total` requests it has finished, the count, and its
/// wall-clock time, then `done` once it has `finished`.
pub(super) fn bar(
    label: &str,
    label_col: usize,
    done: usize,
    total: usize,
    wall: Duration,
    finished: bool,
) -> Vec<Seg> {
    // Rounded to the nearest cell; an empty run is all done.
    let filled = if total == 0 { BAR_COL } else { (done * BAR_COL * 2 + total) / (total * 2) };
    let filled = filled.min(BAR_COL);
    let digits = total.to_string().len();
    let mut row = vec![
        plain(" "),
        plain(pad_right(&printable(label), label_col)),
        plain("  "),
        toned("█".repeat(filled), Tone::Spin),
        toned("░".repeat(BAR_COL - filled), Tone::Dim),
        plain(format!("  {done:>digits$} of {total}")),
        toned(" ·", Tone::Dim),
    ];
    let time = to_space(&time(wall.as_millis() as u64), TIME_SPACE, Some(Tone::Dim));
    // Two spaces after an `ms`, so `done` has one column too.
    let gap = (TIME_SPACE + 5).saturating_sub(width(&time));
    row.extend(time);
    if finished {
        row.extend([plain(" ".repeat(gap)), toned("done", Tone::Ok)]);
    }
    row
}

/// The total row at the foot of the table (#363), bold: each side's time
/// summed over the `counted` requests that passed their checks on both
/// sides (§7), its space in the column of the times' in that side's cells
/// (#368), the rows' `│`, then side B's sum against side A's in the time
/// column. Its label says how many it counts when that is not all `of` the
/// run's. A column `layout` leaves out of the rows is left out here too.
/// `None` with no request to count, or with neither side's cells drawn.
pub(super) fn total_row(
    sums: Times,
    counted: usize,
    of: usize,
    layout: Layout,
) -> Option<Vec<Seg>> {
    if counted == 0 || layout.sides().next().is_none() {
        return None;
    }
    let label = total_label(counted, of);
    let texts = sums.sums();
    let mut row = vec![plain("  "), toned(&label, Tone::Bold)];
    // Where the side's cell starts. The first sum has the name's room too,
    // and the label is in it.
    let mut start = ROW_GAPS + layout.lead + layout.shift + cells(SIDE_GAPS[0]);
    let to_cell_end = |row: &[Seg], start: usize| {
        plain(" ".repeat((start + CELL_COL).saturating_sub(width(row))))
    };
    for (nth, side) in layout.sides().enumerate() {
        if nth > 0 {
            row.push(to_cell_end(&row, start));
            row.push(toned(SIDE_GAPS[1], Tone::Dim));
            start = width(&row);
        }
        let space = (start + CELL_SPACE).saturating_sub(width(&row));
        row.extend(to_space(&texts[side], space, Some(Tone::Bold)));
    }
    let speed = speed::total(sums, layout.speed());
    if !speed.is_empty() {
        row.push(to_cell_end(&row, start));
        row.extend(speed);
    }
    Some(row)
}

#[cfg(test)]
mod tests {
    use super::super::super::super::checks::{checked, over};
    use super::super::super::super::mask::Mask;
    use super::super::super::SuiteResult;
    use super::super::super::paint::{fit, paint};
    use super::super::{Shown, ShownDifference};
    use super::*;
    use crate::cli::out::count;
    use postui_core::checks::Timing;
    use postui_core::compare::{DetailLine, Side, Strictness};
    use postui_core::model::Checks;

    fn text(segs: &[Seg]) -> String {
        paint(segs, false)
    }

    fn sent(status: u16, ms: u64) -> SuiteResult {
        SuiteResult {
            request: "main/get-user".into(),
            method: Some(Method::Get),
            url: Some("https://dev/users/42".into()),
            status: Some(status),
            ttfb_ms: Some(10),
            elapsed_ms: Some(ms),
            size: Some(512),
            error: None,
            failure: None,
            checks: Vec::new(),
            error_text: None,
            warnings: Vec::new(),
        }
    }

    /// Nothing came back: `failure` says how, `error` why.
    fn failed(failure: Failure, error: &str) -> SuiteResult {
        SuiteResult {
            status: None,
            ttfb_ms: None,
            elapsed_ms: None,
            size: None,
            error: Some(error.into()),
            failure: Some(failure),
            ..sent(200, 0)
        }
    }

    /// `sides` and a comparison with `lines` under it (`None`: there was
    /// none); it matched when `lines` is empty, and else differs by a field
    /// a line.
    fn result(sides: [SuiteResult; 2], lines: Option<&[&str]>) -> CompareResult {
        let comparison = lines.map(|lines| Shown {
            differences: lines
                .iter()
                .map(|line| ShownDifference {
                    kind: "body",
                    at: None,
                    a: None,
                    b: None,
                    line: line.to_string(),
                })
                .collect(),
            more: 0,
            lines: lines.iter().map(|l| l.to_string()).collect(),
            detail: None,
            summary: if lines.is_empty() { String::new() } else { count(lines.len(), "field") },
        });
        CompareResult {
            request: "main/get-user".into(),
            method: sides[0].method.or(sides[1].method),
            sides,
            comparison,
        }
    }

    fn landed(sides: &CompareResult) -> [Cell; 2] {
        [Cell::Landed(sides.sides[0].clone()), Cell::Landed(sides.sides[1].clone())]
    }

    fn request_at(depth: usize, name: &str) -> Line {
        Line::Request { depth, index: 0, method: Some(Method::Get), name: name.into() }
    }

    /// A `GET` two levels in: its indent and method are 10 columns of a
    /// row's lead.
    fn request(name: &str) -> Line {
        request_at(2, name)
    }

    fn labels() -> [String; 2] {
        ["v1".into(), "v2".into()]
    }

    /// The row of a finished request named `Get user`, in a 10-column name,
    /// with no time column: `none` is the row as it was before #355.
    fn done_row(done: &CompareResult) -> String {
        speed_row(done, Speed::Off)
    }

    /// [`done_row`] with the time column `speed` shows.
    fn speed_row(done: &CompareResult, speed: Speed) -> String {
        let cells = landed(done);
        let now = Instant::now();
        let layout = Layout::whole(20, speed);
        text(&row(&request("Get user"), Some(&cells), Some(done), false, layout, now, 0))
    }

    /// The display column `text`'s `│` stands in.
    fn divider(text: &str) -> usize {
        cells(&text[..text.find('│').unwrap_or_else(|| panic!("no │ in {text:?}"))])
    }

    /// §11: each state of a side's cell, 14 columns in every one.
    #[test]
    fn each_cell_state() {
        let now = Instant::now();
        let cell_text = |c: &Cell| text(&cell(c, now, 2));
        let running = Cell::Running { since: now - Duration::from_millis(2100) };
        let long = Cell::Running { since: now - Duration::from_millis(123_400) };
        let mut unexpected = sent(200, 120);
        unexpected.checks = checked(&[201], &[], 200, "");
        for (c, shown) in [
            (Cell::Waiting, "·             "),
            (running, "⠹      2.1 s  "),
            (Cell::Landed(sent(200, 120)), "✓ 200  120 ms "),
            // #368: times line up on their space, to 100 s.
            (Cell::Landed(sent(200, 4100)), "✓ 200  4.1 s  "),
            (Cell::Landed(sent(200, 12_000)), "✓ 200 12.0 s  "),
            (Cell::Landed(sent(200, 123_400)), "✓ 200 123.4 s "),
            (Cell::Landed(sent(200, 1_200_000)), "✓ 200 1200.0 s"),
            (long, "⠹     123.4 s "),
            (Cell::Landed(unexpected), "✗ 200  120 ms "),
            // #365: how a side with no response ended.
            (Cell::Landed(failed(Failure::Timeout, "timed out")), "! timeout     "),
            (Cell::Landed(failed(Failure::NoResponse, "refused")), "! no response "),
            (Cell::Landed(failed(Failure::Redirect, "too many redirects")), "! redirect    "),
            (Cell::Landed(failed(Failure::NotSent, "unresolved: id")), "! not sent    "),
            (Cell::Skipped, "–             "),
        ] {
            assert_eq!(cell_text(&c), shown);
            assert_eq!(cells(&cell_text(&c)), CELL_COL, "{shown:?}");
        }
    }

    /// Spec §2.7 (T3), as the ordinary view: a failed `max_elapsed_ms`
    /// paints the side's time red; within its limit it stays dim.
    #[test]
    fn a_failed_total_limit_paints_the_cell_time_red() {
        let tone = |max_elapsed_ms: u32| {
            let mut r = sent(200, 120);
            let checks = Checks { max_elapsed_ms: Some(max_elapsed_ms), ..Checks::default() };
            let timing = Timing { ttfb_ms: 40, elapsed_ms: 120 };
            r.checks = over(&checks, 200, timing, "", &Mask::none());
            let segs = cell(&Cell::Landed(r), Instant::now(), 0);
            segs.iter().find(|s| text(std::slice::from_ref(*s)).trim() == "120 ms").unwrap().tone
        };
        assert_eq!(tone(100), Some(Tone::Bad));
        assert_eq!(tone(120), Some(Tone::Dim));
    }

    #[test]
    fn a_row_that_matches() {
        let done = result([sent(200, 120), sent(200, 131)], Some(&[]));
        assert_eq!(
            done_row(&done),
            "    ✓ GET    Get user    ✓ 200  120 ms  │ ✓ 200  131 ms   match"
        );
    }

    /// Task #353 (T4, T5): a row that differs says how much after
    /// `differs`, on every compare run.
    #[test]
    fn a_row_that_differs() {
        let done = result([sent(200, 80), sent(200, 310)], Some(&["body differs at .v"]));
        assert_eq!(
            done_row(&done),
            "    ✗ GET    Get user    ✓ 200   80 ms  │ ✓ 200  310 ms   differs  1 field"
        );
        let mut done = done;
        done.comparison.as_mut().unwrap().summary = "status, 3 headers, 12 fields".into();
        assert_eq!(
            done_row(&done),
            "    ✗ GET    Get user    ✓ 200   80 ms  │ ✓ 200  310 ms   differs  status, 3 headers, 12 fields"
        );
    }

    /// Task #353 (T11): the description is the last thing on the row and
    /// the first to give way on a row too wide, ending in `…`; then the row
    /// is cut at the edge. The name is never shortened there: the layout's
    /// lead alone sets it, so the cells stay where the lead puts them
    /// (#356: with `--details none` or without).
    #[test]
    fn a_row_too_wide_loses_its_description_before_its_end() {
        let done = result([sent(200, 80), sent(200, 310)], Some(&["body differs at .v"]));
        let cells = landed(&done);
        // A lead for a name column of 10 two levels in.
        let lead = 4 + METHOD_COL + 10;
        let fitted = |layout: Layout, cols: usize| {
            let line = request("Get user");
            let mut segs = row(&line, Some(&cells), Some(&done), false, layout, Instant::now(), 0);
            fit(&mut segs, cols);
            text(&segs)
        };
        let full = "    ✗ GET    Get user    ✓ 200   80 ms  │ ✓ 200  310 ms   differs";
        assert_eq!(fitted(whole(lead), 74), format!("{full}  1 field"));
        assert_eq!(fitted(whole(lead), 70), format!("{full}  1…"));
        // Nothing but its gap would be left: the description goes whole.
        assert_eq!(fitted(whole(lead), 67), full);
        assert_eq!(fitted(whole(lead), 65), full);
        assert_eq!(
            fitted(whole(lead), 60),
            "    ✗ GET    Get user    ✓ 200   80 ms  │ ✓ 200  310 ms   di"
        );
        assert_eq!(fitted(whole(lead), 40), "    ✗ GET    Get user    ✓ 200   80 ms  ");
    }

    /// Every column at `lead`, with no time column: a row as before #355.
    fn whole(lead: usize) -> Layout {
        Layout::whole(lead, Speed::Off)
    }

    /// A `--details none` layout at `lead` leaving out the first `hidden` columns
    /// of [`GIVE_WAY`], with no time column.
    fn hiding(lead: usize, hidden: usize) -> Layout {
        timed(lead, hidden, Speed::Off)
    }

    /// [`hiding`] with the time column as `speed` says.
    fn timed(lead: usize, hidden: usize, speed: Speed) -> Layout {
        Layout { lead, shift: 0, speed, hidden }
    }

    /// Task #353 (T11): a layout's `rest` is what `row` draws besides the
    /// lead, through `differs` or `skipped`, the widest a row ends before a
    /// description, for every set of columns left out, at every depth, and
    /// a lead no wider than a row's indent and method leaves it no name. A
    /// row that ends in `match` is narrower.
    #[test]
    fn a_layouts_rest_is_what_a_row_draws() {
        let mut done = result([sent(200, 80), sent(200, 310)], Some(&["body differs at .v"]));
        done.comparison.as_mut().unwrap().summary = String::new();
        let cells = landed(&done);
        let matched = result([sent(200, 80), sent(200, 310)], Some(&[]));
        let skipped = [Cell::Landed(sent(200, 60)), Cell::Skipped];
        let now = Instant::now();
        for hidden in 0..=GIVE_WAY.len() {
            for depth in 0..4 {
                let line = Line::Request {
                    depth,
                    index: 0,
                    method: Some(Method::Get),
                    name: "A name far longer than any column here".into(),
                };
                for speed in Speed::ALL {
                    let wide = |lead| {
                        let layout = timed(lead, hidden, speed);
                        width(&row(&line, Some(&cells), Some(&done), false, layout, now, 0))
                    };
                    // The indent and the method: the lead with no name.
                    let bare = depth * 2 + METHOD_COL;
                    let rest = timed(bare, hidden, speed).rest();
                    let at = format!("{hidden} {depth} {speed:?}");
                    assert_eq!(wide(bare), bare + rest, "{at}");
                    assert_eq!(wide(0), bare + rest, "{at}");
                    assert_eq!(wide(bare + 7), bare + 7 + rest, "{at}");
                    let layout = timed(bare, hidden, speed);
                    let skip = row(&line, Some(&skipped), None, true, layout, now, 0);
                    assert_eq!(width(&skip), bare + rest, "{at}");
                    let ok =
                        row(&line, Some(&landed(&matched)), Some(&matched), false, layout, now, 0);
                    assert!(width(&ok) < bare + rest, "{at}");
                }
            }
        }
        assert_eq!([0, 1, 2, 3].map(|hidden| hiding(0, hidden).rest()), [45, 45, 28, 12]);
        // The time column (#355) is the first to go.
        assert_eq!(
            [0, 1, 2, 3].map(|hidden| timed(0, hidden, Speed::Factor).rest()),
            [59, 45, 28, 12]
        );
    }

    /// Task #353 (T11): the time column (#355) goes first, then side B's
    /// cells, then side A's; `match`/`differs` and the description stay.
    /// The column header keeps both sides' values whatever the rows leave
    /// out (#358), and its note says what they do.
    #[test]
    fn a_row_with_columns_left_out() {
        let done = result([sent(200, 80), sent(200, 310)], Some(&["body differs at .v"]));
        let cells = landed(&done);
        let drawn = |hidden: usize, speed: Speed| {
            let line = request("Get user");
            let layout = timed(20, hidden, speed);
            text(&row(&line, Some(&cells), Some(&done), false, layout, Instant::now(), 0))
        };
        let both_sides = "    ✗ GET    Get user    ✓ 200   80 ms  │ ✓ 200  310 ms ";
        assert_eq!(
            drawn(0, Speed::Factor),
            format!("{both_sides}  3.88× slower  differs  1 field")
        );
        assert_eq!(drawn(1, Speed::Factor), format!("{both_sides}  differs  1 field"));
        assert_eq!(drawn(0, Speed::Off), drawn(1, Speed::Factor));
        assert_eq!(
            drawn(2, Speed::Factor),
            "    ✗ GET    Get user    ✓ 200   80 ms   differs  1 field"
        );
        assert_eq!(drawn(3, Speed::Factor), "    ✗ GET    Get user    differs  1 field");
        let p = plan([Some("v1"), Some("v2")], 3);
        let head = |hidden: usize, speed: Speed| -> Vec<String> {
            columns(&p, timed(20, hidden, speed), 80).iter().map(|line| text(line)).collect()
        };
        // The `│` in the rows' column while they have one (#361).
        let line = head_over("env", "v1", "v2");
        assert_eq!(divider(&line), divider(both_sides));
        assert_eq!(head(0, Speed::Factor), [line.as_str()]);
        assert_eq!(head(1, Speed::Factor), [line.as_str(), "hidden for width: speed"]);
        // At `none` there is no time column to say is hidden.
        assert_eq!(head(1, Speed::Off), [line.as_str()]);
        // No `│` in the rows: the line's own.
        let env = "  env  v1 │ v2";
        assert_eq!(head(2, Speed::Factor), [env, "hidden for width: v2, speed"]);
        assert_eq!(head(2, Speed::Off), [env, "hidden for width: v2"]);
        assert_eq!(head(3, Speed::Off), [env, "hidden for width: v1, v2"]);
        // The note is dim, and shortened before it would wrap.
        let mut note = columns(&p, hiding(20, 3), 80).pop().unwrap();
        assert_eq!(note[0].tone, Some(Tone::Dim));
        fit(&mut note, 20);
        assert_eq!(text(&note), "hidden for width: v…");
    }

    /// Task #353 (T11): `Layout::fit` narrows the lead to what the terminal
    /// leaves; leaves out the time column (#355) only once the names are
    /// down to [`NAME_MIN`] past the floor (#356 round 2), the lead taking
    /// back the room it leaves; then narrows the lead again, never below
    /// the floor; past it leaves out the sides' cells one at a time, the
    /// lead taking back the room each leaves; and past every column it
    /// holds the floor.
    #[test]
    fn a_layout_fits_the_terminal() {
        // Names up to 30 wide, the deepest row's indent and method 12.
        let (lead, floor) = (30, 12);
        let fit = |cols: usize| Layout::fit(cols, lead, floor, Speed::Off);
        assert_eq!(fit(120), hiding(30, 0));
        assert_eq!(fit(75), hiding(30, 0));
        assert_eq!(fit(70), hiding(25, 0));
        assert_eq!(fit(57), hiding(12, 0));
        // One column short of the floor: side B's cells go, and the names
        // get room again. (The time column at `none` goes with no width.)
        assert_eq!(fit(56), hiding(28, 2));
        assert_eq!(fit(40), hiding(12, 2));
        assert_eq!(fit(39), hiding(27, 3));
        assert_eq!(fit(24), hiding(12, 3));
        // Narrower than the floor and `differs`: the floor, cut at the edge.
        assert_eq!(fit(20), hiding(12, 3));
        assert_eq!(fit(0), hiding(12, 3));
        // With the factor column, 14 wide: the names shrink first, to
        // `NAME_MIN` past the floor, then it goes and they have room again.
        let factor = |cols: usize| Layout::fit(cols, lead, floor, Speed::Factor);
        assert_eq!(factor(89), timed(30, 0, Speed::Factor));
        assert_eq!(factor(88), timed(29, 0, Speed::Factor));
        assert_eq!(factor(83), timed(floor + NAME_MIN, 0, Speed::Factor));
        assert_eq!(factor(82), timed(30, 1, Speed::Factor));
        assert_eq!(factor(57), timed(12, 1, Speed::Factor));
        assert_eq!(factor(56), timed(28, 2, Speed::Factor));
        // Names no wider than that: the time column goes before any is cut.
        let short = |cols: usize| Layout::fit(cols, 20, floor, Speed::Factor);
        assert_eq!(short(79), timed(20, 0, Speed::Factor));
        assert_eq!(short(78), timed(20, 1, Speed::Factor));
        for speed in Speed::ALL {
            for cols in 0..140 {
                let layout = Layout::fit(cols, lead, floor, speed);
                assert!((floor..=lead).contains(&layout.lead), "{cols}");
                // Through `differs` it fits whenever anything does.
                if cols >= floor + timed(0, GIVE_WAY.len(), speed).rest() {
                    assert!(layout.lead + layout.rest() <= cols, "{cols}");
                }
                // The names are shortened past `NAME_MIN` only once the
                // time column is gone, and it goes only then.
                if layout.lead < floor + NAME_MIN {
                    assert!(!layout.shows(Column::Time) || speed == Speed::Off, "{cols}");
                }
                if speed != Speed::Off && !layout.shows(Column::Time) {
                    assert!(cols < floor + NAME_MIN + timed(0, 0, speed).rest(), "{cols}");
                }
                // No side left out that the floor had room for.
                if layout.hidden > BEFORE_NAMES {
                    let before = timed(0, layout.hidden - 1, speed);
                    assert!(cols < floor + before.rest(), "{cols}");
                }
            }
        }
    }

    /// §7: both sides failing their checks alike still match, and fail.
    #[test]
    fn a_row_both_failed_but_matching() {
        let mut a = sent(404, 35);
        a.checks = checked(&[200], &[], 404, "");
        let mut b = sent(404, 40);
        b.checks = checked(&[200], &[], 404, "");
        let done = result([a, b], Some(&[]));
        assert_eq!(
            done_row(&done),
            "    ✗ GET    Get user    ✗ 404   35 ms  │ ✗ 404   40 ms   match"
        );
    }

    /// A side with no response: no comparison, so neither `match` nor
    /// `differs`.
    #[test]
    fn a_row_with_a_side_with_no_response() {
        let refused = failed(Failure::NoResponse, "connection refused");
        let done = result([sent(200, 90), refused], None);
        assert_eq!(done_row(&done), "    ✗ GET    Get user    ✓ 200   90 ms  │ ! no response ");
    }

    #[test]
    fn a_running_row_and_a_waiting_one() {
        let now = Instant::now();
        let cells = [
            Cell::Landed(sent(200, 200)),
            Cell::Running { since: now - Duration::from_millis(2100) },
        ];
        let both = Layout::whole(16, Speed::Both);
        let r = row(&request("Update"), Some(&cells), None, false, both, now, 2);
        assert_eq!(text(&r), "    ⠹ GET    Update  ✓ 200  200 ms  │ ⠹      2.1 s  ");
        assert_eq!(r[1].tone, Some(Tone::Spin));
        let waiting = [Cell::Waiting, Cell::Waiting];
        let r = row(&request("Search"), Some(&waiting), None, false, both, now, 2);
        assert_eq!(text(&r), "    · GET    Search  ·              │ ·             ");
        assert!(r[..6].iter().all(|s| s.tone == Some(Tone::Dim)));
        // One side landed, the other not started: the row has started.
        let cells = [Cell::Landed(sent(200, 60)), Cell::Waiting];
        let r = row(&request("Search"), Some(&cells), None, false, both, now, 2);
        assert_eq!(text(&r), "    ⠹ GET    Search  ✓ 200   60 ms  │ ·             ");
    }

    /// A file that can't be read is one `!` row with its error, as the
    /// ordinary view's; the rest of the message goes under it.
    #[test]
    fn a_broken_file_is_one_row() {
        let mut broken = failed(Failure::NotSent, "main/x.toml: TOML parse error\nat line 1");
        broken.method = None;
        let done = result([broken.clone(), broken], None);
        let cells = landed(&done);
        let line = Line::Request { depth: 1, index: 0, method: None, name: "x".into() };
        let both = Layout::whole(9, Speed::Both);
        let r = row(&line, Some(&cells), Some(&done), false, both, Instant::now(), 0);
        assert_eq!(text(&r), "  !        x  main/x.toml: TOML parse error");
        // Too wide, the message gives way before the name, as the
        // ordinary view's does.
        let mut narrow = r.clone();
        fit(&mut narrow, 30);
        assert_eq!(text(&narrow), "  !        x  main/x.toml: TO…");
        let under = |cut| -> Vec<String> {
            under(&done, &labels(), 1, cut).iter().map(|s| text(s)).collect()
        };
        assert_eq!(under(false), ["      at line 1"]);
        // A row cut to the width (#356): the whole message goes under it.
        assert_eq!(under(true), ["      main/x.toml: TOML parse error", "      at line 1"]);
    }

    /// §11: on a cancel an unfinished row is skipped, what landed on a side
    /// still showing.
    #[test]
    fn a_skipped_row() {
        let cells = [Cell::Landed(sent(200, 60)), Cell::Skipped];
        let skipped = |speed| {
            let layout = Layout::whole(16, speed);
            text(&row(&request("Search"), Some(&cells), None, true, layout, Instant::now(), 0))
        };
        assert_eq!(
            skipped(Speed::Off),
            "    – GET    Search  ✓ 200   60 ms  │ –               skipped"
        );
        // #355: the time column is blank, so `skipped` stays where `match`
        // is.
        assert_eq!(
            skipped(Speed::Factor),
            "    – GET    Search  ✓ 200   60 ms  │ –                             skipped"
        );
    }

    /// #355: the time column after side B's cell, before `match`, for each
    /// option; `none` is the row as it was.
    #[test]
    fn the_time_column_for_each_option() {
        let done = result([sent(200, 122), sent(200, 353)], Some(&[]));
        let rows = Speed::ALL.map(|speed| speed_row(&done, speed));
        assert_eq!(
            rows,
            [
                "    ✓ GET    Get user    ✓ 200  122 ms  │ ✓ 200  353 ms   2.89× slower  match",
                "    ✓ GET    Get user    ✓ 200  122 ms  │ ✓ 200  353 ms    +231 ms  match",
                "    ✓ GET    Get user    ✓ 200  122 ms  │ ✓ 200  353 ms   2.89× slower   +231 ms  \
                 match",
                "    ✓ GET    Get user    ✓ 200  122 ms  │ ✓ 200  353 ms   match",
            ]
        );
        let equal = result([sent(200, 41), sent(200, 41)], Some(&[]));
        assert_eq!(
            speed_row(&equal, Speed::Both),
            "    ✓ GET    Get user    ✓ 200   41 ms  │ ✓ 200   41 ms   equal             0 ms  match"
        );
        let faster = result([sent(200, 1442), sent(200, 191)], Some(&["body differs at .v"]));
        assert_eq!(
            speed_row(&faster, Speed::Both),
            "    ✗ GET    Get user    ✓ 200  1.4 s   │ ✓ 200  191 ms   7.55× faster   -1.3 s   differs  \
             1 field"
        );
    }

    /// #355, R8: a row where a side failed its checks gets a blank column of
    /// its width, so `match` and `differs` stay in their column; a row with
    /// a side with no response has nothing after the cells and no column.
    #[test]
    fn a_row_not_compared_keeps_the_column_blank() {
        let mut a = sent(404, 35);
        a.checks = checked(&[200], &[], 404, "");
        let mut b = sent(404, 40);
        b.checks = checked(&[200], &[], 404, "");
        let missing = result([a, b], Some(&[]));
        let compared = result([sent(200, 35), sent(200, 40)], Some(&[]));
        for speed in Speed::ALL {
            let (blank, shown) = (speed_row(&missing, speed), speed_row(&compared, speed));
            let at = |row: &str| cells(&row[..row.find("match").unwrap()]);
            assert_eq!(at(&blank), at(&shown), "{speed:?}");
            assert_eq!(cells(&blank), cells(&shown), "{speed:?}");
        }
        assert_eq!(
            speed_row(&missing, Speed::Factor),
            "    ✗ GET    Get user    ✗ 404   35 ms  │ ✗ 404   40 ms                 match"
        );
        let timed_out = result([sent(200, 90), failed(Failure::Timeout, "timed out")], None);
        assert_eq!(
            speed_row(&timed_out, Speed::Both),
            "    ✗ GET    Get user    ✓ 200   90 ms  │ ! timeout     "
        );
    }

    /// #355: on a terminal too narrow for a row with the time column, the
    /// column is left out, whole, before the name or the verdict gives
    /// way.
    #[test]
    fn a_narrow_terminal_leaves_out_the_time_column() {
        let done = result([sent(200, 122), sent(200, 353)], Some(&["body differs at .v"]));
        let cells = landed(&done);
        let line = request("A long request name");
        let layout = Layout::fit(80, 30, 10, Speed::Both);
        assert_eq!(layout, timed(30, 1, Speed::Both));
        let mut r = row(&line, Some(&cells), Some(&done), false, layout, Instant::now(), 0);
        fit(&mut r, 80);
        // The description is cut before the name (task #353).
        assert_eq!(
            text(&r),
            "    ✗ GET    A long request name   ✓ 200  122 ms  │ ✓ 200  353 ms   differs  1…"
        );
    }

    /// What a finished `x` row draws between side B's cell and `match` or
    /// `differs`, with its colours.
    fn painted_column(done: &CompareResult, speed: Speed) -> String {
        let layout = Layout::whole(11, speed);
        let r =
            row(&request("x"), Some(&landed(done)), Some(done), false, layout, Instant::now(), 0);
        let painted = paint(&r, true);
        // Side B's time is the last thing before the column with an escape
        // code; its cell ends in one space.
        let (_, after) = painted.split_once(" │ ").unwrap();
        let start = after.find(" ms\x1b[0m ").unwrap() + " ms\x1b[0m ".len();
        let end = after.find("  \x1b[32mmatch").or(after.find("  \x1b[31mdiffers")).unwrap();
        after[start..end].to_string()
    }

    /// R13 (#362, you: "the number can be green and red for faster and
    /// slower"): the factor's number and the difference are bold, green
    /// when side B is faster and red when it is slower, whether the row
    /// matches or not; the word is dim. `equal`, and a row not compared,
    /// have no colour.
    #[test]
    fn the_time_columns_numbers_are_green_faster_and_red_slower() {
        for lines in [&[][..], &["body differs at .v"][..]] {
            let column = |a, b, speed| {
                painted_column(&result([sent(200, a), sent(200, b)], Some(lines)), speed)
            };
            assert_eq!(
                column(122, 353, Speed::Both),
                "  \x1b[1;31m2.89×\x1b[0m\x1b[90m slower\x1b[0m   \x1b[1;31m+231 ms\x1b[0m"
            );
            assert_eq!(
                column(642, 191, Speed::Both),
                "  \x1b[1;32m3.36×\x1b[0m\x1b[90m faster\x1b[0m   \x1b[1;32m-451 ms\x1b[0m"
            );
            assert_eq!(column(122, 353, Speed::Diff), "   \x1b[1;31m+231 ms\x1b[0m");
            assert_eq!(column(41, 41, Speed::Both), "  equal             0 ms");
            assert_eq!(column(122, 353, Speed::Off), "");
        }
        let mut failed = sent(404, 35);
        failed.checks = checked(&[200], &[], 404, "");
        let blank = result([failed, sent(200, 90)], Some(&["status differs"]));
        assert_eq!(painted_column(&blank, Speed::Both), " ".repeat(24));
    }

    /// #362: a row cut anywhere in the time column closes every escape code
    /// it opens, and shows what the same row cut without colour does.
    #[test]
    fn a_cut_time_column_closes_its_colours() {
        let done = result([sent(200, 122), sent(200, 353)], Some(&[]));
        let cells = landed(&done);
        let both = Layout::whole(11, Speed::Both);
        let full = row(&request("x"), Some(&cells), Some(&done), false, both, Instant::now(), 0);
        for cols in 0..=width(&full) {
            let mut cut = full.clone();
            fit(&mut cut, cols);
            let mut shown = String::new();
            let painted = paint(&cut, true);
            let mut rest = painted.as_str();
            while let Some((before, code)) = rest.split_once("\x1b[") {
                shown.push_str(before);
                let (_, styled) = code.split_once('m').unwrap();
                let (styled, after) = styled.split_once("\x1b[0m").unwrap();
                assert!(!styled.is_empty() && !styled.contains('\x1b'), "{cols}: {painted:?}");
                shown.push_str(styled);
                rest = after;
            }
            shown.push_str(rest);
            assert_eq!(shown, text(&cut), "{cols}");
            assert_eq!(crate::ui::cells(&shown), cols, "{cols}");
        }
    }

    /// §11: under a final row, each side's send error and failed checks,
    /// labelled, then what differs.
    #[test]
    fn under_a_row_errors_then_checks_then_differences() {
        let mut a = sent(200, 10);
        a.checks = checked(&[201], &[], 200, "");
        let done = result(
            [a, failed(Failure::NoResponse, "connection refused")],
            Some(&["status differs: 200 vs 201", "body differs at .v"]),
        );
        for cut in [false, true] {
            let lines: Vec<String> =
                under(&done, &labels(), 2, cut).iter().map(|s| text(s)).collect();
            assert_eq!(
                lines,
                [
                    "        v1: check failed: status 200, expected 201",
                    "        v2: connection refused",
                    "        status differs: 200 vs 201",
                    "        body differs at .v",
                ],
                "{cut}"
            );
        }
    }

    /// #370: a list's lines under a row, in place of the summary's: a place
    /// bold, the side labels dim and padded alike, a value as it is, what
    /// was left out dim; and a diff's red and green. A failed check stays
    /// red, above them.
    #[test]
    fn details_under_a_row_are_toned_by_what_each_line_is() {
        let mut a = sent(200, 10);
        a.checks = checked(&[201], &[], 200, "");
        let mut done = result([a, sent(200, 10)], Some(&["body differs at .v"]));
        let line = |kind, text: &str| DetailLine { kind, text: text.into() };
        done.comparison.as_mut().unwrap().detail = Some(vec![
            line(LineKind::Head, ".v"),
            line(LineKind::Side(Side::A), "1"),
            line(LineKind::Side(Side::B), "2"),
            line(LineKind::Note, "@@ .a @@"),
            line(LineKind::Same, "  {"),
            line(LineKind::Removed, "- 1"),
            line(LineKind::Added, "+ 2"),
            line(LineKind::Note, "… 3 more lines"),
        ]);
        let labels = ["v1".to_string(), "prod".to_string()];
        let lines: Vec<String> =
            under(&done, &labels, 1, false).iter().map(|s| paint(s, true)).collect();
        assert_eq!(
            lines,
            [
                "\x1b[90m      \x1b[0m\x1b[31mv1: check failed: status 200, expected 201\x1b[0m",
                "\x1b[90m      \x1b[0m\x1b[1m.v\x1b[0m",
                "\x1b[90m        v1    \x1b[0m1",
                "\x1b[90m        prod  \x1b[0m2",
                "\x1b[90m      \x1b[0m\x1b[90m@@ .a @@\x1b[0m",
                "\x1b[90m      \x1b[0m  {",
                "\x1b[90m      \x1b[0m\x1b[31m- 1\x1b[0m",
                "\x1b[90m      \x1b[0m\x1b[32m+ 2\x1b[0m",
                "\x1b[90m      \x1b[0m\x1b[90m… 3 more lines\x1b[0m",
            ]
        );
    }

    /// A plan whose sides use `envs`, one environment when the two names
    /// are one, labelled as a run labels them (§5): by the environments'
    /// names when both have one and they differ, else `A` and `B`.
    fn plan(envs: [Option<&str>; 2], jobs: usize) -> ComparePlan {
        let one_env = envs[0] == envs[1];
        let labels = match envs {
            [Some(a), Some(b)] if !one_env => [a.to_string(), b.to_string()],
            _ => ["A".to_string(), "B".to_string()],
        };
        ComparePlan {
            labels,
            envs: envs.map(|e| e.map(str::to_string)),
            one_env,
            space: None,
            named: false,
            strictness: Strictness::Exact,
            speed: Speed::Factor,
            jobs,
            differing: Vec::new(),
            one_side_vars: Vec::new(),
            changed: Vec::new(),
            lines: Vec::new(),
            total: 40,
            details: Details::Summary,
        }
    }

    /// §11: the line has both sides in full, the column header or not
    /// (#354): the two environments, each pick that differs with both
    /// options, each one-side variable by name.
    #[test]
    fn the_header() {
        assert_eq!(
            text(&header(&plan([Some("v1"), Some("v2")], 3))),
            "postui suite  env v1 ↔ v2  space all  compare exact · 40 requests · 3 at a time each side"
        );
        assert_eq!(
            text(&header(&plan([None, Some("v2")], 3))),
            "postui suite  env (none) ↔ v2  space all  compare exact · 40 requests · 3 at a time \
             each side"
        );
        assert_eq!(
            text(&header(&plan([Some("dev"), Some("dev")], 3))),
            "postui suite  env dev  space all  compare exact · 40 requests · 3 at a time each side"
        );
        let mut p = plan([Some("dev"), Some("dev")], 1);
        p.strictness = Strictness::Shape;
        p.space = Some("main".into());
        assert_eq!(
            text(&header(&p)),
            "postui suite  env dev  space main  compare shape · 40 requests · one at a time each side"
        );
        // Requests named on the command line (#366).
        let mut p = plan([Some("v1"), Some("v2")], 1);
        (p.named, p.total) = (true, 2);
        assert_eq!(
            text(&header(&p)),
            "postui suite  env v1 ↔ v2  compare exact · 2 named requests · one at a time each side"
        );
        let mut p = plan([Some("v1"), Some("v2")], 3);
        p.differing = vec![("region".into(), Some("east".into()), Some("west".into()))];
        p.one_side_vars = vec![("model".into(), [true, false])];
        p.changed = vec![("customer".into(), "globex".into())];
        assert_eq!(
            text(&header(&p)),
            "postui suite  env v1 ↔ v2  space all  region east ↔ west  var model  customer globex  \
             compare exact · 40 requests · 3 at a time each side"
        );
    }

    /// The column header's lines as text, on a terminal `cols` wide, over
    /// rows with both sides' cells, their `│` in column 40.
    fn column_lines_at(plan: &ComparePlan, cols: usize) -> Vec<String> {
        columns(plan, whole(20), cols).iter().map(|line| text(line)).collect()
    }

    /// [`column_lines_at`] over rows without side B's cells, which have no
    /// `│`: the lines around their own, without the note.
    fn own_lines_at(plan: &ComparePlan, cols: usize) -> Vec<String> {
        let mut lines = columns(plan, hiding(20, 2), cols);
        lines.pop();
        lines.iter().map(|line| text(line)).collect()
    }

    /// A line of [`column_lines`]: the name from column 2, side A's value
    /// ending a space before the `│` in 40, side B's starting a space
    /// after.
    fn head_over(name: &str, a: &str, b: &str) -> String {
        format!("  {name}{a:>0$} │ {b}", 37 - cells(name))
    }

    /// [`column_lines_at`] on a terminal wide enough for every line.
    fn column_lines(plan: &ComparePlan) -> Vec<String> {
        column_lines_at(plan, 200)
    }

    /// #354: two environments are one line, a name each side of the `│`.
    #[test]
    fn the_column_header_names_two_environments() {
        let lines = column_lines(&plan([Some("v1"), Some("v2")], 3));
        assert_eq!(lines, ["  env                                v1 │ v2"]);
    }

    /// #361 (you: "clearly the | in the header should be aligned with the |
    /// in the table"; "before you align then, the | has to be lined up"; "the
    /// left column should be right aligned and the right column should be
    /// left aligned"; the names "to the left", "like a label column"): on every terminal the `│` of
    /// each column header line is in the display column of the rows' `│`,
    /// for short values, long ones, wide characters and long names,
    /// whatever the rows' names and depth, with side A's value ending a
    /// space before it, side B's starting a space after, and the name
    /// starting in column 2. Side A's value
    /// and the name are whole while they fit left of the `│`, and side B's
    /// while it fits the terminal. Over rows without a `│` the lines have
    /// their own, whatever the rows' lead.
    #[test]
    fn the_column_headers_bar_is_the_rows_bar() {
        let mut short = plan([Some("v1"), Some("v2")], 3);
        short.differing = vec![("region".into(), Some("east".into()), Some("west".into()))];
        let mut long = plan([Some("staging-eu-west-blue"), Some("staging-eu-west-green")], 3);
        long.differing = short.differing.clone();
        let mut wide = plan([Some("日本語の環境テスト"), Some("環境")], 3);
        wide.differing = vec![("セレクタ".into(), Some("a\tb".into()), Some("東".into()))];
        let mut longest = plan([Some("v1"), Some("v2")], 3);
        longest.envs = ["a", "b"].map(|side| Some(side.repeat(70)));
        longest.labels = ["a", "b"].map(|side| side.repeat(70));
        longest.differing =
            vec![("a-selector-with-a-long-name".into(), Some("x".into()), Some("y".into()))];
        let done = result([sent(200, 80), sent(200, 310)], Some(&[]));
        let landed = landed(&done);
        let mut barred = 0;
        for (nth, p) in [short, long, wide, longest].iter().enumerate() {
            for line in [request_at(0, "x"), request("Get user"), request("日本語の要求の名前です")]
            {
                let list = [line.clone()];
                for speed in Speed::ALL {
                    for cols in 0..160 {
                        let at = format!("{nth} {line:?} {speed:?} {cols}");
                        let layout = Layout::fit(cols, lead(&list), floor(&list), speed).shifted(
                            &heads(p),
                            cols,
                            Details::Summary,
                        );
                        let mut drawn = row(
                            &line,
                            Some(&landed),
                            Some(&done),
                            false,
                            layout,
                            Instant::now(),
                            0,
                        );
                        fit(&mut drawn, cols);
                        let drawn = text(&drawn);
                        let head = columns(p, layout, cols);
                        let lines: Vec<String> = head.iter().take(2).map(|l| text(l)).collect();
                        if !drawn.contains('│') {
                            let own = columns(p, hiding(0, 3), cols);
                            assert_eq!(lines, [text(&own[0]), text(&own[1])], "{at}");
                            continue;
                        }
                        barred += 1;
                        for (line, (name, [a, b])) in lines.iter().zip(&heads(p)) {
                            let left = 2 + cells(name) + 2 + cells(&printable(a)) + 1;
                            assert_eq!(divider(line), divider(&drawn), "{at}: {line:?}");
                            assert!(cells(line) <= cols, "{at}: {line:?}");
                            let (before, after) = line.split_once(" │ ").unwrap();
                            assert_eq!(before.trim_end(), before, "{at}: {line:?}");
                            assert_eq!(after.trim(), after, "{at}: {line:?}");
                            let indent = before.len() - before.trim_start().len();
                            assert_eq!(indent, 2, "{at}: {line:?}");
                            // Cut only where it has to be.
                            if left <= divider(&drawn) {
                                assert!(before.trim_start().starts_with(name), "{at}: {line:?}");
                                assert!(
                                    before.ends_with(&format!("  {}", printable(a))),
                                    "{at}: {line:?}"
                                );
                            }
                            if divider(&drawn) + 2 + cells(b) <= cols {
                                assert_eq!(after, b, "{at}: {line:?}");
                            }
                        }
                    }
                }
            }
        }
        assert!(barred > 1000, "{barred}");
    }

    /// #354: one environment on both sides: the sides are `A` and `B`, then
    /// a line for each pick that differs and each one-side variable, which
    /// shows the sides given it and never its value.
    #[test]
    fn the_column_header_lists_what_differs() {
        let mut p = plan([Some("dev"), Some("dev")], 3);
        p.differing = vec![
            ("region".into(), Some("east".into()), Some("west".into())),
            ("tier".into(), None, Some("gold".into())),
        ];
        p.one_side_vars = vec![("model".into(), [true, false]), ("token".into(), [true, true])];
        // A pick both sides share is the header line's, not a column's.
        p.changed = vec![("customer".into(), "globex".into())];
        // The names and side B's values left-aligned, side A's
        // right-aligned: the `│` in one column on every line.
        assert_eq!(
            own_lines_at(&p, 200),
            [
                "  side            A │ B",
                "  region       east │ west",
                "  tier       (none) │ gold",
                "  var model     set │ –",
                "  var token     set │ set",
            ]
        );
        // The same around the rows' `│`.
        assert_eq!(
            column_lines(&p),
            [
                head_over("side", "A", "B"),
                head_over("region", "east", "west"),
                head_over("tier", "(none)", "gold"),
                head_over("var model", "set", "–"),
                head_over("var token", "set", "set"),
            ]
        );
        // Two environments: their line is the sides', and the rest follow.
        let mut p = plan([Some("v1"), Some("v2")], 3);
        p.differing = vec![("region".into(), Some("east".into()), Some("west".into()))];
        p.one_side_vars = vec![("model".into(), [false, true])];
        assert_eq!(
            column_lines(&p),
            [
                head_over("env", "v1", "v2"),
                head_over("region", "east", "west"),
                head_over("var model", "–", "set"),
            ]
        );
    }

    /// A side without an environment: the labels are `A` and `B` (§5), and
    /// an `env` line says what each side has.
    #[test]
    fn the_column_header_with_an_environment_on_one_side() {
        assert_eq!(
            column_lines(&plan([None, Some("v2")], 1)),
            [head_over("side", "A", "B"), head_over("env", "(none)", "v2")]
        );
    }

    /// #354: two environments that show one name are two sides all the
    /// same: the header line has both, and the column header has one
    /// under each side.
    #[test]
    fn two_environments_with_one_name_are_not_one() {
        let mut p = plan([Some("Prod"), Some("Prod")], 3);
        p.one_env = false;
        p.labels = ["Prod".into(), "Prod".into()];
        assert_eq!(
            text(&header(&p)),
            "postui suite  env Prod ↔ Prod  space all  compare exact · 40 requests · 3 at a time \
             each side"
        );
        assert_eq!(column_lines(&p), [head_over("env", "Prod", "Prod")]);
    }

    /// #354: the column header has five lines at most. With more to list,
    /// the fifth says how many it leaves out; the header line has them all.
    #[test]
    fn the_column_header_has_at_most_five_lines() {
        let pick = |n: usize| (format!("sel-{n}"), Some("a".to_string()), Some("b".to_string()));
        let mut p = plan([Some("v1"), Some("v2")], 3);
        // The environments and four picks: five lines, all listed.
        p.differing = (1..=4).map(pick).collect();
        assert_eq!(
            column_lines(&p),
            [
                head_over("env", "v1", "v2"),
                head_over("sel-1", "a", "b"),
                head_over("sel-2", "a", "b"),
                head_over("sel-3", "a", "b"),
                head_over("sel-4", "a", "b"),
            ]
        );
        // One more: the first four, and the two they leave out counted.
        p.one_side_vars = vec![("model".into(), [true, false])];
        let lines = column_lines(&p);
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[3], head_over("sel-3", "a", "b"));
        // Where the names start.
        assert_eq!(lines[4], "  … 2 more");
        let head = text(&header(&p));
        for said in ["sel-4 a ↔ b", "var model"] {
            assert!(head.contains(said), "{said}: {head}");
        }
        p.differing[0].0 = "a-longer-selector".into();
        assert_eq!(own_lines_at(&p, 200)[4], "  … 2 more");
        // Many more: still five.
        p.differing = (1..=20).map(pick).collect();
        let lines = column_lines(&p);
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[4], "  … 18 more");
        // The count line is dim, as the names are.
        assert_eq!(columns(&p, whole(20), 200)[4][0].tone, Some(Tone::Dim));
    }

    /// #354: a run with no request has no row for a header to stand over,
    /// and no column header.
    #[test]
    fn a_run_with_no_request_has_no_column_header() {
        let mut p = plan([Some("dev"), Some("dev")], 3);
        p.total = 0;
        p.differing = vec![("region".into(), Some("east".into()), Some("west".into()))];
        assert_eq!(column_lines(&p), Vec::<String>::new());
    }

    /// The side labels are bold, the names and the divider dim, the other
    /// values plain.
    #[test]
    fn the_column_header_tones() {
        let mut p = plan([Some("v1"), Some("v2")], 3);
        p.differing = vec![("region".into(), Some("east".into()), Some("west".into()))];
        let lines = columns(&p, whole(20), 80);
        let tones = |line: &[Seg]| line.iter().map(|s| s.tone).collect::<Vec<_>>();
        let (dim, bold) = (Some(Tone::Dim), Some(Tone::Bold));
        assert_eq!(tones(&lines[0]), [dim, None, bold, dim, bold]);
        assert_eq!(tones(&lines[1]), [dim, None, None, dim, None]);
    }

    /// #358 (you: "the problem was the left side was not showing enough
    /// characters. this is on a line all of its own, why are we looking at
    /// the table columns widths at all?"): no value is cut to its cell. Over
    /// rows with no `│`, every name and value is shown in full while the
    /// lines fit the terminal, side A's and side B's alike.
    /// Only when they don't is anything cut, a value in its middle (#361),
    /// and then each side keeps about half of the room, so two values that
    /// start alike still read apart. Was: each value cut to its cell's 14 columns (#354,
    /// side A; H7, side B).
    #[test]
    fn the_column_header_shows_its_values_in_full() {
        let blue_green = plan([Some("staging-eu-west-blue"), Some("staging-eu-west-green")], 3);
        let own_lines = |p: &ComparePlan| own_lines_at(p, 200);
        assert_eq!(own_lines(&blue_green), ["  env  staging-eu-west-blue │ staging-eu-west-green"]);
        // 51 columns are the whole line.
        assert_eq!(own_lines_at(&blue_green, 51), own_lines(&blue_green));
        assert_eq!(
            own_lines_at(&blue_green, 50),
            ["  env  staging-eu-west-blue │ staging-eu…est-green"]
        );
        // Both too long: each side gets half of what is left.
        assert_eq!(
            own_lines_at(&blue_green, 46),
            ["  env  staging-e…est-blue │ staging-e…st-green"]
        );
        // A short side keeps its value; the long one has the rest.
        let long = plan([Some("v1"), Some("a-very-long-environment-name-for-side-b")], 3);
        assert_eq!(own_lines_at(&long, 32), ["  env  v1 │ a-very-lon…or-side-b"]);

        let mut p = blue_green;
        p.differing = vec![(
            "a-selector-with-a-long-name".into(),
            Some("fourteen-wide!".into()),
            Some("an-option-with-a-long-name".into()),
        )];
        assert_eq!(
            own_lines(&p),
            [
                format!("  env{}  staging-eu-west-blue │ staging-eu-west-green", " ".repeat(24)),
                "  a-selector-with-a-long-name        fourteen-wide! │ an-option-with-a-long-name"
                    .into(),
            ]
        );
        // Too narrow for that: a line's name gives way to its own value.
        assert_eq!(
            own_lines_at(&p, 62),
            [
                "  env               staging-eu-west-blue │ staging-e…est-green",
                "  a-selector-with-a-lon…  fourteen-wide! │ an-option…long-name",
            ]
        );
        // At every width each line keeps to it, cut to the edge only when
        // even the gaps don't fit, and the `│` is in one column.
        for cols in 0..100 {
            let mut lines = columns(&p, hiding(20, 2), cols);
            lines.pop();
            assert_eq!(divider(&text(&lines[0])), divider(&text(&lines[1])), "{cols}");
            for mut line in lines {
                if cols >= 7 {
                    assert!(width(&line) <= cols, "{cols}: {:?}", text(&line));
                }
                fit(&mut line, cols);
                assert!(width(&line) <= cols, "{cols}: {:?}", text(&line));
            }
        }
    }

    /// #361: how the room left of the rows' `│` is shared, on each line by
    /// itself. Only when a line's own name and value don't both fit is one
    /// cut: the name first, down to a third of the room, then the value.
    /// Side B's value is cut at the terminal's edge alone.
    #[test]
    fn the_column_header_shares_the_room_left_of_the_bar() {
        let long_name = "a-selector-with-a-long-name";
        let blue = "staging-eu-west-blue";
        let with = |env: &str, name: &str, pick: &str| {
            let mut p = plan([Some(env), Some("staging-eu-west-green")], 3);
            p.differing = vec![(name.into(), Some(pick.into()), Some("west".into()))];
            column_lines_at(&p, 58)
        };
        // Side B's value has the 16 columns from the `│` to the edge.
        let env = |a: &str| head_over("env", a, "staging-…t-green");
        assert_eq!(with(blue, "region", "east"), [env(blue), head_over("region", "east", "west")]);
        // A long name on one line and a long value on another: each line
        // has the room for its own.
        assert_eq!(
            with(blue, long_name, "east"),
            [env(blue), head_over(long_name, "east", "west")]
        );
        // Both long on one line: the value in full, the name cut.
        assert_eq!(
            with(blue, long_name, blue),
            [env(blue), head_over("a-selector-wit…", blue, "west")]
        );
        // A value with no room for it: the name keeps a third, or all of a
        // shorter one.
        let long = "x".repeat(50);
        let cut = |start: usize, end: usize| format!("{}…{}", "x".repeat(start), "x".repeat(end));
        assert_eq!(
            with(&long, long_name, &long),
            [env(&cut(16, 15)), head_over("a-selector…", &cut(12, 11), "west")]
        );
    }

    /// [`shifted_at`]'s side A value, 28 columns.
    const BLUE: &str = "customer-portal-staging-blue";

    /// The layout of a list of `line` on a terminal `cols` wide, under the
    /// column header of environments `a` and `b`, with `--details none` or without,
    /// before the shift and after it.
    fn shifted_at(
        line: &Line,
        [a, b]: [&str; 2],
        speed: Speed,
        cols: usize,
        details: Details,
    ) -> [Layout; 2] {
        let list = [line.clone()];
        let before = Layout::fit(cols, lead(&list), floor(&list), speed);
        let after = before.shifted(&heads(&plan([Some(a), Some(b)], 3)), cols, details);
        [before, after]
    }

    /// #361 (you: "maybe we could move the center line over just a bit too
    /// if there is room"): the `│` moves right by what side A's value needs,
    /// at most ten columns and only into spare width; not at all when the
    /// value fits, or over rows with no `│`.
    #[test]
    fn a_long_side_a_value_moves_the_bar_into_spare_width() {
        let line = request_at(1, "req-00");
        let green = "customer-portal-staging-green";
        let shift = |a: &str, cols: usize, details: Details| {
            shifted_at(&line, [a, green], Speed::Factor, cols, details)[1].shift
        };
        for details in [Details::Summary, Details::None] {
            // The rows' `│` is in column 34: room for 26 beside `env`.
            assert_eq!(shift(&"x".repeat(26), 200, details), 0);
            assert_eq!(shift(&"x".repeat(27), 200, details), 1);
            assert_eq!(shift(BLUE, 200, details), 2);
            assert_eq!(shift(&"x".repeat(36), 200, details), 10);
            assert_eq!(shift(&"x".repeat(37), 200, details), 10);
        }
        // The rows take 73 columns through `differs`; what is past them is
        // spare. Narrower, the time column is left out and they take 59,
        // and side B's value reaches to 65. At 50 the rows have no `│`.
        for (cols, moved) in
            [(50, 0), (65, 0), (66, 1), (67, 2), (72, 2), (73, 0), (74, 1), (75, 2), (90, 2)]
        {
            assert_eq!(shift(BLUE, cols, Details::Summary), moved, "{cols}");
        }
        assert_eq!(shift(&"x".repeat(40), 79, Details::Summary), 6);
        // With `--details none` the description after `differs` keeps its room, 31
        // columns more.
        for (cols, moved) in [(50, 0), (72, 0), (90, 0), (104, 0), (105, 1), (106, 2), (107, 2)] {
            assert_eq!(shift(BLUE, cols, Details::None), moved, "{cols}");
        }
        assert_eq!(shift(&"x".repeat(40), 110, Details::None), 6);
        // `both` has a wider time column, so less to spare.
        let both =
            |cols| shifted_at(&line, [BLUE, "v2"], Speed::Both, cols, Details::None)[1].shift;
        assert_eq!([both(106), both(150)], [0, 2]);
        // Side B's value keeps its room: here it needs 101 columns from the
        // `│` on, more than the rows do.
        let long = "y".repeat(99);
        for details in [Details::Summary, Details::None] {
            let long_b =
                |cols| shifted_at(&line, [BLUE, &long], Speed::Off, cols, details)[1].shift;
            assert_eq!([135, 136, 137, 200].map(long_b), [0, 1, 2, 2]);
        }
        // A line past the cap is not shown and has no say.
        let mut p = plan([Some("v1"), Some("v2")], 3);
        p.differing =
            (0..5).map(|n| (format!("sel-{n}"), Some("a".into()), Some("b".into()))).collect();
        p.differing[4].1 = Some("x".repeat(40));
        assert_eq!(
            Layout::whole(14, Speed::Off).shifted(&heads(&p), 200, Details::Summary).shift,
            0
        );
        // A run with no request has no column header.
        assert_eq!(Layout::whole(14, Speed::Off).shifted(&[], 200, Details::Summary).shift, 0);
    }

    /// #361: at every width the shift hides no column and shortens no
    /// name, a row it moved fits the terminal through `differs`, with
    /// `--details none` a [`DESCRIPTION`] after it too, and side B's value is
    /// shown as it was.
    #[test]
    fn the_shift_takes_only_spare_width() {
        let green = "customer-portal-staging-green";
        let p = plan([Some(BLUE), Some(green)], 3);
        for details in [Details::Summary, Details::None] {
            let mut done = result([sent(200, 80), sent(200, 310)], Some(&["body differs at .v"]));
            let kept = if details == Details::None { DESCRIPTION.trim_start() } else { "" };
            done.comparison.as_mut().unwrap().summary = kept.into();
            let cells = landed(&done);
            let mut moved = 0;
            for line in [request_at(1, "req-00"), request_at(3, "x"), request("a rather long name")]
            {
                for speed in Speed::ALL {
                    for cols in 0..160 {
                        let at = format!("{details:?} {line:?} {speed:?} {cols}");
                        let [before, after] =
                            shifted_at(&line, [BLUE, green], speed, cols, details);
                        assert_eq!(Layout { shift: 0, ..after }, before, "{at}");
                        if after.shift == 0 {
                            continue;
                        }
                        moved += 1;
                        let drawn = |layout| {
                            width(&row(
                                &line,
                                Some(&cells),
                                Some(&done),
                                false,
                                layout,
                                Instant::now(),
                                0,
                            ))
                        };
                        assert_eq!(drawn(after), drawn(before) + after.shift, "{at}");
                        assert!(drawn(after) <= cols, "{at}");
                        let b = |layout| text(&columns(&p, layout, cols)[0][4..]);
                        assert_eq!(b(after), b(before), "{at}");
                    }
                }
            }
            assert!(moved > 100, "{details:?} {moved}");
        }
    }

    /// #361 (you: the cell "should probably stay right aligned if it
    /// moves"): a shift goes between the name and side A's cell on every
    /// row, whatever its depth and state, so the cell keeps its gap to the
    /// `│` and what follows keeps its place after it.
    #[test]
    fn a_shifted_cell_keeps_its_gap_to_the_bar() {
        let now = Instant::now();
        let running = Cell::Running { since: now - Duration::from_millis(2100) };
        for (cell, shown) in [
            (Cell::Landed(sent(200, 52)), "✓ 200   52 ms  │ ·"),
            (running, "⠋      2.1 s   │ ·"),
            (Cell::Waiting, "·              │ ·"),
        ] {
            let cells = [cell, Cell::Waiting];
            for (depth, name) in [(1, "req-00"), (2, "x")] {
                let line = request_at(depth, name);
                let drawn = |shift| {
                    let layout = Layout { shift, ..whole(14) };
                    text(&row(&line, Some(&cells), None, false, layout, now, 0))
                };
                let (before, after) = (drawn(0), drawn(2));
                let at = before.find(shown).unwrap_or_else(|| panic!("{before:?}"));
                assert_eq!(after, format!("{}  {}", &before[..at], &before[at..]));
                assert_eq!(divider(&after), divider(&before) + 2);
            }
        }
    }

    /// #361: a value too long for the shift as well is cut in the middle,
    /// its start and its end kept, and so is side B's at the edge.
    #[test]
    fn a_value_too_long_for_the_shift_is_cut_in_the_middle() {
        let line = request_at(1, "req-00");
        let green = "customer-portal-staging-green";
        let head = |a: &str, cols: usize| {
            let layout = shifted_at(&line, [a, green], Speed::Factor, cols, Details::Summary)[1];
            text(&columns(&plan([Some(a), Some(green)], 3), layout, cols)[0])
        };
        assert_eq!(head(BLUE, 90), format!("  env  {BLUE} │ {green}"));
        assert_eq!(head(BLUE, 73), format!("  env  customer-port…staging-blue │ {green}"));
        assert_eq!(
            head(&format!("{BLUE}-in-eu-west-1"), 200),
            format!("  env  customer-portal-st…blue-in-eu-west-1 │ {green}")
        );
    }

    /// #361: over rows with no `│` the lines share one bar of their own,
    /// and here too a line's name and side A's value are cut only when they
    /// don't both fit left of it. The bar moves left of where the longest
    /// name and the longest value would stand side by side before side B's
    /// value is cut.
    #[test]
    fn the_column_headers_own_bar_leaves_no_line_room_unused() {
        let mut p = plan([Some("staging-eu-west-blue"), Some("staging-eu-west-green")], 3);
        p.differing = vec![("region".into(), Some("east".into()), Some("west".into()))];
        assert_eq!(
            own_lines_at(&p, 54),
            [
                "  env     staging-eu-west-blue │ staging-eu-west-green",
                "  region                  east │ west",
            ]
        );
        assert_eq!(
            own_lines_at(&p, 51),
            [
                "  env  staging-eu-west-blue │ staging-eu-west-green",
                "  region               east │ west",
            ]
        );
        p.differing[0].0 = "a-selector-with-a-long-name".into();
        for cols in 20..100 {
            for line in own_lines_at(&p, cols) {
                let (before, _) = line.split_once(" │ ").unwrap();
                let blank = before.trim_start().contains("   ");
                assert!(!(before.contains('…') && blank), "{cols}: {line:?}");
            }
        }
    }

    /// Widths are display columns: a wide value is cut by its cells and a
    /// control character shows as the `?` it is measured as, so the `│`
    /// stays in one column on every line.
    #[test]
    fn the_column_header_measures_display_width() {
        let p = plan([Some("日本語の環境テスト"), Some("a\tb")], 3);
        assert_eq!(own_lines_at(&p, 200), ["  env  日本語の環境テスト │ a?b"]);
        assert_eq!(own_lines_at(&p, 22), ["  env  日本…スト │ a?b"]);
        let mut p = plan([Some("a\tb"), Some("v2")], 3);
        p.differing = vec![("日本語のセレクタ名前です長い".into(), Some("x".into()), None)];
        let lines = own_lines_at(&p, 200);
        assert_eq!(
            lines,
            [
                format!("  env{}  a?b │ v2", " ".repeat(25)),
                "  日本語のセレクタ名前です長い    x │ (none)".into(),
            ]
        );
        assert_eq!(divider(&lines[0]), divider(&lines[1]));
    }

    /// #354: the lead is the widest indent, method and name together, a
    /// name counted to its cap, and with it every row's cells start in one
    /// column whatever its depth.
    #[test]
    fn cells_start_in_one_column_at_every_depth() {
        let lines = [
            Line::Space { slug: "main".into(), name: "a space with a long name".into() },
            request_at(1, "Health"),
            Line::Folder { depth: 1, path: "main/accounts".into(), name: "accounts".into() },
            request_at(2, "Get user"),
            request_at(3, "x"),
        ];
        assert_eq!(lead(&lines), 18);
        assert_eq!(lead(&[request_at(1, &"n".repeat(40)), request_at(4, "x")]), 40);
        assert_eq!(lead(&[]), 0);
        // The floor is the deepest row's indent and method, its name left
        // out (task #353, T11).
        assert_eq!(floor(&lines), 12);
        assert_eq!(floor(&[request_at(1, &"n".repeat(40)), request_at(4, "x")]), 14);
        assert_eq!(floor(&[]), 0);

        let done = result([sent(200, 120), sent(200, 131)], Some(&[]));
        let cells = landed(&done);
        let rows: Vec<String> = lines
            .iter()
            .filter(|line| matches!(line, Line::Request { .. }))
            .map(|line| {
                text(&row(line, Some(&cells), Some(&done), false, whole(18), Instant::now(), 0))
            })
            .collect();
        assert_eq!(
            rows,
            [
                "  ✓ GET    Health      ✓ 200  120 ms  │ ✓ 200  131 ms   match",
                "    ✓ GET    Get user  ✓ 200  120 ms  │ ✓ 200  131 ms   match",
                "      ✓ GET    x       ✓ 200  120 ms  │ ✓ 200  131 ms   match",
            ]
        );
        for row in &rows {
            assert_eq!(divider(row), divider(&rows[0]), "{row:?}");
        }
    }

    /// #354: a row's cells start in one column whatever its method.
    /// `OPTIONS` is a column wider than the method's six: its name starts a
    /// column later, as in the ordinary view, and its cells do not.
    #[test]
    fn cells_start_in_one_column_for_every_method() {
        let request = |depth: usize, method: Option<Method>, name: &str| Line::Request {
            depth,
            index: 0,
            method,
            name: name.into(),
        };
        let mut lines: Vec<Line> =
            Method::ALL.iter().map(|m| request(1, Some(*m), "Probe")).collect();
        // A file that can't be read has no method.
        lines.push(request(1, None, "Probe"));
        let done = result([sent(200, 120), sent(200, 131)], Some(&[]));
        let cells = landed(&done);
        let rows = |lines: &[Line]| -> Vec<String> {
            let lead = lead(lines);
            let row = |line| {
                text(&row(line, Some(&cells), Some(&done), false, whole(lead), Instant::now(), 0))
            };
            lines.iter().map(row).collect()
        };
        // `OPTIONS` sets the floor: a column past the others' methods.
        assert_eq!(floor(&lines), 9);
        let shown = rows(&lines);
        assert_eq!(shown[0], "  ✓ GET    Probe   ✓ 200  120 ms  │ ✓ 200  131 ms   match");
        assert_eq!(shown[6], "  ✓ OPTIONS Probe  ✓ 200  120 ms  │ ✓ 200  131 ms   match");
        for row in &shown {
            assert_eq!(divider(row), divider(&shown[0]), "{row:?}");
        }
        // With a deeper row the widest, not the `OPTIONS` one.
        let mut deeper = lines.clone();
        deeper.push(request(2, Some(Method::Get), "Get user"));
        let shown = rows(&deeper);
        assert_eq!(shown[0], "  ✓ GET    Probe       ✓ 200  120 ms  │ ✓ 200  131 ms   match");
        assert_eq!(shown[6], "  ✓ OPTIONS Probe      ✓ 200  120 ms  │ ✓ 200  131 ms   match");
        assert_eq!(shown[8], "    ✓ GET    Get user  ✓ 200  120 ms  │ ✓ 200  131 ms   match");
        for row in &shown {
            assert_eq!(divider(row), divider(&shown[0]), "{row:?}");
        }
    }

    /// R4: the filled cells are `done * 20 / total`, rounded.
    #[test]
    fn the_bar() {
        let wall = Duration::from_millis(4900);
        assert_eq!(
            text(&bar("v1", 2, 0, 40, wall, false)),
            " v1  ░░░░░░░░░░░░░░░░░░░░   0 of 40 ·  4.9 s"
        );
        assert_eq!(
            text(&bar("v1", 2, 34, 40, wall, false)),
            " v1  █████████████████░░░  34 of 40 ·  4.9 s"
        );
        assert_eq!(
            text(&bar("B", 2, 40, 40, wall, true)),
            " B   ████████████████████  40 of 40 ·  4.9 s   done"
        );
        // As the rows' times (#368), with `done` in one column.
        for (ms, time) in [
            (120, "  120 ms"),
            (12_000, " 12.0 s "),
            (123_400, " 123.4 s"),
            (1_200_000, " 1200.0 s"),
        ] {
            let shown = text(&bar("B", 2, 40, 40, Duration::from_millis(ms), true));
            assert_eq!(shown, format!(" B   ████████████████████  40 of 40 ·{time:<10}done"));
        }
        // Rounded: 1 of 40 is half a cell.
        assert_eq!(text(&bar("v1", 2, 1, 40, wall, false)).matches('█').count(), 1);
    }

    /// #363: the total row under a row it sums, its times' space in the
    /// column of the rows' (#368), with a shift too; a sum wider than a
    /// cell's time takes the room left of it.
    #[test]
    fn the_total_row() {
        let total = |sums, counted, of, layout| total_row(sums, counted, of, layout);
        let shown = |sums, counted, layout| text(&total(sums, counted, 40, layout).unwrap());
        let sums = Times { a: 14_290, b: 36_150 };
        let done = result([sent(200, 120), sent(200, 131)], Some(&[]));
        assert_eq!(
            speed_row(&done, Speed::Factor),
            "    ✓ GET    Get user    ✓ 200  120 ms  │ ✓ 200  131 ms   1.09× slower  match"
        );
        let both = Layout::whole(20, Speed::Factor);
        assert_eq!(
            shown(sums, 40, both),
            "  total                       14.29 s   │      36.15 s    2.53× slower"
        );
        assert_eq!(
            shown(sums, 36, both),
            "  total of 36                 14.29 s   │      36.15 s    2.53× slower"
        );
        assert_eq!(
            shown(sums, 36, Layout { shift: 3, ..both }),
            "  total of 36                    14.29 s   │      36.15 s    2.53× slower"
        );
        assert_eq!(
            shown(Times { a: 3_600_000, b: 41 }, 36, whole(20)),
            "  total of 36               3600.00 s   │       0.04 s"
        );
        // Columns left out of the rows are left out of it.
        assert_eq!(
            shown(sums, 36, timed(20, 1, Speed::Factor)),
            "  total of 36                 14.29 s   │      36.15 s"
        );
        assert_eq!(
            shown(sums, 36, timed(20, 2, Speed::Factor)),
            "  total of 36                 14.29 s"
        );
        assert_eq!(total(sums, 36, 40, timed(20, 3, Speed::Factor)), None);
        assert_eq!(total(Times { a: 0, b: 0 }, 0, 40, both), None);
    }

    /// #363: the total row is bold, its number green or red as in the rows
    /// and its `│` dim as theirs is.
    #[test]
    fn the_total_row_is_bold() {
        let painted = |b| {
            let layout = Layout::whole(9, Speed::Factor);
            paint(&total_row(Times { a: 200, b }, 2, 2, layout).unwrap(), true)
        };
        let bold = |text: &str| format!("\x1b[1m{text}\x1b[0m");
        let sides = |b: &str| {
            format!(
                "  {}{}{} \x1b[90m │ \x1b[0m{}{}   ",
                bold("total"),
                " ".repeat(14),
                bold("200 ms"),
                " ".repeat(7),
                bold(b)
            )
        };
        assert_eq!(
            painted(300),
            format!("{}\x1b[1;31m1.50×\x1b[0m{}", sides("300 ms"), bold(" slower"))
        );
        assert_eq!(
            painted(100),
            format!("{}\x1b[1;32m2.00×\x1b[0m{}", sides("100 ms"), bold(" faster"))
        );
        assert_eq!(painted(200), format!("{}{}", sides("200 ms"), bold("equal")));
    }

    /// `match` is green and `differs` red.
    #[test]
    fn match_and_differs_are_colored() {
        let draw = |done: &CompareResult| {
            let cells = landed(done);
            let both = Layout::whole(11, Speed::Both);
            paint(
                &row(&request("x"), Some(&cells), Some(done), false, both, Instant::now(), 0),
                true,
            )
        };
        let matched = draw(&result([sent(200, 1), sent(200, 1)], Some(&[])));
        assert!(matched.contains("\x1b[32mmatch\x1b[0m"), "{matched:?}");
        let differs = draw(&result([sent(200, 1), sent(200, 1)], Some(&["body differs"])));
        // How much is dim, as an ordinary row's URL is.
        assert!(differs.ends_with("\x1b[31mdiffers\x1b[0m\x1b[90m  1 field\x1b[0m"), "{differs:?}");
    }

    /// A space or folder line reads as the ordinary view's.
    #[test]
    fn space_and_folder_lines() {
        let now = Instant::now();
        let both = Layout::whole(0, Speed::Both);
        let line = Line::Space { slug: "main".into(), name: "main".into() };
        let space = row(&line, None, None, false, both, now, 0);
        assert_eq!(text(&space), "main");
        let folder =
            Line::Folder { depth: 1, path: "main/accounts".into(), name: "accounts".into() };
        assert_eq!(text(&row(&folder, None, None, false, both, now, 0)), "  accounts/");
    }
}
