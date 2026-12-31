//! One side of a run: its own session, its queue of requests in sidebar
//! order, prepared one at a time and sent up to however many at once the
//! caller allows (suite compare spec 2026-12-20 §6). An ordinary run drives
//! one; a compare run drives two, each at its own pace.

use super::excerpt::error_text;
use super::{SuiteResult, evaluate};
use crate::cli::checks::{ShownCheck, shown, status_failed};
use crate::cli::mask::Mask;
use crate::cli::run::{Session, prepare_one, shown_url};
use crate::http::{Failure, RawResponse, SendError, send_raw};
use postui_core::checks::{Outcome, Timing};
use postui_core::model::{Checks, Compare};
use postui_core::prepare::{PreparedRequest, SentHeader};
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinSet;

/// What a side keeps of its requests beyond their results.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::cli) enum Keep {
    Nothing,
    /// The [`Exchange`] of each request that failed.
    Failures,
    /// The [`Exchange`] of every request: `--inspect`'s.
    All,
    /// Every response, as [`Kept`]: a compare run's.
    Responses,
}

/// A request as it was prepared and the response as it came, whole and
/// unmasked: whatever shows or copies them masks them. One that couldn't be
/// sent ([`Failure::NotSent`], such as an `ftp://` URL) has one too, though
/// nothing went out.
pub(in crate::cli) struct Exchange {
    /// Every header a send puts on the wire.
    pub sent_headers: Vec<SentHeader>,
    pub request_body: Option<String>,
    /// `None` when nothing came back.
    pub response: Option<RawResponse>,
    /// What its checks made of the response; the result has them masked and
    /// cut.
    pub outcomes: Vec<Outcome>,
}

/// A response kept for comparing.
pub(super) struct Kept {
    pub status: u16,
    /// Each value as the bytes that arrived, as [`RawResponse`] has it.
    pub headers: Vec<(String, Vec<u8>)>,
    pub body: Arc<Vec<u8>>,
}

/// A request that has its result. `kept` is `Some` when the side keeps
/// responses and one came back; `exchange` when the request was prepared and
/// the side keeps those of its kind; `compare` is the request's own table.
pub(super) struct Landed {
    pub index: usize,
    /// Masked.
    pub result: SuiteResult,
    /// `result` with its URL, error and warnings from before the mask, and
    /// without its `error_text`: for what is shown after the run, under a mask
    /// that may hide more. That one can't find a secret that had another in it
    /// hidden already. The URL is still [`shown_url`]'s, with what a secret's
    /// own `{{token}}` put there hidden: the mask would miss a short secret
    /// there, or a percent-encoded one.
    pub unmasked: SuiteResult,
    pub kept: Option<Kept>,
    pub exchange: Option<Exchange>,
    pub compare: Compare,
}

impl Landed {
    /// A request's result, from the one before `mask`; nothing kept of it.
    fn new(index: usize, mut unmasked: SuiteResult, mask: &Mask, compare: Compare) -> Landed {
        // Masked already, and never cloned: it can be the whole of a large body.
        let error_text = unmasked.error_text.take();
        let result = SuiteResult { error_text, ..unmasked.masked(mask) };
        Landed { index, result, unmasked, kept: None, exchange: None, compare }
    }
}

/// What starting a request did.
pub(super) enum Step {
    /// It was prepared and is going out; `url` is its URL as shown.
    Started { index: usize, url: Option<String> },
    /// It can't be read or prepared: that is its result, at once. Boxed:
    /// inline, it made every `Step` its size (clippy's `large_enum_variant`).
    Landed(Box<Landed>),
}

/// What a send gives back.
struct Sent {
    /// What the result says of the response; or why nothing came back,
    /// unmasked.
    came: Result<Came, SendError>,
    kept: Option<Kept>,
    /// Of a request that passed too: whether it did is known once it lands.
    exchange: Option<Exchange>,
}

/// A response as the result has it, masked.
struct Came {
    status: u16,
    timing: Timing,
    size: usize,
    checks: Vec<ShownCheck>,
    error_text: Option<Vec<String>>,
}

/// Sends `request` and makes ready what its result and `keep` need of the
/// response. The time is the send's own: the checks and the text come after
/// it.
async fn sent(
    client: &reqwest::Client,
    request: PreparedRequest,
    checks: Checks,
    limit: Duration,
    mask: Mask,
    keep: Keep,
) -> Sent {
    let (mut kept, mut response, mut judged) = (None, None, Vec::new());
    let came = match send_raw(client, &request).await {
        Ok(mut raw) => {
            let (status, timing) = (raw.status, Timing::of(raw.ttfb, raw.elapsed));
            // Shared with the jobs that read it, which are done with it by
            // the time it is kept, so it is never copied.
            let body = Arc::new(std::mem::take(&mut raw.bytes));
            let size = body.len();
            let outcomes = evaluate(checks, status, timing, limit, Arc::clone(&body)).await;
            let (outcomes, checks, error_text) =
                ready_to_show(outcomes, status, Arc::clone(&body), mask, keep).await;
            match keep {
                Keep::Nothing => {}
                Keep::Failures | Keep::All => {
                    raw.bytes = Arc::unwrap_or_clone(body);
                    (response, judged) = (Some(raw), outcomes);
                }
                Keep::Responses => kept = Some(Kept { status, headers: raw.headers, body }),
            }
            Ok(Came { status, timing, size, checks, error_text })
        }
        Err(e) => Err(e),
    };
    let (sent_headers, request_body) = (request.wire, request.body);
    let exchange = Exchange { sent_headers, request_body, response, outcomes: judged };
    let keeps = matches!(keep, Keep::Failures | Keep::All);
    Sent { came, kept, exchange: keeps.then_some(exchange) }
}

