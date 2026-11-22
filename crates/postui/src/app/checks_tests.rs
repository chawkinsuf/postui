//! The request's Checks tab and the response's (spec 2026-11-16 checks
//! tabs), through the app, in both key profiles.

use super::key_matrix_tests::{draw, feed, use_persisted_profile};
use super::*;
use crate::components::editor::CHECK_FIELDS;
use crate::components::table_editor::Stop;
use crate::config::KeyProfile;
use crate::keyroute::{FieldCaret, FieldId};
use postui_core::model::StatusTerm::{Below, Code, Range};
use postui_core::model::{Checks, HttpRequest};
use ratatui::layout::Rect;

const PROFILES: [KeyProfile; 2] = [KeyProfile::Arrows, KeyProfile::Vim];

/// A request with a status check, a total limit and two jq checks.
const FOUR: &str =
    "url = \"http://x.test/\"\n[checks]\nstatus = 200\nmax_elapsed_ms = 2000\njq = ['.a', '.b']\n";

/// An app with the request `toml` saved and open, the Checks tab up and
/// the caret in its content (on the status field), in `profile`.
fn checks_app(toml: &str, profile: KeyProfile) -> App {
    let mut app = App::new_for_test();
    let req = HttpRequest::from_toml_str(toml).unwrap();
    postui_core::fixtures::save_request(app.proj().root(), "main/probe", &req).unwrap();
    app.update(Action::RefreshSidebar);
    app.update(Action::ForceOpenRequest("main/probe".into()));
    assert_eq!(app.editor.slug.as_deref(), Some("main/probe"));
    use_persisted_profile(&mut app, profile);
    app.update(Action::EditorTabSelect(EditorTab::Checks.index()));
    app.focus = PaneId::Editor;
    app.editor.focus_content_from_app();
    app.capture_undo();
    draw(&mut app);
    app.toasts = Default::default();
    app
}

fn checks(app: &App) -> Checks {
    app.editor.current_request().checks
}

fn cursor(app: &App) -> Option<Stop> {
    app.editor.table.selected()
}

/// The stop at place `p` of the tab's walk over `n` checks.
fn place(n: usize, p: usize) -> Stop {
    Stop::at(p, 3, n)
}

fn open(profile: KeyProfile) -> &'static str {
    if profile == KeyProfile::Vim { "i" } else { "<CR>" }
}

/// Retypes the open input as `text` and closes it with Enter.
fn retype(app: &mut App, text: &str) {
    app.editor.table.editing.as_mut().expect("an open input").input.set_text(text);
    let close = if app.profile() == KeyProfile::Vim { "<Esc><CR>" } else { "<CR>" };
    feed(app, close);
    assert!(app.editor.table.editing.is_none(), "closed");
}

fn click(app: &mut App, hit: Hit, button: ratatui::crossterm::event::MouseButton) {
    use ratatui::crossterm::event::{MouseEvent, MouseEventKind};
    draw(app);
    let r = app.hits.rect_of(&hit).unwrap_or_else(|| panic!("no {hit:?}"));
    // A right press is the whole gesture: its menu opens on it.
    let release = (button == Left).then_some(MouseEventKind::Up(button));
    for kind in [MouseEventKind::Down(button)].into_iter().chain(release) {
        let ev = MouseEvent { kind, column: r.x + 1, row: r.y, modifiers: KeyModifiers::NONE };
        app.handle_mouse(ev);
    }
    app.capture_undo();
    draw(app);
}

use ratatui::crossterm::event::MouseButton::{Left, Right};

/// The walk: every move key from every stop, at rest and out of an open
/// field or check, lands where the table's one walk puts it: the fields
/// are places 0 to 2, the checks follow, `+ Add jq check` is last. ↑ on the
/// status field climbs out to the URL line, as from a table's first row.
#[test]
fn every_move_key_walks_the_fields_the_checks_and_add_as_one() {
    type Rule = fn(usize, usize) -> usize;
    let up: Rule = |p, _| p.saturating_sub(1);
    let down: Rule = |p, last| (p + 1).min(last);
    let rest: &[(&str, Rule)] = &[
        ("<Up>", up),
        ("<Down>", down),
        ("<Home>", |_, _| 0),
        ("<PageUp>", |_, _| 0),
        ("<End>", |_, last| last),
        ("<PageDown>", |_, last| last),
        ("<C-d>", |p, last| (p + last.div_ceil(2)).min(last)),
        ("<C-u>", |p, last| p.saturating_sub(last.div_ceil(2))),
    ];
    let vim_rest: &[(&str, Rule)] = &[
        ("k", up),
        ("j", down),
        ("2j", |p, last| (p + 2).min(last)),
        ("gg", |_, _| 0),
        ("G", |_, last| last),
        ("3G", |_, _| 2),
    ];
    let (n, last) = (2, 5);
    for profile in PROFILES {
        let vim = profile == KeyProfile::Vim;
        let start = |p: usize| {
            let mut app = checks_app(FOUR, profile);
            app.editor.table.set_selected(Some(place(n, p)));
            draw(&mut app);
            app
        };
        let keys = rest.iter().chain(vim_rest.iter().filter(|_| vim));
        for (p, &(keys, rule)) in (0..=last).flat_map(|p| keys.clone().map(move |k| (p, k))) {
            let at = format!("{profile:?} from {p}: {keys}");
            let mut app = start(p);
            feed(&mut app, keys);
            if p == 0 && matches!(keys, "<Up>" | "k") {
                assert_eq!(app.editor.sub_focus, SubFocus::Url, "{at}: climbs out");
                continue;
            }
            assert_eq!(cursor(&app), Some(place(n, rule(p, last))), "{at}");
            assert_eq!(app.editor.sub_focus, SubFocus::Content, "{at}");
        }
        // Out of an open field or check: ↑↓ close it and move one stop.
        for (p, (key, rule)) in
            (0..=last).flat_map(|p| [("<Up>", up), ("<Down>", down)].map(|k| (p, k)))
        {
            let at = format!("{profile:?} open at {p}: {key}");
            let mut app = start(p);
            feed(&mut app, open(profile));
            assert!(app.field_caret().is_live(), "{at}: opened");
            feed(&mut app, if vim { "<Esc>" } else { "" });
            feed(
                &mut app,
                if vim && key == "<Up>" {
                    "k"
                } else if vim {
                    "j"
                } else {
                    key
                },
            );
            // Vim's `k` closes the field, then moves as `k` at rest does.
            if vim && p == 0 && key == "<Up>" {
                assert_eq!(app.editor.sub_focus, SubFocus::Url, "{at}: climbs out");
                continue;
            }
            assert_eq!(cursor(&app), Some(place(n, rule(p, last))), "{at}");
            assert!(!app.field_caret().is_live(), "{at}: closed");
            assert_eq!(checks(&app), checks(&start(p)), "{at}: nothing changed");
        }
    }
}

/// Q1 to Q3: the tab opens unchanged, on its fields and one-column rows,
/// the caret on the status field. Tab in an open field goes on through
/// the fields, then the checks, then `+ Add jq check`, and out; Shift-Tab
/// comes back the same way.
#[test]
fn tab_walks_the_open_inputs_across_fields_and_checks() {
    let field = |k| FieldCaret::Live(FieldId::CheckField(k));
    let cell = |row| FieldCaret::Live(FieldId::TableCell { row, col: 0 });
    let stops = [field(0), field(1), field(2), cell(0), cell(1), cell(2)];
    let mut app = checks_app(FOUR, KeyProfile::Arrows);
    assert_eq!(app.surface(), crate::keyroute::Surface::Table(EditorTab::Checks));
    assert_eq!(cursor(&app), Some(Stop::Head(0)));
    assert!(!app.editor.is_dirty(), "a request opens unchanged");
    let texts: Vec<String> = (0..3).map(|k| app.editor.check_field_text(k)).collect();
    assert_eq!(texts, ["200", "", "2000"]);
    assert!(app.hits.rect_of(&Hit::TableCell { row: 0, col: 1 }).is_none(), "one column");
    feed(&mut app, "<CR>");
    for (i, stop) in stops.iter().enumerate() {
        assert_eq!(app.field_caret(), *stop, "forward, stop {i}");
        feed(&mut app, "<Tab>");
    }
    assert_eq!((app.field_caret(), cursor(&app)), (FieldCaret::None, Some(Stop::Add)));
    feed(&mut app, "<CR>");
    for (i, stop) in stops.iter().enumerate().rev() {
        assert_eq!(app.field_caret(), *stop, "back, stop {i}");
        feed(&mut app, "<S-Tab>");
    }
    assert_eq!((app.field_caret(), cursor(&app)), (FieldCaret::None, Some(Stop::Head(0))));
    assert!(!app.editor.is_dirty(), "a walk that types nothing changes nothing");
}

