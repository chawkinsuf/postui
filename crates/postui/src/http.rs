//! The reqwest-backed send path: building a client, issuing a prepared
//! request, and shaping the result into something the UI can render without
//! knowing anything about reqwest itself.
use postui_core::prepare::{PreparedRequest, SentHeader};
use std::error::Error as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A fully-resolved HTTP response, shaped for the UI. `body` is a lossy
/// UTF-8 decode of the raw bytes (never fails, may show replacement chars
/// for non-text bodies); `size` is the exact raw byte length regardless.
/// The body is shared, so a background job reads it without a copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseData {
    pub status: u16,
    /// The URL the request was actually sent to, with secret values masked
    /// (`PreparedRequest::display_url`) — shown on the response header
    /// strip so the rendered result of `{{vars}}` and merged params is
    /// visible after a send.
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// The headers this request went out with, in send order — a snapshot
    /// taken at send time, so it still says what was sent after the
    /// request has been edited (`PreparedRequest::wire`). Shown
    /// under the response headers as the Headers tab's `sent` section.
    pub sent_headers: Vec<SentHeader>,
    pub body: Arc<String>,
    /// Time to first byte: send → response headers received.
    pub ttfb: Duration,
    /// Total: send → body fully downloaded.
    pub elapsed: Duration,
    pub size: usize,
    pub content_type: Option<String>,
}

/// A run of a request's checks, and whether they read the body
/// ([`reads_body`]), asked of them as the run is made.
pub struct ChecksRun<T> {
    reads_body: bool,
    job: Box<dyn FnOnce() -> T + Send>,
}

impl<T> ChecksRun<T> {
    /// `run` over `checks`.
    pub fn new(
        checks: postui_core::model::Checks,
        run: impl FnOnce(&postui_core::model::Checks) -> T + Send + 'static,
    ) -> Self {
        Self { reads_body: reads_body(&checks), job: Box::new(move || run(&checks)) }
    }

    /// Runs it on this thread.
    pub fn run(self) -> T {
        (self.job)()
    }

    /// Whether its checks read the body ([`reads_body`]).
    pub fn reads_body(&self) -> bool {
        self.reads_body
    }
}

/// Runs `run`, off the async loop when its checks read the body: over a
/// large one a jq filter would otherwise stall the loop. `Err` when the
/// run panicked.
pub async fn run_checks<T: Send + 'static>(run: ChecksRun<T>) -> Result<T, tokio::task::JoinError> {
    if !run.reads_body {
        return Ok(run.run());
    }
    tokio::task::spawn_blocking(move || run.run()).await
}

/// Whether `checks` read the body: a jq check does. The app and the suite
/// judge such checks on the blocking pool.
pub fn reads_body(checks: &postui_core::model::Checks) -> bool {
    !checks.jq.is_empty()
}

/// A response's one check job (checks tabs spec 2026-11-16, section 7):
/// the run that judges it by the checks it was sent with
/// ([`ResponseData::check_run`]).
pub type CheckJob = ChecksRun<Vec<(bool, String)>>;

/// `run` through [`run_checks`], the hop the suite's checks take too, for
/// the app's one check job per response (checks tabs spec 2026-11-16,
/// section 7): its lines, or for a run that panicked one failed line that
/// says so.
pub async fn judge(run: CheckJob) -> Vec<(bool, String)> {
    let run = run_checks(run).await;
    run.unwrap_or_else(|e| vec![(false, format!("the checks did not run: {e}"))])
}

impl ResponseData {
    /// The response judged by `checks`, as lines, each jq check stopped at
    /// `limit`; a request with no checks has none (spec P1). A run for
    /// [`judge`], or for [`ChecksRun::run`] on this thread. It shares the
    /// body and lets go of it once jq has read it.
    pub fn check_run(&self, checks: postui_core::model::Checks, limit: Duration) -> CheckJob {
        use postui_core::checks::{Timing, evaluate, lines};
        let (status, body) = (self.status, self.body.clone());
        let timing = Timing::of(self.ttfb, self.elapsed);
        ChecksRun::new(checks, move |checks| {
            if checks.is_empty() {
                return Vec::new();
            }
            let doc = move || postui_core::jq::JqDocument::parse(&body);
            lines(status, &evaluate(checks, status, timing, limit, doc))
        })
    }
}

/// Builds the client used for all requests. Deliberately no timeout of any
/// kind: a slow request stays in flight until the server answers or the
/// user cancels it (Esc) — the UI warns when a request has been waiting a
/// long time instead of killing it.
pub fn client() -> reqwest::Client {
    // `Client::builder().build()` does not need a running Tokio reactor —
    // it only sets up connection pooling/TLS config, and does not touch I/O
    // until the first request is actually sent. Verified with a plain
    // `#[test]` (no `#[tokio::test]`) below.
    reqwest::Client::new()
}

