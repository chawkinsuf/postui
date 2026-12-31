//! Failures, or with `--inspect` any request, as text an agent can start from
//! (triage spec 2026-12-30 §5, "What copying gives"): a block for each, then
//! the command that sends them again.

use super::Again;
use crate::cli::mask::Mask;
use crate::cli::out::count;
use crate::cli::run::status_line;
use crate::cli::suite::excerpt::readable;
use crate::cli::suite::{Item, printable};
use postui_core::model::Method;
use postui_core::storage;

/// How many characters of a body are copied: with the one failure, and of
/// each of several.
pub(super) const ONE_BODY: usize = 20_000;
pub(super) const EACH_BODY: usize = 4_000;

/// The text for `items`: a block each, then the command that reruns them,
/// if there is one. `mask`, the run's, hides what it does in all of it, and
/// it holds no control character but line breaks and a body's tabs.
pub(super) fn text(items: &[&Item], mask: &Mask, run: &Again) -> String {
    let (most, again) = match items {
        [_] => (ONE_BODY, "Run it again:"),
        _ => (EACH_BODY, "Run them again:"),
    };
    let blocks: Vec<String> = items.iter().map(|item| block(item, most, mask, run)).collect();
    let mut out = blocks.join("\n\n---\n\n");
    let slugs: Vec<String> = items.iter().map(|item| item.result.request.clone()).collect();
    if let Some(command) = run.command(&slugs, mask) {
        out.push_str(&format!("\n\n{again}\n{command}"));
    }
    out
}

/// One request: its request line, the status or why nothing came back, the
/// checks that failed, where the request is, and up to `most` characters of
/// the body. A request whose file is broken has no request line.
fn block(item: &Item, most: usize, mask: &Mask, run: &Again) -> String {
    let result = item.shown(mask);
    let file = storage::request_path(&run.settings.root, &result.request);
    let sent = result.method.map(Method::as_str).zip(result.url.as_ref());
    let mut lines: Vec<String> =
        sent.map(|(method, url)| format!("{method} {url}")).into_iter().collect();
    lines.extend(result.status.map(status_line));
    lines.extend(result.under());
    lines.push(format!("request: {}", result.request));
    lines.push(format!("file: {}", file.display()));
    let lines: Vec<String> = lines.iter().map(|line| printable(&mask.apply(line))).collect();
    let mut out = lines.join("\n");
    if let Some(response) = item.exchange.as_ref().and_then(|e| e.response.as_ref()) {
        out.push_str(&format!("\n\n{}", body(&response.bytes, most, mask)));
    }
    out
}

/// A response's body as text: masked, then cut to `most` characters, a cut
/// saying how many are left out.
fn body(bytes: &[u8], most: usize, mask: &Mask) -> String {
    let text = match readable(bytes) {
        Ok(text) => several_lines(&mask.apply(text)),
        Err(says) => return says.to_string(),
    };
    let text = text.trim_end_matches('\n');
    let Some((end, _)) = text.char_indices().nth(most) else { return text.to_string() };
    let left = count(text[end..].chars().count(), "more character");
    format!("{}\n… cut: {left}", &text[..end])
}