/// Q2, Q5, Q7 and the unsaved mark: a field takes what the file can hold
/// and refuses the rest with a warning, keeping its value; each change is
/// one undo step; an edit taken back is no change; Discard clears it.
#[test]
fn a_field_takes_a_value_or_refuses_it_and_undoes_in_one_step() {
    for profile in PROFILES {
        let undo = if profile == KeyProfile::Vim { "u" } else { "<C-z>" };
        let mut app = checks_app(FOUR, profile);
        feed(&mut app, open(profile));
        assert_eq!(app.field_caret(), FieldCaret::Live(FieldId::CheckField(0)), "{profile:?}");
        retype(&mut app, "200, 201");
        assert_eq!(checks(&app).status, [Code(200), Code(201)], "{profile:?}");
        assert!(app.editor.is_dirty(), "{profile:?}");
        feed(&mut app, open(profile));
        retype(&mut app, "99");
        let kept = [Code(200), Code(201)];
        assert_eq!(checks(&app).status, kept, "{profile:?}: refused, the old value stays");
        let said = app.toasts.last_message().unwrap_or_default().to_string();
        assert!(said.contains("100 to 599") && said.contains("kept '200, 201'"), "{said}");
        feed(&mut app, undo);
        assert_eq!(checks(&app).status, [Code(200)], "{profile:?}: one step back");
        assert!(!app.editor.is_dirty(), "{profile:?}: an edit taken back is no change");
        assert_eq!(cursor(&app), Some(Stop::Head(0)), "{profile:?}: the cursor stays");
        app.update(Action::Redo);
        assert_eq!(checks(&app).status, [Code(200), Code(201)], "{profile:?}: redo");
        feed(&mut app, undo);
        // The limits: empty is no limit, 0 and text are refused.
        app.editor.table.set_selected(Some(Stop::Head(2)));
        for (typed, want) in
            [("0", Some(2000)), ("2 s", Some(2000)), ("", None), ("750", Some(750))]
        {
            feed(&mut app, open(profile));
            retype(&mut app, typed);
            assert_eq!(checks(&app).max_elapsed_ms, want, "{profile:?}: {typed:?}");
        }
        app.update(Action::DiscardChanges);
        assert_eq!(checks(&app).max_elapsed_ms, Some(2000), "{profile:?}: Discard");
        assert!(!app.editor.is_dirty(), "{profile:?}");
    }
}

/// Status ranges spec S4–S7, S11: the status field takes ranges and
/// comparisons, shows them back in one form and saves each that is not a
/// code as a string; a bad term is refused with its words, the old text
/// kept.
#[test]
fn the_status_field_takes_ranges_and_comparisons() {
    let terms = "a check's status must be codes from 100 to 599, ranges like 200-299 or \
                 comparisons like < 400, not 2xx";
    for profile in PROFILES {
        let mut app = checks_app(FOUR, profile);
        feed(&mut app, open(profile));
        retype(&mut app, "200 - 299, <400");
        assert_eq!(checks(&app).status, [Range(200, 299), Below(400)], "{profile:?}");
        assert_eq!(app.editor.check_field_text(0), "200-299, < 400", "{profile:?}");
        app.update(Action::SaveRequest);
        let file = app.proj().root().join("requests/main/probe.toml");
        let saved = std::fs::read_to_string(file).unwrap();
        assert!(saved.contains("[checks]\nstatus = [\"200-299\", \"< 400\"]\n"), "{saved}");
        for (typed, said) in [
            ("300-200", "a check's status range must run low to high, not 300-200"),
            ("< 100", "a check's status must match a code from 100 to 599, not < 100"),
            ("2xx", terms),
        ] {
            feed(&mut app, open(profile));
            retype(&mut app, typed);
            let toast = app.toasts.last_message().unwrap_or_default().to_string();
            assert_eq!(toast, format!("{said} — kept '200-299, < 400'"), "{profile:?}");
            assert_eq!(app.editor.check_field_text(0), "200-299, < 400", "{profile:?}");
        }
    }
}

/// Q3, Q4, Q7: add, edit, copy, delete and put on a check, each one undo
/// step, worded for a check; on a field copy and delete do nothing, add
/// and put act as on `+ Add jq check`.
#[test]
fn a_check_answers_the_keys_a_headers_row_does() {
    for profile in PROFILES {
        let vim = profile == KeyProfile::Vim;
        let (copy, delete, undo) = if vim { ("yy", "dd", "u") } else { ("y", "d", "<C-z>") };
        let jq = |app: &App| checks(app).jq;
        let mut app = checks_app(FOUR, profile);
        // On a field: copy and delete do nothing.
        feed(&mut app, copy);
        feed(&mut app, delete);
        assert_eq!(
            (checks(&app), app.toasts.last_message()),
            (checks(&checks_app(FOUR, profile)), None)
        );
        // Add, from a field: `+ Add jq check` opens; a new check goes last.
        feed(&mut app, "a");
        assert_eq!(app.field_caret(), FieldCaret::Live(FieldId::TableCell { row: 2, col: 0 }));
        retype(&mut app, ".items | length == 4");
        assert_eq!(jq(&app), [".a", ".b", ".items | length == 4"], "{profile:?}");
        feed(&mut app, undo);
        assert_eq!(jq(&app), [".a", ".b"], "{profile:?}: the add is one step");
        // Edit a check in place.
        app.editor.table.set_selected(Some(Stop::Row(0)));
        feed(&mut app, open(profile));
        retype(&mut app, ".a == 1");
        assert_eq!(jq(&app), [".a == 1", ".b"], "{profile:?}");
        // Copy: the check's text.
        feed(&mut app, copy);
        let copied = app.resolve_copy(&CopyTarget::TableRow(0)).unwrap();
        assert_eq!(copied, (".a == 1".to_string(), "Copied check".to_string()), "{profile:?}");
        // Delete never asks; undo brings it back under the cursor.
        feed(&mut app, delete);
        assert_eq!(jq(&app), [".b"], "{profile:?}");
        assert!(app.modals.is_empty(), "{profile:?}: a delete never asks");
        let said = app.toasts.last_message().unwrap_or_default().to_string();
        assert!(said.starts_with("Deleted check \".a == 1\""), "{profile:?}: {said}");
        feed(&mut app, undo);
        assert_eq!(
            (jq(&app), cursor(&app)),
            (vec![".a == 1".into(), ".b".into()], Some(Stop::Row(0)))
        );
        // Put: a check still in the list adds none; one that was deleted
        // goes back in, from a check or from a field.
        feed(&mut app, if vim { "yyp" } else { "yp" });
        assert_eq!(jq(&app).len(), 2, "{profile:?}: no repeat");
        let said = app.toasts.last_message().unwrap_or_default().to_string();
        assert_eq!(said, "'.a == 1' already exists \u{2014} no check added", "{profile:?}");
        feed(&mut app, delete);
        app.editor.table.set_selected(Some(Stop::Head(1)));
        feed(&mut app, "p");
        assert_eq!(jq(&app), [".b", ".a == 1"], "{profile:?}: put from a field goes last");
    }
}

