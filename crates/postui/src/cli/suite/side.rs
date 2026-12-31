//! One side of a run: its own session, its queue of requests in sidebar
//! order, prepared one at a time and sent up to however many at once the
//! caller allows (suite compare spec 2026-12-20 §6). An ordinary run drives
//! one; a compare run drives two, each at its own pace.

use super::excerpt::error_text;
use super::{SuiteResult, evaluate};
use crate::cli::checks::{shown, status_failed};
use crate::cli::run::{Session, prepare_one, refused, shown_url};
use crate::http::{Failure, RawResponse, SendError, send_raw};
use postui_core::checks::{Outcome, Timing};
use postui_core::model::Compare;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinSet;

/// A response kept for comparing.
pub(super) struct Kept {
    pub status: u16,
    /// Each value as the bytes that arrived, as [`RawResponse`] has it.
    pub headers: Vec<(String, Vec<u8>)>,
    pub body: Arc<Vec<u8>>,
}

/// A request that has its result. `kept` is `Some` when the side keeps
/// responses and one came back; `compare` is the request's own table.
pub(super) struct Landed {
    pub index: usize,
    pub result: SuiteResult,
    pub kept: Option<Kept>,
    pub compare: Compare,
}

/// What starting a request did.
pub(super) enum Step {
    /// It was prepared and is going out; `url` is its URL as shown.
    Started { index: usize, url: Option<String> },
    /// It can't be read or prepared: that is its result, at once. Boxed:
    /// inline, it made every `Step` its size (clippy's `large_enum_variant`).
    Landed(Box<Landed>),
}

/// What a send gives back: its status, times, size, checks and the response;
/// or why nothing came back, unmasked.
type Sent = Result<(u16, Timing, usize, Vec<Outcome>, Kept), SendError>;

/// One side's queue: what it has started, what is in flight, and the
/// warnings its prepares gave.
pub(super) struct SideRun {
    pub s: Session,
    slugs: Arc<[String]>,
    /// Each send is its own task, so the time it takes is its own: work in
    /// the loop (a prepare, a repaint) doesn't hold it up. Dropping the set
    /// aborts what is still in flight.
    flight: JoinSet<(usize, SuiteResult, Compare, Sent)>,
    next: usize,
    limit: Duration,
    show_secrets: bool,
    keep: bool,
    /// What `run` would warn of for each request, in suite order: requests
    /// are prepared in that order, whatever order they finish in.
    request_warnings: Vec<String>,
}

impl SideRun {
    /// A side that runs `slugs` against the session `s`. `keep` is a compare
    /// run's: each response is kept for comparing. Without it, a result its
    /// status failed has its `error_text`.
    pub(super) fn new(s: Session, slugs: Arc<[String]>, show_secrets: bool, keep: bool) -> SideRun {
        let limit = s.project.meta().jq_limit();
        SideRun {
            s,
            slugs,
            flight: JoinSet::new(),
            next: 0,
            limit,
            show_secrets,
            keep,
            request_warnings: Vec::new(),
        }
    }

    /// The next request not yet started, if any.
    pub(super) fn next(&self) -> Option<usize> {
        (self.next < self.slugs.len()).then_some(self.next)
    }

    pub(super) fn in_flight(&self) -> usize {
        self.flight.len()
    }

    /// Whether this side has come to request `index`: read it, or passed
    /// over it.
    pub(super) fn reached(&self, index: usize) -> bool {
        index < self.next
    }

    /// Passes over the next request without reading it.
    pub(super) fn skip(&mut self) {
        self.next += 1;
    }

    /// Prepares the next request and sends it (`Started`), or gives its
    /// result at once when it can't be read or prepared (`Landed`).
    /// Requests start in sidebar order. Preparing needs the session, so it
    /// is done here, one at a time; only the sends run at once. Call only
    /// when [`SideRun::next`] is `Some`.
    pub(super) fn start_next(&mut self) -> Step {
        let index = self.next;
        self.next += 1;
        let slug = &self.slugs[index];
        let mut result = SuiteResult {
            request: slug.clone(),
            method: None,
            url: None,
            status: None,
            ttfb_ms: None,
            elapsed_ms: None,
            size: None,
            error: None,
            failure: None,
            checks: Vec::new(),
            error_text: None,
        };
        let s = &mut self.s;
        let compare = match prepare_one(s, slug) {
            // A broken file is this request's result, naming the file first
            // and absolute, as an error does (R22).
            Err(e) => {
                let at = e.file.map(|f| format!("{}: ", f.display())).unwrap_or_default();
                result.fail(Failure::NotSent, format!("{at}{}", e.message.trim_end()));
                Compare::default()
            }
            // The file read; only the variables failed: it keeps its method
            // and URL as written.
            Ok((read, Err(message))) => {
                let (method, url, error) = refused(&s.mask, &read, &message);
                (result.method, result.url) = (Some(method), Some(url));
                result.fail(Failure::NotSent, error);
                read.compare
            }
            Ok((read, Ok((request, prepare_warnings)))) => {
                self.request_warnings
                    .extend(prepare_warnings.iter().map(|w| s.mask.apply(&format!("{slug}: {w}"))));
                result.method = Some(request.method);
                result.url = Some(shown_url(&request, self.show_secrets));
                let url = result.url.clone();
                // The send owns its client (a cheap handle) and its request,
                // so the next can be prepared while it runs.
                let client = s.clients.for_request(&request).clone();
                let (checks, compare) = (read.checks, read.compare);
                let limit = self.limit;
                self.flight.spawn(async move {
                    let sent = match send_raw(&client, &request).await {
                        Ok(raw) => {
                            let RawResponse { status, headers, bytes, ttfb, elapsed, .. } = raw;
                            let size = bytes.len();
                            let timing = Timing::of(ttfb, elapsed);
                            // Shared, so giving the body back costs no copy.
                            let body = Arc::new(bytes);
                            let outcomes =
                                evaluate(checks, status, timing, limit, Arc::clone(&body)).await;
                            let response = Kept { status, headers, body };
                            Ok((status, timing, size, outcomes, response))
                        }
                        Err(e) => Err(e),
                    };
                    (index, result, compare, sent)
                });
                return Step::Started { index, url };
            }
        };
        Step::Landed(Box::new(Landed { index, result, kept: None, compare }))
    }