/// `outcomes`, then as shown, and the [`error_text`] of a response its status
/// failed, which a compare run has no use for. Off the async loop: masking
/// and cleaning a large body would otherwise stall the live view's ticks and
/// Ctrl+C.
async fn ready_to_show(
    outcomes: Vec<Outcome>,
    status: u16,
    body: Arc<Vec<u8>>,
    mask: Mask,
    keep: Keep,
) -> (Vec<Outcome>, Vec<ShownCheck>, Option<Vec<String>>) {
    let ready = move || {
        let checks = shown(&outcomes, &mask);
        let says = keep != Keep::Responses && status_failed(status, &checks);
        let text = says.then(|| error_text(&body, &mask));
        (outcomes, checks, text)
    };
    // A panic in it is a bug: it surfaces as it would inline.
    tokio::task::spawn_blocking(ready)
        .await
        .unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic()))
}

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
    keep: Keep,
    /// What `run` would warn of for each request, in suite order: requests
    /// are prepared in that order, whatever order they finish in.
    request_warnings: Vec<String>,
}

impl SideRun {
    /// A side that runs `slugs` against the session `s` and keeps what
    /// `keep` says. Unless that is a compare run's, a result its status
    /// failed has its `error_text`.
    pub(super) fn new(s: Session, slugs: Arc<[String]>, show_secrets: bool, keep: Keep) -> SideRun {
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
        let mut result = SuiteResult::blank(slug.clone());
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
                (result.method, result.url) = (Some(read.method), Some(read.url));
                result.fail(Failure::NotSent, message);
                read.compare
            }
            Ok((read, Ok((request, prepare_warnings)))) => {
                result.warnings = prepare_warnings.iter().map(|w| format!("{slug}: {w}")).collect();
                self.request_warnings.extend(result.warnings.iter().map(|w| s.mask.apply(w)));
                result.method = Some(request.method);
                let url = shown_url(&request, self.show_secrets);
                let masked_url = Some(s.mask.apply(&url));
                result.url = Some(url);
                // The send owns its client (a cheap handle) and its request,
                // so the next can be prepared while it runs.
                let client = s.clients.for_request(&request).clone();
                let (checks, compare) = (read.checks, read.compare);
                let (limit, mask, keep) = (self.limit, s.mask.clone(), self.keep);
                self.flight.spawn(async move {
                    let sent = sent(&client, request, checks, limit, mask, keep).await;
                    (index, result, compare, sent)
                });
                return Step::Started { index, url: masked_url };
            }
        };
        Step::Landed(Box::new(Landed::new(index, result, &s.mask, compare)))
    }

    /// The next send to finish, its result complete. `None`
    /// with nothing in flight; `Some(Err(()))` when a send was aborted.
    pub(super) async fn join_next(&mut self) -> Option<Result<Landed, ()>> {
        let (index, mut result, compare, sent) = match self.flight.join_next().await? {
            Ok(joined) => joined,
            // A panic in a send is a bug: it surfaces as it would inline.
            Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
            Err(_) => return Some(Err(())),
        };
        let Sent { came, kept, exchange } = sent;
        match came {
            Ok(Came { status, timing, size, checks, error_text }) => {
                result.status = Some(status);
                result.ttfb_ms = Some(timing.ttfb_ms);
                result.elapsed_ms = Some(timing.elapsed_ms);
                result.size = Some(size);
                result.checks = checks;
                result.error_text = error_text;
            }
            Err(e) => result.fail(e.kind, e.message),
        }
        let exchange = exchange.filter(|_| self.keep == Keep::All || !result.passed());
        let landed = Landed::new(index, result, &self.s.mask, compare);
        Some(Ok(Landed { kept, exchange, ..landed }))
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
        for keep in [Keep::Responses, Keep::Failures, Keep::Nothing] {
            let slugs: Arc<[String]> = Arc::from(["main/a".to_string()]);
            let mut side = SideRun::new(session(&g, &opts).unwrap(), slugs, false, keep);
            side.start_next();
            let landed = side.join_next().await.unwrap().unwrap();
            let compare = keep == Keep::Responses;
            let said = (!compare).then(|| vec!["no".to_string(), "luck".to_string()]);
            assert_eq!((landed.result.error_text, landed.kept.is_some()), (said, compare));
        }
    }

    /// Triage spec §6, I1: a side that keeps failures has the request and the
    /// response of each request that was sent and failed, by its status or
    /// by a check, and of no other; one that keeps all, of one that passed
    /// too.
    #[tokio::test]
    async fn a_side_keeps_the_failures_or_all() {
        use wiremock::matchers::path;
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        for (at, status) in [("/ok", 200), ("/bad", 500), ("/checked", 200)] {
            let answer = ResponseTemplate::new(status)
                .insert_header("x-k", "v")
                .set_body_bytes(b"{\"n\": 1}\xff".to_vec());
            Mock::given(path(at)).respond_with(answer).mount(&server).await;
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("requests/main")).unwrap();
        std::fs::write(dir.path().join("project.toml"), "spaces = [\"main\"]\n").unwrap();
        let base = server.uri();
        let sent =
            "\n[headers]\nX-Sent = \"yes\"\n\n[body]\ntype = \"json\"\ntext = '{\"q\": 1}'\n";
        for (name, url, rest) in [
            ("ok", format!("{base}/ok"), ""),
            ("bad", format!("{base}/bad"), sent),
            ("checked", format!("{base}/checked"), "\n[checks]\njq = [\".n == 2\"]\n"),
            ("refused", "http://127.0.0.1:9".to_string(), sent),
            ("unprepared", "{{nope}}".to_string(), ""),
        ] {
            let request = format!("method = \"POST\"\nurl = \"{url}\"\n{rest}");
            std::fs::write(dir.path().join(format!("requests/main/{name}.toml")), request).unwrap();
        }
        let g = Global { project: Some(dir.path().to_str().unwrap().into()), json: false };
        let opts = RunOpts {
            env: None,
            selects: vec![],
            vars: vec![],
            show_secrets: false,
            timeout: Some(Duration::from_secs(30)),
        };
        for keep in [Keep::Failures, Keep::All, Keep::Nothing, Keep::Responses] {
            let slugs = ["ok", "bad", "checked", "refused", "unprepared"];
            let slugs: Arc<[String]> = slugs.iter().map(|name| format!("main/{name}")).collect();
            let mut side = SideRun::new(session(&g, &opts).unwrap(), slugs, false, keep);
            let mut exchanges: Vec<Option<Exchange>> = Vec::new();
            while side.next().is_some() {
                let landed = match side.start_next() {
                    Step::Landed(landed) => *landed,
                    Step::Started { .. } => side.join_next().await.unwrap().unwrap(),
                };
                assert_eq!(landed.index, exchanges.len());
                assert_eq!(landed.result.passed(), landed.index == 0, "{}", landed.result.request);
                exchanges.push(landed.exchange);
            }
            if matches!(keep, Keep::Nothing | Keep::Responses) {
                assert!(exchanges.iter().all(Option::is_none));
                continue;
            }
            let [ok, bad, checked, refused, unprepared]: [Option<Exchange>; 5] =
                exchanges.try_into().ok().unwrap();
            assert!(unprepared.is_none());
            assert_eq!(ok.is_some(), keep == Keep::All);
            if let Some(ok) = ok {
                let response = ok.response.expect("the 200's response");
                let got = (response.status, response.bytes.as_slice());
                assert_eq!(got, (200, &b"{\"n\": 1}\xff"[..]));
            }

            let bad = bad.expect("the 500's exchange");
            let response = bad.response.expect("the 500's response");
            assert_eq!((response.status, response.bytes.as_slice()), (500, &b"{\"n\": 1}\xff"[..]));
            assert!(response.headers.iter().any(|(name, value)| name == "x-k" && value == b"v"));
            assert!(bad.sent_headers.iter().any(|h| h.name == "x-sent" && h.value == "yes"));
            assert_eq!(bad.request_body.as_deref(), Some("{\"q\": 1}"));

            // The jq check read the body too; it is still whole.
            let response = checked.expect("the failed check's exchange").response.unwrap();
            assert_eq!((response.status, response.bytes.as_slice()), (200, &b"{\"n\": 1}\xff"[..]));

            let refused = refused.expect("the refused connection's exchange");
            assert!(refused.response.is_none());
            assert!(refused.sent_headers.iter().any(|h| h.name == "x-sent"));
            assert_eq!(refused.request_body.as_deref(), Some("{\"q\": 1}"));
        }
    }

    /// Masking and cleaning a large body takes a while: the run's loop goes
    /// on meanwhile, so the live view repaints and Ctrl+C works.
    #[tokio::test]
    async fn a_large_error_body_is_made_ready_off_the_loop() {
        let body = Arc::new(b"no luck\n".repeat(1_000_000));
        let mut ready =
            std::pin::pin!(ready_to_show(Vec::new(), 500, body, Mask::none(), Keep::Nothing));
        assert!(futures::poll!(ready.as_mut()).is_pending());
        let (_, checks, text) = ready.await;
        assert!(checks.is_empty());
        assert_eq!(text.unwrap().len(), 1_000_000);
    }

    /// Compare spec §6: a side that keeps responses lands each one with its status,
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
        for keep in [Keep::Responses, Keep::Failures, Keep::Nothing] {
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
            if keep == Keep::Responses {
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