/// The table's own refusals, and a counted delete, say "check". A check
/// typed with whitespace around it is the check without it.
#[test]
fn every_message_on_the_tab_says_check() {
    let mut app = checks_app(FOUR, KeyProfile::Vim);
    let last = |app: &App| app.toasts.last_message().unwrap_or_default().to_string();
    feed(&mut app, "a");
    retype(&mut app, ".b ");
    assert_eq!(last(&app), "'.b' already exists \u{2014} no check added");
    app.editor.table.set_selected(Some(Stop::Row(0)));
    feed(&mut app, "i");
    retype(&mut app, "  ");
    assert_eq!(last(&app), "a check can't be empty — kept '.a'");
    feed(&mut app, "i");
    retype(&mut app, " .b");
    assert_eq!(last(&app), "'.b' already exists — the two checks are now one");
    feed(&mut app, "u");
    feed(&mut app, "2dd");
    assert!(last(&app).starts_with("Deleted 2 checks"), "{}", last(&app));
    // The footer's chips and the pills' hints, on a check.
    feed(&mut app, "u");
    let labels: Vec<String> = crate::ui::footer_chips_of(&app).into_iter().map(|c| c.1).collect();
    assert_eq!(labels[..3], ["add jq check", "copy", "delete"], "{labels:?}");
    assert!(!labels.iter().any(|l| l == "vars" || l == "disable"), "{labels:?}");
    let hint = |app: &App, hit: Hit| crate::hint::hint_for(&hit, &app.keymap, &app.hint_ctx(&hit));
    assert_eq!(hint(&app, Hit::TableCopy(0)).as_deref(), Some("Copy this check"));
    assert_eq!(hint(&app, Hit::TableDelete(0)).as_deref(), Some("Delete this check"));
    let add = || Hit::FooterChip(Action::TableAddRow);
    assert_eq!(hint(&app, add()).as_deref(), Some("Add a jq check"));
    // The other tabs' add, copy and delete hints are worded as before.
    for tab in [EditorTab::Params, EditorTab::Headers, EditorTab::Vars] {
        app.update(Action::EditorTabSelect(tab.index()));
        let copy = Hit::FooterChip(Action::CopyToClipboard(CopyTarget::TableRow(0)));
        let said = [add(), copy, Hit::TableDelete(0)].map(|hit| hint(&app, hit).unwrap());
        let rows = ["Add a row to the active Params/Headers/Vars table", "Copy this row's value"];
        assert_eq!(said, [rows[0], rows[1], "Delete this row"], "{tab:?}");
    }
    // A yanked check put where it can't go: another tab quotes it on one
    // short line, and the sidebar says the register holds a check.
    let key = format!(".a\n| {}", ". == 1 or ".repeat(20));
    let entry = postui_core::model::Entry { value: String::new(), enabled: true };
    app.yank = crate::yank::Register::Row { tab: EditorTab::Checks, key: key.clone(), entry };
    app.update(Action::EditorTabSelect(EditorTab::Headers.index()));
    app.update(Action::PutTableRow { at: 0, count: 1 });
    let quoted = postui_core::checks::brief(&key);
    assert_eq!(last(&app), format!("{quoted} was yanked from another tab"));
    app.update(Action::PutRequest { anchor: None, above: false, count: 1 });
    assert_eq!(last(&app), "nothing to put here: the register holds a check");
    // A refused field value is quoted short too.
    app.update(Action::EditorTabSelect(EditorTab::Checks.index()));
    app.editor.focus_content_from_app();
    feed(&mut app, "i");
    retype(&mut app, &"9".repeat(200));
    let cut = format!("comparisons like < 400, not {}… — kept '200'", "9".repeat(59));
    assert!(last(&app).ends_with(&cut), "{}", last(&app));
}

/// A click opens a field or a check in place, committing what was open; a
/// pill acts on its check; a right click puts the cursor on the part and
/// offers a check its delete alone.
#[test]
fn clicks_open_commit_and_act_as_on_a_headers_row() {
    let mut app = checks_app(FOUR, KeyProfile::Arrows);
    click(&mut app, Hit::CheckField(1), Left);
    assert_eq!(app.field_caret(), FieldCaret::Live(FieldId::CheckField(1)));
    app.editor.table.editing.as_mut().unwrap().input.set_text("300");
    // A click on a check commits the field and opens the check.
    click(&mut app, Hit::TableCell { row: 1, col: 0 }, Left);
    assert_eq!(checks(&app).max_ttfb_ms, Some(300));
    assert_eq!(app.field_caret(), FieldCaret::Live(FieldId::TableCell { row: 1, col: 0 }));
    // A click on a field commits the check; a refused field value toasts.
    app.editor.table.editing.as_mut().unwrap().input.set_text(".b == 2");
    click(&mut app, Hit::CheckField(0), Left);
    assert_eq!(checks(&app).jq, [".a", ".b == 2"]);
    app.editor.table.editing.as_mut().unwrap().input.set_text("abc");
    click(&mut app, Hit::TableCell { row: 0, col: 0 }, Left);
    assert_eq!(checks(&app).status, [Code(200)], "refused");
    assert!(app.toasts.last_message().unwrap_or_default().contains("100 to 599"));
    // A click whose own commit changes what is under the pointer: the open
    // check merges into the other, and its delete pill takes the one row
    // the commit left it on, as a Headers row's does.
    app.editor.table.editing.as_mut().unwrap().input.set_text(".b == 2");
    click(&mut app, Hit::TableDelete(0), Left);
    assert!(checks(&app).jq.is_empty());
    assert_eq!(cursor(&app), Some(Stop::Add));
    feed(&mut app, "<C-z><C-z>");
    assert_eq!(checks(&app).jq, [".a", ".b == 2"], "the delete and the merge are a step each");
    // A row click moves the cursor; a pill moves none.
    app.editor.table.set_selected(Some(Stop::Head(2)));
    click(&mut app, Hit::TableRow(1), Left);
    assert_eq!(cursor(&app), Some(Stop::Row(1)));
    app.hovered = Some(Hit::TableCell { row: 0, col: 0 });
    click(&mut app, Hit::TableCopy(0), Left);
    assert_eq!(app.toasts.last_message(), Some("Copied check"));
    assert_eq!(cursor(&app), Some(Stop::Row(1)), "a pill moves no cursor");
    // A right click: the cursor goes on the part; a check's menu is Delete.
    click(&mut app, Hit::CheckField(2), Right);
    assert_eq!((cursor(&app), app.modals.is_empty()), (Some(Stop::Head(2)), true));
    click(&mut app, Hit::TableCell { row: 0, col: 0 }, Right);
    assert_eq!(cursor(&app), Some(Stop::Row(0)));
    let Some(Modal::Dropdown(menu)) = app.modals.top() else { panic!("the row menu") };
    let items: Vec<&str> = menu.items.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(items, ["Delete check"]);
}

/// Q4: a paste into a field or a check lands on one line, by the
/// terminal's paste and by ctrl+v, in both profiles.
#[test]
fn a_paste_into_a_field_or_a_check_is_one_line() {
    for profile in PROFILES {
        let mut app = checks_app("url = \"http://x.test/\"\n", profile);
        feed(&mut app, open(profile));
        assert!(app.handle_paste("201,\n204"), "{profile:?}");
        feed(&mut app, if profile == KeyProfile::Vim { "<Esc><CR>" } else { "<CR>" });
        assert_eq!(checks(&app).status, [Code(201), Code(204)], "{profile:?}");
        feed(&mut app, "a");
        app.clipboard.set_read_for_test(".items\n  | length == 4\n");
        app.update(Action::Paste);
        feed(&mut app, if profile == KeyProfile::Vim { "<Esc><CR>" } else { "<CR>" });
        let jq = checks(&app).jq;
        assert_eq!(jq.len(), 1, "{profile:?}: {jq:?}");
        assert!(!jq[0].contains('\n') && jq[0].starts_with(".items"), "{profile:?}: {jq:?}");
    }
}