/// The one client builder: `insecure` skips TLS certificate verification,
/// `idle` is reqwest's read timeout: the timer runs from the request's
/// creation until the final response head (connecting, uploading and any
/// redirects included), then resets after each read of the body. So the
/// request must get its final response started within `idle`, and each gap
/// between body reads may last `idle`: a long download that keeps coming is
/// never cut off. `build()` can only fail on TLS backend initialization;
/// each caller says what to do then.
fn build_client(insecure: bool, idle: Option<Duration>) -> Result<reqwest::Client, reqwest::Error> {
    let mut builder = reqwest::Client::builder();
    if insecure {
        builder = builder.danger_accept_invalid_certs(true);
    }
    if let Some(d) = idle {
        builder = builder.read_timeout(d);
    }
    builder.build()
}

/// The two clients a send can go out on: the normal verifying one and one
/// that skips TLS certificate verification, for requests flagged
/// `insecure = true`. Both are built once up front — a reqwest `Client` is
/// an Arc'd pool, and keeping the pair beats rebuilding per send.
pub struct Clients {
    verifying: reqwest::Client,
    insecure: reqwest::Client,
}

impl Default for Clients {
    fn default() -> Self {
        Self::new()
    }
}

impl Clients {
    pub fn new() -> Self {
        // Same fallback story as `client_with_timeout`: `build()` only fails
        // on TLS backend init, and if the insecure variant somehow can't be
        // built, failing closed (a verifying client) is the safe default.
        Self {
            verifying: client(),
            insecure: build_client(true, None).unwrap_or_else(|_| reqwest::Client::new()),
        }
    }

    /// Both clients with an idle timeout when given (the command line's
    /// `--timeout`; see [`build_client`]); a client that can't be built is
    /// the error.
    pub fn with_timeout(idle: Option<Duration>) -> Result<Self, String> {
        let build = |insecure| build_client(insecure, idle).map_err(|e| e.to_string());
        Ok(Self { verifying: build(false)?, insecure: build(true)? })
    }

    /// Picks the client `req` should be sent on.
    pub fn for_request(&self, req: &PreparedRequest) -> &reqwest::Client {
        if req.insecure { &self.insecure } else { &self.verifying }
    }
}

/// Like [`client`] but with an idle timeout, for tests that need a request
/// to a silent server to die quickly on its own (the TUI's client never
/// times out).
pub fn client_with_timeout(timeout: Duration) -> reqwest::Client {
    // `build()` can only fail on TLS backend initialization; with the config
    // here (no custom certs/proxies) that's practically unreachable. Fall
    // back to the plain default client rather than panicking if it ever
    // does.
    build_client(false, Some(timeout)).unwrap_or_else(|_| reqwest::Client::new())
}

/// A response with its body left as the bytes that arrived — what the
/// command line needs to write a body out exactly. [`send`] is this plus a
/// lossy decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawResponse {
    pub status: u16,
    /// As [`ResponseData::url`]: masked.
    pub url: String,
    /// Each value as the bytes that arrived; [`header_text`] shows one.
    pub headers: Vec<(String, Vec<u8>)>,
    pub sent_headers: Vec<SentHeader>,
    pub bytes: Vec<u8>,
    pub ttfb: Duration,
    pub elapsed: Duration,
    pub content_type: Option<String>,
}

/// The response as the UI has it: its body and header values decoded.
impl From<RawResponse> for ResponseData {
    fn from(raw: RawResponse) -> ResponseData {
        let size = raw.bytes.len();
        // Valid UTF-8 (the usual case) keeps the buffer; only a bad body copies.
        let body = String::from_utf8(raw.bytes)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
        ResponseData {
            status: raw.status,
            url: raw.url,
            headers: raw.headers.into_iter().map(|(n, v)| (n, header_text(&v))).collect(),
            sent_headers: raw.sent_headers,
            body: Arc::new(body),
            ttfb: raw.ttfb,
            elapsed: raw.elapsed,
            size,
            content_type: raw.content_type,
        }
    }
}

/// How a send ended without a whole response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The request never went out: it can't be made.
    NotSent,
    /// Nothing arrived for as long as the client waits, before the response
    /// or partway through its body.
    Timeout,
    /// The connection failed (refused, an unknown host, an untrusted
    /// certificate) or was dropped, before the response or partway through
    /// its body, or what came back wasn't HTTP.
    NoResponse,
    /// The server answered with a redirect that can't be followed: one too
    /// many, or to a URL the client can't send to.
    Redirect,
}

/// Why [`send_raw`] has no response: its kind, and the error as shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendError {
    pub kind: Failure,
    pub message: String,
}

impl SendError {
    /// The request can't be made; `message` says what is wrong with it.
    fn not_sent(message: String) -> SendError {
        SendError { kind: Failure::NotSent, message }
    }

    /// `err`, from a request that was sent or from reading its response.
    /// reqwest gives a builder error for a redirect to a URL it can't send
    /// to, so here that is a redirect too.
    fn of(err: &reqwest::Error, req: &PreparedRequest) -> SendError {
        let kind = if err.is_timeout() {
            Failure::Timeout
        } else if err.is_redirect() || err.is_builder() {
            Failure::Redirect
        } else {
            Failure::NoResponse
        };
        SendError { kind, message: error_chain(err, req) }
    }
}

