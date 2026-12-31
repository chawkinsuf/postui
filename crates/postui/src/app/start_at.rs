//! The app started on one request, with what a suite run got for it already
//! in the response pane (triage spec 2026-12-30 §5, O1 to O3).

use super::*;
use crate::http::ResponseData;
use crate::session::InFlight;

/// Why a project another window has open isn't opened here (O5).
pub const IN_USE: &str = "the project is open in another postui window";
/// Why one with an agent's edit flag up isn't.
pub const BEING_EDITED: &str = "an agent is editing this project";

/// What the app starts on.
pub struct StartAt {
    /// The project's directory.
    pub root: PathBuf,
    /// The request's slug.
    pub request: String,
    /// The run's environment and its pick of each selector, which the app
    /// switches to.
    pub env: Option<String>,
    pub selects: Vec<(String, String)>,
    /// The response as it came, or why there is none.
    pub outcome: Result<ResponseData, String>,
    /// The names of the run's `--var`s.
    pub vars: Vec<String>,
}

impl App {
    /// Why the project this app was made for isn't open, if it isn't:
    /// [`App::start_at`] needs it.
    pub fn why_not_open(&self) -> Option<String> {
        if self.edit_block.is_some() {
            return Some(BEING_EDITED.to_string());
        }
        match &self.open_error {
            // One that names no file is a project open in another window.
            Some(e) if e.file.is_empty() => Some(IN_USE.to_string()),
            Some(e) => Some(e.to_string()),
            None if self.project.is_none() => Some(NO_PROJECT.to_string()),
            None => None,
        }
    }

    /// Opens `start`'s request in its environment, with its picks, all of
    /// them remembered as if picked here, and shows its outcome as a send's.
    /// Nothing is sent. For an app just made, on `start.root`.
    pub fn start_at(&mut self, start: StartAt) {
        let StartAt { root: _, request, env, selects, outcome, vars } = start;
        if env.is_some() {
            self.update(Action::SwitchEnv(env.clone()));
        }
        // An option the project no longer has is picked all the same: a send
        // then asks for one, where the pick saved before could send the
        // request somewhere the run never did.
        for (selector, option) in &selects {
            self.set_selection_for(env.as_deref().unwrap_or_default(), selector, option);
        }
        self.update(Action::ForceOpenRequest(request.clone()));
        // Not opened, it said why, and the outcome is no other request's.
        if self.editor.slug.as_ref() == Some(&request) {
            self.show_outcome(outcome);
        }
        if !vars.is_empty() {
            let them = if vars.len() == 1 { "it" } else { "them" };
            let vars = vars.join(", ");
            let says =
                format!("The suite run set {vars} with --var; a send here won't have {them}");
            self.update(Action::ShowToast(says, ToastKind::Warning));
        }
    }