/// Nothing about variables is offered or drawn on the tab: no `{{` picker,
/// no picker by key, no extract, no token tint or tip, no `vars` chip.
#[test]
fn a_check_takes_no_variables() {
    for profile in PROFILES {
        let mut app = checks_app(FOUR, profile);
        assert!(!app.editor.caret_takes_vars(), "{profile:?}");
        feed(&mut app, "a");
        feed(&mut app, if profile == KeyProfile::Vim { "i{{" } else { "{{" });
        assert!(app.modals.is_empty(), "{profile:?}: `{{{{` opens no picker");
        retype(&mut app, "{{host}} == 1");
        draw(&mut app);
        let cell = app.hits.rect_of(&Hit::TableCell { row: 2, col: 0 }).unwrap();
        assert!(app.hits.var_token_at(cell.x + 1, cell.y).is_none(), "{profile:?}: no token");
        feed(&mut app, open(profile));
        assert_eq!(app.editor.caret_token(), None, "{profile:?}: no caret tip");
        for action in [
            Action::OpenVarPicker { completing: false },
            Action::ExtractToVariable,
            Action::ExtractToSelector,
        ] {
            app.toasts = Default::default();
            app.update(action.clone());
            assert!(app.modals.is_empty(), "{profile:?}: {action:?}");
            assert_eq!(app.toasts.last_message(), Some("a check takes no variables"));
        }
        let labels: Vec<String> =
            crate::ui::footer_chips_of(&app).into_iter().map(|c| c.1).collect();
        assert!(!labels.iter().any(|l| l == "vars"), "{profile:?}: {labels:?}");
        // The open check's text menu has Copy and Paste alone (vim's right
        // press on an open field extends its selection instead).
        click(&mut app, Hit::TableCell { row: 2, col: 0 }, Right);
        if profile == KeyProfile::Arrows {
            let Some(Modal::Dropdown(menu)) = app.modals.top() else { panic!("the text menu") };
            let items: Vec<&str> = menu.items.iter().map(|i| i.label.as_str()).collect();
            assert_eq!(items, ["Copy", "Paste"]);
        }
    }
}

/// Q6: a check that doesn't compile is kept, saved, and drawn in the
/// error colour.
#[test]
fn a_check_that_does_not_compile_is_kept_in_the_error_colour() {
    use ratatui::{Terminal, backend::TestBackend};
    let mut app = checks_app(FOUR, KeyProfile::Arrows);
    feed(&mut app, "a");
    retype(&mut app, ".a ==");
    assert_eq!(checks(&app).jq, [".a", ".b", ".a =="]);
    // Narrow too: both tabs paint inside a small pane.
    for (w, h) in [(160, 48), (66, 16), (30, 10)] {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    }
    draw(&mut app);
    let mut terminal = Terminal::new(TestBackend::new(160, 48)).unwrap();
    terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    let fg = |row: usize| {
        let r = app.hits.rect_of(&Hit::TableCell { row, col: 0 }).unwrap();
        terminal.backend().buffer().cell((r.x, r.y)).unwrap().fg
    };
    assert_eq!(fg(2), app.theme.error);
    assert_ne!(fg(0), app.theme.error);
}

/// A check a hand-written file spreads over lines is the row as read, and
/// a save that didn't touch it writes it back as it was.
#[test]
fn a_multi_line_check_from_a_file_is_written_back_as_read() {
    let toml = "url = \"http://x.test/\"\n[checks]\njq = [\"\"\".a\n  | . == 2\"\"\"]\n";
    let mut app = checks_app(toml, KeyProfile::Arrows);
    assert_eq!(checks(&app).jq, [".a\n  | . == 2"]);
    app.editor.table.set_selected(Some(Stop::Row(0)));
    feed(&mut app, "<CR><CR>");
    assert!(!app.editor.is_dirty(), "opened and closed untouched");
    assert_eq!(checks(&app).jq, [".a\n  | . == 2"]);
}

/// The frame `app` draws, at `draw`'s size.
fn frame(app: &mut App) -> ratatui::buffer::Buffer {
    use ratatui::{Terminal, backend::TestBackend};
    app.anims.finish_all();
    let mut terminal = Terminal::new(TestBackend::new(160, 48)).unwrap();
    terminal.draw(|f| crate::ui::draw(f, app)).unwrap();
    terminal.backend().buffer().clone()
}

/// The text `buf` holds in the one-line `rect`.
fn text_in(buf: &ratatui::buffer::Buffer, rect: Rect) -> String {
    (rect.x..rect.right()).map(|x| buf.cell((x, rect.y)).unwrap().symbol()).collect()
}

/// What the well of field `k` shows, trimmed, with the cell its first
/// char is in.
fn well_of(app: &mut App, k: usize) -> (String, ratatui::buffer::Cell) {
    let buf = frame(app);
    let well = app.hits.rect_of(&Hit::CheckField(k)).expect("the field's well");
    let shown = text_in(&buf, well);
    let first = well.x + (shown.len() - shown.trim_start().len()) as u16;
    (shown.trim().to_string(), buf.cell((first, well.y)).unwrap().clone())
}

/// Section 8, H1 to H3: an empty field says what empty means, muted, at
/// rest and open (the caret on its first char); a value hides it. The
/// labels give the unit, the list says jq, and a new check's empty input
/// says what to type; another tab's new row says nothing.
#[test]
fn the_tab_says_what_goes_in_each_input() {
    use ratatui::style::Modifier;
    for profile in PROFILES {
        let mut app = checks_app(FOUR, profile);
        let muted = app.theme.text_muted;
        let buf = frame(&mut app);
        let screen: String =
            (0..buf.area.height).map(|y| text_in(&buf, Rect::new(0, y, 160, 1)) + "\n").collect();
        for words in ["status", "first byte (ms)", "last byte (ms)", "JQ CHECK", "+ Add jq check"] {
            assert!(screen.contains(words), "{profile:?}: {words}\n{screen}");
        }
        assert!(!screen.contains("total"), "{profile:?}: the old label\n{screen}");
        // A value shows; the empty first-byte limit says it has none.
        assert_eq!(well_of(&mut app, 0).0, "200", "{profile:?}");
        assert_eq!(well_of(&mut app, 2).0, "2000", "{profile:?}");
        let (shown, first) = well_of(&mut app, 1);
        assert_eq!(shown, "no limit", "{profile:?}");
        assert_eq!(first.fg, muted, "{profile:?}");
        assert!(!first.modifier.contains(Modifier::REVERSED), "{profile:?}: at rest, no caret");
        // Open, the caret sits on its first char; typed, the value shows.
        app.editor.table.set_selected(Some(Stop::Head(1)));
        feed(&mut app, open(profile));
        let (shown, first) = well_of(&mut app, 1);
        assert_eq!((shown.as_str(), first.symbol()), ("no limit", "n"), "{profile:?}");
        assert_eq!(first.fg, muted, "{profile:?}");
        assert!(first.modifier.contains(Modifier::REVERSED), "{profile:?}: the caret");
        feed(&mut app, "5");
        assert_eq!(well_of(&mut app, 1).0, "5", "{profile:?}");
        retype(&mut app, "");
        // Status, emptied, says what passes then.
        app.editor.table.set_selected(Some(Stop::Head(0)));
        feed(&mut app, open(profile));
        retype(&mut app, "");
        assert_eq!(well_of(&mut app, 0).0, "any code below 400", "{profile:?}");
        // A new check's input says it takes a jq filter, with a sample of
        // one (#339).
        app.update(Action::TableAddRow);
        let say = "jq filter that returns true, e.g. .id != null";
        let buf = frame(&mut app);
        let ghost = app.hits.rect_of(&Hit::TableCell { row: 2, col: 0 }).unwrap();
        assert_eq!(text_in(&buf, ghost).trim(), say, "{profile:?}");
        assert_eq!(buf.cell((ghost.x, ghost.y)).unwrap().fg, muted, "{profile:?}");
        // It shows whole when the main column is at its minimum width.
        let mut narrow = ratatui::Terminal::new(ratatui::backend::TestBackend::new(
            1 + crate::layout::SIDEBAR_MIN_COLS + crate::layout::MAIN_MIN_COLS,
            48,
        ))
        .unwrap();
        narrow.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        let buf = narrow.backend().buffer();
        let main = crate::layout::compute_layout(buf.area, 0.0, 0.0, 0.5, app.sidebar_width).main;
        assert_eq!(main.width, crate::layout::MAIN_MIN_COLS, "{profile:?}: the main column");
        let ghost = app.hits.rect_of(&Hit::TableCell { row: 2, col: 0 }).unwrap();
        assert_eq!(text_in(buf, ghost).trim(), say, "{profile:?}: at the main column's minimum");
        // Back to the usual size, so what follows reads its frame.
        frame(&mut app);
        feed(&mut app, "<Esc>");
        // The other tabs' new rows say nothing.
        app.update(Action::EditorTabSelect(EditorTab::Headers.index()));
        app.editor.focus_content_from_app();
        app.update(Action::TableAddRow);
        let buf = frame(&mut app);
        let ghost = app.hits.rect_of(&Hit::TableCell { row: 0, col: 0 }).unwrap();
        assert_eq!(text_in(&buf, ghost).trim(), "", "{profile:?}");
        // The empty status says the same with no other check as with one
        // (#338): it names no command, closed or open and emptied.
        for toml in
            ["url = \"http://x.test/\"\n", "url = \"http://x.test/\"\n[checks]\njq = ['.a']\n"]
        {
            let mut app = checks_app(toml, profile);
            assert_eq!(well_of(&mut app, 0).0, "any code below 400", "{profile:?}: {toml}");
            app.editor.table.set_selected(Some(Stop::Head(0)));
            feed(&mut app, open(profile));
            app.editor.table.editing.as_mut().expect("an open input").input.set_text("");
            assert_eq!(well_of(&mut app, 0).0, "any code below 400", "{profile:?}: {toml} open");
        }
    }
}