/// Whether the client puts a request to `url` on the wire: it refuses any
/// other scheme, and a URL its own URI type can't hold.
fn sendable(url: &reqwest::Url) -> bool {
    matches!(url.scheme(), "http" | "https") && url.as_str().parse::<http::Uri>().is_ok()
}

/// Sends `req` and shapes the result (or the error chain) for the UI.
/// Never panics: header/method construction errors and transport errors
/// alike come back as `Err(String)`.
pub async fn send(client: &reqwest::Client, req: &PreparedRequest) -> Result<ResponseData, String> {
    send_raw(client, req).await.map(ResponseData::from).map_err(|e| e.message)
}

/// [`send`] without the decode: the body comes back as the raw bytes.
pub async fn send_raw(
    client: &reqwest::Client,
    req: &PreparedRequest,
) -> Result<RawResponse, SendError> {
    let method = reqwest::Method::from_bytes(req.method.as_str().as_bytes())
        .map_err(|e| SendError::not_sent(format!("invalid method: {e}")))?;
    let headers = header_map(req.headers.iter().map(|h| (h.name.as_str(), h.value.as_str())))
        .map_err(SendError::not_sent)?;
    let mut builder = client.request(method, &req.url).headers(headers);
    if let Some(body) = &req.body {
        builder = builder.body(body.clone());
    }

    let request = builder.build().map_err(|e| SendError::not_sent(error_chain(&e, req)))?;
    // Asked before sending: afterwards, a builder error may be a redirect's.
    let sendable = sendable(request.url());

    let started = Instant::now();
    let result = client.execute(request).await;
    // `execute` resolves once the response headers are in — the closest thing
    // reqwest exposes to "first byte".
    let ttfb = started.elapsed();
    let response = result.map_err(|e| {
        if sendable { SendError::of(&e, req) } else { SendError::not_sent(error_chain(&e, req)) }
    })?;

    let status = response.status().as_u16();
    let headers: Vec<(String, Vec<u8>)> =
        response.headers().iter().map(|(k, v)| (k.to_string(), v.as_bytes().to_vec())).collect();
    let content_type =
        response.headers().get(reqwest::header::CONTENT_TYPE).map(|v| header_text(v.as_bytes()));
    let bytes = response.bytes().await.map_err(|e| SendError::of(&e, req))?;
    let elapsed = started.elapsed();

    Ok(RawResponse {
        status,
        url: req.display_url.clone(),
        headers,
        sent_headers: req.wire.clone(),
        bytes: Vec::from(bytes),
        ttfb,
        elapsed,
        content_type,
    })
}

/// A response header's value as shown: lossy UTF-8, like the body.
/// `to_str` refuses any byte past ASCII, and a value shown with a U+FFFD
/// beats one silently shown as empty.
pub fn header_text(value: &[u8]) -> String {
    String::from_utf8_lossy(value).into_owned()
}

/// Every prepared header, in order. `append`, not `insert`: two headers
/// that differ only in case (`Accept` / `accept`), or two `{{templates}}`
/// that resolve to the same name, are both what the user wrote, so both
/// go on the wire rather than the later one silently replacing the first.
fn header_map<'a>(
    headers: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Result<reqwest::header::HeaderMap, String> {
    let mut map = reqwest::header::HeaderMap::new();
    for (k, v) in headers {
        let name = reqwest::header::HeaderName::from_bytes(k.as_bytes())
            .map_err(|e| format!("invalid header name {k:?}: {e}"))?;
        let value = reqwest::header::HeaderValue::from_str(v)
            .map_err(|e| format!("invalid header value for {k:?}: {e}"))?;
        map.append(name, value);
    }
    Ok(map)
}

/// Joins a reqwest error and its `source()` chain with ": ", so e.g. a
/// connection refused shows the useful underlying I/O message rather than
/// just reqwest's generic wrapper text. reqwest's own text names the wire
/// URL — secret values substituted — so the URL is stripped and the
/// masked `display_url` shown instead, the same one the success path
/// shows; any other mention of the wire URL in the chain is masked too.
fn error_chain(err: &reqwest::Error, req: &PreparedRequest) -> String {
    let mut parts = vec![err.to_string()];
    let mut source = err.source();
    while let Some(e) = source {
        parts.push(e.to_string());
        source = e.source();
    }
    mask_error_text(&parts.join(": "), err.url().map(|u| u.as_str()), &req.url, &req.display_url)
}