    /// Lands `outcome` as that of a send of the open request that is over
    /// already: a result is taken only for a send that is on its way.
    fn show_outcome(&mut self, outcome: Result<ResponseData, String>) {
        let slug = self.editor.slug.clone();
        let generation = self.session.begin_send(&slug);
        let task = tokio::spawn(async {});
        self.session.in_flight.push(InFlight { started: Instant::now(), generation, slug, task });
        self.update(match outcome {
            Ok(data) => Action::ResponseArrived {
                generation,
                data: Box::new(data),
                checks: self.editor.checks(),
            },
            Err(error) => Action::RequestFailed { generation, error },
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::response::ViewMode;
    use postui_core::project::{EditFlag, ProjectLock};
    use std::path::Path;
    use wiremock::MockServer;

    /// Spaces main and admin, environments dev and qa, and a selector of
    /// each kind. The app was last on main/a in dev, with other picks.
    async fn project() -> (tempfile::TempDir, MockServer) {
        let server = MockServer::start().await;
        let dir = tempfile::tempdir().unwrap();
        let put = |rel: &str, text: &str| {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        put(
            "project.toml",
            "spaces = [\"main\", \"admin\"]\n\n[environment.dev]\n\n[environment.qa]\n",
        );
        put(
            "variables.toml",
            "[base]\n\n[selectors.region]\nfields = [\"host\"]\n\n[selectors.locale]\n\
             fields = [\"lang\"]\nshared = true\n\n[options.locale.en]\nlang = \"en\"\n\n\
             [options.locale.fr]\nlang = \"fr\"\n",
        );
        for env in ["dev", "qa"] {
            let options =
                "[options.region.east]\nhost = \"e\"\n\n[options.region.west]\nhost = \"w\"\n";
            let base = server.uri();
            put(&format!("environments/{env}.toml"), &format!("base = \"{base}\"\n\n{options}"));
        }
        put(
            ".postui/state.toml",
            "environment = \"dev\"\nopen_request = \"main/a\"\nspace = \"main\"\n\n\
             [selections.qa]\nregion = \"west\"\n\n[shared_selections]\nlocale = \"en\"\n",
        );
        put("requests/main/a.toml", "method = \"GET\"\nurl = \"{{base}}/a\"\n");
        put(
            "requests/admin/health.toml",
            "method = \"GET\"\nurl = \"{{base}}/health\"\n\n[checks]\nstatus = 200\n\
             jq = [\".ok\", \".n == 1\"]\n",
        );
        (dir, server)
    }

    fn app_on(root: &Path) -> App {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::with_root(tx, root.to_path_buf());
        app._test_rx = Some(rx);
        app
    }

    fn response() -> crate::http::ResponseData {
        let body = r#"{"ok": false, "n": 1}"#;
        crate::http::ResponseData {
            status: 500,
            url: "http://x.test/health".into(),
            headers: vec![("x-got".into(), "yes".into())],
            sent_headers: vec![],
            body: std::sync::Arc::new(body.into()),
            ttfb: Duration::from_millis(1),
            elapsed: Duration::from_millis(2),
            size: body.len(),
            content_type: Some("application/json".into()),
        }
    }

    /// The run's settings, on admin/health in qa.
    fn start(root: &Path, outcome: Result<crate::http::ResponseData, String>) -> StartAt {
        let pick = |selector: &str, option: &str| (selector.to_string(), option.to_string());
        StartAt {
            root: root.to_path_buf(),
            request: "admin/health".into(),
            env: Some("qa".into()),
            selects: vec![pick("region", "east"), pick("locale", "fr")],
            outcome,
            vars: vec![],
        }
    }

    /// Triage spec O1, O2.
    #[tokio::test]
    async fn the_app_starts_on_the_request_with_its_response() {
        let (dir, server) = project().await;
        let mut app = app_on(dir.path());
        assert_eq!(app.editor.slug.as_deref(), Some("main/a"));
        app.start_at(start(dir.path(), Ok(response())));

        assert_eq!(app.editor.slug.as_deref(), Some("admin/health"));
        assert_eq!(app.active_space(), "admin");
        assert_eq!(app.active_env(), Some("qa"));
        assert_eq!(app.selections_for("qa").get("region").map(String::as_str), Some("east"));
        assert_eq!(app.shared_selections().get("locale").map(String::as_str), Some("fr"));
        let ResponseState::Ready(shown) = app.session.response.state() else {
            panic!("no response")
        };
        assert_eq!(**shown, response());

        // As if picked there: the next time it opens, it is still on them.
        // Its lock goes with it.
        drop(app);
        let again = app_on(dir.path());
        assert_eq!(again.editor.slug.as_deref(), Some("admin/health"));
        assert_eq!(again.active_env(), Some("qa"));
        assert_eq!(again.selections_for("qa").get("region").map(String::as_str), Some("east"));
        assert_eq!(again.shared_selections().get("locale").map(String::as_str), Some("fr"));
        assert!(again.selections_for("dev").is_empty());

        assert!(again.session.in_flight.is_empty());
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    /// Nothing is on its way once it has started, and the request can be
    /// sent.
    #[tokio::test]
    async fn nothing_is_in_flight() {
        let (dir, _server) = project().await;
        for outcome in [Ok(response()), Err("connection refused".to_string())] {
            let mut app = app_on(dir.path());
            app.start_at(start(dir.path(), outcome));
            assert!(app.session.in_flight.is_empty() && !app.editor.sending);
        }
    }

    #[tokio::test]
    async fn a_request_nothing_came_back_for_shows_why() {
        let (dir, _server) = project().await;
        let mut app = app_on(dir.path());
        app.start_at(start(dir.path(), Err("connection refused".into())));
        let state = app.session.response.state();
        assert!(matches!(state, ResponseState::Failed(why) if why == "connection refused"));
    }

    /// Triage spec O3.
    #[tokio::test]
    async fn a_toast_names_the_vars_a_send_here_wont_have() {
        let (dir, _server) = project().await;
        for (vars, says) in [
            (vec![], None),
            (vec!["token"], Some("The suite run set token with --var; a send here won't have it")),
            (
                vec!["token", "id"],
                Some("The suite run set token, id with --var; a send here won't have them"),
            ),
        ] {
            let mut app = app_on(dir.path());
            let vars = vars.into_iter().map(String::from).collect();
            app.start_at(StartAt { vars, ..start(dir.path(), Ok(response())) });
            let said: Vec<&str> =
                app.toasts.messages().into_iter().filter(|m| m.contains("--var")).collect();
            assert_eq!(said, says.into_iter().collect::<Vec<_>>());
        }
    }

    /// The request's checks are judged as after a send, the jq ones off the
    /// UI thread.
    #[tokio::test]
    async fn the_checks_are_judged() {
        let (dir, _server) = project().await;
        let mut app = app_on(dir.path());
        app.start_at(start(dir.path(), Ok(response())));
        let judged = app._test_rx.as_mut().unwrap().recv().await.unwrap();
        assert!(matches!(judged, Action::ChecksJudged { .. }), "{judged:?}");
        app.update(judged);
        app.update(Action::ResponseViewMode(ViewMode::Checks));
        let lines = app.session.response.view().unwrap().view_text();
        assert_eq!(lines, "✗ status 500, expected 200\n✗ .ok gave false\n✓ .n == 1");
    }

    /// A request that can't be opened leaves what is open its own response.
    #[tokio::test]
    async fn a_request_that_wont_open_gives_nothing_its_response() {
        let (dir, _server) = project().await;
        std::fs::write(dir.path().join("requests/admin/health.toml"), "nope = [").unwrap();
        let mut app = app_on(dir.path());
        app.start_at(start(dir.path(), Ok(response())));
        assert_eq!(app.editor.slug.as_deref(), Some("main/a"));
        assert!(matches!(app.session.response.state(), ResponseState::Empty));
        let said = app.toasts.messages();
        assert!(said.iter().any(|m| m.starts_with("could not open admin/health: ")), "{said:?}");
    }

    /// What `o` says when the project was taken, or broke, since it looked.
    #[tokio::test]
    async fn a_project_that_didnt_open_says_why() {
        let (dir, _server) = project().await;
        assert_eq!(app_on(dir.path()).why_not_open(), None);

        let held = ProjectLock::take(dir.path()).unwrap().unwrap();
        assert_eq!(app_on(dir.path()).why_not_open().as_deref(), Some(IN_USE));
        drop(held);

        Project::raise_edit_flag(dir.path(), &EditFlag::new(None)).unwrap();
        assert_eq!(app_on(dir.path()).why_not_open().as_deref(), Some(BEING_EDITED));
        Project::lower_edit_flag(dir.path()).unwrap();

        std::fs::write(dir.path().join("project.toml"), "nope = [").unwrap();
        let why = app_on(dir.path()).why_not_open().unwrap();
        assert!(why.starts_with("project.toml: "), "{why}");
    }
}