/// Moves the pointer onto `hit`, as the terminal reports it.
fn point_at(app: &mut App, hit: &Hit) {
    use ratatui::crossterm::event::{MouseEvent, MouseEventKind};
    draw(app);
    let r = app.hits.rect_of(hit).unwrap_or_else(|| panic!("no {hit:?}"));
    let kind = MouseEventKind::Moved;
    app.handle_mouse(MouseEvent { kind, column: r.x, row: r.y, modifiers: KeyModifiers::NONE });
    draw(app);
}

/// Section 8, H4 to H6: after a key the footer explains the input under the
/// keyboard cursor, closed or open (a field, a check, `+ Add jq check`),
/// and nothing where the cursor is on no such input; moving the pointer
/// gives the line back to what is under it; the hints switch turns both
/// off. A jq check's row says it on hover too.
#[test]
fn the_footer_explains_the_input_under_the_keyboard_cursor() {
    let jq = TableSpec::CHECKS.cell_hint;
    let field = |k: usize| Some(CHECK_FIELDS[k].hint);
    for profile in PROFILES {
        let vim = profile == KeyProfile::Vim;
        let (down, up) = if vim { ("j", "k") } else { ("<Down>", "<Up>") };
        let close = if vim { "<Esc><CR>" } else { "<CR>" };
        // An empty new check is dropped as it closes.
        let drop = if vim { "<Esc><Esc>" } else { "<Esc>" };
        let mut app = checks_app(FOUR, profile);
        let hint = |app: &App| app.footer_hint().hint;
        // The pointer, resting on the tab row, speaks until a key.
        let tab = Hit::EditorTab(EditorTab::Headers.draw_position());
        point_at(&mut app, &tab);
        assert_eq!(hint(&app).as_deref(), Some("Edit the request headers"), "{profile:?}");
        // Every stop of the walk, closed and open.
        let walk = [field(0), field(1), field(2), jq, jq, jq];
        for (p, want) in walk.into_iter().enumerate() {
            let at = format!("{profile:?} at {p}");
            if p > 0 {
                feed(&mut app, down);
            } else {
                feed(&mut app, &format!("{down}{up}"));
            }
            assert_eq!(cursor(&app), Some(place(2, p)), "{at}");
            assert_eq!(hint(&app).as_deref(), want, "{at}");
            feed(&mut app, open(profile));
            assert!(app.field_caret().is_live(), "{at}: open");
            assert_eq!(hint(&app).as_deref(), want, "{at}: open");
            feed(&mut app, if p == 5 { drop } else { close });
            assert!(!app.field_caret().is_live(), "{at}: closed");
        }
        // Moving the pointer hands the line back; a jq row says it there.
        point_at(&mut app, &tab);
        assert_eq!(hint(&app).as_deref(), Some("Edit the request headers"), "{profile:?}");
        point_at(&mut app, &Hit::TableCell { row: 0, col: 0 });
        assert_eq!(hint(&app).as_deref(), jq, "{profile:?}: hovered");
        // Off the inputs, a key leaves the line empty: the URL line.
        app.editor.table.set_selected(Some(Stop::Head(0)));
        feed(&mut app, up);
        assert_eq!(app.editor.sub_focus, SubFocus::Url, "{profile:?}");
        assert_eq!(hint(&app), None, "{profile:?}: on the URL line");
        // The hints switch turns the keyboard's off too.
        feed(&mut app, down);
        assert_eq!(hint(&app).as_deref(), field(0), "{profile:?}");
        app.ui_settings.hover_hints = false;
        assert_eq!(hint(&app), None, "{profile:?}: hints off");
    }
}

/// Section 8, H5: a paste is the keyboard's, as a key is, and any mouse
/// event is the pointer's, a click with no motion before it included.
#[test]
fn a_paste_speaks_for_the_keyboard_and_a_still_click_for_the_pointer() {
    let tab = Hit::EditorTab(EditorTab::Checks.draw_position());
    let says_tab = Some("Edit the checks the response must pass");
    for profile in PROFILES {
        let mut app = checks_app(FOUR, profile);
        let hint = |app: &App| app.footer_hint().hint;
        app.editor.table.set_selected(Some(Stop::Head(1)));
        feed(&mut app, open(profile));
        point_at(&mut app, &tab);
        assert_eq!(hint(&app).as_deref(), says_tab, "{profile:?}: the pointer moved");
        app.handle_paste("500");
        let typed = app.editor.table.editing.as_ref().map(|e| e.input.text().to_string());
        assert_eq!(typed.as_deref(), Some("500"), "{profile:?}");
        assert_eq!(hint(&app).as_deref(), Some(CHECK_FIELDS[1].hint), "{profile:?}: pasted");
        // A click where the pointer rests, with no motion first.
        click(&mut app, tab.clone(), Left);
        assert_eq!(hint(&app).as_deref(), says_tab, "{profile:?}: clicked");
    }
}

/// Section 8, H5, the footer's error line too: after a key it is the
/// keyboard cursor's row's, not the resting pointer's, until the mouse is
/// used again.
#[test]
fn the_client_owned_error_follows_the_latest_input_too() {
    for profile in PROFILES {
        let toml =
            "url = \"http://x.test/\"\n[headers]\nHost = \"a.test\"\nContent-Length = \"5\"\n";
        let mut app = checks_app(toml, profile);
        app.update(Action::EditorTabSelect(EditorTab::Headers.index()));
        app.editor.focus_content_from_app();
        app.editor.table.set_selected(Some(Stop::Row(0)));
        let error = |app: &App| app.footer_hint().error.first().cloned();
        point_at(&mut app, &Hit::TableCell { row: 0, col: 0 });
        assert_eq!(error(&app).as_deref(), Some("Host cannot be set manually"), "{profile:?}");
        feed(&mut app, if profile == KeyProfile::Vim { "j" } else { "<Down>" });
        assert_eq!(app.editor.table.selected(), Some(Stop::Row(1)), "{profile:?}");
        let want = Some("Content-Length cannot be set manually");
        assert_eq!(error(&app).as_deref(), want, "{profile:?}: the key's row");
        point_at(&mut app, &Hit::TableCell { row: 0, col: 1 });
        assert_eq!(error(&app).as_deref(), Some("Host cannot be set manually"), "{profile:?}");
    }
}