/// The masking behind [`error_chain`], on the joined chain text: `wire_url`
/// is the URL reqwest itself reports on the error (its parsed, normalised
/// form — `a%20b` for a sent `a b`, a lowercased host — so it need not be
/// byte-identical to `sent_url`). reqwest's own text names it as
/// ` for url (<wire_url>)`; that exact clause is removed and re-added
/// with `display_url` — matched on the URL itself, never on the first
/// `)` in the text, which a URL can contain. Every other mention of
/// either form of the URL is masked too.
fn mask_error_text(
    joined: &str,
    wire_url: Option<&str>,
    sent_url: &str,
    display_url: &str,
) -> String {
    let mut text = joined.to_string();
    if let Some(wire) = wire_url {
        text = text.replace(&format!(" for url ({wire})"), "");
        if wire != display_url {
            text = text.replace(wire, display_url);
        }
    }
    if !sent_url.is_empty() && sent_url != display_url {
        text = text.replace(sent_url, display_url);
    }
    match wire_url {
        Some(_) => format!("{text} for url ({display_url})"),
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bare GET of `url`, shown as it is.
    fn get(url: &str) -> PreparedRequest {
        PreparedRequest {
            method: postui_core::model::Method::Get,
            url: url.into(),
            display_url: url.into(),
            headers: vec![],
            wire: vec![],
            body: None,
            insecure: false,
        }
    }

    #[test]
    fn error_text_strips_the_url_clause_on_the_url_itself_not_the_first_paren() {
        // The wire URL holds a `)`: cutting at the first `)` would leave
        // the secret-bearing tail of the URL in the message.
        let wire = "http://127.0.0.1:1/a%20b?f=(x)&key=sk-REAL";
        let sent = "http://127.0.0.1:1/a b?f=(x)&key=sk-REAL";
        let display = "http://127.0.0.1:1/a b?f=(x)&key=\u{2022}\u{2022}\u{2022}";
        let joined = format!(
            "error sending request for url ({wire}): client error (Connect): tcp connect error: Connection refused"
        );
        let out = mask_error_text(&joined, Some(wire), sent, display);
        assert!(!out.contains("sk-REAL"), "{out}");
        assert_eq!(
            out,
            format!(
                "error sending request: client error (Connect): tcp connect error: Connection refused for url ({display})"
            )
        );
    }

    #[test]
    fn error_text_masks_a_normalised_url_the_sent_form_would_miss() {
        let wire = "http://example.test/p?key=sk-REAL";
        let sent = "http://EXAMPLE.test/p?key=sk-REAL";
        let display = "http://EXAMPLE.test/p?key=\u{2022}";
        let joined = format!("error sending request for url ({wire}): boom ({wire})");
        let out = mask_error_text(&joined, Some(wire), sent, display);
        assert!(!out.contains("sk-REAL"), "{out}");
        assert_eq!(out, format!("error sending request: boom ({display}) for url ({display})"));
    }

    #[test]
    fn error_text_without_a_url_on_the_error_is_left_alone() {
        let out = mask_error_text("body read failed: reset", None, "http://x", "http://x");
        assert_eq!(out, "body read failed: reset");
    }

    #[test]
    fn client_builds_without_a_tokio_runtime() {
        // No #[tokio::test] here on purpose: this is the load-bearing check
        // for App staying constructible in plain sync tests.
        let _c = client();
        let _cs = Clients::new();
    }

    #[test]
    fn for_request_picks_the_insecure_client_only_when_flagged() {
        let clients = Clients::new();
        let mut req = get("https://x.test");
        assert!(
            std::ptr::eq(clients.for_request(&req), &clients.verifying),
            "unflagged request uses the verifying client"
        );
        req.insecure = true;
        assert!(
            std::ptr::eq(clients.for_request(&req), &clients.insecure),
            "flagged request uses the insecure client"
        );

        let timed = Clients::with_timeout(Some(Duration::from_secs(5))).unwrap();
        req.insecure = false;
        assert!(
            std::ptr::eq(timed.for_request(&req), &timed.verifying),
            "unflagged request uses the verifying client"
        );
        req.insecure = true;
        assert!(
            std::ptr::eq(timed.for_request(&req), &timed.insecure),
            "flagged request uses the insecure client"
        );
    }

    #[tokio::test]
    async fn send_raw_keeps_the_bodys_bytes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let _ = sock.read(&mut buf).await.unwrap();
                sock.write_all(
                    b"HTTP/1.1 200 OK\r\nx-name: Jos\xe9\r\ncontent-length: 4\r\n\r\nok\xff\xfe",
                )
                .await
                .unwrap();
            }
        });
        let req = get(&format!("http://127.0.0.1:{port}/"));
        let raw = send_raw(&client(), &req).await.unwrap();
        assert_eq!(raw.bytes, b"ok\xff\xfe");
        assert_eq!(raw.status, 200);
        // Header values too: the bytes that arrived.
        assert!(raw.headers.iter().any(|(n, v)| n == "x-name" && v == b"Jos\xe9"));
        let data = send(&client(), &req).await.unwrap();
        server.await.unwrap();
        assert_eq!(*data.body, "ok\u{fffd}\u{fffd}");
        assert_eq!(data.size, 4);
    }

    /// Checks tabs spec 2026-11-16 (P5): a response's lines are judged as
    /// `postui run` judges it; a request with no checks gets none.
    #[tokio::test]
    async fn a_sent_response_is_judged_into_its_lines() {
        use postui_core::checks::passed;
        use postui_core::model::Checks;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = sock.read(&mut buf).await.unwrap();
            let body = r#"{"ok":true,"items":[1,2]}"#;
            let head = "HTTP/1.1 500 Oops\r\nconnection: close\r\ncontent-length:";
            let reply = format!("{head} {}\r\n\r\n{body}", body.len());
            sock.write_all(reply.as_bytes()).await.unwrap();
        });
        let req = get(&format!("http://127.0.0.1:{port}/"));
        let data = send(&client(), &req).await.unwrap();
        server.await.unwrap();
        assert_eq!(data.status, 500);
        let limit = postui_core::project::DEFAULT_JQ_LIMIT;
        let run = data.check_run(Checks::default(), limit);
        assert_eq!(Arc::strong_count(&data.body), 2, "the run shares the body");
        drop(run);
        let judged = |checks: Checks| judge(data.check_run(checks, limit));
        assert!(judged(Checks::default()).await.is_empty());
        let checks = Checks {
            max_elapsed_ms: Some(60_000),
            jq: vec![".ok".into(), ".items | length == 4".into()],
            ..Checks::default()
        };
        let lines = judged(checks).await;
        let said: Vec<(bool, &str)> = lines.iter().map(|l| (l.0, l.1.as_str())).collect();
        assert_eq!(said[0], (false, "status 500, expected below 400"));
        assert!(said[1].0 && said[1].1.ends_with(", limit 60000 ms"), "{said:?}");
        assert_eq!(said[2..], [(true, ".ok"), (false, ".items | length == 4 gave false")]);
        assert!(!passed(&lines));
        // A status check that names the code, over the same reply.
        let status = Checks::parse_status("500").unwrap();
        let named = Checks { status, jq: vec![".ok".into()], ..Checks::default() };
        let lines = judged(named).await;
        assert!(passed(&lines), "{lines:?}");
        // A jq run that panics gives one failed line.
        let jq = Checks { jq: vec![".ok".into()], ..Checks::default() };
        let lines = judge(ChecksRun::new(jq, |_| panic!("a check panicked"))).await;
        let [(false, line)] = &lines[..] else { panic!("{lines:?}") };
        assert!(line.starts_with("the checks did not run: "), "{line}");
    }

    /// Checks with a jq filter run off the async loop's thread; checks
    /// that read no body run on it.
    #[tokio::test]
    async fn only_checks_that_read_the_body_leave_the_loop() {
        use postui_core::model::Checks;
        let here = std::thread::current().id();
        let thread_of = |checks: Checks| {
            let run = ChecksRun::new(checks, |_| std::thread::current().id());
            async { run_checks(run).await.unwrap() }
        };
        let status = Checks { status: Checks::parse_status("200").unwrap(), ..Checks::default() };
        assert_eq!(thread_of(status).await, here);
        let jq = Checks { jq: vec![".ok".into()], ..Checks::default() };
        assert_ne!(thread_of(jq).await, here);
    }

    #[tokio::test]
    async fn a_timeout_client_gives_up_on_a_silent_server() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(3)).await;
            drop(sock);
        });
        let req = get(&format!("http://127.0.0.1:{port}/"));
        let clients = Clients::with_timeout(Some(Duration::from_millis(200))).unwrap();
        let started = Instant::now();
        let err = send_raw(clients.for_request(&req), &req).await.expect_err("never answered");
        assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
        assert!(err.message.contains("timed out"), "{}", err.message);
        server.abort();
    }

    /// #365: a failed send says how it ended. A timeout and a dropped
    /// connection are that whether or not the response had started.
    #[tokio::test]
    async fn a_failed_send_says_how_it_ended() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let partial = &b"HTTP/1.1 200 OK\r\ncontent-length: 6\r\n\r\nab"[..];
        let timed = client_with_timeout(Duration::from_millis(300));
        // What the server sends, and whether it then hangs up or goes quiet.
        for (reply, hangs_up, kind) in [
            (&b""[..], false, Failure::Timeout),
            (partial, false, Failure::Timeout),
            (&b""[..], true, Failure::NoResponse),
            (partial, true, Failure::NoResponse),
            (&b"SSH-2.0-x\r\n"[..], true, Failure::NoResponse),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = tokio::spawn(async move {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let _ = sock.read(&mut buf).await.unwrap();
                sock.write_all(reply).await.unwrap();
                if !hangs_up {
                    std::future::pending::<()>().await;
                }
            });
            // Only a server that goes quiet needs the timeout: a hang-up on
            // a slow machine can't be taken for one.
            let client = if hangs_up { client() } else { timed.clone() };
            let req = get(&format!("http://127.0.0.1:{port}/"));
            let err = send_raw(&client, &req).await.expect_err("no whole response");
            assert_eq!(err.kind, kind, "{}", err.message);
            server.abort();
        }
        let mut bad_header = get("http://127.0.0.1:1/");
        bad_header.headers.push(SentHeader {
            name: "bad name".into(),
            display_name: "bad name".into(),
            value: "x".into(),
            display: "x".into(),
        });
        for (req, kind) in [
            // Nothing listens on port 1.
            (get("http://127.0.0.1:1/"), Failure::NoResponse),
            // Requests that can't be made.
            (get("not a url"), Failure::NotSent),
            (get("ftp://127.0.0.1:1/"), Failure::NotSent),
            // Parses as a URL, but is longer than the client can send.
            (get(&format!("http://127.0.0.1:1/{}", "a".repeat(70_000))), Failure::NotSent),
            (bad_header, Failure::NotSent),
        ] {
            let err = send_raw(&client(), &req).await.expect_err("can't be sent");
            assert_eq!(err.kind, kind, "{}", err.message);
        }
    }

    /// #365: a server that answers with a redirect the client can't follow
    /// got the request and did respond.
    #[tokio::test]
    async fn a_redirect_that_cant_be_followed_is_its_own_kind() {
        for location in [
            // Leads back to itself.
            "/loop",
            // Schemes the client can't send to.
            "myapp://callback",
            "ftp://127.0.0.1/",
        ] {
            let server = wiremock::MockServer::start().await;
            wiremock::Mock::given(wiremock::matchers::any())
                .respond_with(
                    wiremock::ResponseTemplate::new(302).insert_header("location", location),
                )
                .mount(&server)
                .await;
            let err =
                send_raw(&client(), &get(&server.uri())).await.expect_err("no final response");
            assert_eq!(err.kind, Failure::Redirect, "{location}: {}", err.message);
            assert!(!server.received_requests().await.unwrap().is_empty(), "{location}");
        }
    }

    /// The timeout is idle time, not a deadline: a body that keeps coming
    /// in chunks closer together than it is may take longer in all.
    #[tokio::test]
    async fn a_timeout_client_lets_a_steady_body_run_past_it() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = sock.read(&mut buf).await.unwrap();
            sock.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 6\r\n\r\n").await.unwrap();
            for chunk in [b"ab", b"cd", b"ef"] {
                tokio::time::sleep(Duration::from_millis(250)).await;
                sock.write_all(chunk).await.unwrap();
            }
        });
        let req = get(&format!("http://127.0.0.1:{port}/"));
        let clients = Clients::with_timeout(Some(Duration::from_millis(600))).unwrap();
        let started = Instant::now();
        let raw = send_raw(clients.for_request(&req), &req).await.expect("each read is in time");
        assert!(started.elapsed() > Duration::from_millis(600), "{:?}", started.elapsed());
        assert_eq!(raw.bytes, b"abcdef");
        server.await.unwrap();
    }

    /// A server that sends its headers immediately but stalls before the
    /// body separates the two measures: `ttfb` stops at the headers,
    /// `elapsed` keeps counting until the body completes.
    #[test]
    fn same_named_headers_are_all_sent() {
        let map = header_map([("Accept", "a"), ("accept", "b"), ("X-One", "1")]).unwrap();
        let accepts: Vec<&str> =
            map.get_all("accept").iter().map(|v| v.to_str().unwrap()).collect();
        assert_eq!(accepts, ["a", "b"], "neither case-variant is dropped");
        assert_eq!(map.len(), 3);
        assert!(header_map([("bad name", "x")]).is_err());
    }

    #[tokio::test]
    async fn a_transport_error_shows_the_masked_url_never_the_secret() {
        let req = PreparedRequest {
            display_url: "http://127.0.0.1:1/v1/items?key=•••••".into(),
            ..get("http://127.0.0.1:1/v1/items?key=sk-live-REAL")
        };
        let err = send(&client(), &req).await.expect_err("nothing listens on port 1");
        assert!(!err.contains("sk-live-REAL"), "{err}");
        assert!(err.contains("key=•••••"), "{err}");
    }

    #[tokio::test]
    async fn ttfb_stops_at_headers_while_elapsed_covers_the_body() {
        use std::io::{Read as _, Write as _};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n").unwrap();
            stream.flush().unwrap();
            std::thread::sleep(Duration::from_millis(150));
            stream.write_all(b"ok").unwrap();
        });

        let client = client();
        let req = get(&format!("http://{addr}/"));
        let resp = send(&client, &req).await.unwrap();
        server.join().unwrap();

        assert!(
            resp.elapsed >= resp.ttfb + Duration::from_millis(100),
            "the stalled body must land in elapsed but not ttfb: \
             ttfb={:?} elapsed={:?}",
            resp.ttfb,
            resp.elapsed
        );
    }

    /// `sent_headers` is the wire truth, not the configured rows: what a
    /// raw server actually receives from a prepared send, name for name,
    /// value for value, in order — including what reqwest and hyper add on
    /// their own (`authorization` from the URL's userinfo, `host`,
    /// `content-length`, which core's `header_rows` predicts), with names
    /// in their wire case. postui's own `accept: application/json`
    /// goes in place of reqwest's `*/*` whatever the method (task #174). A typed
    /// `Host`, `Content-Length` or `Transfer-Encoding` is never sent (spec
    /// 2026-10-18 R3a): the client's own row goes out instead, if it sends
    /// one. The userinfo cases pin core's copy of reqwest's decoding.
    #[tokio::test]
    async fn sent_headers_match_the_wire() {
        use postui_core::model::{Body, Entry, HttpRequest, Method};
        use postui_core::prepare::{PrepareContext, prepare};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let plain: &[(&str, &str)] = &[];
        let typed: &[(&str, &str)] =
            &[("Host", "other.test"), ("content-LENGTH", "99"), ("Transfer-Encoding", "chunked")];
        let auth: &[(&str, &str)] = &[("Authorization", "Bearer typed")];
        let twice: &[(&str, &str)] = &[("X-B", "2"), ("x-one", "3")];
        let accept: &[(&str, &str)] = &[("accept", "text/plain")];
        let json = Some("{\"a\":1}");
        let empty = Some("");
        let (get, post) = (Method::Get, Method::Post);
        for (userinfo, method, body, extra) in [
            ("", get, None, plain),
            ("", post, json, plain),
            ("", get, None, typed),
            ("", post, json, typed),
            ("", post, empty, plain),
            ("", Method::Put, empty, plain),
            ("", Method::Patch, empty, plain),
            ("", Method::Delete, empty, plain),
            ("", Method::Options, empty, plain),
            ("", post, empty, typed),
            ("u:pw@", get, None, plain),
            ("u@", post, json, plain),
            (":pw@", get, None, plain),
            ("u%40x:p%20w@", get, None, plain),
            ("%C3%BC:%C3%A9@", get, None, plain),
            ("u:p%FF@", get, None, plain),
            ("u%FF:p@", get, None, plain),
            ("u:pw@", get, None, auth),
            ("", get, None, twice),
            ("u:pw@", get, None, twice),
            ("", get, None, accept),
            ("", post, json, accept),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = tokio::spawn(async move {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                sock.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await.unwrap();
                String::from_utf8_lossy(&buf[..n]).to_string()
            });
            let on = |v: &str| Entry { value: v.into(), enabled: true };
            let mut req = HttpRequest {
                url: format!("http://{userinfo}127.0.0.1:{port}/p?q=1"),
                ..Default::default()
            };
            req.headers.insert("X-One".into(), on("1"));
            for (name, value) in extra {
                req.headers.insert(name.to_string(), on(value));
            }
            req.method = method;
            req.body = body.map(|text| Body::Json { text: text.into() });
            let (prepared, _) = prepare(&req, &PrepareContext::default()).unwrap();
            let data = send(&client(), &prepared).await.unwrap();
            let raw = server.await.unwrap();
            let wire: Vec<(String, String)> = raw
                .split("\r\n")
                .skip(1)
                .take_while(|l| !l.is_empty())
                .map(|l| {
                    let (k, v) = l.split_once(": ").unwrap();
                    (k.to_string(), v.to_string())
                })
                .collect();
            assert!(wire.len() >= 3, "the probe saw the client's own rows: {raw}");
            let sent: Vec<(String, String)> =
                data.sent_headers.iter().map(|h| (h.name.clone(), h.value.clone())).collect();
            assert_eq!(sent, wire, "the snapshot is what went on the wire:\n{raw}");
            assert!(
                wire.iter().any(|(k, v)| k == "host" && v == &format!("127.0.0.1:{port}")),
                "the client's own host went out:\n{raw}"
            );
            assert!(!raw.contains("other.test") && !raw.contains(": 99"), "{raw}");
            assert!(!raw.to_ascii_lowercase().contains("transfer-encoding"), "{raw}");
            let accepts: Vec<&str> =
                wire.iter().filter(|(k, _)| k == "accept").map(|(_, v)| v.as_str()).collect();
            // postui's own on every method; a typed one goes out instead of
            // it, never next to it.
            let want = if extra == accept { "text/plain" } else { "application/json" };
            assert_eq!(accepts, [want], "one Accept on the wire:\n{raw}");
            if !userinfo.is_empty() && userinfo != "u%FF:p@" {
                assert!(wire.iter().any(|(k, _)| k == "authorization"), "{userinfo}: {raw}");
            }
            for h in &data.sent_headers {
                assert_eq!(h.display, h.value, "no secrets here, so display = value");
            }
        }
    }

    /// A received header value with bytes past ASCII is shown, not
    /// dropped: UTF-8 decodes as text and an invalid byte (a Latin-1 `é`)
    /// as U+FFFD, the same lossy decode the body gets. Content-Type too.
    #[tokio::test]
    async fn received_non_ascii_header_values_decode_lossily() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = sock.read(&mut buf).await.unwrap();
            let mut head = b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n".to_vec();
            head.extend_from_slice("x-title: 日本語\r\n".as_bytes());
            head.extend_from_slice(b"x-legacy: caf\xe9\r\n");
            head.extend_from_slice("content-type: text/plain; name=ü\r\n\r\n".as_bytes());
            sock.write_all(&head).await.unwrap();
        });
        let req = get(&format!("http://127.0.0.1:{port}/"));
        let data = send(&client(), &req).await.unwrap();
        server.await.unwrap();
        let value =
            |name: &str| data.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
        assert_eq!(value("x-title"), Some("日本語"));
        assert_eq!(value("x-legacy"), Some("caf\u{fffd}"));
        assert_eq!(value("content-type"), Some("text/plain; name=ü"));
        assert_eq!(data.content_type.as_deref(), Some("text/plain; name=ü"));
    }

    /// The masked twins travel with the wire rows: a secret in a prepared
    /// header or in the URL's host shows as its mask, while `value` keeps
    /// the real text for the copy pill.
    #[test]
    fn wire_rows_carry_masked_displays_for_secrets() {
        use postui_core::model::{Entry, HttpRequest};
        use postui_core::prepare::{PrepareContext, prepare};
        use postui_core::varmodel::VarMeta;
        let mask = postui_core::prepare::SECRET_MASK;
        let mut req =
            HttpRequest { url: "https://{{key}}.example.com:8443/p".into(), ..Default::default() };
        req.headers.insert(
            "Authorization".into(),
            Entry { value: "Bearer {{key}}".into(), enabled: true },
        );
        let mut ctx = PrepareContext::default();
        ctx.vars.insert("key".into(), "s3cret".into());
        ctx.meta.insert("key".into(), VarMeta::Secret);
        let (req, _) = prepare(&req, &ctx).unwrap();
        let rows = req.wire;
        let auth = rows.iter().find(|r| r.name == "authorization").unwrap();
        assert_eq!(auth.value, "Bearer s3cret");
        assert_eq!(auth.display, format!("Bearer {mask}"));
        let host = rows.iter().find(|r| r.name == "host").unwrap();
        assert_eq!(host.value, "s3cret.example.com:8443");
        assert_eq!(host.display, mask, "a secret shapes the Host: all of it masked");
    }

    /// The rows the editor lists as sent (`header_rows`) and the
    /// response's sent section (`PreparedRequest::wire`) describe the same
    /// send: same names, same values, same order while the names are
    /// distinct (the editor keeps table order where the wire groups a
    /// name's values, core's `wire_order`) — including the shapes
    /// where they once disagreed (spec 2026-10-18 §1 and task #22): a
    /// default port, userinfo, a typed `Host`, `Content-Length` or
    /// `Transfer-Encoding`, and an empty body.
    #[test]
    fn the_auto_section_and_the_sent_section_agree() {
        use postui_core::model::{Body, Entry, HttpRequest, Method};
        use postui_core::prepare::{PrepareContext, header_rows, prepare};
        let on = |v: &str| Entry { value: v.into(), enabled: true };
        let mut ctx = PrepareContext::default();
        ctx.vars.insert("host".into(), "api.example.com".into());
        ctx.vars.insert("api_key".into(), "s3cret".into());
        ctx.default_headers.insert("X-Trace".into(), on("on"));

        let mut full =
            HttpRequest { url: "https://{{host}}:8443/v1/things?q=1".into(), ..Default::default() };
        full.method = Method::Post;
        full.body = Some(Body::Json { text: "{\"k\": \"{{api_key}}\"}".into() });
        full.substitute_body = true;
        full.headers.insert("Authorization".into(), on("Bearer {{api_key}}"));
        let at = |url: &str| HttpRequest { url: url.into(), ..Default::default() };
        let mut typed_host = at("http://example.com/p");
        typed_host.headers.insert("Host".into(), on("other.test"));
        let mut typed_length = at("http://example.com/p");
        typed_length.method = Method::Post;
        typed_length.body = Some(Body::Json { text: "{}".into() });
        typed_length.headers.insert("Content-Length".into(), on("2"));
        let mut typed_encoding = typed_length.clone();
        typed_encoding.headers.insert("Transfer-Encoding".into(), on("chunked"));
        let mut empty = at("http://example.com/p");
        empty.method = Method::Put;
        empty.body = Some(Body::Json { text: String::new() });

        for req in [
            full,
            at("https://Example.com:443/p"),
            at("https://u:pw@example.com/p"),
            typed_host,
            typed_length,
            typed_encoding,
            empty,
        ] {
            let auto: Vec<(String, String)> = header_rows(&req, &ctx)
                .into_iter()
                .filter(|r| r.sent())
                .map(|r| (r.header.name.to_ascii_lowercase(), r.header.value))
                .collect();
            let (prepared, _) = prepare(&req, &ctx).unwrap();
            let sent: Vec<(String, String)> =
                prepared.wire.into_iter().map(|h| (h.name, h.value)).collect();
            assert_eq!(auto, sent, "{}", req.url);
        }
    }
}