    /// The next send to finish, its result complete and masked. `None`
    /// with nothing in flight; `Some(Err(()))` when a send was aborted.
    pub(super) async fn join_next(&mut self) -> Option<Result<Landed, ()>> {
        let (index, mut result, compare, sent) = match self.flight.join_next().await? {
            Ok(joined) => joined,
            // A panic in a send is a bug: it surfaces as it would inline.
            Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
            Err(_) => return Some(Err(())),
        };
        let mut kept = None;
        match sent {
            Ok((status, timing, size, outcomes, response)) => {
                result.status = Some(status);
                result.ttfb_ms = Some(timing.ttfb_ms);
                result.elapsed_ms = Some(timing.elapsed_ms);
                result.size = Some(size);
                result.checks = shown(&outcomes, &self.s.mask);
                if self.keep {
                    kept = Some(response);
                } else if status_failed(status, &result.checks) {
                    result.error_text = Some(error_text(&response.body, &self.s.mask));
                }
            }
            Err(e) => result.fail(e.kind, self.s.mask.apply(&e.message)),
        }
        Some(Ok(Landed { index, result, kept, compare }))
    }

    /// Nothing in flight, and nothing left to start.
    pub(super) fn done(&self) -> bool {
        self.flight.is_empty() && self.next >= self.slugs.len()
    }

    /// The prepare warnings so far, masked, in suite order.
    pub(super) fn request_warnings(&self) -> &[String] {
        &self.request_warnings
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Global;
    use crate::cli::run::{RunOpts, session};

    /// Triage spec §4: an ordinary run's result has what the server said when
    /// its status failed; a compare run's has the response and no text.
    #[tokio::test]
    async fn only_an_ordinary_run_has_the_error_text() {
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(500).set_body_string("no\n\nluck"))
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("requests/main")).unwrap();
        std::fs::write(dir.path().join("project.toml"), "spaces = [\"main\"]\n").unwrap();
        let request = format!("method = \"GET\"\nurl = \"{}\"\n", server.uri());
        std::fs::write(dir.path().join("requests/main/a.toml"), request).unwrap();
        let g = Global { project: Some(dir.path().to_str().unwrap().into()), json: false };
        let opts = RunOpts {
            env: None,
            selects: vec![],
            vars: vec![],
            show_secrets: false,
            timeout: Some(Duration::from_secs(30)),
        };
        for keep in [true, false] {
            let slugs: Arc<[String]> = Arc::from(["main/a".to_string()]);
            let mut side = SideRun::new(session(&g, &opts).unwrap(), slugs, false, keep);
            side.start_next();
            let landed = side.join_next().await.unwrap().unwrap();
            let said = (!keep).then(|| vec!["no".to_string(), "luck".to_string()]);
            assert_eq!((landed.result.error_text, landed.kept.is_some()), (said, keep));
        }
    }

    /// Spec §6: a side that keeps responses lands each one with its status,
    /// headers and body beside the result, and the request's own
    /// `[compare]`; a side that doesn't keeps nothing.
    #[tokio::test]
    async fn a_side_that_keeps_holds_each_response() {
        use wiremock::matchers::path;
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(path("/a"))
            .respond_with(
                ResponseTemplate::new(200).insert_header("x-k", "v").set_body_string(r#"{"n":1}"#),
            )
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let put = |rel: &str, text: &str| {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        put("project.toml", "name = \"T\"\nspaces = [\"main\"]\n");
        put(
            "requests/main/a.toml",
            &format!(
                "method = \"GET\"\nurl = \"{}/a\"\n\n[compare]\nskip_headers = [\"x-trace\"]\n\
                 skip = [\".id\"]\n",
                server.uri()
            ),
        );
        let g = Global { project: Some(dir.path().to_str().unwrap().into()), json: false };
        let opts = RunOpts {
            env: None,
            selects: vec![],
            vars: vec![],
            show_secrets: false,
            timeout: Some(Duration::from_secs(30)),
        };
        for keep in [true, false] {
            let slugs: Arc<[String]> = Arc::from(["main/a".to_string()]);
            let mut side = SideRun::new(session(&g, &opts).unwrap(), slugs, false, keep);
            assert_eq!(side.next(), Some(0));
            assert!(matches!(side.start_next(), Step::Started { index: 0, .. }));
            assert_eq!((side.next(), side.in_flight()), (None, 1));
            let landed = side.join_next().await.unwrap().unwrap();
            assert_eq!((landed.index, landed.result.status), (0, Some(200)));
            assert_eq!(
                landed.compare,
                Compare { skip_headers: vec!["x-trace".into()], skip: vec![".id".into()] }
            );
            if keep {
                let kept = landed.kept.expect("a kept response");
                assert_eq!(kept.status, 200);
                assert!(kept.headers.iter().any(|(name, value)| name == "x-k" && value == b"v"));
                assert_eq!(kept.body.as_slice(), br#"{"n":1}"#);
            } else {
                assert!(landed.kept.is_none());
            }
            assert!(side.done());
            assert!(side.join_next().await.is_none());
        }
    }
}