/// Section 8, H4 (question 1: A): the Project tab's Name and the Settings
/// tab's four text rows show their text under the keyboard cursor too;
/// the other rows there show none.
#[test]
fn the_project_name_and_settings_text_rows_explain_themselves_to_the_keyboard() {
    use crate::components::manage::ManageTab;
    use crate::components::settings::{SettingsField, SettingsRow, SettingsTab};
    for profile in PROFILES {
        let vim = profile == KeyProfile::Vim;
        let (down, up) = if vim { ("j", "k") } else { ("<Down>", "<Up>") };
        let mut app = super::project_tests::project_app("name = \"Orders\"\n", profile);
        let hint = |app: &App| app.footer_hint().hint;
        feed(&mut app, &format!("{down}{up}"));
        assert!(app.project_tab.on_name(), "{profile:?}");
        assert_eq!(hint(&app).as_deref(), Some("Edit the project's name"), "{profile:?}");
        feed(&mut app, open(profile));
        assert!(app.project_tab.name_open(), "{profile:?}");
        assert_eq!(hint(&app).as_deref(), Some("Edit the project's name"), "{profile:?}: open");
        feed(&mut app, if vim { "<Esc><Esc>" } else { "<Esc>" });
        feed(&mut app, down);
        assert_eq!(hint(&app), None, "{profile:?}: + Add header");
        app.update(Action::SelectManageTab(ManageTab::Settings));
        let texts = [
            (SettingsField::IndentWidth, "Edit the spaces in one indent level"),
            (SettingsField::AiCmd, "Edit the command the AI filter runs"),
            (SettingsField::ClipboardCmd, "Edit the external clipboard command"),
            (SettingsField::Osc52Limit, "Edit the terminal clipboard size limit"),
        ];
        for (row, &on) in SettingsTab::rows().iter().enumerate() {
            app.settings.set_cursor(row);
            feed(&mut app, &format!("{down}{up}"));
            let want = texts.iter().find(|(f, _)| on == SettingsRow::Setting(*f)).map(|(_, t)| *t);
            assert_eq!(hint(&app).as_deref(), want, "{profile:?}: {on:?}");
        }
    }
}

/// A send of the open request that brings a response with `body`, handed
/// over as the send's task hands it: tracked in flight, then
/// `ResponseArrived` with the checks it was sent with. Answers the send's
/// generation and the lines `checks` give, for the test to land as
/// `ChecksJudged`.
fn send_arrives(app: &mut App, status: u16, body: &str, checks: &Checks) -> (u64, Lines) {
    let data = crate::http::ResponseData {
        status,
        url: "http://x.test/".into(),
        headers: vec![],
        sent_headers: vec![],
        body: body.to_string().into(),
        ttfb: std::time::Duration::from_millis(5),
        elapsed: std::time::Duration::from_millis(9),
        size: body.len(),
        content_type: None,
    };
    let slug = app.editor.slug.clone();
    let generation = app.session.begin_send(&slug);
    // A send's task, on the test's runtime or, in a plain test, on one of
    // its own that is gone once the task is made.
    let task = match tokio::runtime::Handle::try_current() {
        Ok(runtime) => runtime.spawn(async {}),
        Err(_) => tokio::runtime::Builder::new_current_thread().build().unwrap().spawn(async {}),
    };
    let started = Instant::now();
    app.session.in_flight.push(crate::session::InFlight { started, generation, slug, task });
    let limit = app.meta().jq_limit();
    let (lines, checks) = (data.check_run(checks.clone(), limit).run(), checks.clone());
    app.update(Action::ResponseArrived { generation, data: Box::new(data), checks });
    draw(app);
    (generation, lines)
}

type Lines = Vec<(bool, String)>;

/// [`send_arrives`], and then its jq checks' lines landed.
fn arrive(app: &mut App, status: u16, body: &str, checks: &Checks) {
    let (generation, lines) = send_arrives(app, status, body, checks);
    if !checks.jq.is_empty() {
        app.update(Action::ChecksJudged { generation, lines });
        draw(app);
    }
}

fn shown(app: &App) -> String {
    app.session.response.view().map(|v| v.view_text()).unwrap_or_default()
}

fn response_modes(app: &App) -> Vec<crate::components::response::ViewMode> {
    app.session.response.tab_modes().unwrap_or_default()
}

