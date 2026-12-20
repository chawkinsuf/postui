//! Curl import and export at the app level (spec
//! `docs/superpowers/specs/2026-10-11-curl-import-export-design.md`).

use super::key_matrix_tests::{draw, feed};
use super::*;
use crate::components::line_input::LineInput;
use crate::components::modal::{Modal, PromptKind};
use crate::config::KeyProfile;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn req(url: &str) -> postui_core::model::HttpRequest {
    postui_core::model::HttpRequest::from_toml_str(&format!(r#"url = "{url}""#)).unwrap()
}

/// A test app (space `main`) holding `main/top` and `main/api/ping`, whose
/// clipboard reads `clip`.
fn app_with_clip(clip: &str) -> App {
    let mut app = App::new_for_test();
    postui_core::fixtures::save_request(app.proj().root(), "main/top", &req("https://x/top"))
        .unwrap();
    postui_core::fixtures::save_request(app.proj().root(), "main/api/ping", &req("https://x/ping"))
        .unwrap();
    app.update(Action::RefreshSidebar);
    let mut c = crate::clipboard::Clipboard::new_for_test(None, 65536);
    c.set_read_for_test(clip);
    app.set_clipboard_for_test(c);
    app
}

/// The open import prompt's (title, text).
fn prompt(app: &App) -> (String, String) {
    match app.modals.top() {
        Some(Modal::Prompt { title, input, kind: PromptKind::ImportCurl(_), .. }) => {
            (title.clone(), input.text().to_string())
        }
        _ => panic!("expected the import prompt"),
    }
}

fn set_prompt(app: &mut App, text: &str) {
    if let Some(Modal::Prompt { input, .. }) = app.modals.top_mut() {
        *input = LineInput::new(text);
    }
}

/// The slug of the request whose display name is `name`.
fn slug_named(app: &App, name: &str) -> Option<String> {
    app.proj().requests().iter().find(|l| l.name.as_deref() == Some(name)).map(|l| l.slug.clone())
}

fn import(app: &mut App) {
    app.update(Action::ImportCurl { folder: None });
}

#[test]
fn palette_import_prompts_with_the_suggested_name_then_creates_and_opens() {
    let mut app = app_with_clip(r#"curl -X POST https://api.x/users -d '{"a":1}'"#);
    import(&mut app);
    assert_eq!(prompt(&app), ("Import curl".into(), "POST users".into()));
    app.update(Action::ConfirmTopModal);
    assert!(app.modals.is_empty());
    let slug = slug_named(&app, "POST users").expect("created");
    assert_eq!(slug, "main/post-users");
    assert_eq!(app.editor.slug.as_deref(), Some(slug.as_str()));
    let saved = postui_core::fixtures::load_request(app.proj().root(), &slug).unwrap();
    assert_eq!(saved.method, postui_core::model::Method::Post);
    assert_eq!(saved.body, Some(postui_core::model::Body::Json { text: r#"{"a":1}"#.into() }));
}

#[test]
fn the_palette_lists_import_curl() {
    let cmd = crate::components::palette::all_commands()
        .into_iter()
        .find(|c| c.id == "request-import-curl")
        .expect("palette command");
    assert_eq!(cmd.name, "Request: import curl from clipboard");
    assert_eq!(cmd.action, Action::ImportCurl { folder: None });
}

#[test]
fn a_folder_import_prefills_the_folder() {
    let mut app = app_with_clip("curl https://x/users");
    app.update(Action::ImportCurl { folder: Some("main/api".into()) });
    assert_eq!(prompt(&app).1, "api/GET users");
    app.update(Action::ConfirmTopModal);
    assert!(slug_named(&app, "GET users").unwrap().starts_with("main/api/"));
}

#[test]
fn a_taken_name_prefills_the_next_free_one() {
    let mut taken = req("https://x/u");
    taken.name = Some("GET users".into());
    let mut app = app_with_clip("curl https://x/users");
    postui_core::fixtures::save_request(app.proj().root(), "main/get-users", &taken).unwrap();
    app.update(Action::RefreshSidebar);
    import(&mut app);
    assert_eq!(prompt(&app).1, "GET users 2");
}

#[test]
fn a_name_comment_names_the_import_and_its_folder_is_a_folder() {
    // Free, it needs no prompt (import-without-prompt S1).
    let mut app = app_with_clip("# @name api/List users\ncurl https://x/users");
    import(&mut app);
    assert!(app.modals.is_empty());
    assert!(slug_named(&app, "List users").unwrap().starts_with("main/api/"));
    // Taken, it prompts (S4): R8 numbers the leaf, in the folder the name
    // points into.
    let mut app = app_with_clip("# @name api/ping\ncurl https://x/p");
    app.update(Action::ImportCurl { folder: Some("main".into()) });
    assert_eq!(prompt(&app).1, "api/ping 2");
    // The folder is read as the create reads it (slugged, the leaf
    // trimmed), and the name keeps its spelling.
    let mut app = app_with_clip("# @name API// ping\ncurl https://x/p");
    import(&mut app);
    assert_eq!(prompt(&app).1, "API// ping 2");
}

/// Spec 2026-11-03 create folders F18a (review round 2): a name comment
/// naming a folder by its shown name is checked in that folder, as the
/// create files it there: taken, its leaf is numbered.
#[test]
fn a_name_comment_naming_a_folder_by_its_shown_name_numbers_in_that_folder() {
    let mut app = app_with_clip("# @name Accounts/List\ncurl https://x/users");
    let mut list = req("https://x/u");
    list.name = Some("List".into());
    postui_core::fixtures::save_request(app.proj().root(), "main/users/list", &list).unwrap();
    std::fs::write(
        app.proj().root().join("requests/main/users/.folder.toml"),
        "name = \"Accounts\"\n",
    )
    .unwrap();
    app.update(Action::RefreshSidebar);
    import(&mut app);
    assert_eq!(prompt(&app).1, "Accounts/List 2");
}

#[test]
fn one_undo_removes_the_import() {
    let mut app = app_with_clip("curl https://x/users");
    import(&mut app);
    app.update(Action::ConfirmTopModal);
    assert!(slug_named(&app, "GET users").is_some());
    app.update(Action::Undo);
    assert!(slug_named(&app, "GET users").is_none());
    assert!(app.proj().request_exists("main/top"), "nothing else went");
}

// Spec 2026-10-30 import-without-prompt (task #147): a named command with
// nothing lost is created without its prompt.

#[test]
fn a_named_command_that_loses_nothing_sent_is_created_without_a_prompt() {
    let mut app =
        app_with_clip("# @name List users\ncurl -sSL --compressed https://x/users | jq .");
    import(&mut app);
    assert!(app.modals.is_empty(), "no prompt");
    let slug = slug_named(&app, "List users").expect("created");
    assert_eq!(app.editor.slug.as_deref(), Some(slug.as_str()), "and opened");
    // S10: the summary still names what it ignored.
    let (msg, kind) = *app.toasts.entries().last().unwrap();
    assert_eq!(msg, "ignored: -s, -S, -L, --compressed, | jq .");
    assert_eq!(*kind, crate::components::toast::ToastKind::Warning);
    app.update(Action::Undo);
    assert!(slug_named(&app, "List users").is_none(), "one undo removes it");
}

#[test]
fn a_named_command_that_loses_something_sent_prompts() {
    let mut app = app_with_clip("# @name Upload\ncurl -F f=@a.png https://x/up");
    import(&mut app);
    assert_eq!(prompt(&app), ("Import curl".into(), "Upload".into()));
    assert!(slug_named(&app, "Upload").is_none());
}

#[test]
fn a_name_that_reads_as_no_name_prompts_without_trying() {
    let mut app = app_with_clip("# @name sub/\ncurl https://x/a");
    let toasts = app.toasts.messages().len();
    import(&mut app);
    assert_eq!(prompt(&app).1, "sub/");
    assert_eq!(app.toasts.messages().len(), toasts, "no create was tried");
}

#[test]
fn a_paste_with_another_shell_line_prompts() {
    let mut app = app_with_clip("alias curl='curl -x http://p:3128'\n# @name A\ncurl https://x/a");
    import(&mut app);
    assert_eq!(prompt(&app).1, "A");
}

#[test]
fn a_named_command_with_a_variable_issue_prompts() {
    for clip in [
        // A secret with no value.
        "# @name Me\ncurl -H \"A: $TOKEN\" https://x/me",
        // The project's value is not the paste's.
        "# @name Me\nexport base=https://pasted\ncurl \"$base/me\"",
        // A reserved name.
        "# @name Me\nexport entries=5\ncurl \"https://x/me?n=$entries\"",
    ] {
        let mut app = app_with_clip(clip);
        std::fs::write(
            app.proj().root().join("variables.toml"),
            "[base]\ndefault = \"https://mine\"\n",
        )
        .unwrap();
        app.update(Action::ReloadProjectFiles);
        import(&mut app);
        assert_eq!(prompt(&app).1, "Me", "{clip}");
    }
}

#[test]
fn a_named_command_whose_variables_raise_nothing_needs_no_prompt() {
    for clip in [
        // Saved as a secret with the paste's value.
        "# @name Me\nexport TOKEN=abc\ncurl -H \"A: $TOKEN\" https://x/me",
        // The project's own, and the paste says nothing against it.
        "# @name Me\ncurl \"$base/me\"",
        // The project's own, with the paste's value.
        "# @name Me\nexport base=https://mine\ncurl \"$base/me\"",
    ] {
        let mut app = app_with_clip(clip);
        std::fs::write(
            app.proj().root().join("variables.toml"),
            "[base]\ndefault = \"https://mine\"\n",
        )
        .unwrap();
        app.update(Action::ReloadProjectFiles);
        import(&mut app);
        assert!(app.modals.is_empty(), "{clip}");
        assert!(slug_named(&app, "Me").is_some(), "{clip}");
    }
}

#[test]
fn a_batch_prompts_only_for_the_commands_that_need_it() {
    let mut app =
        app_with_clip("# @name A\ncurl https://x/a\n# @name B\ncurl https://x/b\ncurl https://x/c");
    import(&mut app);
    assert!(slug_named(&app, "A").is_some());
    assert!(slug_named(&app, "B").is_some());
    assert_eq!(prompt(&app), ("Import curl (3 of 3)".into(), "GET c".into()));
    app.update(Action::ConfirmTopModal);
    assert!(app.modals.is_empty());
    assert_eq!(app.toasts.last_message(), Some("imported 3 of 3"), "one summary");
    // Each create is its own undo step, as at Enter.
    app.update(Action::Undo);
    assert!(slug_named(&app, "GET c").is_none());
    assert!(slug_named(&app, "B").is_some());
}

/// `n` named commands, `N1` … `Nn`.
fn named_batch(n: usize) -> String {
    (1..=n).map(|i| format!("# @name N{i}\ncurl https://x/{i}\n")).collect()
}

#[test]
fn a_paste_at_the_limit_is_created_without_nesting() {
    // Silent creates run one after another in a loop: nested, 20 of them
    // overflowed a test thread's stack.
    let n = super::curl_flow::CURL_IMPORT_LIMIT;
    let mut app = app_with_clip(&named_batch(n));
    import(&mut app);
    assert!(app.modals.is_empty());
    assert!(slug_named(&app, &format!("N{n}")).is_some());
    assert_eq!(app.toasts.last_message(), Some(format!("imported {n} of {n}").as_str()));
}

#[test]
fn a_paste_past_the_limit_imports_nothing() {
    let n = super::curl_flow::CURL_IMPORT_LIMIT + 1;
    let mut app = app_with_clip(&named_batch(n));
    let before = app.proj().requests().len();
    import(&mut app);
    assert!(app.modals.is_empty());
    assert_eq!(app.proj().requests().len(), before);
    let (msg, kind) = *app.toasts.entries().last().unwrap();
    assert_eq!(msg, format!("{n} curl commands; import at most {} at a time", n - 1));
    assert_eq!(*kind, crate::components::toast::ToastKind::Error);
}

#[test]
fn enter_on_a_prompt_goes_on_through_the_silent_creates_after_it() {
    let mut app = app_with_clip(&format!("curl https://x/first\n{}", named_batch(30)));
    import(&mut app);
    assert_eq!(prompt(&app).0, "Import curl (1 of 31)");
    app.update(Action::ConfirmTopModal);
    assert!(app.modals.is_empty());
    assert!(slug_named(&app, "N30").is_some());
    assert_eq!(app.toasts.last_message(), Some("imported 31 of 31"));
}

#[test]
fn a_name_an_earlier_command_of_the_batch_took_prompts() {
    let mut app = app_with_clip("# @name A\ncurl https://x/a\n# @name A\ncurl https://x/b");
    import(&mut app);
    assert!(slug_named(&app, "A").is_some());
    assert_eq!(prompt(&app), ("Import curl (2 of 2)".into(), "A 2".into()));
}

#[test]
fn unsaved_edits_meet_the_gate_before_a_silent_create() {
    let mut app = app_with_clip("# @name A\ncurl https://x/a");
    app.update(Action::ForceOpenRequest("main/top".into()));
    app.editor.url = LineInput::new("https://x/edited");
    app.capture_undo();
    import(&mut app);
    assert!(
        matches!(app.modals.top(), Some(Modal::Confirm { title, .. }) if title == "Unsaved changes")
    );
    assert!(slug_named(&app, "A").is_none(), "nothing before the answer");
    app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    assert!(app.modals.is_empty());
    let a = slug_named(&app, "A").expect("created after the answer");
    assert_eq!(app.editor.slug.as_deref(), Some(a.as_str()));
}

/// The test app with `environments/qa.toml` known to the project, then
/// broken on disk: reading what it sets fails.
fn broken_env(clip: &str) -> App {
    let mut app = app_with_clip(clip);
    std::fs::create_dir_all(app.proj().root().join("environments")).unwrap();
    std::fs::write(app.proj().root().join("environments/qa.toml"), "").unwrap();
    app.update(Action::ReloadProjectFiles);
    std::fs::write(app.proj().root().join("environments/qa.toml"), "X = [").unwrap();
    app
}

#[test]
fn a_refused_silent_create_says_why_and_prompts() {
    let mut app = broken_env("# @name N\nexport X=1\ncurl -H \"A: $X\" https://x/n");
    import(&mut app);
    assert_eq!(prompt(&app), ("Import curl".into(), "N".into()));
    let (_, kind) = *app.toasts.entries().last().unwrap();
    assert_eq!(*kind, crate::components::toast::ToastKind::Error);
    assert!(slug_named(&app, "N").is_none());
}

#[test]
fn a_refused_silent_create_after_an_enter_leaves_only_its_own_prompt() {
    let mut app =
        broken_env("curl https://x/a\n# @name N\nexport X=1\ncurl -H \"A: $X\" https://x/n");
    import(&mut app);
    app.update(Action::ConfirmTopModal);
    assert!(slug_named(&app, "GET a").is_some());
    assert_eq!(prompt(&app), ("Import curl (2 of 2)".into(), "N".into()));
    app.update(Action::CancelTopModal);
    assert!(app.modals.is_empty(), "the first prompt did not come back under it");
}

#[test]
fn esc_creates_nothing() {
    let mut app = app_with_clip("curl https://x/users");
    let before = app.proj().requests().len();
    import(&mut app);
    app.update(Action::CancelTopModal);
    assert!(app.modals.is_empty());
    assert_eq!(app.proj().requests().len(), before);
}

#[test]
fn a_name_taken_on_enter_keeps_the_prompt() {
    let mut app = app_with_clip("curl https://x/users");
    import(&mut app);
    set_prompt(&mut app, "top");
    app.update(Action::ConfirmTopModal);
    assert_eq!(prompt(&app), ("Import curl".into(), "top".into()));
    assert!(app.toasts.last_message().unwrap().contains("already exists"));
}

#[test]
fn ignored_flags_show_in_the_summary() {
    let mut app = app_with_clip("curl --compressed -L https://x/a");
    import(&mut app);
    app.update(Action::ConfirmTopModal);
    let (msg, kind) = *app.toasts.entries().last().unwrap();
    assert_eq!(msg, "ignored: --compressed, -L");
    assert_eq!(*kind, crate::components::toast::ToastKind::Warning);
}

#[test]
fn a_batch_runs_one_prompt_per_command_and_each_create_is_its_own_undo() {
    let mut app = app_with_clip(
        "curl https://x/a\nexport T=1\ncurl -H \"A: $T\" https://x/b\ncurl https://x/c",
    );
    import(&mut app);
    assert_eq!(prompt(&app), ("Import curl (1 of 3)".into(), "GET a".into()));
    app.update(Action::ConfirmTopModal);
    assert_eq!(prompt(&app).0, "Import curl (2 of 3)");
    app.update(Action::CancelTopModal);
    assert_eq!(prompt(&app).0, "Import curl (3 of 3)");
    app.update(Action::ConfirmTopModal);
    assert!(app.modals.is_empty());
    let a = slug_named(&app, "GET a").expect("a created");
    let c = slug_named(&app, "GET c").expect("c created");
    assert!(slug_named(&app, "GET b").is_none(), "b was skipped");
    assert_eq!(app.editor.slug.as_deref(), Some(c.as_str()), "the last created is open");
    // `export T=1` is read, not skipped; only `b` used T, and it was skipped.
    assert_eq!(app.toasts.last_message(), Some("imported 2 of 3"));
    app.update(Action::Undo);
    assert!(!app.proj().request_exists(&c));
    assert!(app.proj().request_exists(&a));
}

#[test]
fn an_exported_value_is_saved_as_a_secret_and_one_undo_takes_it_back() {
    let mut app =
        app_with_clip("export TOKEN=abc123\ncurl -H \"Authorization: Bearer $TOKEN\" https://x/me");
    let env = app.proj().active_env().map(|e| app.proj().env_name(e));
    import(&mut app);
    app.update(Action::ConfirmTopModal);
    let p = app.proj();
    assert!(p.variables().vars["TOKEN"].secret);
    assert_eq!(
        p.resolved().values.get("TOKEN").map(String::as_str),
        Some("abc123"),
        "Send resolves it"
    );
    let mut expected = "converted $TOKEN \u{2192} {{TOKEN}}; saved TOKEN as a secret".to_string();
    if let Some(env) = env {
        expected.push_str(&format!(" in {env}"));
    }
    assert_eq!(app.toasts.last_message(), Some(expected.as_str()));
    app.update(Action::Undo);
    assert!(slug_named(&app, "GET me").is_none());
    assert!(
        !app.proj().variables().vars.contains_key("TOKEN"),
        "the one undo took the variable too"
    );
    assert!(!app.proj().resolved().values.contains_key("TOKEN"));
}

#[test]
fn a_value_the_paste_cannot_know_is_declared_with_none() {
    let mut app = app_with_clip(
        "export TOKEN=$(get-token)\ncurl -H \"Authorization: Bearer $TOKEN\" https://x/me",
    );
    import(&mut app);
    app.update(Action::ConfirmTopModal);
    let p = app.proj();
    assert!(p.variables().vars["TOKEN"].secret);
    assert_eq!(
        p.resolved().meta.get("TOKEN"),
        Some(&postui_core::varmodel::VarMeta::MissingSecret),
        "Send asks for it"
    );
    let (msg, kind) = *app.toasts.entries().last().unwrap();
    assert_eq!(
        msg,
        "converted $TOKEN \u{2192} {{TOKEN}}; declared TOKEN as a secret with no value"
    );
    assert_eq!(*kind, crate::components::toast::ToastKind::Warning);
    app.update(Action::Undo);
    assert!(slug_named(&app, "GET me").is_none());
    assert!(
        !app.proj().variables().vars.contains_key("TOKEN"),
        "the one undo took the variable too"
    );
}

#[test]
fn a_variable_the_paste_never_assigns_is_declared_with_none() {
    let mut app = app_with_clip("curl -H \"Authorization: Bearer $TOKEN\" https://x/me");
    import(&mut app);
    app.update(Action::ConfirmTopModal);
    let p = app.proj();
    assert!(p.variables().vars["TOKEN"].secret);
    assert_eq!(
        p.resolved().meta.get("TOKEN"),
        Some(&postui_core::varmodel::VarMeta::MissingSecret)
    );
    assert_eq!(
        app.toasts.last_message(),
        Some("converted $TOKEN \u{2192} {{TOKEN}}; declared TOKEN as a secret with no value")
    );
}

#[test]
fn a_later_value_for_a_name_declared_with_none_is_reported() {
    let mut app = app_with_clip(
        "export T=$(x)\ncurl -H \"A: $T\" https://x/a\nexport T=abc\ncurl -H \"A: $T\" https://x/b",
    );
    import(&mut app);
    app.update(Action::ConfirmTopModal);
    app.update(Action::ConfirmTopModal);
    assert_eq!(
        app.proj().resolved().meta.get("T"),
        Some(&postui_core::varmodel::VarMeta::MissingSecret)
    );
    let msg = app.toasts.last_message().expect("a summary");
    assert!(
        msg.ends_with("; declared T as a secret with no value; did not save a later value of T"),
        "{msg}"
    );
}

#[test]
fn a_variable_the_project_has_is_left_alone() {
    let mut app = app_with_clip("export base=https://pasted\ncurl \"$base/me\"");
    std::fs::write(
        app.proj().root().join("variables.toml"),
        "[base]\ndefault = \"https://mine\"\n",
    )
    .unwrap();
    app.update(Action::ReloadProjectFiles);
    import(&mut app);
    app.update(Action::ConfirmTopModal);
    assert!(slug_named(&app, "GET me").is_some());
    assert_eq!(app.proj().resolved().values.get("base").map(String::as_str), Some("https://mine"));
    assert!(!app.proj().variables().vars["base"].secret);
    assert_eq!(
        app.toasts.last_message(),
        Some("converted $base \u{2192} {{base}}; kept the existing base, not the paste's value"),
        "the request sends the project's value, not the curl's"
    );
    // The same value is no surprise.
    let mut app = app_with_clip("export base=https://mine\ncurl \"$base/me\"");
    std::fs::write(
        app.proj().root().join("variables.toml"),
        "[base]\ndefault = \"https://mine\"\n",
    )
    .unwrap();
    app.update(Action::ReloadProjectFiles);
    import(&mut app);
    app.update(Action::ConfirmTopModal);
    assert_eq!(
        app.toasts.last_message(),
        Some("converted $base \u{2192} {{base}}; kept the existing base")
    );
}

#[test]
fn a_selector_field_is_kept_and_the_import_still_lands() {
    let mut app = app_with_clip("export user_id=5\ncurl \"https://x/users/$user_id\"");
    std::fs::write(
        app.proj().root().join("variables.toml"),
        "[selectors.creds]\nfields = [\"user_id\"]\n",
    )
    .unwrap();
    app.update(Action::ReloadProjectFiles);
    let before = app.proj().requests().len();
    import(&mut app);
    app.update(Action::ConfirmTopModal);
    assert!(app.modals.is_empty(), "the create was not refused");
    assert_eq!(app.proj().requests().len(), before + 1);
    assert!(!app.proj().variables().vars.contains_key("user_id"));
    let msg = app.toasts.last_message().expect("a summary");
    assert!(msg.ends_with("; kept the existing user_id, not the paste's value"), "{msg}");
}

#[test]
fn a_value_only_an_environment_file_sets_is_kept() {
    // Declared as a secret, TOKEN would hide `other`'s own value.
    let mut app = app_with_clip("export TOKEN=old\ncurl -H \"A: $TOKEN\" https://x/me");
    std::fs::create_dir_all(app.proj().root().join("environments")).unwrap();
    std::fs::write(app.proj().root().join("environments/other.toml"), "TOKEN = \"real\"\n")
        .unwrap();
    app.update(Action::ReloadProjectFiles);
    assert!(app.proj().environments().iter().any(|e| e == "other"));
    import(&mut app);
    app.update(Action::ConfirmTopModal);
    assert!(slug_named(&app, "GET me").is_some());
    assert!(!app.proj().variables().vars.contains_key("TOKEN"));
    let msg = app.toasts.last_message().expect("a summary");
    assert!(msg.contains("kept the existing TOKEN"), "{msg}");
    assert!(!msg.contains("saved TOKEN"), "{msg}");
}

#[test]
fn a_reserved_name_is_not_saved_and_not_called_existing() {
    let mut app = app_with_clip("export entries=5 T=1\ncurl \"https://x/me?n=$entries&t=$T\"");
    import(&mut app);
    app.update(Action::ConfirmTopModal);
    assert!(slug_named(&app, "GET me").is_some(), "the other secret still lands");
    assert!(!app.proj().variables().vars.contains_key("entries"));
    assert_eq!(app.proj().resolved().values.get("T").map(String::as_str), Some("1"));
    let (msg, kind) = *app.toasts.entries().last().unwrap();
    assert!(msg.ends_with("; did not save entries (a reserved name)"), "{msg}");
    assert!(!msg.contains("kept"), "{msg}");
    assert_eq!(*kind, crate::components::toast::ToastKind::Warning);
}

#[test]
fn a_later_command_given_another_value_is_told_it_kept_the_first() {
    let mut app = app_with_clip(
        "export T=1\ncurl -H \"A: $T\" https://x/a\nexport T=2\ncurl -H \"A: $T\" https://x/b",
    );
    import(&mut app);
    app.update(Action::ConfirmTopModal);
    app.update(Action::ConfirmTopModal);
    assert_eq!(app.proj().resolved().values.get("T").map(String::as_str), Some("1"));
    let msg = app.toasts.last_message().expect("a summary");
    assert!(msg.ends_with("; kept the first value of T"), "{msg}");
}

#[test]
fn prefills_stay_unique_across_the_batch() {
    let mut app = app_with_clip("curl https://x/a\ncurl https://y/a");
    import(&mut app);
    app.update(Action::ConfirmTopModal);
    assert_eq!(prompt(&app).1, "GET a 2");
}

#[test]
fn a_parse_error_imports_nothing() {
    let mut app = app_with_clip("curl https://x/a\ncurl -H");
    import(&mut app);
    assert!(app.modals.is_empty());
    assert_eq!(app.toasts.last_message(), Some("command 2: -H needs a value"));
}

#[test]
fn a_clipboard_without_curl_says_so() {
    let mut app = app_with_clip("hello there");
    import(&mut app);
    assert!(app.modals.is_empty());
    assert_eq!(app.toasts.last_message(), Some("clipboard doesn't hold a curl command"));
}

#[test]
fn import_over_unsaved_edits_asks_first_and_discard_discards_even_if_every_prompt_is_skipped() {
    let mut app = app_with_clip("curl https://x/a");
    app.update(Action::ForceOpenRequest("main/top".into()));
    app.editor.url = LineInput::new("https://x/edited");
    app.capture_undo();
    import(&mut app);
    assert!(
        matches!(app.modals.top(), Some(Modal::Confirm { title, .. }) if title == "Unsaved changes")
    );
    app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    app.capture_undo();
    assert_eq!(prompt(&app).0, "Import curl");
    assert_eq!(app.editor.url.text(), "https://x/top", "Discard discarded");
    app.update(Action::CancelTopModal);
    assert!(app.modals.is_empty());
    assert_eq!(app.editor.slug.as_deref(), Some("main/top"));
    assert!(!app.editor_holds_unsaved());
    app.update(Action::Undo);
    assert_eq!(app.editor.url.text(), "https://x/edited", "undo brings the edit back");
}

#[test]
fn discarding_a_scratch_request_for_an_import_clears_it() {
    let mut app = app_with_clip("curl https://x/a");
    app.editor.url = LineInput::new("https://x/scratch");
    app.capture_undo();
    assert!(app.editor_holds_unsaved());
    import(&mut app);
    assert!(
        matches!(app.modals.top(), Some(Modal::Confirm { title, .. }) if title == "Unsaved request")
    );
    app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    app.capture_undo();
    assert!(
        app.toasts.messages().iter().any(|m| m.starts_with("Request discarded")),
        "{:?}",
        app.toasts.messages()
    );
    app.update(Action::CancelTopModal);
    assert!(app.modals.is_empty());
    assert_eq!(app.editor.url.text(), "");
    assert!(!app.editor_holds_unsaved());
    assert!(app.editor.saved.is_none(), "a scratch again, with nothing saved to compare to");
    app.update(Action::Undo);
    assert_eq!(app.editor.url.text(), "https://x/scratch", "undo brings the scratch back");
    assert!(app.editor.is_scratch_dirty());
}

#[test]
fn the_folder_menu_offers_import_after_new_request_here() {
    let mut app = app_with_clip("");
    let i = app
        .sidebar
        .rows
        .iter()
        .position(|r| matches!(r, Row::Folder { path, .. } if path == "main/api"))
        .expect("folder row");
    let items = app.context_menu_for(&Hit::SidebarRow(i)).expect("menu");
    let labels: Vec<&str> = items.iter().map(|m| m.label.as_str()).collect();
    let new_here = labels.iter().position(|l| *l == "New request here\u{2026}").unwrap();
    assert_eq!(labels[new_here + 1], "Import curl here\u{2026}");
    assert_eq!(
        items[new_here + 1].action,
        Some(Action::ImportCurl { folder: Some("main/api".into()) })
    );
}

fn click(app: &mut App, hit: Hit) {
    use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    draw(app);
    let r = app.hits.rect_of(&hit).unwrap_or_else(|| panic!("no {hit:?}"));
    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: r.x + 1,
        row: r.y,
        modifiers: KeyModifiers::NONE,
    });
}

#[test]
fn a_click_outside_skips_to_the_next_command() {
    let mut app = app_with_clip("curl https://x/a\ncurl https://x/b");
    import(&mut app);
    assert_eq!(prompt(&app).0, "Import curl (1 of 2)");
    click(&mut app, Hit::ModalOutside);
    assert_eq!(prompt(&app).0, "Import curl (2 of 2)");
    assert!(slug_named(&app, "GET a").is_none());
}

#[test]
fn a_click_outside_the_send_time_secret_prompt_cancels_the_send_like_esc() {
    let mut app = app_with_clip("");
    app.push_modal(Modal::Prompt {
        title: "Secret".into(),
        input: LineInput::new(""),
        kind: PromptKind::SecretValue { name: "token".into(), env: "dev".into(), then_send: true },
        revealed: false,
    });
    click(&mut app, Hit::ModalOutside);
    assert!(app.modals.is_empty());
    assert_eq!(app.toasts.last_message(), Some("send canceled"));
}

#[test]
fn the_cancel_button_skips_to_the_next_command() {
    let mut app = app_with_clip("curl https://x/a\ncurl https://x/b");
    import(&mut app);
    assert_eq!(prompt(&app).0, "Import curl (1 of 2)");
    click(&mut app, Hit::ModalCancel);
    assert_eq!(prompt(&app).0, "Import curl (2 of 2)");
    assert!(slug_named(&app, "GET a").is_none());
}

#[test]
fn vims_command_line_reaches_import_by_verb_and_by_the_first_ctrl_n() {
    for keys in [":import<CR>", ":imp<CR>", ":curl<C-n><CR>"] {
        let mut app = app_with_clip("curl https://x/users");
        app.use_profile(KeyProfile::Vim);
        draw(&mut app);
        feed(&mut app, keys);
        assert_eq!(prompt(&app).0, "Import curl", "{keys}");
    }
}

#[test]
fn vims_copycurl_verb_copies_the_open_request() {
    let (mut app, _dir, out) = copy_app();
    app.use_profile(KeyProfile::Vim);
    app.update(Action::ForceOpenRequest("main/top".into()));
    draw(&mut app);
    feed(&mut app, ":copycurl<CR>");
    assert_eq!(copied(&out).as_deref(), Some(&*json_get("https://x/top")));
}

fn footer_labels(app: &App) -> Vec<String> {
    app.modals.footer_chips().unwrap().into_iter().map(|(_, l, _)| l).collect()
}

#[test]
fn a_batch_prompt_says_skip_and_a_single_one_says_cancel() {
    let mut app = app_with_clip("curl https://x/a\ncurl https://x/b");
    import(&mut app);
    let screen = super::tests::rendered_text_at(&mut app, 160, 45);
    assert!(screen.contains("Skip") && !screen.contains("Cancel"), "{screen}");
    assert!(footer_labels(&app).contains(&"skip".to_string()), "{:?}", footer_labels(&app));
    let mut one = app_with_clip("curl https://x/a");
    import(&mut one);
    let screen = super::tests::rendered_text_at(&mut one, 160, 45);
    assert!(screen.contains("Cancel") && !screen.contains("Skip"), "{screen}");
    assert!(footer_labels(&one).contains(&"cancel".to_string()));
}

#[test]
fn the_aimed_skip_button_is_named_skip() {
    let mut app = app_with_clip("curl https://x/a\ncurl https://x/b");
    import(&mut app);
    // ↓ closes the field onto the button row (Confirm aimed); ← aims Skip.
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
    let labels = footer_labels(&app);
    assert!(
        labels.iter().filter(|l| *l == "skip").count() == 2,
        "enter and esc both skip: {labels:?}"
    );
}

#[test]
fn the_prompt_shows_the_method_url_and_ignored_flags() {
    let mut app = app_with_clip("curl --compressed -X POST https://x/items -d a=1");
    import(&mut app);
    let screen = super::tests::rendered_text_at(&mut app, 160, 45);
    assert!(screen.contains("POST https://x/items"), "{screen}");
    assert!(screen.contains("ignores --compressed"), "{screen}");
    let mut clean = app_with_clip("curl https://x/items");
    import(&mut clean);
    assert!(!super::tests::rendered_text_at(&mut clean, 160, 45).contains("ignores"));
}

#[test]
fn esc_skips_to_the_next_command_in_both_profiles() {
    for profile in [KeyProfile::Arrows, KeyProfile::Vim] {
        let mut app = app_with_clip("curl https://x/a\ncurl https://x/b");
        app.use_profile(profile);
        draw(&mut app);
        import(&mut app);
        draw(&mut app);
        assert_eq!(prompt(&app).0, "Import curl (1 of 2)", "{profile:?}");
        // Arrows may first close the field, then aim the buttons; vim goes
        // Insert → Normal → cancel. Press until the prompt changes.
        for _ in 0..3 {
            feed(&mut app, "<Esc>");
            draw(&mut app);
            if prompt(&app).0 != "Import curl (1 of 2)" {
                break;
            }
        }
        assert_eq!(prompt(&app).0, "Import curl (2 of 2)", "{profile:?}");
        assert!(slug_named(&app, "GET a").is_none(), "{profile:?}: a was skipped");
        if profile == KeyProfile::Vim {
            assert_eq!(app.mode_indicator(), Some("INSERT"), "the next prompt opens in Insert");
        }
    }
}

/// A test app whose clipboard writes land in the returned file.
fn copy_app() -> (App, tempfile::TempDir, std::path::PathBuf) {
    let mut app = App::new_for_test();
    postui_core::fixtures::save_request(app.proj().root(), "main/top", &req("https://x/top"))
        .unwrap();
    let other = postui_core::model::HttpRequest::from_toml_str(
        "method = \"POST\"\nurl = \"https://x/other\"\n[headers]\nX-A = \"1\"\n",
    )
    .unwrap();
    postui_core::fixtures::save_request(app.proj().root(), "main/other", &other).unwrap();
    app.update(Action::RefreshSidebar);
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("clip.txt");
    let cmd = format!("cat > {}", out.to_string_lossy());
    app.set_clipboard_for_test(crate::clipboard::Clipboard::new_for_test(Some(cmd), 65536));
    (app, dir, out)
}

fn copied(out: &std::path::Path) -> Option<String> {
    std::fs::read_to_string(out).ok()
}

/// A plain GET of `url` as Copy as curl writes it: postui's own `Accept`
/// is on the wire, so it is in the command (task #174).
fn json_get(url: &str) -> String {
    format!("curl '{url}' \\\n  -H 'Accept: application/json'")
}

#[test]
fn copy_as_curl_copies_the_open_request_with_unsaved_edits() {
    let (mut app, _dir, out) = copy_app();
    app.update(Action::ForceOpenRequest("main/top".into()));
    app.editor.url = LineInput::new("https://x/edited");
    app.update(Action::CopyAsCurl(None));
    assert_eq!(copied(&out).as_deref(), Some(&*json_get("https://x/edited")));
    assert_eq!(app.toasts.last_message(), Some("Copied as curl"));
}

#[test]
fn copy_on_a_closed_request_reads_its_file_without_opening_it() {
    let (mut app, _dir, out) = copy_app();
    app.update(Action::ForceOpenRequest("main/top".into()));
    app.update(Action::CopyAsCurl(Some("main/other".into())));
    assert_eq!(
        copied(&out).as_deref(),
        Some(
            "curl -X POST 'https://x/other' \\\n  -H 'X-A: 1' \\\n  -H 'Accept: application/json'"
        )
    );
    assert!(app.proj().held_request("main/other").is_none(), "not held");
    assert_eq!(app.editor.slug.as_deref(), Some("main/top"), "editor untouched");
}

#[test]
fn the_open_rows_copy_uses_the_live_editor() {
    let (mut app, _dir, out) = copy_app();
    app.update(Action::ForceOpenRequest("main/top".into()));
    app.editor.url = LineInput::new("https://x/edited");
    app.update(Action::CopyAsCurl(Some("main/top".into())));
    assert_eq!(copied(&out).as_deref(), Some(&*json_get("https://x/edited")));
}

#[test]
fn an_empty_url_copies_nothing() {
    let (mut app, _dir, out) = copy_app();
    app.editor.url = LineInput::new("");
    app.update(Action::CopyAsCurl(None));
    assert_eq!(copied(&out), None);
    assert_eq!(app.toasts.last_message(), Some("cannot copy: URL is empty"));
}

#[test]
fn a_closed_request_with_an_empty_url_copies_nothing() {
    for url in ["", "   "] {
        let (mut app, _dir, out) = copy_app();
        postui_core::fixtures::save_request(app.proj().root(), "main/blank", &req(url)).unwrap();
        app.update(Action::RefreshSidebar);
        app.update(Action::ForceOpenRequest("main/top".into()));
        app.update(Action::CopyAsCurl(Some("main/blank".into())));
        assert_eq!(copied(&out), None, "{url:?}");
        let (msg, kind) = *app.toasts.entries().last().unwrap();
        assert_eq!(msg, "cannot copy: URL is empty");
        assert_eq!(*kind, crate::components::toast::ToastKind::Warning);
    }
}

#[test]
fn unresolved_variables_copy_nothing() {
    let (mut app, _dir, out) = copy_app();
    app.update(Action::ForceOpenRequest("main/top".into()));
    app.editor.url = LineInput::new("https://x/{{missing}}");
    app.update(Action::CopyAsCurl(None));
    assert_eq!(copied(&out), None);
    let (msg, kind) = *app.toasts.entries().last().unwrap();
    assert!(msg.contains("missing"), "{msg}");
    assert_eq!(*kind, crate::components::toast::ToastKind::Error);
}

#[test]
fn a_resolved_secret_is_noted_on_the_toast() {
    let dir = tempfile::tempdir().unwrap();
    postui_core::fixtures::init_project(dir.path(), Some("demo")).unwrap();
    postui_core::fixtures::ensure_project(dir.path()).unwrap(); // seeds the `main` space
    std::fs::write(
        dir.path().join("variables.toml"),
        "[api_key]\ndescription = \"service key\"\nsecret = true\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("environments/qa.toml"), "").unwrap();
    postui_core::fixtures::save_local_state(
        dir.path(),
        &postui_core::project::LocalState { environment: Some("qa".into()), ..Default::default() },
    )
    .unwrap();
    let sec = postui_core::model::HttpRequest::from_toml_str(
        "url = \"https://x\"\n[headers]\nAuthorization = \"Bearer {{api_key}}\"\n",
    )
    .unwrap();
    postui_core::fixtures::save_request(dir.path(), "main/sec", &sec).unwrap();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::with_root(tx, dir.path().to_path_buf());
    app.update(Action::VarEdit(crate::components::varmanager::VarEditOp::SetSecretValue {
        env: "qa".into(),
        name: "api_key".into(),
        value: "sk-1".into(),
    }));
    let out = dir.path().join("clip.txt");
    let cmd = format!("cat > {}", out.to_string_lossy());
    app.set_clipboard_for_test(crate::clipboard::Clipboard::new_for_test(Some(cmd), 65536));
    app.update(Action::CopyAsCurl(Some("main/sec".into())));
    assert!(copied(&out).unwrap().contains("Bearer sk-1"), "fully resolved (D2)");
    assert_eq!(app.toasts.last_message(), Some("Copied as curl \u{2014} includes secret values"));
}

#[test]
fn the_palette_lists_copy_as_curl() {
    let cmd = crate::components::palette::all_commands()
        .into_iter()
        .find(|c| c.id == "request-copy-curl")
        .expect("palette command");
    assert_eq!(cmd.name, "Request: copy as curl");
    assert_eq!(cmd.action, Action::CopyAsCurl(None));
}

#[test]
fn the_request_menu_offers_copy_as_curl_after_duplicate() {
    let (mut app, _dir, _out) = copy_app();
    let i = app.sidebar.row_of("main/other").expect("row");
    let items = app.context_menu_for(&Hit::SidebarRow(i)).expect("menu");
    let labels: Vec<&str> = items.iter().map(|m| m.label.as_str()).collect();
    let dup = labels.iter().position(|l| *l == "Duplicate").unwrap();
    assert_eq!(labels[dup + 1], "Copy as curl");
    assert_eq!(items[dup + 1].action, Some(Action::CopyAsCurl(Some("main/other".into()))));
}

// Replace a request with curl (spec
// `docs/superpowers/specs/2026-10-14-replace-with-curl-design.md`).

fn replace(app: &mut App, slug: Option<&str>) {
    app.update(Action::ReplaceWithCurl(slug.map(str::to_string)));
    app.capture_undo();
}

/// `app_with_clip`, with `main/kept` open: a named request with params,
/// headers, a body, a jq filter and a request variable.
fn kept_app(clip: &str) -> App {
    let mut app = app_with_clip(clip);
    let kept = postui_core::model::HttpRequest::from_toml_str(
        "name = \"Kept\"\nurl = \"https://x/old\"\njq = \".a\"\n\
         [params]\np = \"1\"\n[headers]\nX-Old = \"1\"\n[variables]\nv = \"1\"\n",
    )
    .unwrap();
    postui_core::fixtures::save_request(app.proj().root(), "main/kept", &kept).unwrap();
    app.update(Action::RefreshSidebar);
    app.update(Action::ForceOpenRequest("main/kept".into()));
    app.capture_undo();
    app
}

#[test]
fn replace_puts_the_curl_in_the_editor_and_keeps_name_jq_and_request_variables() {
    let mut app = kept_app(r#"curl -X POST -k 'https://x/new?q=1' -H 'X-New: 2' -d '{"b":2}'"#);
    let before = app.editor.current_request();
    replace(&mut app, None);
    let now = app.editor.current_request();
    assert_eq!(now.method, postui_core::model::Method::Post);
    assert_eq!(now.url, "https://x/new?q=1");
    assert!(now.params.is_empty(), "the query rides in the URL");
    assert_eq!(now.headers.keys().collect::<Vec<_>>(), ["X-New"]);
    assert_eq!(now.body, Some(postui_core::model::Body::Json { text: r#"{"b":2}"#.into() }));
    assert!(now.insecure);
    assert_eq!(now.name.as_deref(), Some("Kept"));
    assert_eq!(now.jq.as_deref(), Some(".a"));
    assert_eq!(now.variables.keys().collect::<Vec<_>>(), ["v"]);
    assert!(app.editor_holds_unsaved(), "unsaved until Save");
    let saved = postui_core::fixtures::load_request(app.proj().root(), "main/kept").unwrap();
    assert_eq!(saved.url, "https://x/old", "the file is untouched");
    let (msg, kind) = *app.toasts.entries().last().unwrap();
    assert!(msg.starts_with("Replaced Kept from curl"), "{msg}");
    assert!(msg.contains("undoes"), "{msg}");
    assert_eq!(*kind, crate::components::toast::ToastKind::Success);
    app.update(Action::Undo);
    assert_eq!(app.editor.current_request(), before, "one undo restores it");
    assert!(!app.editor_holds_unsaved());
}

/// Suite checks R10: the TUI carries `[checks]` unseen through a save, a
/// duplicate, a replace with curl and its undo.
#[test]
fn checks_ride_through_save_duplicate_replace_and_undo() {
    let mut app = app_with_clip("curl https://x/new");
    let text =
        "name = \"Kept\"\nurl = \"https://x/old\"\n\n[checks]\nstatus = [200, 201]\njq = ['.ok']\n";
    let kept = postui_core::model::HttpRequest::from_toml_str(text).unwrap();
    let checks = kept.checks.clone();
    postui_core::fixtures::save_request(app.proj().root(), "main/kept", &kept).unwrap();
    app.update(Action::RefreshSidebar);
    app.update(Action::ForceOpenRequest("main/kept".into()));
    app.capture_undo();
    let load = |app: &App, slug: &str| {
        postui_core::fixtures::load_request(app.proj().root(), slug).unwrap().checks
    };

    app.editor.url = crate::components::line_input::LineInput::new("https://x/edited");
    app.capture_undo();
    app.update(Action::SaveRequest);
    assert_eq!(load(&app, "main/kept").status, checks.status);
    assert_eq!(load(&app, "main/kept"), checks, "a save keeps them");

    app.sidebar.select_slug("main/kept");
    app.update(Action::DuplicateRequest);
    assert_eq!(load(&app, "main/kept-copy"), checks, "a duplicate keeps them");

    app.update(Action::ForceOpenRequest("main/kept".into()));
    app.capture_undo();
    replace(&mut app, None);
    assert_eq!(app.editor.current_request().url, "https://x/new");
    assert_eq!(app.editor.current_request().checks, checks, "a replace keeps them");
    app.update(Action::Undo);
    assert_eq!(app.editor.current_request().url, "https://x/edited");
    assert_eq!(app.editor.current_request().checks, checks, "and so does its undo");
}

/// Suite compare spec §9 (C17): the TUI carries `[compare]` unseen through
/// a save, a duplicate, a replace with curl and its undo, as it carries
/// `[checks]`.
#[test]
fn compare_rides_through_save_duplicate_replace_and_undo() {
    let mut app = app_with_clip("curl https://x/new");
    let text = "name = \"Kept\"\nurl = \"https://x/old\"\n\n[compare]\nskip_headers = [\"etag\"]\n\
                skip = ['.t']\n";
    let kept = postui_core::model::HttpRequest::from_toml_str(text).unwrap();
    let compare = kept.compare.clone();
    assert!(!compare.is_empty());
    postui_core::fixtures::save_request(app.proj().root(), "main/kept", &kept).unwrap();
    app.update(Action::RefreshSidebar);
    app.update(Action::ForceOpenRequest("main/kept".into()));
    app.capture_undo();
    let load = |app: &App, slug: &str| {
        postui_core::fixtures::load_request(app.proj().root(), slug).unwrap().compare
    };

    app.editor.url = crate::components::line_input::LineInput::new("https://x/edited");
    app.capture_undo();
    app.update(Action::SaveRequest);
    assert_eq!(load(&app, "main/kept"), compare, "a save keeps it");

    app.sidebar.select_slug("main/kept");
    app.update(Action::DuplicateRequest);
    assert_eq!(load(&app, "main/kept-copy"), compare, "a duplicate keeps it");

    app.update(Action::ForceOpenRequest("main/kept".into()));
    app.capture_undo();
    replace(&mut app, None);
    assert_eq!(app.editor.current_request().url, "https://x/new");
    assert_eq!(app.editor.current_request().compare, compare, "a replace keeps it");
    app.update(Action::Undo);
    assert_eq!(app.editor.current_request().url, "https://x/edited");
    assert_eq!(app.editor.current_request().compare, compare, "and so does its undo");
}

/// Spec 30, amendment A11: the views, the scratch, what is current and
/// the switch all ride through a replace.
#[test]
fn replace_with_curl_keeps_views_scratch_and_current() {
    let mut app = app_with_clip("curl https://x/new");
    let kept = postui_core::model::HttpRequest::from_toml_str(
        "url = \"https://x/old\"\n\n[[jq_view]]\nname = \"names\"\nfilter = \".items[].name\"\n",
    )
    .unwrap();
    postui_core::fixtures::save_request(app.proj().root(), "main/kept", &kept).unwrap();
    app.update(Action::RefreshSidebar);
    app.update(Action::ForceOpenRequest("main/kept".into()));
    app.editor.jq_pick("names");
    // A file may still hold text with no view under a current view, as
    // before amendment C12; a replace keeps it all the same.
    app.editor.jq = ".s".into();
    app.capture_undo();
    let before = app.editor.current_request();
    replace(&mut app, None);
    let now = app.editor.current_request();
    assert_eq!(now.url, "https://x/new");
    assert_eq!(now.jq_views, before.jq_views);
    assert_eq!(now.jq.as_deref(), Some(".s"));
    assert_eq!(now.jq_current.as_deref(), Some("names"));
    assert!(now.jq_enabled);
}

#[test]
fn undo_restores_the_edits_first_then_the_declarations() {
    let mut app = kept_app("export TOKEN=abc\ncurl -H \"A: $TOKEN\" https://x/new");
    app.editor.url = LineInput::new("https://x/edited");
    app.capture_undo();
    let edited = app.editor.current_request();
    replace(&mut app, None);
    assert_eq!(app.editor.url.text(), "https://x/new");
    assert!(app.proj().variables().vars["TOKEN"].secret);
    assert_eq!(app.proj().resolved().values.get("TOKEN").map(String::as_str), Some("abc"));
    let msg = app.toasts.last_message().unwrap();
    assert!(
        msg.contains("; converted $TOKEN \u{2192} {{TOKEN}}; saved TOKEN as a secret"),
        "{msg}"
    );
    app.update(Action::Undo);
    assert_eq!(app.editor.current_request(), edited, "the unsaved edit is back");
    assert!(app.proj().variables().vars.contains_key("TOKEN"), "declarations are the next step");
    app.update(Action::Undo);
    assert!(!app.proj().variables().vars.contains_key("TOKEN"));
    assert_eq!(app.editor.current_request(), edited, "the editor stays as it was");
    let msg = app.toasts.last_message().unwrap();
    assert!(msg.contains("variable TOKEN"), "the toast names what it undid: {msg}");
}

#[test]
fn several_commands_refuse_and_change_nothing() {
    let mut app = kept_app("curl https://x/a\ncurl https://x/b");
    let before = app.editor.current_request();
    replace(&mut app, None);
    assert_eq!(app.editor.current_request(), before);
    let (msg, kind) = *app.toasts.entries().last().unwrap();
    assert_eq!(msg, "clipboard holds 2 curl commands; replace takes one");
    assert_eq!(*kind, crate::components::toast::ToastKind::Error);
    let mut app = kept_app("hello there");
    replace(&mut app, None);
    assert_eq!(app.editor.current_request(), before);
    assert_eq!(app.toasts.last_message(), Some("clipboard doesn't hold a curl command"));
}

#[test]
fn a_row_that_is_not_open_is_opened_through_the_dirty_gate_then_replaced() {
    let mut app = kept_app("curl https://x/new");
    app.editor.url = LineInput::new("https://x/edited");
    app.capture_undo();
    replace(&mut app, Some("main/top"));
    assert!(
        matches!(app.modals.top(), Some(Modal::Confirm { title, .. }) if title == "Unsaved changes")
    );
    app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    app.capture_undo();
    assert!(app.modals.is_empty());
    assert_eq!(app.editor.slug.as_deref(), Some("main/top"));
    assert_eq!(app.editor.url.text(), "https://x/new");
    assert!(app.toasts.last_message().unwrap().starts_with("Replaced top from curl"));
    // A clean editor goes straight through.
    app.update(Action::DiscardChanges);
    app.capture_undo();
    replace(&mut app, Some("main/api/ping"));
    assert!(app.modals.is_empty());
    assert_eq!(app.editor.slug.as_deref(), Some("main/api/ping"));
    assert_eq!(app.editor.url.text(), "https://x/new");
    // The open and the replace share one input event; the replace is
    // still its own undo step.
    app.update(Action::Undo);
    assert_eq!(app.editor.slug.as_deref(), Some("main/api/ping"));
    assert_eq!(app.editor.url.text(), "https://x/ping");
    assert!(!app.editor_holds_unsaved());
}

#[test]
fn undo_after_replacing_a_row_that_was_not_open_restores_it_before_the_declarations() {
    let mut app = kept_app("export TOKEN=abc\ncurl -H \"A: $TOKEN\" https://x/new");
    replace(&mut app, Some("main/top"));
    assert_eq!(app.editor.slug.as_deref(), Some("main/top"));
    assert_eq!(app.editor.url.text(), "https://x/new");
    app.update(Action::Undo);
    assert_eq!(app.editor.url.text(), "https://x/top", "the editor change first");
    assert!(app.proj().variables().vars.contains_key("TOKEN"));
    app.update(Action::Undo);
    assert!(!app.proj().variables().vars.contains_key("TOKEN"));
    assert_eq!(app.editor.url.text(), "https://x/top");
}

#[test]
fn a_clipboard_without_curl_toasts_before_the_dirty_gate() {
    let mut app = kept_app("hello there");
    app.editor.url = LineInput::new("https://x/edited");
    app.capture_undo();
    replace(&mut app, Some("main/top"));
    assert!(app.modals.is_empty());
    assert_eq!(app.editor.slug.as_deref(), Some("main/kept"));
    assert_eq!(app.toasts.last_message(), Some("clipboard doesn't hold a curl command"));
}

#[test]
fn a_request_variable_counts_as_kept() {
    let mut app = kept_app("export v=2\ncurl -H \"A: $v\" https://x/new");
    replace(&mut app, None);
    assert!(!app.proj().variables().vars.contains_key("v"), "not declared over it");
    let msg = app.toasts.last_message().unwrap();
    assert!(msg.contains("kept the existing v"), "{msg}");
}

#[test]
fn ignored_flags_make_the_replace_toast_a_warning() {
    let mut app = kept_app("curl --compressed https://x/new");
    replace(&mut app, None);
    let (msg, kind) = *app.toasts.entries().last().unwrap();
    assert!(msg.starts_with("Replaced Kept from curl"), "{msg}");
    assert!(msg.contains("from curl; ignored: --compressed \u{2014} "), "{msg}");
    assert!(msg.ends_with(" undoes"), "{msg}");
    assert_eq!(*kind, crate::components::toast::ToastKind::Warning);
}

#[test]
fn a_scratch_request_is_replaced_in_place() {
    let mut app = app_with_clip("curl https://x/new");
    replace(&mut app, None);
    assert_eq!(app.editor.slug, None);
    assert_eq!(app.editor.url.text(), "https://x/new");
    assert!(
        app.toasts.last_message().unwrap().starts_with("Replaced the unsaved request from curl")
    );
}

#[test]
fn an_unreadable_environment_refuses_the_replace() {
    let mut app = kept_app("curl -H \"A: $OTHER\" https://x/new");
    let before = app.editor.current_request();
    std::fs::create_dir_all(app.proj().root().join("environments")).unwrap();
    std::fs::write(app.proj().root().join("environments/qa.toml"), "").unwrap();
    app.update(Action::ReloadProjectFiles);
    std::fs::write(app.proj().root().join("environments/qa.toml"), "TOKEN = [").unwrap();
    replace(&mut app, None);
    assert_eq!(app.editor.current_request(), before, "nothing changed");
    assert!(!app.proj().variables().vars.contains_key("OTHER"));
    let (_, kind) = *app.toasts.entries().last().unwrap();
    assert_eq!(*kind, crate::components::toast::ToastKind::Error);
}

// Replace spec §6 (task #148): a `# @name` comment renames.

/// The file at `slug`, read straight off the disk.
fn on_disk(app: &App, slug: &str) -> Option<postui_core::model::HttpRequest> {
    postui_core::fixtures::load_request(app.proj().root(), slug).ok()
}

#[test]
fn a_name_comment_renames_the_open_request_and_undo_takes_it_back_after_the_edit() {
    let mut app = kept_app("# @name Fresh\nexport TOKEN=abc\ncurl -H \"A: $TOKEN\" https://x/new");
    let before = app.editor.current_request();
    replace(&mut app, None);
    // N1: the rename is on disk at once; the fields are unsaved edits.
    assert_eq!(app.editor.slug.as_deref(), Some("main/fresh"));
    assert_eq!(app.editor.name.as_deref(), Some("Fresh"));
    assert!(on_disk(&app, "main/kept").is_none(), "the file moved");
    let moved = on_disk(&app, "main/fresh").expect("renamed file");
    assert_eq!((moved.name.as_deref(), moved.url.as_str()), (Some("Fresh"), "https://x/old"));
    assert_eq!(app.editor.url.text(), "https://x/new");
    assert!(app.editor_holds_unsaved());
    assert_eq!(slug_named(&app, "Fresh").as_deref(), Some("main/fresh"));
    let msg = app.toasts.last_message().unwrap();
    assert!(msg.starts_with("Replaced Kept from curl, renamed to Fresh; "), "{msg}");
    assert!(msg.ends_with(" undoes"), "{msg}");
    // Undo: the editor change, then the rename, then the declarations.
    app.update(Action::Undo);
    assert_eq!(app.editor.slug.as_deref(), Some("main/fresh"));
    assert_eq!(app.editor.url.text(), "https://x/old");
    assert_eq!(app.editor.name.as_deref(), Some("Fresh"));
    assert!(!app.editor_holds_unsaved(), "the name matches the file");
    app.update(Action::Undo);
    assert_eq!(app.editor.slug.as_deref(), Some("main/kept"));
    assert_eq!(app.editor.current_request(), before);
    assert!(!app.editor_holds_unsaved());
    assert!(app.proj().variables().vars.contains_key("TOKEN"));
    app.update(Action::Undo);
    assert!(!app.proj().variables().vars.contains_key("TOKEN"));
    assert_eq!(app.editor.current_request(), before);
    // Redo walks the same three steps forward.
    app.update(Action::Redo);
    assert!(app.proj().variables().vars.contains_key("TOKEN"));
    app.update(Action::Redo);
    assert_eq!(app.editor.slug.as_deref(), Some("main/fresh"));
    assert_eq!(app.editor.url.text(), "https://x/old");
    assert!(!app.editor_holds_unsaved());
    app.update(Action::Redo);
    assert_eq!(app.editor.slug.as_deref(), Some("main/fresh"));
    assert_eq!(app.editor.url.text(), "https://x/new");
    assert_eq!(app.editor.name.as_deref(), Some("Fresh"));
    assert!(app.editor_holds_unsaved());
}

#[test]
fn discard_after_a_renaming_replace_keeps_the_rename() {
    let mut app = kept_app("# @name Fresh\ncurl https://x/new");
    replace(&mut app, None);
    app.update(Action::DiscardChanges);
    app.capture_undo();
    assert_eq!(app.editor.slug.as_deref(), Some("main/fresh"));
    assert_eq!(app.editor.name.as_deref(), Some("Fresh"));
    assert_eq!(app.editor.url.text(), "https://x/old");
    assert!(!app.editor_holds_unsaved());
}

/// A rename that keeps the slug (only `name` changes) still leaves the
/// editor change its own step, with the new name on both sides.
#[test]
fn a_rename_that_keeps_the_slug_is_not_recorded_as_an_editor_edit() {
    let mut app = kept_app("# @name Kept!\ncurl https://x/new");
    replace(&mut app, None);
    assert_eq!(app.editor.slug.as_deref(), Some("main/kept"));
    assert_eq!(on_disk(&app, "main/kept").unwrap().name.as_deref(), Some("Kept!"));
    app.update(Action::Undo);
    assert_eq!(app.editor.url.text(), "https://x/old");
    assert_eq!(app.editor.name.as_deref(), Some("Kept!"));
    assert!(!app.editor_holds_unsaved());
    app.update(Action::Undo);
    assert_eq!(app.editor.name.as_deref(), Some("Kept"));
    assert_eq!(on_disk(&app, "main/kept").unwrap().name.as_deref(), Some("Kept"));
    assert!(!app.editor_holds_unsaved());
}

#[test]
fn a_name_comment_renames_a_row_that_was_not_open() {
    let mut app = kept_app("# @name Topper\ncurl https://x/new");
    replace(&mut app, Some("main/top"));
    assert_eq!(app.editor.slug.as_deref(), Some("main/topper"));
    assert_eq!(app.editor.url.text(), "https://x/new");
    let msg = app.toasts.last_message().unwrap();
    assert!(msg.starts_with("Replaced top from curl, renamed to Topper"), "{msg}");
    app.update(Action::Undo);
    assert_eq!(app.editor.slug.as_deref(), Some("main/topper"));
    assert_eq!(app.editor.url.text(), "https://x/top");
    app.update(Action::Undo);
    assert_eq!(app.editor.slug.as_deref(), Some("main/top"));
    assert!(!app.editor_holds_unsaved());
}

/// Spec 2026-11-03 create folders F29 (replacing N3's "a name with a `/`
/// reads from the space's top"): the name is the part after the last
/// `/`, and the request stays in its folder. Only an import reads the
/// folders, so replaying the paste that imported a request renames
/// nothing.
#[test]
fn a_name_comment_takes_the_part_after_its_last_slash() {
    let mut app = app_with_clip("# @name api/List users\ncurl https://x/new");
    replace(&mut app, Some("main/api/ping"));
    assert_eq!(app.editor.slug.as_deref(), Some("main/api/list-users"));
    assert_eq!(app.editor.name.as_deref(), Some("List users"));
    assert_eq!(app.editor.url.text(), "https://x/new");
    // The paste that names it as it is renames nothing, folders and all.
    let mut app = app_with_clip("# @name other/ping\ncurl https://x/new");
    replace(&mut app, Some("main/api/ping"));
    assert_eq!(app.editor.slug.as_deref(), Some("main/api/ping"));
    assert!(app.toasts.last_message().unwrap().starts_with("Replaced ping from curl \u{2014}"));
}

/// #206: in a hand-made folder whose name `slugify` would change (`old-`,
/// `-wip`), the request's own name renames nothing and a new name stays in
/// that folder. (A hand-made space is the core's
/// `a_hand_made_space_keeps_its_creates_and_renames`.)
#[test]
fn a_name_comment_keeps_a_hand_made_folder() {
    for slug in ["main/old-/ping", "main/-wip/ping"] {
        let folder = slug.rsplit_once('/').unwrap().0;
        let mut app = app_with_clip("# @name ping\ncurl https://x/new");
        postui_core::fixtures::save_request(app.proj().root(), slug, &req("https://x/old"))
            .unwrap();
        app.update(Action::RefreshSidebar);
        replace(&mut app, Some(slug));
        assert_eq!(app.editor.slug.as_deref(), Some(slug), "{:?}", app.toasts.messages());
        let msg = app.toasts.last_message().unwrap();
        assert!(msg.starts_with("Replaced ping from curl \u{2014}"), "{slug}: {msg}");

        let mut app = app_with_clip("# @name Pong\ncurl https://x/new");
        postui_core::fixtures::save_request(app.proj().root(), slug, &req("https://x/old"))
            .unwrap();
        app.update(Action::RefreshSidebar);
        replace(&mut app, Some(slug));
        let want = format!("{folder}/pong");
        assert_eq!(app.editor.slug.as_deref(), Some(want.as_str()), "{:?}", app.toasts.messages());
    }
}

/// A name keeps the request in its folder.
#[test]
fn a_bare_name_comment_keeps_the_request_folder() {
    let mut app = app_with_clip("# @name Pong\ncurl https://x/new");
    replace(&mut app, Some("main/api/ping"));
    assert_eq!(app.editor.slug.as_deref(), Some("main/api/pong"));
    assert_eq!(app.editor.name.as_deref(), Some("Pong"));
}

/// N2: a `# @name` whose part after its last `/` is empty refuses before
/// the dirty gate, as an empty name does, and changes nothing.
#[test]
fn an_empty_name_refuses_before_the_dirty_gate() {
    let mut app = kept_app("# @name sub/\ncurl https://x/new");
    app.editor.url = LineInput::new("https://x/edited");
    app.capture_undo();
    let edited = app.editor.current_request();
    replace(&mut app, Some("main/api/ping"));
    assert!(app.modals.is_empty(), "no gate");
    assert_eq!(app.editor.current_request(), edited);
    assert_eq!(on_disk(&app, "main/api/ping").unwrap().url, "https://x/ping");
    assert_eq!(app.toasts.last_message(), Some("cannot replace: request name cannot be empty"));
}

/// N2: the rename's refusal comes before the dirty gate and changes
/// nothing.
#[test]
fn a_taken_name_refuses_before_the_dirty_gate() {
    let mut app = kept_app("# @name PONG\ncurl https://x/new");
    let pong = req("https://x/pong");
    postui_core::fixtures::save_request(app.proj().root(), "main/api/pong", &pong).unwrap();
    app.update(Action::RefreshSidebar);
    app.editor.url = LineInput::new("https://x/edited");
    app.capture_undo();
    let edited = app.editor.current_request();
    replace(&mut app, Some("main/api/ping"));
    assert!(app.modals.is_empty(), "no gate");
    assert_eq!(app.editor.slug.as_deref(), Some("main/kept"));
    assert_eq!(app.editor.current_request(), edited);
    assert_eq!(on_disk(&app, "main/api/ping").unwrap().url, "https://x/ping");
    assert_eq!(
        app.toasts.last_message(),
        Some("cannot replace: a request named \"PONG\" already exists here")
    );
    // The open request refuses the same way.
    let mut app = kept_app("# @name TOP\ncurl https://x/new");
    let before = app.editor.current_request();
    replace(&mut app, None);
    assert_eq!(app.editor.slug.as_deref(), Some("main/kept"));
    assert_eq!(app.editor.current_request(), before);
    assert_eq!(
        app.toasts.last_message(),
        Some("cannot replace: a request named \"TOP\" already exists here")
    );
}

/// A name taken while the dirty gate was up: the rename toasts why and the
/// replace still lands under the old name, so the declarations it made are
/// never left without the request that uses them.
#[test]
fn a_rename_refused_after_the_gate_still_replaces_under_the_old_name() {
    let mut app = kept_app("# @name Fresh\nexport TOKEN=abc\ncurl -H \"A: $TOKEN\" https://x/new");
    app.editor.url = LineInput::new("https://x/edited");
    app.capture_undo();
    replace(&mut app, Some("main/top"));
    assert!(matches!(app.modals.top(), Some(Modal::Confirm { .. })), "the gate");
    let mut taken = req("https://x/fresh");
    taken.name = Some("Fresh".into());
    postui_core::fixtures::save_request(app.proj().root(), "main/fresh", &taken).unwrap();
    app.update(Action::RefreshSidebar);
    app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    app.capture_undo();
    assert!(!app.last_action_failed, "the replace itself landed");
    assert_eq!(app.editor.slug.as_deref(), Some("main/top"));
    assert_eq!(app.editor.url.text(), "https://x/new");
    assert!(app.proj().variables().vars.contains_key("TOKEN"));
    let msgs: Vec<&str> = app.toasts.entries().iter().map(|(m, _)| *m).collect();
    assert!(msgs.contains(&"a request named \"Fresh\" already exists here"), "{msgs:?}");
    let last = app.toasts.last_message().unwrap();
    assert!(last.starts_with("Replaced top from curl; "), "{last}");
    app.update(Action::Undo);
    assert_eq!(app.editor.url.text(), "https://x/top");
}

/// A request whose own name holds a `/` (F28) keeps it when the paste
/// names it whole, as it is.
#[test]
fn a_name_comment_naming_a_slash_name_as_it_is_renames_nothing() {
    let mut app = app_with_clip("# @name v1/users\ncurl https://x/new");
    let mut named = req("https://x/old");
    named.name = Some("v1/users".into());
    postui_core::fixtures::save_request(app.proj().root(), "main/v1-users", &named).unwrap();
    app.update(Action::RefreshSidebar);
    replace(&mut app, Some("main/v1-users"));
    assert_eq!(app.editor.slug.as_deref(), Some("main/v1-users"));
    assert_eq!(app.editor.name.as_deref(), Some("v1/users"));
}

/// A leading `/` goes with the rest of the folder part: the request stays
/// in its folder, named `Pong` (F29).
#[test]
fn a_leading_slash_in_the_name_comment_stays_in_the_folder() {
    let mut app = app_with_clip("# @name /Pong\ncurl https://x/new");
    replace(&mut app, Some("main/api/ping"));
    assert_eq!(app.editor.slug.as_deref(), Some("main/api/pong"));
    assert_eq!(app.editor.name.as_deref(), Some("Pong"));
}

/// N5: the name the request already has renames nothing; another case is
/// a rename, as the Rename prompt takes one.
#[test]
fn the_current_name_renames_nothing_and_another_case_renames() {
    let mut app = kept_app("# @name Kept\ncurl https://x/new");
    replace(&mut app, None);
    assert_eq!(app.editor.slug.as_deref(), Some("main/kept"));
    assert_eq!(app.editor.name.as_deref(), Some("Kept"));
    let msg = app.toasts.last_message().unwrap();
    assert!(msg.starts_with("Replaced Kept from curl \u{2014}"), "{msg}");
    app.update(Action::Undo);
    assert_eq!(app.editor.url.text(), "https://x/old", "one step");
    assert!(!app.editor_holds_unsaved());

    let mut app = kept_app("# @name KEPT\ncurl https://x/new");
    replace(&mut app, None);
    assert_eq!(app.editor.slug.as_deref(), Some("main/kept"));
    assert_eq!(on_disk(&app, "main/kept").unwrap().name.as_deref(), Some("KEPT"));
    let msg = app.toasts.last_message().unwrap();
    assert!(msg.starts_with("Replaced Kept from curl, renamed to KEPT"), "{msg}");
}

/// The current name is no rename, so nothing a rename would refuse (the
/// file gone from under the open request) stops the replace.
#[test]
fn the_current_name_never_refuses_for_the_rename_it_does_not_make() {
    let mut app = kept_app("# @name Kept\ncurl https://x/new");
    std::fs::remove_file(app.proj().root().join("requests/main/kept.toml")).unwrap();
    replace(&mut app, None);
    assert_eq!(app.editor.url.text(), "https://x/new");
}

/// N4: a scratch has no file to rename.
#[test]
fn a_scratch_ignores_the_name_comment() {
    let mut app = app_with_clip("# @name Fresh\ncurl https://x/new");
    replace(&mut app, None);
    assert_eq!(app.editor.slug, None);
    assert_eq!(app.editor.name, None);
    assert_eq!(app.editor.url.text(), "https://x/new");
    assert!(slug_named(&app, "Fresh").is_none());
}

#[test]
fn the_request_menu_offers_replace_after_copy_as_curl_and_the_palette_lists_it() {
    let (mut app, _dir, _out) = copy_app();
    let i = app.sidebar.row_of("main/other").expect("row");
    let items = app.context_menu_for(&Hit::SidebarRow(i)).expect("menu");
    let labels: Vec<&str> = items.iter().map(|m| m.label.as_str()).collect();
    let copy = labels.iter().position(|l| *l == "Copy as curl").unwrap();
    assert_eq!(labels[copy + 1], "Replace with curl");
    assert_eq!(items[copy + 1].action, Some(Action::ReplaceWithCurl(Some("main/other".into()))));
    let cmd = crate::components::palette::all_commands()
        .into_iter()
        .find(|c| c.id == "request-replace-curl")
        .expect("palette command");
    assert_eq!(cmd.name, "Request: replace with curl from clipboard");
    assert_eq!(cmd.action, Action::ReplaceWithCurl(None));
}

#[test]
fn a_broken_row_offers_no_replace() {
    let (mut app, _dir, _out) = copy_app();
    std::fs::write(app.proj().root().join("requests/main/broken.toml"), "url = [").unwrap();
    app.update(Action::RefreshSidebar);
    let i = app.sidebar.row_of("main/broken").expect("row");
    let items = app.context_menu_for(&Hit::SidebarRow(i)).expect("menu");
    assert!(items.iter().all(|m| m.label != "Replace with curl"));
}

#[test]
fn a_disabled_request_variable_is_declared_as_a_secret() {
    let mut app = kept_app("export v=2\ncurl -H \"A: $v\" https://x/new");
    app.editor.variables.get_mut("v").unwrap().enabled = false;
    app.capture_undo();
    replace(&mut app, None);
    assert!(app.proj().variables().vars["v"].secret, "a disabled one sends nothing");
    assert_eq!(app.proj().resolved().values.get("v").map(String::as_str), Some("2"));
}

#[test]
fn what_the_gate_answers_is_the_paste_read_before_it() {
    let mut app = kept_app("curl https://x/new");
    app.editor.url = LineInput::new("https://x/edited");
    app.capture_undo();
    replace(&mut app, Some("main/top"));
    assert!(matches!(app.modals.top(), Some(Modal::Confirm { .. })));
    let mut c = crate::clipboard::Clipboard::new_for_test(None, 65536);
    c.set_read_for_test("not curl any more");
    app.set_clipboard_for_test(c);
    app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    app.capture_undo();
    assert_eq!(app.editor.slug.as_deref(), Some("main/top"));
    assert_eq!(app.editor.url.text(), "https://x/new");
}

#[test]
fn an_unreadable_environment_refuses_before_the_gate_or_the_open() {
    let mut app = kept_app("curl -H \"A: $OTHER\" https://x/new");
    std::fs::create_dir_all(app.proj().root().join("environments")).unwrap();
    std::fs::write(app.proj().root().join("environments/qa.toml"), "").unwrap();
    app.update(Action::ReloadProjectFiles);
    app.editor.url = LineInput::new("https://x/edited");
    app.capture_undo();
    std::fs::write(app.proj().root().join("environments/qa.toml"), "TOKEN = [").unwrap();
    replace(&mut app, Some("main/top"));
    assert!(app.modals.is_empty(), "no gate for a replace that can't happen");
    assert_eq!(app.editor.slug.as_deref(), Some("main/kept"));
    assert_eq!(app.editor.url.text(), "https://x/edited");
    let (msg, kind) = *app.toasts.entries().last().unwrap();
    assert!(msg.starts_with("cannot replace: "), "{msg}");
    assert_eq!(*kind, crate::components::toast::ToastKind::Error);
}

#[test]
fn an_open_cell_lands_before_the_variables_are_sorted() {
    use crate::components::table_editor::{CellEdit, Col, Stop};
    let mut app = kept_app("export v=9\ncurl -H \"A: $v\" https://x/new");
    app.focus = PaneId::Editor;
    app.editor.active_tab = crate::components::editor::EditorTab::Vars;
    app.editor.sub_focus = crate::components::editor::SubFocus::Content;
    app.editor.table.set_selected(Some(Stop::Row(0)));
    let input = LineInput::new("9");
    app.editor.table.editing = Some(CellEdit::new(0, Col::Value, input));
    replace(&mut app, None);
    assert_eq!(app.editor.variables["v"].value, "9", "the typed value is kept");
    let msg = app.toasts.last_message().unwrap();
    assert!(msg.contains("; kept the existing v \u{2014} "), "the paste's value: {msg}");
}

#[test]
fn an_enabled_request_variable_needs_no_environment_read() {
    let mut app = kept_app("export v=1\ncurl -H \"A: $v\" https://x/new");
    std::fs::create_dir_all(app.proj().root().join("environments")).unwrap();
    std::fs::write(app.proj().root().join("environments/qa.toml"), "").unwrap();
    app.update(Action::ReloadProjectFiles);
    std::fs::write(app.proj().root().join("environments/qa.toml"), "TOKEN = [").unwrap();
    replace(&mut app, None);
    assert_eq!(app.editor.url.text(), "https://x/new", "v is the request's own");
}

#[test]
fn a_curl_the_request_already_matches_offers_no_undo() {
    let mut app = kept_app("curl https://x/new");
    replace(&mut app, None);
    replace(&mut app, None);
    let (msg, kind) = *app.toasts.entries().last().unwrap();
    assert_eq!(msg, "Nothing to replace: Kept already matches the curl");
    assert_eq!(*kind, crate::components::toast::ToastKind::Success);
    assert!(!app.no_coalesce, "the event's capture clears the flag the no-op set");
    app.update(Action::Undo);
    assert_eq!(app.editor.url.text(), "https://x/old", "the one undo is the first replace's");
}

#[test]
fn a_variable_declared_outside_the_app_is_kept() {
    let mut app = kept_app("export T=1\ncurl -H \"A: $T\" https://x/new");
    std::fs::write(app.proj().root().join("variables.toml"), "[T]\ndefault = \"1\"\n").unwrap();
    replace(&mut app, None);
    assert!(!app.proj().variables().vars["T"].secret, "not declared over the file's");
    let msg = app.toasts.last_message().unwrap();
    assert!(msg.contains("; kept the existing T"), "{msg}");
}

/// The shadow is seated by the replace, not by every open: reopening the
/// open request through the gate's Discard is still an undo step.
#[test]
fn reopening_the_open_request_through_discard_is_undoable() {
    let mut app = kept_app("");
    // Two fields, so the Discard's step is not merged into the typing's
    // as an instant same-field edit would be.
    app.editor.url = LineInput::new("https://x/edited");
    app.editor.method = postui_core::model::Method::Put;
    app.capture_undo();
    app.update(Action::OpenRequest("main/kept".into()));
    assert!(matches!(app.modals.top(), Some(Modal::Confirm { .. })));
    app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    app.capture_undo();
    assert_eq!(app.editor.url.text(), "https://x/old");
    app.update(Action::Undo);
    assert_eq!(app.editor.url.text(), "https://x/edited", "undo brings the edit back");
}

// Curl import visibility (spec 2026-10-15-curl-import-visibility-design.md).

/// `app_with_clip` with the sidebar focused and its cursor on `key`.
fn on_sidebar(clip: &str, key: &crate::components::sidebar::RowKey) -> App {
    use crate::components::sidebar::RowKey;
    let mut app = app_with_clip(clip);
    app.update(Action::FocusPane(PaneId::Sidebar));
    if let RowKey::Request(slug) = key {
        app.sidebar.select_slug(slug);
        app.update(Action::RefreshSidebar);
    }
    assert!(app.sidebar.select_key(key), "{key:?} is a row");
    app
}

#[test]
fn a_sidebar_paste_imports_into_the_cursor_rows_folder() {
    use crate::components::sidebar::RowKey;
    for (key, prefill) in [
        (RowKey::Folder("main/api".into()), "api/GET users"),
        (RowKey::Request("main/api/ping".into()), "api/GET users"),
        (RowKey::Request("main/top".into()), "GET users"),
    ] {
        let mut app = on_sidebar("curl https://x/users", &key);
        app.update(Action::Paste);
        assert_eq!(prompt(&app).1, prefill, "{key:?}");
    }
}

#[test]
fn a_bracketed_paste_into_the_sidebar_imports_the_pasted_text() {
    let top = crate::components::sidebar::RowKey::Request("main/top".into());
    for profile in [KeyProfile::Arrows, KeyProfile::Vim] {
        let mut app = on_sidebar("not curl", &top);
        app.use_profile(profile);
        draw(&mut app);
        // As the event loop runs an `Event::Paste`.
        assert!(app.paste_text("curl https://x/users"));
        app.vim_catch_up();
        draw(&mut app);
        assert_eq!(prompt(&app).1, "GET users", "{profile:?}");
        if profile == KeyProfile::Vim {
            assert_eq!(app.mode_indicator(), Some("INSERT"), "the prompt opens in Insert");
        }
    }
}

#[test]
fn ctrl_v_on_the_sidebar_imports_in_both_profiles() {
    let top = crate::components::sidebar::RowKey::Request("main/top".into());
    for profile in [KeyProfile::Arrows, KeyProfile::Vim] {
        let mut app = on_sidebar("curl https://x/users", &top);
        app.use_profile(profile);
        draw(&mut app);
        feed(&mut app, "<C-v>");
        assert_eq!(prompt(&app).1, "GET users", "{profile:?}");
    }
}

#[test]
fn a_curl_pasted_into_a_text_field_is_text() {
    let mut app = app_with_clip("curl https://x/users");
    app.update(Action::FocusUrl);
    app.update(Action::Paste);
    assert!(app.modals.is_empty());
    assert!(app.editor.url.text().contains("curl https://x/users"), "{}", app.editor.url.text());
}

#[test]
fn a_sidebar_paste_without_curl_says_so() {
    let top = crate::components::sidebar::RowKey::Request("main/top".into());
    let mut app = on_sidebar("hello", &top);
    app.update(Action::Paste);
    assert!(app.modals.is_empty());
    assert_eq!(app.toasts.last_message(), Some("clipboard doesn't hold a curl command"));
    app.paste_text("curl 'https://x");
    assert!(app.modals.is_empty());
    assert_eq!(app.toasts.last_message(), Some("unclosed quote"));
    // A terminal's paste need not be the clipboard's: it says "paste",
    // an empty one too.
    for text in ["hello", ""] {
        app.toasts = Default::default();
        app.paste_text(text);
        assert_eq!(app.toasts.last_message(), Some("the paste holds no curl command"));
    }
}

#[test]
fn a_sidebar_ctrl_v_reads_the_clipboard_as_the_palette_does() {
    let top = crate::components::sidebar::RowKey::Request("main/top".into());
    let mut app = on_sidebar("", &top);
    // An empty clipboard and one that can't be read say what the palette's
    // import says, not nothing and not the text field's read failure.
    app.update(Action::Paste);
    assert_eq!(app.toasts.last_message(), Some("clipboard doesn't hold a curl command"));
    app.toasts = Default::default();
    app.set_clipboard_for_test(crate::clipboard::Clipboard::new_for_test(None, 65536));
    app.update(Action::Paste);
    assert_eq!(app.toasts.last_message(), Some("clipboard doesn't hold a curl command"));
}

/// `app_with_clip` with the `curl_button` setting on (V13).
fn watching(clip: &str) -> App {
    let mut app = app_with_clip(clip);
    app.ui_settings.curl_button = true;
    app
}

/// The curl import notices `app` has shown (V3).
fn notices(app: &App) -> usize {
    app.toasts.messages().iter().filter(|m| m.starts_with("Clipboard holds a curl command")).count()
}

#[test]
fn the_notice_shows_only_for_curl_the_import_takes() {
    let mut app = watching("");
    let limit = super::curl_flow::CURL_IMPORT_LIMIT;
    for (clip, curl) in [
        ("curl https://x/u".to_string(), true),
        ("hello".to_string(), false),
        ("curl 'https://x".to_string(), false),
        ("# @name A\ncurl https://x/a\ncurl https://x/b".to_string(), true),
        (named_batch(limit), true),
        // Past the limit the import refuses (import-without-prompt S12).
        (named_batch(limit + 1), false),
    ] {
        app.toasts = Default::default();
        app.clipboard.set_read_for_test(&clip);
        assert_eq!(app.check_clipboard(), curl, "{clip:?}");
        assert_eq!(notices(&app), usize::from(curl), "{clip:?}");
    }
    // A clipboard that can't be read holds no curl.
    app.set_clipboard_for_test(crate::clipboard::Clipboard::new_for_test(None, 65536));
    assert!(!app.check_clipboard());
}

#[test]
fn the_notice_names_the_sidebars_paste_key_in_both_profiles() {
    for profile in [KeyProfile::Arrows, KeyProfile::Vim] {
        let mut app = watching("curl https://x/u");
        app.use_profile(profile);
        app.toasts = Default::default();
        app.check_clipboard();
        assert_eq!(
            app.toasts.curl_notice(),
            Some(("Clipboard holds a curl command", "or ^V in the sidebar")),
            "{profile:?}"
        );
    }
}

/// The notice's control under `part`, as the last frame registered it.
fn notice_part(part: crate::components::toast::NoticePart) -> Hit {
    Hit::CurlNotice(part)
}

/// V3 (#240): Import is the sidebar's ctrl+v, into the cursor row's
/// folder, and the notice goes.
#[test]
fn the_notices_import_imports_into_the_cursor_rows_folder() {
    use crate::components::toast::NoticePart;
    let api = crate::components::sidebar::RowKey::Folder("main/api".into());
    let mut app = on_sidebar("curl https://x/users", &api);
    app.ui_settings.curl_button = true;
    assert!(app.check_clipboard());
    click(&mut app, notice_part(NoticePart::Import));
    assert_eq!(prompt(&app).1, "api/GET users");
    assert!(app.toasts.curl_notice().is_none());
}

/// It imports as ctrl+v does: a named clean curl needs no prompt (#147).
/// The click goes through `update`, so the response pane swaps to the
/// request it opened in the same event.
#[test]
fn the_notices_import_creates_a_named_curl_without_a_prompt() {
    use crate::components::toast::NoticePart;
    let mut app = watching("# @name Users\ncurl https://x/users");
    super::tests::ready_response(&mut app, "{\"a\": 1}");
    assert!(app.session.response.view().is_some());
    assert!(app.check_clipboard());
    click(&mut app, notice_part(NoticePart::Import));
    assert!(app.modals.is_empty());
    let slug = slug_named(&app, "Users");
    assert!(slug.is_some());
    assert_eq!(app.editor.slug, slug, "opened");
    assert!(app.session.response.view().is_none(), "the old request's response swapped out");
}

#[test]
fn the_notices_close_takes_it_down_and_does_nothing_else() {
    use crate::components::toast::NoticePart;
    let mut app = watching("curl https://x/users");
    assert!(app.check_clipboard());
    click(&mut app, notice_part(NoticePart::Close));
    assert!(app.toasts.curl_notice().is_none());
    assert!(app.modals.is_empty());
    assert!(!app.check_clipboard(), "and the same curl stays known");
}

/// Import imports the curl the notice reported, whatever the clipboard
/// holds by the time of the click, and reads no clipboard.
#[test]
fn the_notices_import_imports_the_curl_it_reported() {
    use crate::components::toast::NoticePart;
    let mut app = watching("curl https://x/users");
    assert!(app.check_clipboard());
    app.clipboard.set_read_for_test("curl https://x/other");
    click(&mut app, notice_part(NoticePart::Import));
    assert!(prompt(&app).1.ends_with("GET users"), "{:?}", prompt(&app));
}

/// The notice floats over the panes: a click on it is no click away, so
/// the URL line being typed in stays open. A right click stops at it and
/// opens no menu for what is under it.
#[test]
fn a_click_on_the_notice_is_no_click_away() {
    use crate::components::toast::NoticePart;
    use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    let mut app = watching("curl https://x/users");
    app.update(Action::FocusUrl);
    let open = app.editor.sub_focus;
    assert_ne!(open, SubFocus::None);
    assert!(app.check_clipboard());
    click(&mut app, notice_part(NoticePart::Panel));
    assert_eq!(app.editor.sub_focus, open, "the panel");
    let close = app.hits.rect_of(&notice_part(NoticePart::Close)).unwrap();
    let under = app.hits.hit_at_ignoring_overlays(close.x + 1, close.y);
    assert_eq!(under, Some(&notice_part(NoticePart::Close)), "a right click lands on it");
    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Right),
        column: close.x + 1,
        row: close.y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(app.modals.is_empty(), "no menu");
    assert!(app.toasts.curl_notice().is_some());
    click(&mut app, notice_part(NoticePart::Close));
    assert_eq!(app.editor.sub_focus, open, "the \u{d7}");
    assert!(app.toasts.curl_notice().is_none());

    app.focus = PaneId::Response;
    super::tests::ready_response(&mut app, "{\"a\": 1}");
    assert!(app.session.response.set_jq_focus(true));
    app.clipboard.set_read_for_test("curl https://x/other");
    assert!(app.check_clipboard());
    click(&mut app, notice_part(NoticePart::Close));
    assert!(app.toasts.curl_notice().is_none());
    assert!(app.session.response.jq_focused(), "the jq bar");
}

/// A notice found under a dialog waits: it is not drawn and its clock
/// does not run. Once the dialog closes it slides in, with its 10 s from
/// then.
#[test]
fn the_notice_waits_for_the_dialog_to_close() {
    use crate::components::toast::NoticePart;
    use std::time::{Duration, Instant};
    let mut app = watching("curl https://x/users");
    app.update(Action::PromptNewRequest);
    assert!(app.check_clipboard());
    draw(&mut app);
    assert_eq!(app.hits.rect_of(&notice_part(NoticePart::Panel)), None, "not drawn");
    app.tick_toasts(Instant::now() + Duration::from_secs(60));
    assert!(app.toasts.curl_notice().is_some(), "waiting");
    app.update(Action::CancelTopModal);
    app.tick_toasts(Instant::now() + Duration::from_secs(9));
    assert!(app.toasts.curl_notice().is_some(), "its 10 s from the close");
    click(&mut app, notice_part(NoticePart::Import));
    assert!(prompt(&app).1.ends_with("GET users"), "{:?}", prompt(&app));
}

/// The screen's row holding the notice's message, drawn as `draw` draws.
fn notice_row(app: &mut App) -> String {
    use ratatui::{Terminal, backend::TestBackend};
    app.anims.finish_all();
    let mut terminal = Terminal::new(TestBackend::new(160, 48)).unwrap();
    terminal.draw(|f| crate::ui::draw(f, app)).unwrap();
    let buf = terminal.backend().buffer();
    (0..buf.area.height)
        .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .find(|row| row.contains("Clipboard holds a curl command"))
        .expect("the notice is drawn")
}

/// A notice already up when a dialog opens keeps its place, and its clock
/// runs, but it shows its message only: no Import, no ×, no hit. A click
/// where its × was is the dialog's (here a click away, which cancels the
/// prompt), and the notice stays. Once the dialog closes its controls are
/// back.
#[test]
fn a_dialog_over_the_notice_shows_its_message_only() {
    use crate::components::toast::NoticePart;
    use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    use std::time::{Duration, Instant};
    let mut app = watching("curl https://x/users");
    assert!(app.check_clipboard());
    draw(&mut app);
    let panel = app.hits.rect_of(&notice_part(NoticePart::Panel)).unwrap();
    let close = app.hits.rect_of(&notice_part(NoticePart::Close)).unwrap();
    app.update(Action::PromptNewRequest);
    feed(&mut app, "orders");
    let row = notice_row(&mut app);
    assert!(!row.contains("Import") && !row.contains('\u{d7}'), "{row:?}");
    for part in [NoticePart::Panel, NoticePart::Import, NoticePart::Close] {
        assert_eq!(app.hits.rect_of(&notice_part(part)), None, "{part:?}");
    }
    assert_eq!(app.hits.hit_at(close.x + 1, close.y), Some(&Hit::ModalOutside));
    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: close.x + 1,
        row: close.y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(app.modals.is_empty(), "the dialog's click away");
    assert!(app.toasts.curl_notice().is_some(), "the notice did not take it");

    let row = notice_row(&mut app);
    assert!(row.contains("Import") && row.contains('\u{d7}'), "{row:?}");
    assert_eq!(app.hits.rect_of(&notice_part(NoticePart::Panel)), Some(panel), "in its place");
    assert_eq!(app.hits.rect_of(&notice_part(NoticePart::Close)), Some(close));
    app.update(Action::PromptNewRequest);
    app.tick_toasts(Instant::now() + Duration::from_secs(10));
    assert!(app.toasts.curl_notice().is_none(), "its clock ran");
}

/// With no project open the import refuses as it always does, and the
/// notice stays up: once a project is open, its Import imports.
#[test]
fn the_notices_import_with_no_project_says_so() {
    use crate::components::toast::NoticePart;
    let mut app = watching("curl https://x/users");
    let project = app.project.take();
    assert!(app.check_clipboard());
    click(&mut app, notice_part(NoticePart::Import));
    assert!(app.modals.is_empty());
    assert!(app.toasts.messages().iter().any(|m| m.starts_with("no project is open")));
    assert!(app.toasts.curl_notice().is_some());
    app.project = project;
    click(&mut app, notice_part(NoticePart::Import));
    assert!(prompt(&app).1.ends_with("GET users"), "{:?}", prompt(&app));
    assert!(app.toasts.curl_notice().is_none());
}

/// Focus coming back behind the edit flag's waiting screen checks too:
/// the notice waits there and shows once the screen goes.
#[test]
fn the_notice_is_checked_behind_the_waiting_screen() {
    let mut app = watching("hello");
    app.check_clipboard();
    let root = app.proj().root().to_path_buf();
    app.edit_block = Some(super::edit_block::EditBlock { root, name: "p".into(), flag: None });
    app.clipboard.set_read_for_test("curl https://x/u");
    app.on_focus_gained();
    assert_eq!(notices(&app), 1);
}

/// At launch the notice is pushed outside any input path: its first frame
/// already slides it in rather than drawing it settled.
#[test]
fn the_notice_slides_in_from_its_first_frame() {
    use ratatui::{Terminal, backend::TestBackend};
    let mut app = watching("curl https://x/u");
    app.reset_anims(true);
    app.ui_settings.anim_ms.toast = std::time::Duration::from_secs(60);
    assert!(app.check_clipboard());
    let mut terminal = Terminal::new(TestBackend::new(160, 30)).unwrap();
    terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    let screen: String = terminal.backend().buffer().content().iter().map(|c| c.symbol()).collect();
    assert!(!screen.contains("Clipboard holds"), "off screen at the start of its slide");
}

/// A notice found behind the edit flag's waiting screen waits as under a
/// dialog; it joins the toasts once the screen goes.
#[test]
fn the_notice_waits_out_the_waiting_screen() {
    use crate::components::toast::NoticePart;
    let mut app = watching("curl https://x/users");
    let root = app.proj().root().to_path_buf();
    app.edit_block = Some(super::edit_block::EditBlock { root, name: "p".into(), flag: None });
    assert!(app.check_clipboard());
    draw(&mut app);
    for part in [NoticePart::Panel, NoticePart::Import, NoticePart::Close] {
        assert_eq!(app.hits.rect_of(&notice_part(part)), None, "{part:?}");
    }
    app.edit_block = None;
    app.arm_pending_toasts();
    draw(&mut app);
    assert!(app.hits.rect_of(&notice_part(NoticePart::Import)).is_some());
}

/// The pointer on the notice holds it past its 10 s; off it, it runs out.
#[test]
fn the_pointer_on_the_notice_holds_it() {
    use crate::components::toast::NoticePart;
    use ratatui::crossterm::event::{MouseEvent, MouseEventKind};
    let mut app = watching("curl https://x/users");
    assert!(app.check_clipboard());
    app.arm_pending_toasts();
    draw(&mut app);
    let r = app.hits.rect_of(&notice_part(NoticePart::Panel)).unwrap();
    let point = |app: &mut App, column, row| {
        let kind = MouseEventKind::Moved;
        app.handle_mouse(MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE });
    };
    point(&mut app, r.x + 3, r.y);
    let now = std::time::Instant::now();
    app.tick_toasts(now + std::time::Duration::from_secs(30));
    assert!(app.toasts.curl_notice().is_some(), "held past its 10 s");
    point(&mut app, 0, 0);
    app.tick_toasts(now + std::time::Duration::from_secs(30));
    app.tick_toasts(now + std::time::Duration::from_secs(50));
    assert!(app.toasts.curl_notice().is_none(), "let go, it runs out");
}

/// A pointer at rest where the notice comes to be drawn lights it but
/// does not hold it: only motion onto it does.
#[test]
fn a_pointer_resting_where_the_notice_lands_does_not_hold_it() {
    use crate::components::toast::NoticePart;
    let mut app = watching("curl https://x/users");
    assert!(app.check_clipboard());
    app.arm_pending_toasts();
    draw(&mut app);
    let r = app.hits.rect_of(&notice_part(NoticePart::Panel)).unwrap();
    app.pointer = Some((r.x + 3, r.y));
    app.resync_hover();
    assert_eq!(app.hovered, Some(notice_part(NoticePart::Panel)));
    app.tick_toasts(std::time::Instant::now() + std::time::Duration::from_secs(30));
    assert!(app.toasts.curl_notice().is_none());
}

#[test]
fn the_notice_never_repeats_for_the_same_curl() {
    let mut app = watching("curl https://x/u");
    assert!(app.check_clipboard());
    assert!(!app.check_clipboard(), "the same text");
    // Not after something else held the clipboard in between either.
    app.clipboard.set_read_for_test("hello");
    app.check_clipboard();
    app.clipboard.set_read_for_test("curl https://x/u");
    assert!(!app.check_clipboard());
    app.clipboard.set_read_for_test("curl https://x/v");
    assert!(app.check_clipboard(), "a new curl shows");
    assert_eq!(notices(&app), 1, "in the place of the last");
}

#[test]
fn the_sidebar_row_keeps_its_two_buttons_while_the_notice_shows() {
    use ratatui::{Terminal, backend::TestBackend};
    let mut app = watching("curl https://x/u");
    app.reset_anims(false);
    app.check_clipboard();
    let mut terminal = Terminal::new(TestBackend::new(160, 30)).unwrap();
    terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    let buf = terminal.backend().buffer();
    let new = app.hits.rect_of(&Hit::SidebarNewRequest).unwrap();
    let folder = app.hits.rect_of(&Hit::SidebarNewFolder).unwrap();
    let line = |y| -> String {
        (new.x..folder.x + folder.width).map(|x| buf[(x, y)].symbol().to_string()).collect()
    };
    let label = (new.y..new.y + new.height).map(line).find(|l| l.contains("Request")).unwrap();
    assert_eq!(label.split_whitespace().collect::<Vec<_>>(), ["+", "Request", "+", "Folder"]);
    let screen: String = buf.content().iter().map(|c| c.symbol()).collect();
    assert!(screen.contains("Clipboard holds a curl command"), "the toast is drawn");
}

#[test]
fn the_terminal_regaining_focus_rechecks_the_clipboard() {
    let mut app = watching("hello");
    app.check_clipboard();
    app.clipboard.set_read_for_test("curl https://x/u");
    assert!(app.on_focus_gained(), "the notice is a repaint");
    assert_eq!(notices(&app), 1);
}

/// A dialog the focus gain's own reload raises (here the variables
/// migration, for a file rewritten in the old format) is up before the
/// notice arrives, so the notice waits for it (V10).
#[test]
fn a_dialog_the_focus_gains_reload_raises_holds_the_notice() {
    let mut app = watching("curl https://x/u");
    std::fs::write(
        app.proj().root().join("variables.toml"),
        "# edited elsewhere\n[tier]\n[tier.options.gold]\nvalue = \"g-1\"\n",
    )
    .unwrap();
    app.on_focus_gained();
    assert!(!app.modals.is_empty(), "the reload raised the migration question");
    assert!(app.toasts.curl_notice().is_some(), "found");
    assert!(
        !app.toasts.entries().iter().any(|(m, _)| m.starts_with("Clipboard holds")),
        "waiting for the dialog"
    );
}

#[test]
fn with_the_setting_off_nothing_reads_the_clipboard_for_the_notice() {
    let mut app = app_with_clip("curl https://x/u");
    assert!(!app.check_clipboard());
    assert!(!app.on_focus_gained());
    assert_eq!(notices(&app), 0);
}

#[test]
fn turning_the_setting_on_checks() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with_clip("curl https://x/u");
    app.config = crate::config::Config::at(dir.path().to_path_buf());
    // The checkbox is on the Settings tab, on the Manage screen.
    app.screen = Screen::Manage;
    app.update(Action::SetUiFlag { key: "curl_button", value: true });
    assert_eq!(notices(&app), 1, "on: checked at once");
    app.update(Action::SetUiFlag { key: "curl_button", value: false });
    assert_eq!(notices(&app), 0, "off: the notice goes");
    app.update(Action::Undo);
    assert!(app.ui_settings.curl_button);
    assert_eq!(notices(&app), 0, "undo turns it back on, and the same curl is not shown again");
    app.update(Action::SetUiFlag { key: "curl_button", value: false });
    app.clipboard.set_read_for_test("curl https://x/v");
    app.update(Action::SetUiFlag { key: "curl_button", value: true });
    assert_eq!(notices(&app), 1, "a new curl is");
}

/// V10: the checks run wherever they run. The notice waits under a dialog
/// (`the_notice_waits_for_the_dialog_to_close`) and shows on the Manage
/// screen and with no project open.
#[test]
fn the_notice_shows_on_manage_and_with_no_project() {
    let mut app = watching("curl https://x/1");
    app.update(Action::PromptNewRequest);
    assert!(!app.modals.is_empty());
    assert!(app.check_clipboard(), "a dialog");
    app.update(Action::CancelTopModal);
    app.screen = Screen::Manage;
    app.clipboard.set_read_for_test("curl https://x/2");
    assert!(app.check_clipboard(), "Manage");
    app.screen = Screen::Main;
    app.project.take();
    app.clipboard.set_read_for_test("curl https://x/3");
    assert!(app.check_clipboard(), "no project");
}

#[test]
fn the_same_curl_with_other_line_ends_is_not_news() {
    let mut app = watching("curl https://x/u \\\n  -H 'A: b'\n");
    assert!(app.check_clipboard());
    for same in ["curl https://x/u \\\r\n  -H 'A: b'", "\n curl https://x/u \\\n  -H 'A: b'\r\n"] {
        app.clipboard.set_read_for_test(same);
        assert!(!app.check_clipboard(), "{same:?}");
    }
    assert_eq!(notices(&app), 1);
}

#[test]
fn an_imported_curl_is_never_noticed() {
    let top = crate::components::sidebar::RowKey::Request("main/top".into());
    let mut app = on_sidebar("curl https://x/users", &top);
    app.ui_settings.curl_button = true;
    app.update(Action::Paste);
    assert_eq!(prompt(&app).1, "GET users", "ctrl+v imports");
    assert_eq!(notices(&app), 0, "and shows no notice");
    app.update(Action::CancelTopModal);
    app.on_focus_gained();
    assert_eq!(notices(&app), 0, "the import's read made it known");
}

#[test]
fn with_no_project_an_import_never_reads_the_clipboard() {
    let mut app = watching("curl https://x/u");
    let project = app.project.take();
    app.update(Action::FocusPane(PaneId::Sidebar));
    for run in [Action::ImportCurl { folder: None }, Action::Paste] {
        app.update(run.clone());
    }
    app.project = project;
    assert!(app.check_clipboard(), "a read would have made the curl known");
}

#[test]
fn a_copy_does_not_check_the_clipboard() {
    let (mut app, _dir, _out) = copy_app();
    app.ui_settings.curl_button = true;
    let mut c = crate::clipboard::Clipboard::new_for_test(Some("cat > /dev/null".into()), 65536);
    c.set_read_for_test("curl https://x/u");
    app.set_clipboard_for_test(c);
    app.update(Action::CopyAsCurl(Some("main/top".into())));
    assert!(app.toasts.last_message().unwrap().starts_with("Copied"));
    assert_eq!(notices(&app), 0);
}

/// #259: curl postui itself put on the clipboard is not news, so the focus
/// gain after Copy as curl (a terminal to paste it in) shows no notice.
#[test]
fn curl_copied_as_curl_is_never_noticed() {
    for on in [true, false] {
        let (mut app, _dir, out) = copy_app();
        app.ui_settings.curl_button = on;
        app.update(Action::CopyAsCurl(Some("main/other".into())));
        let text = copied(&out).unwrap();
        // The clipboard gives the copy back, maybe with a trailing newline.
        app.clipboard.set_read_for_test(&format!("{text}\n"));
        app.ui_settings.curl_button = true;
        app.on_focus_gained();
        assert_eq!(notices(&app), 0, "setting on at the copy: {on}");
        // The same text from elsewhere, with no copy, is shown.
        let (mut fresh, _dir, _out) = copy_app();
        fresh.ui_settings.curl_button = true;
        fresh.clipboard.set_read_for_test(&text);
        assert!(fresh.check_clipboard());
    }
}

/// Any copy postui makes, not only Copy as curl: a selection holding curl.
#[test]
fn curl_copied_from_a_selection_is_never_noticed() {
    let (mut app, _dir, _out) = copy_app();
    app.ui_settings.curl_button = true;
    app.copy_text_with_toast("curl https://x/sel", "Copied selection".to_string());
    app.clipboard.set_read_for_test("curl https://x/sel");
    assert!(!app.check_clipboard());
}

/// A copy leaves the no-repeat memory alone: if the clipboard still holds
/// the curl already shown (a terminal that dropped the OSC 52 copy), the
/// notice does not show it again.
#[test]
fn a_copy_keeps_the_memory_of_the_curl_shown() {
    let (mut app, _dir, _out) = copy_app();
    app.ui_settings.curl_button = true;
    let mut c = crate::clipboard::Clipboard::new_for_test(Some("cat > /dev/null".into()), 65536);
    c.set_read_for_test("curl https://x/u");
    app.set_clipboard_for_test(c);
    assert!(app.check_clipboard());
    app.update(Action::CopyAsCurl(Some("main/top".into())));
    assert!(app.toasts.last_message().unwrap().starts_with("Copied"));
    assert!(!app.check_clipboard(), "shown once already");
}

/// A copy that did not copy (a failed `clipboard_cmd`, or OSC 52 text over
/// the limit) keeps nothing: the same curl from elsewhere is still shown.
#[test]
fn a_copy_that_did_not_copy_keeps_nothing() {
    use crate::clipboard::Clipboard;
    for c in [
        Clipboard::new_for_test(Some("cat > /dev/null; exit 1".into()), 65536),
        Clipboard::new_for_test(None, 1),
    ] {
        let (mut app, _dir, _out) = copy_app();
        app.ui_settings.curl_button = true;
        app.set_clipboard_for_test(c);
        app.copy_text_with_toast("curl https://x/u", "Copied".to_string());
        assert_ne!(app.toasts.last_message(), Some("Copied"));
        app.clipboard.set_read_for_test("curl https://x/u");
        assert!(app.check_clipboard());
    }
}

#[test]
fn an_unreadable_clipboard_holds_no_curl() {
    // Empty and image clipboards are read errors to arboard; the import
    // says what main always said (spec V14, reverted by the user).
    let mut app = app_with_clip("");
    app.set_clipboard_for_test(crate::clipboard::Clipboard::new_for_test(None, 65536));
    import(&mut app);
    assert_eq!(app.toasts.last_message(), Some("clipboard doesn't hold a curl command"));
}

#[test]
fn a_sidebar_ctrl_v_after_the_notice_imports_into_the_cursor_rows_folder() {
    let api = crate::components::sidebar::RowKey::Folder("main/api".into());
    let mut app = on_sidebar("curl https://x/users", &api);
    app.ui_settings.curl_button = true;
    assert!(app.check_clipboard());
    app.update(Action::Paste);
    assert_eq!(prompt(&app).1, "api/GET users");
    assert!(app.toasts.curl_notice().is_none(), "the notice goes: no second import");
}

#[test]
fn a_ctrl_v_on_curl_gone_from_the_clipboard_says_why() {
    let top = crate::components::sidebar::RowKey::Request("main/top".into());
    let mut app = on_sidebar("curl https://x/users", &top);
    app.ui_settings.curl_button = true;
    app.check_clipboard();
    app.clipboard.set_read_for_test("hello");
    app.update(Action::Paste);
    assert!(app.modals.is_empty());
    assert_eq!(app.toasts.last_message(), Some("clipboard doesn't hold a curl command"));
    assert!(app.toasts.curl_notice().is_none(), "the notice spoke of a clipboard now gone");
}

#[test]
fn a_sidebar_paste_leaves_the_no_repeat_memory_alone() {
    // A terminal's paste (shift+Insert's PRIMARY, a paste history) need
    // not be the clipboard: what it holds is not marked as known.
    let top = crate::components::sidebar::RowKey::Request("main/top".into());
    let mut app = on_sidebar("hello", &top);
    app.ui_settings.curl_button = true;
    app.paste_text("curl https://x/users");
    assert_eq!(prompt(&app).1, "GET users", "the paste imports");
    app.update(Action::CancelTopModal);
    app.clipboard.set_read_for_test("curl https://x/users");
    assert!(app.check_clipboard(), "the same text on the clipboard is still news");
}

/// Every import takes the notice down at its entry (V6), a terminal's
/// paste too (cmd+V on macOS): no Import after it brings the same curl in
/// again. A paste of other text takes it down as well.
#[test]
fn a_sidebar_paste_takes_the_notice_down() {
    let top = crate::components::sidebar::RowKey::Request("main/top".into());
    for (paste, imports) in [("curl https://x/users", true), ("hello", false)] {
        let mut app = on_sidebar("curl https://x/users", &top);
        app.ui_settings.curl_button = true;
        assert!(app.check_clipboard());
        app.paste_text(paste);
        assert_eq!(!app.modals.is_empty(), imports, "{paste:?}");
        assert!(app.toasts.curl_notice().is_none(), "{paste:?}");
    }
}

/// A replace takes the notice down too: its Import would bring in the
/// curl the replace just used. With no project open it is refused before
/// anything goes.
#[test]
fn a_replace_takes_the_notice_down() {
    let mut app = kept_app("curl https://x/new");
    app.ui_settings.curl_button = true;
    assert!(app.check_clipboard());
    let project = app.project.take();
    replace(&mut app, None);
    assert!(app.toasts.curl_notice().is_some(), "no project: refused first");
    app.project = project;
    replace(&mut app, None);
    assert_eq!(app.editor.current_request().url, "https://x/new");
    assert!(app.toasts.curl_notice().is_none());
}

#[test]
fn the_sidebar_footer_always_advertises_the_paste() {
    let top = crate::components::sidebar::RowKey::Request("main/top".into());
    let mut app = on_sidebar("hello", &top);
    let has_chip = |app: &App| {
        crate::ui::footer_chips_of(app)
            .iter()
            .any(|(_, l, a)| l == "import curl" && *a == Some(Action::Paste))
    };
    assert!(has_chip(&app), "whatever the clipboard holds, unchecked");
    app.update(Action::FocusPane(PaneId::Editor));
    assert!(!has_chip(&app), "the sidebar's chip only");
}