/// `text` with its tabs and its line breaks, each as `\n`, and every other
/// control character as `?`, as [`printable`] shows them all.
fn several_lines(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let kept = |c: char| c == '\n' || c == '\t' || !c.is_control();
    text.chars().map(|c| if kept(c) { c } else { '?' }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::checks::{checked, judged};
    use crate::cli::run::{RunOpts, Settings};
    use crate::cli::suite::{Columns, Exchange, Keep, Quiet, SuiteResult, Which, suite};
    use crate::http::{Failure, RawResponse};
    use postui_core::model::Method;
    use postui_core::prepare::SECRET_MASK;
    use std::path::Path;
    use std::time::Duration;

    const GET: &str = "customer/invoices/get-invoice-by-id";
    const LIST: &str = "customer/invoices/list-invoices";
    const URL: &str = "http://127.0.0.1:8080/v1/customers/42/invoices";
    const BODY: &str = r#"{"error": "relation \"invoices_v2\" does not exist", "trace": "abc123"}"#;

    fn put(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A project with the requests [`GET`] and [`LIST`], sent to `url`, the
    /// environment `dev`, a selector `region` and the secret `token`,
    /// `hunter2secret`.
    fn project(url: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        put(root, "project.toml", "spaces = [\"customer\"]\n\n[environment.dev]\n");
        put(
            root,
            "variables.toml",
            "[token]\nsecret = true\n\n[auth]\n\n[selectors.region]\nfields = [\"host\"]\n",
        );
        put(root, "environments/dev.toml", "[options.region.east]\nhost = \"e\"\n");
        put(root, ".postui/secrets.toml", "[dev]\ntoken = \"hunter2secret\"\n");
        for slug in [GET, LIST] {
            let request = format!("method = \"GET\"\nurl = \"{url}\"\n");
            put(root, &format!("requests/{slug}.toml"), &request);
        }
        dir
    }

    /// Of a run typed without `--env` or `--select`, which stood on `dev`
    /// and `region=east`.
    fn again(root: &Path) -> Again {
        Again {
            settings: Settings {
                root: root.canonicalize().unwrap(),
                env: Some("dev".into()),
                selects: vec![("region".into(), "east".into())],
            },
            opts: RunOpts {
                env: None,
                selects: vec![],
                vars: vec![],
                show_secrets: false,
                timeout: Some(Duration::from_secs(30)),
            },
            jobs: 1,
            error_lines: None,
            columns: Columns::default(),
            output: None,
            color: false,
            keep: Keep::Failures,
        }
    }

    /// `slug`, answered with `status` and `body`.
    fn answered(slug: &str, status: u16, body: &[u8]) -> Item {
        let response = RawResponse {
            status,
            url: URL.into(),
            headers: vec![],
            sent_headers: vec![],
            bytes: body.to_vec(),
            ttfb: Duration::ZERO,
            elapsed: Duration::ZERO,
            content_type: None,
        };
        let result = SuiteResult {
            request: slug.into(),
            method: Some(Method::Get),
            url: Some(URL.into()),
            status: Some(status),
            ttfb_ms: Some(2),
            elapsed_ms: Some(2),
            size: Some(body.len()),
            error: None,
            failure: None,
            checks: vec![],
            error_text: None,
            warnings: Vec::new(),
        };
        let exchange = Exchange {
            sent_headers: vec![],
            request_body: None,
            response: Some(response),
            outcomes: vec![],
        };
        Item { name: "A request".into(), result, exchange: Some(exchange) }
    }

    /// `slug`, with nothing back because of `error`.
    fn unanswered(slug: &str, error: &str) -> Item {
        let mut failed = answered(slug, 0, b"");
        (failed.result.status, failed.result.error) = (None, Some(error.into()));
        failed.result.failure = Some(Failure::NoResponse);
        failed.exchange.as_mut().unwrap().response = None;
        failed
    }

    /// The text of `failed`, with nothing to mask. The tests' own program
    /// stands where postui's would.
    fn copied(failed: &[&Item], run: &Again) -> String {
        let exe = std::env::current_exe().unwrap();
        text(failed, &Mask::none(), run).replace(exe.to_str().unwrap(), "postui")
    }

    /// The spec's own example, with the environment and the pick the run
    /// stood on, though neither was typed (K6).
    #[test]
    fn one_failure_is_a_block_and_its_command() {
        let dir = project(URL);
        let run = again(dir.path());
        let root = run.settings.root.display();
        assert_eq!(
            copied(&[&answered(GET, 500, BODY.as_bytes())], &run),
            format!(
                "GET {URL}\n\
                 500 Internal Server Error\n\
                 request: {GET}\n\
                 file: {root}/requests/{GET}.toml\n\
                 \n\
                 {BODY}\n\
                 \n\
                 Run it again:\n\
                 postui suite {GET} -p {root} --env dev --select region=east --plain"
            )
        );
    }

    /// C1: a block each, then one command for both.
    #[test]
    fn several_failures_share_one_command() {
        let dir = project(URL);
        let columns = Columns::ALL;
        let run = Again { jobs: 4, error_lines: Some(0), columns, ..again(dir.path()) };
        let root = run.settings.root.display();
        let failed = [answered(GET, 500, BODY.as_bytes()), answered(LIST, 404, b"none\n")];
        assert_eq!(
            copied(&failed.iter().collect::<Vec<_>>(), &run),
            format!(
                "GET {URL}\n\
                 500 Internal Server Error\n\
                 request: {GET}\n\
                 file: {root}/requests/{GET}.toml\n\
                 \n\
                 {BODY}\n\
                 \n\
                 ---\n\
                 \n\
                 GET {URL}\n\
                 404 Not Found\n\
                 request: {LIST}\n\
                 file: {root}/requests/{LIST}.toml\n\
                 \n\
                 none\n\
                 \n\
                 Run them again:\n\
                 postui suite {GET} {LIST} -p {root} --env dev --select region=east --jobs 4 \
                 --error-lines 0 --columns all --plain"
            )
        );
    }

    /// C3: a failed check is under the status.
    #[test]
    fn a_failed_check_follows_the_status() {
        let dir = project(URL);
        let mut failed = answered(GET, 200, br#"{"ok":false}"#);
        failed.result.checks = checked(&[], &[".ok"], 200, r#"{"ok":false}"#);
        failed.exchange.as_mut().unwrap().outcomes = judged(&[], &[".ok"], 200, r#"{"ok":false}"#);
        let copied = copied(&[&failed], &again(dir.path()));
        let start = format!("GET {URL}\n200 OK\ncheck failed: .ok gave false\nrequest: {GET}\n");
        assert!(copied.starts_with(&start), "{copied}");
        assert!(copied.contains("\n\n{\"ok\":false}\n\nRun it again:\n"), "{copied}");
    }

    /// With no response, its reason stands where the status goes, and there
    /// is no body. A file that couldn't be read has no request line either,
    /// but still its command.
    #[test]
    fn no_response_gives_the_reason_and_no_body() {
        let dir = project(URL);
        let run = again(dir.path());
        let file = format!("file: {}/requests/{GET}.toml", run.settings.root.display());
        let mut failed = unanswered(GET, "connection refused");
        let refused = copied(&[&failed], &run);
        let start = format!(
            "GET {URL}\nconnection refused\nrequest: {GET}\n{file}\n\nRun it again:\npostui suite "
        );
        assert!(refused.starts_with(&start), "{refused}");

        put(dir.path(), &format!("requests/{GET}.toml"), "nope = [");
        (failed.result.method, failed.result.url, failed.exchange) = (None, None, None);
        failed.result.error = Some("a.toml: not TOML\nat line 1".into());
        let broken = copied(&[&failed], &run);
        let start = format!(
            "a.toml: not TOML\nat line 1\nrequest: {GET}\n{file}\n\nRun it again:\n\
             postui suite {GET} -p "
        );
        assert!(broken.starts_with(&start), "{broken}");
    }

    /// C3: 20,000 characters of one body, 4,000 of each of several, counted
    /// as characters.
    #[test]
    fn a_long_body_is_cut_and_says_so() {
        let dir = project(URL);
        let run = again(dir.path());
        let long = answered(GET, 500, "é".repeat(25_000).as_bytes());
        let one = copied(&[&long], &run);
        let cut = format!("\n\n{}\n… cut: 5000 more characters\n\nRun it", "é".repeat(20_000));
        assert!(one.contains(&cut), "{one}");
        let both = copied(&[&long, &answered(LIST, 500, "x".repeat(4_001).as_bytes())], &run);
        let cut = format!("\n\n{}\n… cut: 21000 more characters\n\n---", "é".repeat(4_000));
        assert!(both.contains(&cut), "{both}");
        let cut = format!("\n\n{}\n… cut: 1 more character\n\nRun them", "x".repeat(4_000));
        assert!(both.contains(&cut), "{both}");
        let fits = copied(&[&answered(GET, 500, "é".repeat(20_000).as_bytes())], &run);
        assert!(!fits.contains("cut:"), "{fits}");
    }

    /// A body keeps its line breaks and tabs and no other control character;
    /// the lines around it keep none. One with nothing to read says so, as
    /// under a row (E4).
    #[test]
    fn a_body_is_text_or_says_what_it_is() {
        let dir = project(URL);
        let run = again(dir.path());
        let body = |bytes: &[u8]| {
            let copied = copied(&[&answered(GET, 500, bytes)], &run);
            let (_, rest) = copied.split_once(".toml\n\n").unwrap();
            rest.split_once("\n\nRun it again:").unwrap().0.to_string()
        };
        assert_eq!(body(b"Error\r\n\tat f\r\n\r\n\tat g\r\n"), "Error\n\tat f\n\n\tat g");
        assert_eq!(body(b"a\x1b[31mb\x07\x7f\xc2\x9b"), "a?[31mb???");
        assert_eq!(body(b""), "(empty body)");
        assert_eq!(body(b"\x00\xff"), "(not text)");

        let mut failed = unanswered(GET, "bad \x1b[31m\tname");
        failed.result.url = Some("http://x/\x1b\n".into());
        let copied = copied(&[&failed], &run);
        assert!(copied.starts_with("GET http://x/??\nbad ?[31m?name\n"), "{copied}");
    }

    /// The anti-goal and C2, over a real run: its secret is nowhere in the
    /// text, whether the server, the URL or a `--var` has it, and whether the
    /// request failed or passed (I6). A run given `--show-secrets` shows it
    /// in the block, but its command neither has it nor asks for it.
    #[tokio::test]
    async fn a_secret_is_not_copied() {
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};
        for (status, show_secrets) in [(500, false), (500, true), (200, false), (200, true)] {
            let server = MockServer::start().await;
            let says = ResponseTemplate::new(status).set_body_string("\x1b[31mno: hunter2secret");
            Mock::given(any()).respond_with(says).mount(&server).await;
            let dir = project(&format!("{}/{{{{token}}}}", server.uri()));
            let vars = vec![("auth".to_string(), "Bearer hunter2secret".to_string())];
            let run = again(dir.path());
            let opts = RunOpts { vars, show_secrets, ..run.opts() };
            let which = Which { space: None, names: vec![GET.into()] };
            let cancel = std::future::pending();
            let done = suite(&run.global(), &which, &opts, 1, Keep::All, &mut Quiet, cancel).await;
            let done = done.unwrap();
            let run = Again { settings: done.settings, opts, keep: Keep::All, ..run };
            let copied = text(&[&done.items[0]], &done.mask, &run);
            assert!(!copied.contains('\x1b'), "{copied}");
            let (block, command) = copied.split_once("\n\nRun it again:\n").expect(&copied);
            let shown = if show_secrets { "hunter2secret" } else { SECRET_MASK };
            assert!(block.contains(&format!("\n\n?[31mno: {shown}")), "{copied}");
            assert_eq!(block.contains("hunter2secret"), show_secrets, "{copied}");
            assert!(!command.contains("hunter2secret"), "{copied}");
            assert!(!command.contains("--show-secrets") && !command.contains("-o"), "{copied}");
            assert!(command.ends_with(" --var auth=\"${postui_auth:?}\" --plain"), "{copied}");
        }
    }

    /// A secret whose value changed since the run: the command, which reads
    /// the project as it is now, asks the shell for the old value too,
    /// whatever quoting it would need.
    #[test]
    fn a_secret_changed_since_the_run_is_not_copied() {
        let dir = project(URL);
        for old in ["oldsecret", "it's-old-1", "old\tsecret"] {
            let mut run = again(dir.path());
            run.opts.vars = vec![("auth".into(), format!("Bearer {old}"))];
            let mask = Mask::new([old.to_string()]);
            let copied = text(&[&answered(GET, 500, b"no")], &mask, &run);
            assert!(copied.contains("\nRun it again:\n"), "{copied}");
            assert!(copied.ends_with(" --var auth=\"${postui_auth:?}\" --plain"), "{copied}");
        }
    }

    /// Without a command that would start, the text ends with the block.
    #[test]
    fn no_command_leaves_its_lines_out() {
        let dir = project(URL);
        let run = again(dir.path());
        put(dir.path(), "environments/dev.toml", "nope = [");
        let copied = copied(&[&answered(GET, 500, b"no luck")], &run);
        assert!(copied.ends_with(".toml\n\nno luck"), "{copied}");
    }
}