/// P1, P5, P6: the tab is the response's. It shows for a response with
/// outcomes, stays as it was when the checks are edited afterwards and
/// across a switch to another request and back, and a failed send or a
/// request without checks has none.
#[tokio::test]
async fn the_results_are_the_responses_and_survive_edits_and_a_switch() {
    use crate::components::response::ViewMode;
    let mut app = checks_app(FOUR, KeyProfile::Arrows);
    let sent = checks(&app);
    arrive(&mut app, 500, r#"{"a":true,"b":1}"#, &sent);
    assert!(response_modes(&app).contains(&ViewMode::Checks));
    assert_ne!(app.session.response.view().unwrap().mode, ViewMode::Checks, "no tab switched");
    assert!(app.toasts.last_message().is_none(), "a failed check shows no toast");
    app.session.response.set_view_mode(ViewMode::Checks);
    let lines = "✗ status 500, expected 200\n✓ total 9 ms, limit 2000 ms\n✓ .a\n✗ .b gave 1";
    assert_eq!(shown(&app), lines);
    // Editing the checks afterwards re-judges nothing.
    app.editor.table.set_selected(Some(Stop::Row(1)));
    feed(&mut app, "d");
    feed(&mut app, "<Up><Up><Up><CR>");
    retype(&mut app, "");
    assert_eq!((checks(&app).status.len(), checks(&app).jq.len()), (0, 1));
    assert_eq!(shown(&app), lines, "the results are that response's");
    // Away to another request and back.
    app.update(Action::SaveRequest);
    let other = HttpRequest::from_toml_str("url = \"http://y.test/\"\n").unwrap();
    postui_core::fixtures::save_request(app.proj().root(), "main/other", &other).unwrap();
    app.update(Action::RefreshSidebar);
    app.update(Action::ForceOpenRequest("main/other".into()));
    assert!(app.session.response.view().is_none(), "the other request has no response");
    app.update(Action::ForceOpenRequest("main/probe".into()));
    assert_eq!(shown(&app), lines, "still there after a switch away and back");
    // A request with no checks, and a failed send: no tab.
    arrive(&mut app, 500, "oops", &Checks::default());
    assert!(!response_modes(&app).contains(&ViewMode::Checks));
    let generation = app.session.send_generation;
    app.session.response.set_state(ResponseState::Failed("refused".into()), generation);
    assert!(response_modes(&app).is_empty());
}

/// Section 7, A1 to A4 and A7: the response shows as it arrives, with its
/// Checks tab on `checking…` and a dim mark; copy and search act on that
/// line; then the lines and the verdict take their place, with no toast,
/// no tab switched and nothing on the tab row moved. Only a status check
/// and a limit: judged as it arrives.
#[tokio::test]
async fn a_response_shows_at_once_and_its_checks_tab_fills_in_after() {
    use super::tests::{last_copied, rendered_text_at};
    use crate::components::response::ViewMode;
    for profile in PROFILES {
        let mut app = checks_app(FOUR, profile);
        let sent = checks(&app);
        let (generation, lines) = send_arrives(&mut app, 500, r#"{"a":true,"b":1}"#, &sent);
        assert!(matches!(app.session.response.state(), ResponseState::Ready(_)), "{profile:?}");
        assert!(response_modes(&app).contains(&ViewMode::Checks));
        assert_ne!(app.session.response.view().unwrap().mode, ViewMode::Checks);
        assert!(rendered_text_at(&mut app, 120, 30).contains("Checks \u{2026}"), "{profile:?}");
        let tab = Hit::ResponseTab(ViewMode::Checks);
        let waiting = app.hits.rect_of(&tab);
        app.update(Action::ResponseViewMode(ViewMode::Checks));
        assert_eq!(shown(&app), "checking\u{2026}");
        app.update(Action::CopyToClipboard(crate::action::CopyTarget::ResponseView));
        assert_eq!(last_copied(&app).as_deref(), Some("checking\u{2026}"));
        assert_eq!(app.toasts.last_message(), Some("Copied check results"));
        app.focus = PaneId::Response;
        app.update(Action::OpenResponseSearch { backward: false });
        feed(&mut app, "check<CR>");
        let found =
            |app: &App| app.session.response.view().unwrap().search.as_ref().unwrap().matches.len();
        assert_eq!(found(&app), 1, "{profile:?}");
        app.toasts = Default::default();
        // The lines land.
        assert!(app.update(Action::ChecksJudged { generation, lines }));
        assert_eq!(app.session.response.view().unwrap().mode, ViewMode::Checks, "{profile:?}");
        assert!(app.toasts.last_message().is_none(), "no toast");
        let lines = "✗ status 500, expected 200\n✓ total 9 ms, limit 2000 ms\n✓ .a\n✗ .b gave 1";
        assert_eq!(shown(&app), lines);
        assert_eq!(found(&app), 0, "the search is over the lines now");
        assert!(rendered_text_at(&mut app, 120, 30).contains("Checks \u{2717}"), "{profile:?}");
        assert_eq!(app.hits.rect_of(&tab), waiting, "the tab row did not move");
        // Landing on another tab switches nothing.
        let (generation, lines) = send_arrives(&mut app, 200, r#"{"a":true,"b":true}"#, &sent);
        let mode = app.session.response.view().unwrap().mode;
        assert!(app.update(Action::ChecksJudged { generation, lines }));
        assert_eq!(app.session.response.view().unwrap().mode, mode);
        assert!(rendered_text_at(&mut app, 120, 30).contains("Checks \u{2713}"), "{profile:?}");
        // No jq check: nothing to wait for.
        let quick = Checks { jq: Vec::new(), ..sent };
        send_arrives(&mut app, 200, "{}", &quick);
        app.update(Action::ResponseViewMode(ViewMode::Checks));
        assert_eq!(shown(&app), "✓ status 200\n✓ total 9 ms, limit 2000 ms", "{profile:?}");
    }
}

/// Section 7, A5: the lines are their own response's. They land on it
/// while another request is on screen and leave that one's response alone;
/// once a new send has replaced the response (in flight, arrived or
/// failed) they are dropped. A deleted request's are dropped too: its
/// response went with it, and an undo of the delete brings the request
/// back with none (the section's #322 amendment).
#[tokio::test]
async fn check_lines_land_on_their_own_response_or_nowhere() {
    use crate::components::response::ViewMode;
    let mut app = checks_app(FOUR, KeyProfile::Arrows);
    let sent = checks(&app);
    let other = HttpRequest::from_toml_str("url = \"http://y.test/\"\n").unwrap();
    postui_core::fixtures::save_request(app.proj().root(), "main/other", &other).unwrap();
    app.update(Action::RefreshSidebar);
    let (first, lines) = send_arrives(&mut app, 200, r#"{"a":true,"b":true}"#, &sent);
    let judged = "✓ status 200\n✓ total 9 ms, limit 2000 ms\n✓ .a\n✓ .b";
    // Another request on screen, with a response of its own.
    app.update(Action::ForceOpenRequest("main/other".into()));
    send_arrives(&mut app, 200, "theirs", &Checks::default());
    let off_screen = Action::ChecksJudged { generation: first, lines: lines.clone() };
    assert!(!app.update(off_screen), "nothing to draw");
    assert_eq!(shown(&app), "theirs");
    assert!(!response_modes(&app).contains(&ViewMode::Checks), "not the other request's");
    app.update(Action::ForceOpenRequest("main/probe".into()));
    app.update(Action::ResponseViewMode(ViewMode::Checks));
    assert_eq!(shown(&app), judged, "there on the way back");
    // A second send while the first send's checks run.
    let (stale, _) = send_arrives(&mut app, 200, r#"{"a":true,"b":true}"#, &sent);
    let (second, _) = send_arrives(&mut app, 200, r#"{"a":1}"#, &sent);
    assert!(!app.update(Action::ChecksJudged { generation: stale, lines: lines.clone() }));
    app.update(Action::ResponseViewMode(ViewMode::Checks));
    assert_eq!(shown(&app), "checking\u{2026}", "the old result never lands on the new response");
    // A send in flight and a failed one hold no response.
    let slug = app.editor.slug.clone();
    let third = app.session.begin_send(&slug);
    assert!(!app.update(Action::ChecksJudged { generation: second, lines: lines.clone() }));
    let (started, task) = (Instant::now(), tokio::spawn(async {}));
    let flight = crate::session::InFlight { started, generation: third, slug, task };
    app.session.in_flight.push(flight);
    app.update(Action::RequestFailed { generation: third, error: "refused".into() });
    assert!(!app.update(Action::ChecksJudged { generation: third, lines: lines.clone() }));
    assert!(matches!(app.session.response.state(), ResponseState::Failed(_)));
    // The request deleted while its checks run: its response went with
    // it, so the lines land nowhere.
    let (last, _) = send_arrives(&mut app, 200, r#"{"a":true,"b":true}"#, &sent);
    app.update(Action::DeleteRequest("main/probe".into()));
    assert_eq!(app.editor.slug.as_deref(), Some("main/other"));
    assert!(!app.update(Action::ChecksJudged { generation: last, lines }));
    assert_eq!(shown(&app), "theirs", "nothing lands on the request now open");
    assert!(!response_modes(&app).contains(&ViewMode::Checks));
    app.update(Action::Undo);
    assert_eq!(app.editor.slug.as_deref(), Some("main/probe"), "the delete undone");
    assert!(matches!(app.session.response.state(), ResponseState::Empty), "with no response");
}

/// A background job's result, as [`next_job`] answers it.
#[derive(Debug, PartialEq, Eq)]
enum Job {
    Tree(u64),
    Lines(u64),
}

/// Applies what the app's background jobs send it, in order, up to and
/// including the next Tree parse or check lines; answers which it was and
/// what applying it answered.
async fn next_job(app: &mut App) -> (Job, bool) {
    loop {
        let rx = app._test_rx.as_mut().expect("the test's receiver");
        let action = tokio::time::timeout(std::time::Duration::from_secs(30), rx.recv())
            .await
            .expect("timed out waiting for a background job")
            .expect("channel closed");
        let job = match &action {
            Action::PrettyParsed { generation, .. } => Some(Job::Tree(*generation)),
            Action::ChecksJudged { generation, .. } => Some(Job::Lines(*generation)),
            _ => None,
        };
        let drew = app.update(action);
        if let Some(job) = job {
            return (job, drew);
        }
    }
}

/// The Checks tab's text, the tab put up for it.
fn checks_tab(app: &mut App) -> String {
    app.session.response.set_view_mode(crate::components::response::ViewMode::Checks);
    shown(app)
}

fn as_shown(lines: &Lines) -> String {
    let line =
        |(passed, text): &(bool, String)| format!("{} {text}", crate::paint::verdict_mark(*passed));
    lines.iter().map(line).collect::<Vec<_>>().join("\n")
}

/// Section 7, detail 3 (#312 question 1): a body past the sync-pretty
/// limit has its Tree parsed first and its checks judged after, so the
/// Tree lands while the tab still says `checking…`, whether the body is
/// JSON or not. A small body's Tree is built as it arrives, and only the
/// lines follow.
#[tokio::test]
async fn a_large_bodys_tree_lands_before_its_checks_run() {
    use crate::components::response::SYNC_PRETTY_BYTES;
    let mut app = checks_app(FOUR, KeyProfile::Arrows);
    let sent = checks(&app);
    let pad = "x".repeat(SYNC_PRETTY_BYTES + 1);
    let json = format!(r#"{{"a":true,"b":1,"pad":"{pad}"}}"#);
    for (body, parses) in [(json, true), (pad, false)] {
        let (generation, lines) = send_arrives(&mut app, 200, &body, &sent);
        assert!(app.session.response.view().unwrap().parsing, "parsed in the background");
        assert_eq!(next_job(&mut app).await, (Job::Tree(generation), true), "the Tree first");
        assert_eq!(app.session.response.view().unwrap().tree.is_some(), parses);
        assert_eq!(checks_tab(&mut app), "checking\u{2026}", "the lines still to land");
        assert_eq!(next_job(&mut app).await, (Job::Lines(generation), true));
        assert_eq!(checks_tab(&mut app), as_shown(&lines));
    }
    let (generation, lines) = send_arrives(&mut app, 200, r#"{"a":true,"b":1}"#, &sent);
    assert!(app.session.response.view().unwrap().tree.is_some(), "built as it arrived");
    assert_eq!(next_job(&mut app).await, (Job::Lines(generation), true));
    assert_eq!(checks_tab(&mut app), as_shown(&lines));
}

/// #310 spec L1, L7: a jq check that never ends is stopped at the
/// project's limit, and the Checks tab leaves `checking…` for its failed
/// line, with the request's other check judged after it.
#[tokio::test]
async fn a_check_that_never_ends_fails_at_the_projects_limit() {
    let mut app = super::project_tests::app_with_project_toml("jq_limit_ms = 50\n");
    let toml = "url = \"http://x.test/\"\n[checks]\njq = ['last(range(1e18)) > 0', '.a']\n";
    let req = HttpRequest::from_toml_str(toml).unwrap();
    postui_core::fixtures::save_request(app.proj().root(), "main/probe", &req).unwrap();
    app.update(Action::RefreshSidebar);
    app.update(Action::ForceOpenRequest("main/probe".into()));
    assert_eq!(app.meta().jq_limit(), std::time::Duration::from_millis(50));
    let sent = checks(&app);
    let slug = app.editor.slug.clone();
    let generation = app.session.begin_send(&slug);
    let (started, task) = (Instant::now(), tokio::spawn(async {}));
    app.session.in_flight.push(crate::session::InFlight { started, generation, slug, task });
    let data = crate::http::ResponseData {
        status: 200,
        url: "http://x.test/".into(),
        headers: vec![],
        sent_headers: vec![],
        body: r#"{"a":true}"#.to_string().into(),
        ttfb: std::time::Duration::from_millis(5),
        elapsed: std::time::Duration::from_millis(9),
        size: 10,
        content_type: None,
    };
    app.update(Action::ResponseArrived { generation, data: Box::new(data), checks: sent });
    assert_eq!(checks_tab(&mut app), "checking\u{2026}");
    assert_eq!(next_job(&mut app).await, (Job::Lines(generation), true));
    assert_eq!(
        checks_tab(&mut app),
        "\u{2717} last(range(1e18)) > 0: stopped at the 50 ms limit\n\u{2713} .a"
    );
}

/// Outside a runtime (`App::new_for_test` in a plain test) a response's
/// check job runs inline: for a small body, and after a large body's Tree
/// parse.
#[test]
fn without_a_runtime_the_checks_are_judged_inline() {
    use crate::components::response::SYNC_PRETTY_BYTES;
    let mut app = checks_app(FOUR, KeyProfile::Arrows);
    let sent = checks(&app);
    let big = format!(r#"{{"a":true,"b":1,"pad":"{}"}}"#, "x".repeat(SYNC_PRETTY_BYTES));
    for body in [r#"{"a":true,"b":1}"#.to_string(), big] {
        let (_, lines) = send_arrives(&mut app, 200, &body, &sent);
        let view = app.session.response.view().unwrap();
        assert!(view.tree.is_some() && !view.parsing, "the Tree is there");
        assert_eq!(checks_tab(&mut app), as_shown(&lines));
    }
}

/// Section 7, A8: a check that has not ended holds up no Tree. The job's
/// run here waits until the test lets it go, after the Tree has landed.
#[tokio::test]
async fn a_check_still_running_holds_up_no_tree() {
    use crate::components::response::{CheckState, SYNC_PRETTY_BYTES};
    let mut app = checks_app(FOUR, KeyProfile::Arrows);
    let body = format!(r#"{{"pad":"{}"}}"#, "x".repeat(SYNC_PRETTY_BYTES));
    let slug = app.editor.slug.clone();
    let generation = app.session.begin_send(&slug);
    let (started, task) = (Instant::now(), tokio::spawn(async {}));
    app.session.in_flight.push(crate::session::InFlight { started, generation, slug, task });
    let data = crate::http::ResponseData {
        status: 200,
        url: "http://x.test/".into(),
        headers: vec![],
        sent_headers: vec![],
        body: body.into(),
        ttfb: std::time::Duration::from_millis(5),
        elapsed: std::time::Duration::from_millis(9),
        size: 0,
        content_type: None,
    };
    let shared = data.body.clone();
    assert!(app.session.arrived(generation, Box::new(data), CheckState::Judging));
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let run = move |_: &Checks| {
        wait.recv().unwrap();
        vec![(true, ".pad".to_string())]
    };
    let job = crate::http::ChecksRun::new(checks(&app), run);
    app.spawn_response_jobs(generation, Some(shared), Some(job));
    assert_eq!(next_job(&mut app).await, (Job::Tree(generation), true));
    assert!(app.session.response.view().unwrap().tree.is_some(), "the Tree is there");
    assert_eq!(checks_tab(&mut app), "checking\u{2026}");
    go.send(()).unwrap();
    assert_eq!(next_job(&mut app).await, (Job::Lines(generation), true));
    assert_eq!(checks_tab(&mut app), "\u{2713} .pad");
}

/// Section 7, A5 with a large body: a response replaced while its Tree
/// parse and checks run takes neither, and the one that replaced it is
/// untouched; one moved off screen takes both where it is cached and has
/// them on the way back.
#[tokio::test]
async fn a_large_bodys_jobs_land_on_their_own_response_or_nowhere() {
    use crate::components::response::SYNC_PRETTY_BYTES;
    let mut app = checks_app(FOUR, KeyProfile::Arrows);
    let sent = checks(&app);
    let other = HttpRequest::from_toml_str("url = \"http://y.test/\"\n").unwrap();
    postui_core::fixtures::save_request(app.proj().root(), "main/other", &other).unwrap();
    app.update(Action::RefreshSidebar);
    let big = format!(r#"{{"a":true,"b":true,"pad":"{}"}}"#, "x".repeat(SYNC_PRETTY_BYTES));
    // Replaced: a new send arrives before the first send's jobs end.
    let (replaced, _) = send_arrives(&mut app, 200, &big, &sent);
    let (current, lines) = send_arrives(&mut app, 200, r#"{"a":1}"#, &sent);
    // The two sends' jobs end in either order; each send's lines come last.
    let mut ended = Vec::new();
    while ended.len() < 2 {
        let (job, drew) = next_job(&mut app).await;
        assert_eq!(drew, job == Job::Lines(current), "only the current lines draw: {job:?}");
        match job {
            Job::Tree(g) => assert_eq!(g, replaced),
            Job::Lines(g) => ended.push(g),
        }
    }
    ended.sort();
    assert_eq!(ended, [replaced, current]);
    let view = app.session.response.view().unwrap();
    assert!(view.tree.is_some() && !view.parsing, "the small response's own Tree");
    assert_eq!(checks_tab(&mut app), as_shown(&lines), "and its own lines");
    // Moved off screen: both land where it is cached.
    let (away, lines) = send_arrives(&mut app, 200, &big, &sent);
    app.update(Action::ForceOpenRequest("main/other".into()));
    assert_eq!(next_job(&mut app).await.0, Job::Tree(away));
    assert_eq!(next_job(&mut app).await, (Job::Lines(away), false), "nothing to draw");
    assert!(app.session.response.view().is_none(), "the other request's response untouched");
    app.update(Action::ForceOpenRequest("main/probe".into()));
    assert!(app.session.response.view().unwrap().tree.is_some(), "its Tree");
    assert_eq!(checks_tab(&mut app), as_shown(&lines), "and its lines");
}
