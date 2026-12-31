//! `postui run`, run for real in a throwaway home: how it picks the
//! environment and selections, that none of it is written back, and what
//! `--dry-run` prints with secrets masked (spec 2026-10-28 §4, R9-R11).

mod common;

use common::*;
use std::path::{Path, PathBuf};
use std::process::Output;

const SECRET: &str = "s3cr3t-value";
const MASK: &str = "●●●●●●";

/// Piece 1's `write_project` plus a request that puts the secret in its URL,
/// a header and its body, and one that reads a shared selector. Both
/// environments point `base` at the given string and both hold the secret.
fn write_run_project(home: &Home, base: &str) -> PathBuf {
    let root = write_project(home, "api");
    let put = |rel: &str, text: &str| {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    put(
        "environments/dev.toml",
        &format!("base = \"{base}\"\n\n[options.user.alice]\nuser_id = \"42\"\n"),
    );
    put(
        "environments/qa.toml",
        &format!("base = \"{base}\"\n\n[options.user.bob]\nuser_id = \"7\"\n"),
    );
    put(
        ".postui/secrets.toml",
        &format!("[dev]\ntoken = \"{SECRET}\"\n\n[qa]\ntoken = \"{SECRET}\"\n"),
    );
    put(
        "variables.toml",
        "[base]\ndescription = \"API root\"\n\n[token]\nsecret = true\n\n[id]\n\n\
         [region]\ndefault = \"eu\"\n\n[selectors.user]\nfields = [\"user_id\"]\n\n\
         [selectors.org]\nshared = true\nfields = [\"org_id\"]\n\n\
         [options.org.acme]\norg_id = \"A1\"\n\n[options.org.other]\norg_id = \"O2\"\n",
    );
    put(
        "requests/main/me.toml",
        r#"name = "Me"
method = "POST"
url = "{{base}}/me?key={{token}}"
substitute_body = true

[headers]
Authorization = "Bearer {{token}}"

[body]
type = "json"
text = '{"t": "{{token}}", "u": "{{user_id}}"}'
"#,
    );
    put(
        "requests/main/org.toml",
        "name = \"Org\"\nmethod = \"GET\"\nurl = \"{{base}}/org/{{org_id}}\"\n",
    );
    for name in ["ok", "missing", "bytes", "hang"] {
        put(
            &format!("requests/main/{name}.toml"),
            &format!("name = \"{name}\"\nmethod = \"GET\"\nurl = \"{{{{base}}}}/{name}\"\n"),
        );
    }
    put(
        "requests/main/echo.toml",
        r#"name = "Echo"
method = "POST"
url = "{{base}}/echo"
substitute_body = true

[headers]
Authorization = "Bearer {{token}}"

[body]
type = "json"
text = '{"t": "{{token}}", "u": "{{user_id}}"}'
"#,
    );
    put(
        "requests/main/refused.toml",
        "name = \"Refused\"\nmethod = \"GET\"\nurl = \"http://127.0.0.1:1/x?key={{token}}\"\n",
    );
    root
}

/// `run <slug> -p <root> --json` and then `extra`, against a server.
fn send(home: &Home, root: &Path, slug: &str, extra: &[&str]) -> Output {
    let mut args = vec!["run", slug, "-p", s(root)];
    args.extend_from_slice(extra);
    home.run_json(&args)
}

/// [`send`] printing text.
fn send_text(home: &Home, root: &Path, slug: &str, extra: &[&str]) -> String {
    let mut args = vec!["run", slug, "-p", s(root)];
    args.extend_from_slice(extra);
    String::from_utf8_lossy(&home.run(&args).stdout).into_owned()
}

/// `run <slug> -p <root>` and then `extra`, printing text: the exit code,
/// stdout and stderr.
fn streams(home: &Home, root: &Path, slug: &str, extra: &[&str]) -> (Option<i32>, String, String) {
    let mut args = vec!["run", slug, "-p", s(root)];
    args.extend_from_slice(extra);
    let out = home.run(&args);
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    (out.status.code(), text(&out.stdout), text(&out.stderr))
}

fn served() -> (Home, Server, PathBuf) {
    let home = Home::new();
    let server = Server::start();
    let root = write_run_project(&home, &server.base());
    (home, server, root)
}

/// `run <slug> --dry-run -p <root> --json` and then `extra`.
fn dry(home: &Home, root: &Path, slug: &str, extra: &[&str]) -> Output {
    let mut args = vec!["run", slug, "--dry-run", "-p", s(root)];
    args.extend_from_slice(extra);
    home.run_json(&args)
}

fn state(root: &Path, text: &str) {
    std::fs::write(root.join(".postui/state.toml"), text).unwrap();
}

#[test]
fn dry_run_prints_the_prepared_request_masked() {
    let home = Home::new();
    let root = write_run_project(&home, "https://dev.example.com");

    let out = dry(&home, &root, "main/me", &[]);
    assert_ok(&out, "run --dry-run");
    let v = json(&out);
    assert_eq!(v["request"], "main/me");
    assert_eq!(v["file"], s(&root.join("requests/main/me.toml")));
    assert_eq!(v["environment"], "dev");
    assert_eq!(v["method"], "POST");
    assert_eq!(v["dry_run"], true);
    for key in ["response", "jq", "output_file", "error"] {
        assert!(v[key].is_null(), "{key}: {}", v[key]);
    }
    assert_eq!(v["url"], format!("https://dev.example.com/me?key={MASK}"));
    let auth = v["request_headers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["name"] == "authorization")
        .unwrap_or_else(|| panic!("no authorization header in {}", v["request_headers"]));
    assert_eq!(auth["value"], format!("Bearer {MASK}"));
    let body = v["request_body"].as_str().unwrap();
    assert!(body.contains(MASK) && body.contains("\"u\": \"42\""), "{body}");
    assert!(!String::from_utf8_lossy(&out.stdout).contains(SECRET));

    let out = home.run(&["run", "main/me", "--dry-run", "-p", s(&root)]);
    assert_ok(&out, "run --dry-run");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("POST") && text.contains(MASK) && !text.contains(SECRET), "{text}");
    // R20: the file relative to the root the text names, in the head every
    // report starts with.
    assert!(
        text.starts_with(&format!(
            "POST {}\nrequest      main/me\nroot         {}\nfile         requests/main/me.toml\n\
             environment  dev\ndry run      nothing was sent\n",
            "https://dev.example.com/me?key=●●●●●●",
            s(&root)
        )),
        "{text}"
    );
}

#[test]
fn dry_run_show_secrets_reveals() {
    let home = Home::new();
    let root = write_run_project(&home, "https://dev.example.com");

    let out = dry(&home, &root, "main/me", &["--show-secrets"]);
    assert_ok(&out, "run --dry-run --show-secrets");
    let v = json(&out);
    assert_eq!(v["url"], format!("https://dev.example.com/me?key={SECRET}"));
    assert!(v["request_body"].as_str().unwrap().contains(SECRET));
    assert!(!String::from_utf8_lossy(&out.stdout).contains(MASK));
}

#[test]
fn select_overrides_for_this_run_only() {
    let home = Home::new();
    let root = write_run_project(&home, "https://x.example.com");
    let before = tree(&root);

    let out = dry(&home, &root, "main/me", &["--select", "user=bob", "--env", "qa"]);
    assert_ok(&out, "--select user=bob --env qa");
    let v = json(&out);
    assert_eq!(v["environment"], "qa");
    assert!(v["request_body"].as_str().unwrap().contains("\"u\": \"7\""), "{}", v["request_body"]);
    assert_eq!(tree(&root), before, "an override is never written back");

    let out = dry(&home, &root, "main/me", &[]);
    assert_ok(&out, "no override");
    let v = json(&out);
    assert_eq!(v["environment"], "dev");
    assert!(v["request_body"].as_str().unwrap().contains("\"u\": \"42\""), "{}", v["request_body"]);
    assert_eq!(tree(&root), before);
}

#[test]
fn saved_env_and_selections_are_used() {
    let home = Home::new();
    let root = write_run_project(&home, "https://x.example.com");

    state(&root, "environment = \"qa\"\n\n[selections.qa]\nuser = \"bob\"\n");
    let before = tree(&root);
    let out = dry(&home, &root, "main/me", &[]);
    assert_ok(&out, "saved env and selection");
    let v = json(&out);
    assert_eq!(v["environment"], "qa");
    assert!(v["request_body"].as_str().unwrap().contains("\"u\": \"7\""), "{}", v["request_body"]);
    assert_eq!(tree(&root), before);

    // A shared selector's saved pick is used, and a --select beats it.
    state(&root, "environment = \"dev\"\n\n[shared_selections]\norg = \"acme\"\n");
    let before = tree(&root);
    let out = dry(&home, &root, "main/org", &[]);
    assert_ok(&out, "shared selection");
    assert_eq!(json(&out)["url"], "https://x.example.com/org/A1");
    let out = dry(&home, &root, "main/org", &["--select", "org=other"]);
    assert_ok(&out, "--select org=other");
    assert_eq!(json(&out)["url"], "https://x.example.com/org/O2");
    assert_eq!(tree(&root), before);

    // A saved pick that no longer exists leaves the request unresolved.
    state(&root, "environment = \"dev\"\n\n[shared_selections]\norg = \"gone\"\n");
    let before = tree(&root);
    let out = dry(&home, &root, "main/org", &[]);
    assert_eq!(out.status.code(), Some(1));
    let v = json(&out);
    assert!(v["error"].as_str().unwrap().contains("need a selection"), "{}", v["error"]);
    assert!(v["response"].is_null());
    assert_eq!(tree(&root), before);

    state(&root, "environment = \"dev\"\n\n[selections.dev]\nuser = \"carol\"\n");
    let before = tree(&root);
    let out = dry(&home, &root, "main/me", &[]);
    assert_eq!(out.status.code(), Some(1));
    let v = json(&out);
    assert!(v["error"].as_str().unwrap().contains("need a selection"), "{}", v["error"]);
    assert_eq!(tree(&root), before);
}

#[test]
fn select_mistakes_name_the_choices() {
    let home = Home::new();
    let root = write_run_project(&home, "https://x.example.com");

    let error = |select: &str| {
        let out = dry(&home, &root, "main/me", &["--select", select]);
        assert_eq!(out.status.code(), Some(2), "{select}");
        json(&out)["error"].as_str().unwrap().to_string()
    };
    assert!(error("nobody=x").contains("user"));
    assert!(error("user=nobody").contains("alice"));
    // No `=`: a usage error, caught when the line is read.
    let out = dry(&home, &root, "main/me", &["--select", "user"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(json(&out)["error"].as_str().unwrap().contains("--select takes SELECTOR=OPTION"));
}

#[test]
fn unknown_request_is_an_error() {
    let home = Home::new();
    let root = write_run_project(&home, "https://x.example.com");

    let out = dry(&home, &root, "main/nope", &[]);
    assert_eq!(out.status.code(), Some(2));
    let message = json(&out)["error"].as_str().unwrap().to_string();
    assert!(message.contains("main/nope") && message.contains("postui requests"), "{message}");
}

#[test]
fn unresolved_variable_is_a_failed_result() {
    let home = Home::new();
    let root = write_run_project(&home, "https://x.example.com");
    std::fs::write(
        root.join("requests/main/typo.toml"),
        "name = \"Typo\"\nmethod = \"GET\"\nurl = \"{{bsae}}/x\"\n",
    )
    .unwrap();

    let out = dry(&home, &root, "main/typo", &[]);
    assert_eq!(out.status.code(), Some(1));
    let v = json(&out);
    assert!(v["error"].as_str().unwrap().contains("bsae"), "{}", v["error"]);
    assert!(v["response"].is_null());
    assert_eq!(v["request"], "main/typo");
    // Refused, it still shows the method and the URL as written.
    assert_eq!(v["method"], "GET");
    assert_eq!(v["url"], "{{bsae}}/x");
}

#[test]
fn run_finds_its_project_like_the_other_commands() {
    let home = Home::new();
    let root = write_run_project(&home, "https://x.example.com");
    let empty = home.project("empty", "Empty");
    home.register(&[&root, &empty]);
    let config = tree(&home.config_dir());

    let out = home.run_in(&root, &["run", "main/me", "--dry-run", "--json"], |_| {});
    assert_ok(&out, "from the project directory");
    assert_eq!(json(&out)["request"], "main/me");

    let out = home.run_json(&["run", "main/me", "--dry-run", "-p", "Empty"]);
    assert_eq!(out.status.code(), Some(2), "a registered project without that request");
    assert!(json(&out)["error"].as_str().unwrap().contains("postui requests"));

    assert_eq!(tree(&home.config_dir()), config);
}

#[test]
fn run_reports_the_response() {
    let (home, server, root) = served();
    let before = tree(&root);

    let out = send(&home, &root, "main/ok", &[]);
    assert_ok(&out, "run main/ok");
    let v = json(&out);
    let r = &v["response"];
    assert_eq!(r["status"], 200);
    // A JSON body is given once, parsed.
    assert!(r["body"].is_null(), "{}", r["body"]);
    assert_eq!(r["body_json"], serde_json::json!({"id": 42}));
    assert_eq!(r["size"], 9);
    assert!(r["ttfb_ms"].as_u64().unwrap() <= r["elapsed_ms"].as_u64().unwrap());
    let has_type = r["headers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|h| h["name"] == "content-type" && h["value"] == "application/json");
    assert!(has_type, "{}", r["headers"]);
    assert!(v["error"].is_null() && v["jq"].is_null() && v["output_file"].is_null());
    assert_eq!(v["dry_run"], false);
    assert_eq!(server.seen(), ["GET /ok"]);
    assert_eq!(tree(&root), before, "a send writes nothing into the project");

    // `-v`'s text prints the body exactly as it came, once.
    let text = send_text(&home, &root, "main/ok", &["-v"]);
    assert!(text.contains("\nresponse\n  200 in "), "{text}");
    assert!(text.ends_with("\nresponse body\n{\"id\":42}\n"), "{text}");
}

#[test]
fn run_a_404_exits_1() {
    let (home, _server, root) = served();
    let out = send(&home, &root, "main/missing", &[]);
    assert_eq!(out.status.code(), Some(1));
    let v = json(&out);
    assert_eq!(v["response"]["status"], 404);
    assert_eq!(v["response"]["body"], "nope");
    assert!(v["error"].is_null());
}

#[test]
fn run_masks_an_echoed_secret() {
    let (home, _server, root) = served();
    let header_value = |v: &serde_json::Value| {
        v["response"]["headers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|h| h["name"] == "x-echo")
            .unwrap_or_else(|| panic!("no x-echo in {}", v["response"]["headers"]))["value"]
            .as_str()
            .unwrap()
            .to_string()
    };

    let out = send(&home, &root, "main/echo", &[]);
    assert_ok(&out, "run main/echo");
    assert!(!String::from_utf8_lossy(&out.stdout).contains(SECRET));
    let v = json(&out);
    assert_eq!(header_value(&v), format!("Bearer {MASK}"));
    assert!(v["response"]["body"].is_null());
    assert!(v["response"]["body_json"]["t"] == MASK, "{}", v["response"]["body_json"]);

    let text = send_text(&home, &root, "main/echo", &[]);
    assert!(text.contains(MASK) && !text.contains(SECRET), "{text}");

    let out = send(&home, &root, "main/echo", &["--show-secrets"]);
    assert_ok(&out, "run main/echo --show-secrets");
    let v = json(&out);
    assert_eq!(header_value(&v), format!("Bearer {SECRET}"));
    assert_eq!(v["response"]["body_json"]["t"], SECRET);
    assert!(!String::from_utf8_lossy(&out.stdout).contains(MASK));
}

#[test]
fn run_output_file_gets_raw_bytes() {
    let (home, _server, root) = served();
    let file = home.path().join("out.bin");

    let out = send(&home, &root, "main/bytes", &["-o", s(&file)]);
    assert_ok(&out, "run -o");
    assert_eq!(std::fs::read(&file).unwrap(), b"ok\xff\xfe");
    let v = json(&out);
    assert_eq!(v["output_file"], s(&file));
    assert!(v["response"]["body"].is_null() && v["response"]["body_json"].is_null());
    assert_eq!(v["response"]["size"], 4);

    // R20: the text names the file absolute, even one inside the project:
    // it is the user's, named from their working directory.
    let inside = root.join("out.bin");
    let text = send_text(&home, &root, "main/bytes", &["-o", s(&inside), "-v"]);
    assert!(text.contains(&format!("\nwritten to {}\n", s(&inside))), "{text}");
    // Without `-v`, as curl: nothing printed, the body is in the file.
    assert_eq!(send_text(&home, &root, "main/bytes", &["-o", s(&inside)]), "");

    // A relative name lands in the working directory and is reported absolute.
    let out = home.run_json(&["run", "main/bytes", "-p", s(&root), "--output", "rel.bin"]);
    assert_ok(&out, "run --output rel.bin");
    assert_eq!(json(&out)["output_file"], s(&home.path().join("rel.bin")));
    assert_eq!(std::fs::read(home.path().join("rel.bin")).unwrap(), b"ok\xff\xfe");

    let out = send(&home, &root, "main/bytes", &[]);
    assert_ok(&out, "run without -o");
    let v = json(&out);
    assert_eq!(v["response"]["body"], "ok\u{fffd}\u{fffd}");
    assert_eq!(v["response"]["size"], 4);
    assert!(v["response"]["body_json"].is_null());
}

#[test]
fn run_output_file_failure_keeps_the_response() {
    let (home, _server, root) = served();
    // A directory can't be replaced by a file.
    let out = send(&home, &root, "main/ok", &["-o", s(&root)]);
    assert_eq!(out.status.code(), Some(1));
    let v = json(&out);
    assert!(v["error"].as_str().unwrap().starts_with("could not write"), "{}", v["error"]);
    assert!(v["output_file"].is_null());
    // The request was sent, so what came back is in the report.
    assert_eq!(v["response"]["status"], 200);
    assert_eq!(v["response"]["body_json"], serde_json::json!({"id": 42}));

    // Under a file, with --jq: as if there were no -o, the results show
    // and the body doesn't.
    let blocker = home.path().join("blocker");
    std::fs::write(&blocker, "x").unwrap();
    let missing = blocker.join("out.txt");
    let out = send(&home, &root, "main/ok", &["--jq", ".id", "-o", s(&missing)]);
    assert_eq!(out.status.code(), Some(1));
    let v = json(&out);
    assert!(v["error"].as_str().unwrap().contains("out.txt"), "{}", v["error"]);
    assert_eq!(v["jq"]["output"], serde_json::json!([42]));
    assert!(v["response"]["body"].is_null() && v["response"]["body_json"].is_null());
    let (code, out, _) = streams(&home, &root, "main/ok", &["--jq", ".id", "-o", s(&missing)]);
    assert_eq!((code, out.as_str()), (Some(1), "42\n"));

    // A failing filter too: -o was given, so no hint to give it.
    let (code, out, err) = streams(&home, &root, "main/ok", &["--jq", ".id.x", "-o", s(&missing)]);
    assert_eq!((code, out.as_str()), (Some(1), ""));
    assert!(err.starts_with("postui: jq: ") && !err.contains("-o FILE"), "{err}");
}

/// `-o` writes in place, like `curl -o`: `/dev/null` works, and a symlink is
/// written through, not replaced.
#[cfg(unix)]
#[test]
fn run_output_file_writes_in_place() {
    let (home, _server, root) = served();
    let out = send(&home, &root, "main/ok", &["-o", "/dev/null"]);
    assert_ok(&out, "run -o /dev/null");

    let target = home.path().join("target.txt");
    std::fs::write(&target, "old old old old").unwrap();
    let link = home.path().join("link.txt");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let out = send(&home, &root, "main/ok", &["-o", s(&link)]);
    assert_ok(&out, "run -o symlink");
    assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), r#"{"id":42}"#);
}

#[test]
fn run_jq_prints_the_filters_output() {
    let (home, _server, root) = served();

    let out = send(&home, &root, "main/ok", &["--jq", ".id"]);
    assert_ok(&out, "run --jq .id");
    let v = json(&out);
    assert_eq!(v["jq"]["filter"], ".id");
    assert_eq!(v["jq"]["output"], serde_json::json!([42]));
    assert!(v["jq"]["error"].is_null());
    assert!(v["response"]["body"].is_null() && v["response"]["body_json"].is_null());
    assert_eq!(v["response"]["status"], 200);

    let out = send(&home, &root, "main/bytes", &["--jq", "."]);
    assert_eq!(out.status.code(), Some(1));
    let v = json(&out);
    assert!(v["jq"]["error"].as_str().is_some_and(|e| !e.is_empty()), "{}", v["jq"]);
    assert!(v["jq"]["output"].is_null());
    // A failed filter doesn't print the body either: `-o` is how to keep it.
    assert_eq!(v["response"]["status"], 200);
    assert!(v["response"]["body"].is_null() && v["response"]["body_json"].is_null());

    // `-o` takes the body, and the results still print.
    let file = home.path().join("body.txt");
    let out = send(&home, &root, "main/ok", &["--jq", ".id", "-o", s(&file)]);
    assert_ok(&out, "run --jq -o");
    assert_eq!(std::fs::read(&file).unwrap(), br#"{"id":42}"#);
    let v = json(&out);
    assert_eq!(v["output_file"], s(&file));
    assert_eq!(v["jq"]["output"], serde_json::json!([42]));
    assert!(v["response"]["body"].is_null() && v["response"]["body_json"].is_null());

    // A filter that fails still has the body in the file, as text.
    let kept = home.path().join("kept.txt");
    let out = send(&home, &root, "main/bytes", &["--jq", ".", "-o", s(&kept)]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "ok\u{fffd}\u{fffd}");
    let v = json(&out);
    assert_eq!(v["output_file"], s(&kept));
    assert!(v["jq"]["error"].is_string());
    assert!(v["response"]["body"].is_null() && v["response"]["body_json"].is_null());
}

/// An NDJSON body runs the filter once per value, like jq (#218), and
/// `inputs` reads the rest.
#[test]
fn run_jq_runs_over_every_value_of_a_stream() {
    let (home, _server, root) = served();
    std::fs::write(
        root.join("requests/main/stream.toml"),
        "name = \"Stream\"\nmethod = \"GET\"\nurl = \"{{base}}/ndjson\"\n",
    )
    .unwrap();
    let out = send(&home, &root, "main/stream", &["--jq", ".part"]);
    assert_ok(&out, "run --jq on NDJSON");
    assert_eq!(json(&out)["jq"]["output"], serde_json::json!(["he", "llo"]));
    let joined =
        send_text(&home, &root, "main/stream", &["--jq", "[., inputs] | map(.part) | add"]);
    assert_eq!(joined, "\"hello\"\n");
}

/// A server-sent events body runs the filter once per JSON payload, as
/// streamed LLM replies are read (#220); `[DONE]` is skipped.
#[test]
fn run_jq_runs_over_every_json_payload_of_an_event_stream() {
    let (home, _server, root) = served();
    std::fs::write(
        root.join("requests/main/sse.toml"),
        "name = \"Sse\"\nmethod = \"GET\"\nurl = \"{{base}}/sse\"\n",
    )
    .unwrap();
    let out = send(&home, &root, "main/sse", &["--jq", ".part"]);
    assert_ok(&out, "run --jq on SSE");
    assert_eq!(json(&out)["jq"]["output"], serde_json::json!(["he", "llo"]));
    assert_eq!(send_text(&home, &root, "main/sse", &["--jq", ".part"]), "\"he\"\n\"llo\"\n");
}

/// A filter that fails on one value of a stream still prints the other
/// values' results, with the error, and exits 1 (#229).
#[test]
fn run_jq_prints_the_other_values_results_beside_an_error() {
    let (home, _server, root) = served();
    std::fs::write(
        root.join("requests/main/stream.toml"),
        "name = \"Stream\"\nmethod = \"GET\"\nurl = \"{{base}}/ndjson\"\n",
    )
    .unwrap();
    // `"he" | .x` fails; `"llo"` comes out.
    let filter = ".part | if . == \"he\" then .x else . end";
    let out = send(&home, &root, "main/stream", &["--jq", filter]);
    assert_eq!(out.status.code(), Some(1));
    let v = json(&out);
    assert_eq!(v["jq"]["output"], serde_json::json!(["llo"]));
    assert!(v["jq"]["error"].as_str().is_some_and(|e| !e.is_empty()), "{}", v["jq"]);
    let (code, out, err) = streams(&home, &root, "main/stream", &["--jq", filter]);
    assert_eq!((code, out.as_str()), (Some(1), "\"llo\"\n"));
    assert!(err.starts_with("postui: jq: ") && err.contains("-o FILE"), "{err}");
}

/// A failed run whose reader has gone (stdout a closed pipe) still exits 1.
#[test]
fn a_failed_run_to_a_closed_stdout_exits_1() {
    let home = Home::new();
    let root = write_run_project(&home, "https://x.example.com");
    std::fs::write(
        root.join("requests/main/typo.toml"),
        "name = \"Typo\"\nmethod = \"GET\"\nurl = \"{{bsae}}/x\"\n",
    )
    .unwrap();
    let mut child = home
        .command(home.path(), &["run", "main/typo", "--dry-run", "-p", s(&root)])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    assert_eq!(child.wait().unwrap().code(), Some(1));
}

#[test]
fn run_jq_output_is_masked() {
    let (home, _server, root) = served();
    let out = send(&home, &root, "main/echo", &["--jq", ".t"]);
    assert_ok(&out, "run --jq .t");
    assert!(!String::from_utf8_lossy(&out.stdout).contains(SECRET));
    assert_eq!(json(&out)["jq"]["output"], serde_json::json!([MASK]));
}

/// `--jq -o` writes the body the filter ran on as the report would print
/// it, masked, since it is there to be read when the filter fails (#223);
/// `-o` alone keeps the raw bytes, and `--show-secrets` unmasks.
#[test]
fn run_jq_output_file_is_the_masked_body() {
    let (home, _server, root) = served();
    let raw = home.path().join("raw.txt");
    assert_ok(&send(&home, &root, "main/echo", &["-o", s(&raw)]), "run main/echo -o");
    let raw = std::fs::read_to_string(&raw).unwrap();
    assert!(raw.contains(SECRET), "{raw}");

    let file = home.path().join("t.txt");
    let (code, out, _) = streams(&home, &root, "main/echo", &["--jq", ".t", "-o", s(&file)]);
    assert_eq!(code, Some(0));
    assert_eq!(out, format!("\"{MASK}\"\n"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), raw.replace(SECRET, MASK));

    let shown = &["--jq", ".t", "-o", s(&file), "--show-secrets"];
    assert_ok(&send(&home, &root, "main/echo", shown), "run main/echo --jq -o --show-secrets");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), raw);
}

/// A jq error that quotes the secret, and a filter that holds it, are
/// masked; with --show-secrets the same error does name it.
#[test]
fn run_jq_error_and_filter_are_masked() {
    let (home, _server, root) = served();

    let out = send(&home, &root, "main/echo", &["--jq", ".t | tonumber"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(!String::from_utf8_lossy(&out.stdout).contains(SECRET));
    let error = json(&out)["jq"]["error"].as_str().unwrap().to_string();
    assert!(error.contains(MASK), "{error}");

    let out = send(&home, &root, "main/echo", &["--jq", ".t | tonumber", "--show-secrets"]);
    assert!(json(&out)["jq"]["error"].as_str().unwrap().contains(SECRET));

    let filter = format!("\"{SECRET}\" | tonumber");
    let out = send(&home, &root, "main/ok", &["--jq", &filter]);
    assert_eq!(out.status.code(), Some(1));
    assert!(!String::from_utf8_lossy(&out.stdout).contains(SECRET));
    assert_eq!(json(&out)["jq"]["filter"], format!("\"{MASK}\" | tonumber"));
    let text = send_text(&home, &root, "main/ok", &["--jq", &filter, "-v"]);
    assert!(!text.contains(SECRET) && text.contains(MASK), "{text}");
    let (_, _, err) = streams(&home, &root, "main/echo", &["--jq", ".t | tonumber"]);
    assert!(!err.contains(SECRET) && err.contains(MASK), "{err}");
}

#[test]
fn run_timeout_is_a_send_error() {
    let (home, _server, root) = served();
    let started = std::time::Instant::now();
    let out = send(&home, &root, "main/hang", &["--timeout", "1"]);
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    assert_eq!(out.status.code(), Some(1));
    let v = json(&out);
    assert!(v["response"].is_null());
    let error = v["error"].as_str().unwrap().to_lowercase();
    assert!(error.contains("timed out") || error.contains("timeout"), "{error}");
}

#[test]
fn run_send_error_is_masked() {
    let (home, _server, root) = served();
    let out = send(&home, &root, "main/refused", &[]);
    assert_eq!(out.status.code(), Some(1));
    assert!(!String::from_utf8_lossy(&out.stdout).contains(SECRET));
    let v = json(&out);
    assert!(v["response"].is_null());
    assert!(v["error"].as_str().is_some_and(|e| !e.is_empty()));
}

/// Spec 2026-10-30 D5: the body alone, as it came, as curl prints it.
#[test]
fn run_prints_the_body_alone_by_default() {
    let (home, _server, root) = served();
    assert_eq!(streams(&home, &root, "main/ok", &[]), (Some(0), "{\"id\":42}\n".into(), "".into()));
    let (_, out, _) = streams(&home, &root, "main/ok", &["--jq", ".id"]);
    assert_eq!(out, "42\n");
}

/// D5: `-i` puts the status line and the response headers, as `name:
/// value`, and a blank line before the body; `-v` the whole report.
#[test]
fn run_include_and_verbose_show_more() {
    let (home, _server, root) = served();
    let (code, out, err) = streams(&home, &root, "main/ok", &["-i"]);
    assert_eq!((code, err.as_str()), (Some(0), ""));
    let (head, body) = out.split_once("\n\n").unwrap_or_else(|| panic!("{out}"));
    assert!(head.starts_with("200 OK  ") && head.contains(" ms (first byte "), "{head}");
    assert!(head.lines().next().unwrap().ends_with(", 9 bytes"), "{head}");
    assert!(head.lines().any(|l| l == "content-type: application/json"), "{head}");
    assert_eq!(body, "{\"id\":42}\n");

    let (_, out, _) = streams(&home, &root, "main/ok", &["-v"]);
    assert!(out.starts_with("GET http://127.0.0.1:"), "{out}");
    assert!(out.contains("\nrequest headers\n") && out.contains("\nresponse body\n"), "{out}");
    // A dry run prints the report too: the request is what it is for.
    let (_, out, _) = streams(&home, &root, "main/ok", &["--dry-run"]);
    assert!(out.contains("dry run      nothing was sent"), "{out}");
}

/// D6: what matters and isn't the body goes to stderr, a `postui:` line
/// each, and the exit codes don't change.
#[test]
fn run_says_on_stderr_what_failed() {
    let (home, _server, root) = served();
    assert_eq!(
        streams(&home, &root, "main/missing", &[]),
        (Some(1), "nope\n".into(), "postui: 404 Not Found\n".into())
    );
    let (code, out, err) = streams(&home, &root, "main/refused", &[]);
    assert_eq!((code, out.as_str()), (Some(1), ""));
    assert!(err.starts_with("postui: ") && !err.contains(SECRET), "{err}");
    // A failed filter prints no body, and says how to keep it.
    let (code, out, err) = streams(&home, &root, "main/bytes", &["--jq", "."]);
    assert_eq!((code, out.as_str()), (Some(1), ""));
    assert!(
        err.starts_with("postui: jq: ") && err.ends_with("; -o FILE saves the body\n"),
        "{err}"
    );
    assert_eq!(err.lines().count(), 1, "{err}");
    let file = home.path().join("kept.bin");
    let (code, out, err) = streams(&home, &root, "main/bytes", &["--jq", ".", "-o", s(&file)]);
    assert_eq!((code, out.as_str()), (Some(1), ""));
    assert!(err.starts_with("postui: jq: ") && !err.contains("-o FILE"), "{err}");
    // An empty body has nothing to save.
    std::fs::write(
        root.join("requests/main/empty.toml"),
        "name = \"Empty\"\nmethod = \"GET\"\nurl = \"{{base}}/empty\"\n",
    )
    .unwrap();
    let (code, out, err) = streams(&home, &root, "main/empty", &["--jq", ".x"]);
    assert_eq!((code, out.as_str()), (Some(1), ""));
    assert!(err.starts_with("postui: jq: ") && !err.contains("-o FILE"), "{err}");

    std::fs::write(
        root.join("requests/main/typo.toml"),
        "name = \"Typo\"\nmethod = \"GET\"\nurl = \"{{bsae}}/x\"\n",
    )
    .unwrap();
    assert_eq!(
        streams(&home, &root, "main/typo", &[]),
        (Some(1), "".into(), "postui: unresolved: bsae\n".into())
    );
    std::fs::write(
        root.join("requests/main/param.toml"),
        "name = \"Param\"\nmethod = \"GET\"\nurl = \"{{base}}/ok?id=1\"\n\n[params]\nid = \"2\"\n",
    )
    .unwrap();
    assert_eq!(
        streams(&home, &root, "main/param", &[]),
        (
            Some(0),
            "{\"id\":42}\n".into(),
            "postui: warning: query param `id` in [params] overrides the one in the URL\n".into()
        )
    );
    // D1: a URL using a value that holds a token isn't sent.
    std::fs::write(
        root.join("requests/main/wrapped.toml"),
        "name = \"Wrapped\"\nmethod = \"GET\"\nurl = \"{{wrap}}/ok\"\n\n\
         [variables]\nwrap = \"{{base}}\"\n",
    )
    .unwrap();
    assert_eq!(
        streams(&home, &root, "main/wrapped", &[]),
        (
            Some(1),
            "".into(),
            "postui: the URL uses wrap, whose value holds {{base}}: postui doesn't fill in \
             variables inside a value\n"
                .into()
        )
    );
}

/// D3: `--view` filters with what the request's response pane applies, the
/// current view's filter, else the scratch; `--view=NAME` with a saved view.
#[test]
fn run_view_uses_the_requests_own_filter() {
    let (home, _server, root) = served();
    let put = |name: &str, extra: &str| {
        std::fs::write(
            root.join(format!("requests/main/{name}.toml")),
            format!("name = \"{name}\"\nmethod = \"GET\"\nurl = \"{{{{base}}}}/ok\"\n{extra}"),
        )
        .unwrap();
    };
    put(
        "viewed",
        "jq_current = \"Id\"\njq_enabled = false\n\n\
         [[jq_view]]\nname = \"Id\"\nfilter = \".id\"\n\n\
         [[jq_view]]\nname = \"Keys\"\nfilter = \"keys\"\n",
    );
    put("scratch", "jq = \".id + 1\"\n");

    assert_eq!(streams(&home, &root, "main/viewed", &["--view"]).1, "42\n");
    assert_eq!(streams(&home, &root, "main/viewed", &["--view=keys"]).1, "[\"id\"]\n");
    assert_eq!(streams(&home, &root, "main/scratch", &["--view"]).1, "43\n");

    let (code, out, err) = streams(&home, &root, "main/viewed", &["--view=nope"]);
    assert_eq!((code, out.as_str()), (Some(2), ""));
    assert!(
        err.ends_with(
            "viewed.toml: request main/viewed has no view \"nope\"; its views are Id, Keys\n"
        ),
        "{err}"
    );
    let (code, _, err) = streams(&home, &root, "main/ok", &["--view"]);
    assert_eq!(code, Some(2));
    assert!(err.ends_with("request main/ok has no jq filter; it has no saved views\n"), "{err}");
}

/// D4: `--var` beats every other source, the request's own `[variables]`
/// included; a name nothing declares or holds is refused.
#[test]
fn run_var_gives_a_value_for_this_run() {
    let (home, _server, root) = served();
    std::fs::write(
        root.join("requests/main/local.toml"),
        "name = \"Local\"\nmethod = \"GET\"\nurl = \"{{base}}/r/{{region}}/{{here}}\"\n\n\
         [variables]\nregion = \"local\"\nhere = \"h\"\n",
    )
    .unwrap();
    let url = |extra: &[&str]| {
        let mut args = vec!["--var", "base=http://x.test"];
        args.extend_from_slice(extra);
        json(&dry(&home, &root, "main/local", &args))["url"].as_str().unwrap().to_string()
    };
    assert_eq!(url(&[]), "http://x.test/r/local/h");
    assert_eq!(url(&["--var", "region=cli", "--var", "here=there"]), "http://x.test/r/cli/there");

    // A selector's field, over the selection.
    let out = send(&home, &root, "main/echo", &["--var", "user_id=99"]);
    assert_eq!(json(&out)["response"]["body_json"]["u"], "99");

    let (code, _, err) = streams(&home, &root, "main/ok", &["--var", "regoin=x"]);
    assert_eq!(code, Some(2));
    assert_eq!(
        err,
        "postui: --var regoin: variables.toml doesn't declare it, and the request's \
         [variables] don't have it\n"
    );
    // A name the environment sets without a declaration is no misspelling.
    let dev = root.join("environments/dev.toml");
    let mut text = std::fs::read_to_string(&dev).unwrap();
    text.insert_str(0, "extra = \"env\"\n");
    std::fs::write(&dev, text).unwrap();
    std::fs::write(
        root.join("requests/main/extra.toml"),
        "name = \"Extra\"\nmethod = \"GET\"\nurl = \"http://x.test/{{extra}}\"\n",
    )
    .unwrap();
    let out = dry(&home, &root, "main/extra", &["--var", "extra=cli"]);
    assert_ok(&out, "--var for an undeclared environment value");
    assert_eq!(json(&out)["url"], "http://x.test/cli");

    // A slug that names no request is the mistake to report first.
    let (code, _, err) = streams(&home, &root, "main/okk", &["--var", "regoin=x"]);
    assert_eq!(code, Some(2));
    assert!(err.contains("no request \"main/okk\""), "{err}");
}

/// D4: a secret given with `--var` is masked like the secret it stands for.
#[test]
fn run_var_for_a_secret_is_masked() {
    let (home, _server, root) = served();
    let other = "another-s3cret";
    let out = send(&home, &root, "main/echo", &["--var", &format!("token={other}")]);
    assert_ok(&out, "run --var token");
    let printed = String::from_utf8_lossy(&out.stdout);
    assert!(!printed.contains(other), "{printed}");
    assert_eq!(json(&out)["response"]["body_json"]["t"], MASK);

    // A fresh clone has no value for the secret, and `--var` supplies it:
    // the request side still shows it masked, as the TUI would.
    std::fs::remove_file(root.join(".postui/secrets.toml")).unwrap();
    let out = dry(&home, &root, "main/me", &["--var", &format!("token={other}")]);
    assert_ok(&out, "run --dry-run --var token, no stored secret");
    let printed = String::from_utf8_lossy(&out.stdout);
    assert!(!printed.contains(other), "{printed}");
    let url = json(&out)["url"].as_str().unwrap().to_string();
    assert!(url.ends_with(&format!("/me?key={MASK}")), "{url}");
}

/// #374, #381: a secret's value that is in the URL or a request header
/// without the secret's own `{{token}}`, inside another variable or written
/// out, is masked in every report that has it; `--show-secrets` shows it as
/// sent.
#[test]
fn a_secret_that_reached_the_request_another_way_is_masked() {
    let home = Home::new();
    let server = Server::start();
    let base = server.base();
    let headers = format!("\n[headers]\nX-Auth = \"{{{{auth}}}}\"\nX-{SECRET} = \"{SECRET}\"\n");
    let param = format!("{}{headers}\n[params]\nx = \"{{{{auth}}}}\"\n", get("/ok"));
    let var = format!("{}{headers}", get("/ok?x={{auth}}"));
    let written = format!("{}{headers}", get(&format!("/ok?key={SECRET}")));
    let root = write_suite_project(
        &home,
        &base,
        &[("main/param", &param), ("main/var", &var), ("main/written", &written)],
    );
    std::fs::write(root.join("variables.toml"), "[base]\n\n[auth]\n\n[token]\nsecret = true\n")
        .unwrap();
    let auth = format!("auth=Bearer {SECRET}");
    let urls = |secret: &str| {
        [
            ("main/param", format!("{base}/ok?x=Bearer+{secret}")),
            ("main/var", format!("{base}/ok?x=Bearer {secret}")),
            ("main/written", format!("{base}/ok?key={secret}")),
        ]
    };
    let file = home.path().join("report.txt");
    for (more, shown) in [(&[][..], MASK), (&["--show-secrets"][..], SECRET)] {
        let printed = |args: &[&str]| {
            let out = home.run(&[args, &["-p", s(&root), "--var", &auth], more].concat());
            assert_ok(&out, &args.join(" "));
            let text = String::from_utf8(out.stdout).unwrap();
            assert_eq!(text.contains(SECRET), shown == SECRET, "{args:?}: {text}");
            text
        };
        for (slug, url) in urls(shown) {
            for args in [&["run", slug, "-v"][..], &["run", slug, "--dry-run"]] {
                let text = printed(args);
                assert!(text.starts_with(&format!("GET {url}\n")), "{text}");
            }
            let v: serde_json::Value =
                serde_json::from_str(&printed(&["run", slug, "--json"])).unwrap();
            assert_eq!(v["url"], url);
            for (name, value) in [
                ("x-auth".to_string(), format!("Bearer {shown}")),
                (format!("x-{shown}"), shown.to_string()),
            ] {
                let header = serde_json::json!({"name": name, "value": value});
                assert!(v["request_headers"].as_array().unwrap().contains(&header), "{v}");
            }
        }

        let text = printed(&["suite", "--plain", "--columns", "url", "-o", s(&file)]);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        for (slug, url) in urls(shown) {
            assert!(row_of(&text, slug).contains(&url), "{text}");
        }
        let v: serde_json::Value = serde_json::from_str(&printed(&["suite", "--json"])).unwrap();
        let got: Vec<&str> =
            v["results"].as_array().unwrap().iter().map(|r| r["url"].as_str().unwrap()).collect();
        assert_eq!(got, urls(shown).map(|(_, url)| url));

        let v: serde_json::Value =
            serde_json::from_str(&printed(&["suite", "--compare", "exact", "--json"])).unwrap();
        for (result, (_, url)) in v["results"].as_array().unwrap().iter().zip(urls(shown)) {
            assert_eq!([&result["sides"][0]["url"], &result["sides"][1]["url"]], [&url, &url]);
        }
    }
}

/// D4: `suite --var` reaches every request, and is checked before any is
/// sent.
#[test]
fn suite_var_reaches_every_request() {
    let home = Home::new();
    let server = Server::start();
    let root = write_suite_project(
        &home,
        "http://127.0.0.1:1",
        &[("main/a", &get("/ok")), ("admin/b", &get("/ok"))],
    );
    let out =
        home.run_json(&["suite", "-p", s(&root), "--var", &format!("base={}", server.base())]);
    assert_ok(&out, "suite --var");
    assert_eq!(server.seen(), ["GET /ok", "GET /ok"]);

    let out = home.run(&["suite", "-p", s(&root), "--var", "nope=1"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("no request's [variables] has it"));
    assert_eq!(server.seen().len(), 2, "nothing more was sent");
}

#[test]
fn run_dry_run_sends_nothing() {
    let (home, server, root) = served();
    let out = dry(&home, &root, "main/ok", &[]);
    assert_ok(&out, "run --dry-run");
    assert!(server.seen().is_empty());
}

/// A project with exactly the given request files (`space/name`, text), three
/// spaces and the `dev` environment pointing `base` at `base`.
fn write_suite_project(home: &Home, base: &str, requests: &[(&str, &str)]) -> PathBuf {
    let root = home.path().join("suite");
    let put = |rel: &str, text: &str| {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    put(
        "project.toml",
        "name = \"Suite\"\nspaces = [\"main\", \"admin\", \"echoes\"]\n\n\
         [environment.dev]\nname = \"Dev\"\n",
    );
    put("variables.toml", "[base]\n\n[token]\nsecret = true\n");
    put("environments/dev.toml", &format!("base = \"{base}\"\n"));
    put(".postui/secrets.toml", &format!("[dev]\ntoken = \"{SECRET}\"\n"));
    for (name, text) in requests {
        put(&format!("requests/{name}.toml"), text);
    }
    root
}

fn get(path: &str) -> String {
    format!("method = \"GET\"\nurl = \"{{{{base}}}}{path}\"\n")
}

/// main: `gone` (a 404 its `status` check expects), `good` (a 200 whose
/// check passes), `bad` (a 200 whose two checks fail).
fn checked_project(home: &Home, base: &str) -> PathBuf {
    write_suite_project(
        home,
        base,
        &[
            ("main/gone", &format!("{}\n[checks]\nstatus = 404\n", get("/missing"))),
            ("main/good", &format!("{}\n[checks]\njq = ['.id == 42']\n", get("/ok"))),
            ("main/bad", &format!("{}\n[checks]\njq = ['.id == 7', '.id']\n", get("/ok"))),
        ],
    )
}

/// Suite checks spec §2.4: `run` evaluates the checks. A `status` check
/// replaces the 400 rule, so an expected 404 exits 0 with no status line; a
/// failed check exits 1 with a `postui: check failed:` line each on
/// stderr, the body still printed.
#[test]
fn run_evaluates_the_requests_checks() {
    let home = Home::new();
    let server = Server::start();
    let root = checked_project(&home, &server.base());

    let (code, out, err) = streams(&home, &root, "main/gone", &[]);
    assert_eq!((code, out.as_str(), err.as_str()), (Some(0), "nope\n", ""));
    let (code, out, err) = streams(&home, &root, "main/good", &[]);
    assert_eq!((code, out.as_str(), err.as_str()), (Some(0), "{\"id\":42}\n", ""));
    let (code, out, err) = streams(&home, &root, "main/bad", &[]);
    assert_eq!(code, Some(1));
    assert_eq!(out, "{\"id\":42}\n");
    assert_eq!(
        err,
        "postui: check failed: .id == 7 gave false\npostui: check failed: .id gave 42\n"
    );

    let v = json(&send(&home, &root, "main/bad", &[]));
    assert_eq!(
        v["checks"],
        serde_json::json!([
            {"check": ".id == 7", "passed": false, "failure": ".id == 7 gave false"},
            {"check": ".id", "passed": false, "failure": ".id gave 42"},
        ])
    );
    let v = json(&send(&home, &root, "main/gone", &[]));
    assert_eq!(
        v["checks"],
        serde_json::json!([
            {"check": "status", "expected": [404], "got": 404, "passed": true, "failure": null}
        ])
    );

    let text = send_text(&home, &root, "main/bad", &["-v"]);
    assert!(
        text.contains("\nchecks\n  failed  .id == 7 gave false\n  failed  .id gave 42\n"),
        "{text}"
    );
    let text = send_text(&home, &root, "main/good", &["-v"]);
    assert!(text.contains("\nchecks\n  passed  .id == 42\n"), "{text}");

    // A dry run sends nothing and checks nothing.
    let out = home.run_json(&["run", "main/bad", "--dry-run", "-p", s(&root)]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(json(&out)["checks"], serde_json::json!([]));
}

/// Status ranges spec S6, S9, S10: a status check of a range and a
/// comparison in the file passes a 404 in the range, fails a 200 with its
/// terms in the line, and its JSON `expected` follows the file.
#[test]
fn run_judges_a_status_range_from_the_file() {
    let home = Home::new();
    let server = Server::start();
    let status = "\n[checks]\nstatus = [\"400-499\", \">= 500\"]\n";
    let root = write_suite_project(
        &home,
        &server.base(),
        &[
            ("main/gone", &format!("{}{status}", get("/missing"))),
            ("main/good", &format!("{}{status}", get("/ok"))),
        ],
    );
    let (code, _, err) = streams(&home, &root, "main/gone", &[]);
    assert_eq!((code, err.as_str()), (Some(0), ""));
    let (code, _, err) = streams(&home, &root, "main/good", &[]);
    assert_eq!(code, Some(1));
    assert_eq!(err, "postui: check failed: status 200, expected 400-499 or >= 500\n");
    let v = json(&send(&home, &root, "main/gone", &[]));
    assert_eq!(
        v["checks"],
        serde_json::json!([
            {"check": "status", "expected": ["400-499", ">= 500"], "got": 404, "passed": true,
             "failure": null}
        ])
    );
}

/// The suite fails a request on its checks and passes one on its expected
/// status, and says why under the row.
#[test]
fn suite_fails_a_request_on_its_checks() {
    let home = Home::new();
    let server = Server::start();
    let root = checked_project(&home, &server.base());
    let out = home.run(&["suite", "-p", s(&root), "--plain"]);
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("main/bad"), "{text}");
    assert!(
        text.contains("\n    check failed: .id == 7 gave false\n    check failed: .id gave 42\n"),
        "{text}"
    );
    assert!(text.contains("3 requests, 2 passed, 1 failed"), "{text}");
}

/// A filter that never ends.
const ENDLESS: &str = "last(range(1e18)) > 0";

/// main: `endless` (a 200 with a check that never ends, then one that
/// passes) and `good`, in a project whose jq runs stop at 50 ms.
fn endless_project(home: &Home, base: &str) -> PathBuf {
    let root = write_suite_project(
        home,
        base,
        &[
            (
                "main/endless",
                &format!("{}\n[checks]\njq = ['{ENDLESS}', '.id == 42']\n", get("/ok")),
            ),
            ("main/good", &format!("{}\n[checks]\njq = ['.id == 42']\n", get("/ok"))),
        ],
    );
    let meta = root.join("project.toml");
    let text = std::fs::read_to_string(&meta).unwrap();
    std::fs::write(&meta, format!("jq_limit_ms = 50\n{text}")).unwrap();
    root
}

/// #308 spec B3: `run --jq` stops the filter at the project's limit too:
/// the stop is the filter's error, and the run fails.
#[test]
fn run_stops_a_jq_filter_at_the_projects_limit() {
    let home = Home::new();
    let server = Server::start();
    let root = endless_project(&home, &server.base());
    let filter = "last(range(1e18))";
    let started = std::time::Instant::now();
    let (code, out, err) = streams(&home, &root, "main/good", &["--jq", filter]);
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
    assert_eq!((code, out.as_str()), (Some(1), ""));
    assert!(err.starts_with("postui: jq: stopped at the 50 ms limit"), "{err}");
    let v = json(&send(&home, &root, "main/good", &["--jq", filter]));
    assert_eq!(v["jq"]["error"], "stopped at the 50 ms limit");
    assert!(v["jq"]["output"].is_null());
}

/// #310 spec L1, L7, L8: `run` stops a jq check at the project's limit
/// and fails it with its line; the request's other check still runs.
#[test]
fn run_stops_a_jq_check_at_the_projects_limit() {
    let home = Home::new();
    let server = Server::start();
    let root = endless_project(&home, &server.base());
    let started = std::time::Instant::now();
    let (code, out, err) = streams(&home, &root, "main/endless", &[]);
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
    assert_eq!(code, Some(1));
    assert_eq!(out, "{\"id\":42}\n");
    assert_eq!(err, format!("postui: check failed: {ENDLESS}: stopped at the 50 ms limit\n"));
    let v = json(&send(&home, &root, "main/endless", &[]));
    assert_eq!(
        v["checks"],
        serde_json::json!([
            {"check": ENDLESS, "passed": false,
             "failure": format!("{ENDLESS}: stopped at the 50 ms limit")},
            {"check": ".id == 42", "passed": true, "failure": null},
        ])
    );
}

/// #310 spec L8: the suite fails the request whose check was stopped and
/// goes on to the next.
#[test]
fn suite_goes_on_past_a_stopped_jq_check() {
    let home = Home::new();
    let server = Server::start();
    let root = endless_project(&home, &server.base());
    let out = home.run(&["suite", "-p", s(&root), "--plain"]);
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8_lossy(&out.stdout);
    let line = format!("\n    check failed: {ENDLESS}: stopped at the 50 ms limit\n");
    assert!(text.contains(&line), "{text}");
    assert!(text.contains("2 requests, 1 passed, 1 failed"), "{text}");
}

/// main: `fast` (`/ok` within generous limits), `slow` (`/slow`, which
/// answers after 300 ms, over a 100 ms first-byte limit, within its total).
fn timed_project(home: &Home, base: &str) -> PathBuf {
    write_suite_project(
        home,
        base,
        &[
            (
                "main/fast",
                &format!("{}\n[checks]\nmax_ttfb_ms = 60000\nmax_elapsed_ms = 60000\n", get("/ok")),
            ),
            (
                "main/slow",
                &format!("{}\n[checks]\nmax_ttfb_ms = 100\nmax_elapsed_ms = 60000\n", get("/slow")),
            ),
        ],
    )
}

/// Suite checks spec §2.7 (T3): `run` fails a response over a time limit
/// with a `postui: check failed:` line and exit 1; `--json` and `-v` give
/// each limit with the time it judged.
#[test]
fn run_fails_a_response_over_its_time_limit() {
    let home = Home::new();
    let server = Server::start();
    let root = timed_project(&home, &server.base());

    let (code, _, err) = streams(&home, &root, "main/fast", &[]);
    assert_eq!((code, err.as_str()), (Some(0), ""));
    let (code, _, err) = streams(&home, &root, "main/slow", &[]);
    assert_eq!(code, Some(1));
    assert!(err.starts_with("postui: check failed: first byte "), "{err}");
    assert!(err.ends_with(" ms, limit 100 ms\n") && err.lines().count() == 1, "{err}");

    let v = json(&send(&home, &root, "main/slow", &[]));
    let checks = v["checks"].as_array().unwrap();
    assert_eq!(checks.len(), 2, "{v}");
    let ttfb = v["response"]["ttfb_ms"].as_u64().unwrap();
    assert!(ttfb >= 300, "{v}");
    assert_eq!(
        checks[0],
        serde_json::json!({"check": "max_ttfb_ms", "limit": 100, "got": ttfb, "passed": false,
            "failure": format!("first byte {ttfb} ms, limit 100 ms")})
    );
    assert_eq!(checks[1]["check"], "max_elapsed_ms");
    assert_eq!(checks[1]["got"], v["response"]["elapsed_ms"]);
    assert_eq!((checks[1]["passed"].as_bool(), checks[1]["failure"].is_null()), (Some(true), true));

    let text = send_text(&home, &root, "main/slow", &["-v"]);
    assert!(text.contains("\nchecks\n  failed  first byte "), "{text}");
    assert!(text.contains(" ms, limit 100 ms\n  passed  total "), "{text}");
    assert!(text.contains(" ms, limit 60000 ms\n"), "{text}");
}

/// Spec §2.7: the suite fails a request over a time limit and says so
/// under its row; its JSON gives `ttfb_ms` beside `elapsed_ms`.
#[test]
fn suite_fails_a_request_over_its_time_limit() {
    let home = Home::new();
    let server = Server::start();
    let root = timed_project(&home, &server.base());
    let out = home.run(&["suite", "-p", s(&root), "--plain"]);
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("\n    check failed: first byte "), "{text}");
    assert!(text.contains("2 requests, 1 passed, 1 failed"), "{text}");

    let v = json(&home.run_json(&["suite", "-p", s(&root)]));
    let results = v["results"].as_array().unwrap();
    for r in results {
        let (ttfb, total) = (r["ttfb_ms"].as_u64().unwrap(), r["elapsed_ms"].as_u64().unwrap());
        assert!(ttfb <= total, "{r}");
    }
    assert_eq!(results[0]["passed"], true);
    assert_eq!(results[1]["passed"], false);
    assert_eq!(results[1]["checks"][0]["got"], results[1]["ttfb_ms"]);
}

/// Suite checks spec R5: a check filter that doesn't compile is a `check`
/// error naming the file; the request still reads.
#[test]
fn check_reports_a_check_filter_that_does_not_compile() {
    let home = Home::new();
    let root = write_suite_project(
        &home,
        "http://127.0.0.1:1",
        &[("main/bad", &format!("{}\n[checks]\njq = ['.a ==']\n", get("/ok")))],
    );
    let out = home.run(&["check", "-p", s(&root)]);
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("requests/main/bad.toml: [checks] jq filter \".a ==\" doesn't compile: "),
        "{text}"
    );
    let listed = json(&home.run_json(&["requests", "-p", s(&root)]));
    assert!(listed["requests"][0]["broken"].is_null(), "{listed}");
}

/// main: a-ok, b-missing, c-unresolved, d-broken, e-ok; admin: x.
fn suite_project(home: &Home, base: &str) -> PathBuf {
    write_suite_project(
        home,
        base,
        &[
            ("main/a-ok", &get("/ok")),
            ("main/b-missing", &get("/missing")),
            ("main/c-unresolved", "method = \"GET\"\nurl = \"{{bsae}}/x\"\n"),
            ("main/d-broken", "nope = ["),
            ("main/e-ok", &get("/ok")),
            ("admin/x", &get("/ok")),
        ],
    )
}

#[test]
fn suite_runs_in_sidebar_order_and_keeps_going() {
    let home = Home::new();
    let server = Server::start();
    let root = suite_project(&home, &server.base());

    let listed = json(&home.run_json(&["requests", "-p", s(&root)]));
    let order: Vec<&str> = listed["requests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["slug"].as_str().unwrap())
        .collect();

    let out = home.run_json(&["suite", "-p", s(&root)]);
    assert_eq!(out.status.code(), Some(1));
    let v = json(&out);
    assert_eq!(v["environment"], "dev");
    assert!(v["space"].is_null() && v["output_file"].is_null());
    let results = v["results"].as_array().unwrap();
    let slugs: Vec<&str> = results.iter().map(|r| r["request"].as_str().unwrap()).collect();
    assert_eq!(slugs, order);
    assert_eq!(slugs.len(), 6);
    assert_eq!(server.seen(), ["GET /ok", "GET /missing", "GET /ok", "GET /ok"]);

    let by = |slug: &str| results.iter().find(|r| r["request"] == slug).unwrap();
    assert_eq!(by("main/a-ok")["status"], 200);
    assert_eq!(by("main/a-ok")["size"], 9);
    assert!(by("main/a-ok")["elapsed_ms"].is_u64());
    assert_eq!(by("main/b-missing")["status"], 404);
    let unresolved = by("main/c-unresolved");
    assert!(unresolved["error"].as_str().unwrap().contains("bsae"), "{unresolved}");
    for key in ["status", "elapsed_ms", "size"] {
        assert!(unresolved[key].is_null(), "{key}");
    }
    // Only the variables failed: the request keeps its method and URL.
    assert_eq!(unresolved["method"], "GET");
    assert!(unresolved["url"].as_str().unwrap().contains("{{bsae}}"), "{unresolved}");
    let broken = by("main/d-broken");
    assert!(broken["method"].is_null() && broken["url"].is_null() && broken["status"].is_null());
    assert!(broken["error"].as_str().unwrap().contains("d-broken.toml"), "{broken}");
    assert_eq!(v["totals"]["requests"], 6);
    assert_eq!(v["totals"]["passed"], 3);
    assert_eq!(v["totals"]["failed"], 3);
    // Spec 2026-11-13 §6: the total is the run's wall-clock time, which one
    // at a time is at least the sum of the results' own.
    let sum: u64 = results.iter().filter_map(|r| r["elapsed_ms"].as_u64()).sum();
    assert!(v["totals"]["elapsed_ms"].as_u64().unwrap() >= sum, "{v}");
}

/// #369: the response times of the requests that passed, summed: `passed_ms`
/// in the JSON, a total row under the table in the plain text. The 404 has a
/// time and isn't in the sum.
#[test]
fn suite_sums_the_response_times_of_what_passed() {
    let home = Home::new();
    let server = Server::start();
    let root = suite_project(&home, &server.base());

    let v = json(&home.run_json(&["suite", "-p", s(&root)]));
    let results = v["results"].as_array().unwrap();
    assert!(results.iter().any(|r| r["passed"] == false && r["elapsed_ms"].is_u64()), "{v}");
    let sum: u64 = results
        .iter()
        .filter(|r| r["passed"] == true)
        .map(|r| r["elapsed_ms"].as_u64().unwrap())
        .sum();
    assert_eq!(v["totals"]["passed_ms"], sum, "{v}");

    let out = home.run(&["suite", "-p", s(&root)]);
    let text = String::from_utf8_lossy(&out.stdout);
    let total = text.lines().find(|l| l.contains("total")).expect(&text);
    assert_eq!(
        total.split_whitespace().skip(1).collect::<Vec<_>>(),
        ["ms", "total", "of", "3"],
        "{text}"
    );
}

/// main: a-slow, b-slow, c-slow (each answered after 300 ms), d-ok.
fn slow_suite_project(home: &Home, base: &str) -> PathBuf {
    write_suite_project(
        home,
        base,
        &[
            ("main/a-slow", &get("/slow")),
            ("main/b-slow", &get("/slow")),
            ("main/c-slow", &get("/slow")),
            ("main/d-ok", &get("/ok")),
        ],
    )
}

/// The `request` of each result, in the order the report gives them.
fn result_slugs(v: &serde_json::Value) -> Vec<String> {
    v["results"].as_array().unwrap().iter().map(|r| r["request"].as_str().unwrap().into()).collect()
}

/// Spec 2026-11-13 §6: `--jobs N` sends up to N at once, and the rows are
/// still reported in sidebar order whatever order they finished in.
#[test]
fn suite_jobs_sends_at_once_and_reports_in_sidebar_order() {
    let home = Home::new();
    let server = Server::start();
    let root = slow_suite_project(&home, &server.base());

    let out = home.run_json(&["suite", "-p", s(&root), "--jobs", "3"]);
    assert_ok(&out, "suite --jobs 3");
    let v = json(&out);
    assert_eq!(v["jobs"], 3);
    assert_eq!(result_slugs(&v), ["main/a-slow", "main/b-slow", "main/c-slow", "main/d-ok"]);
    assert_eq!(server.max_in_flight(), 3);
}

/// Spec 2026-11-13 §6: one at a time stays the default.
#[test]
fn suite_sends_one_at_a_time_by_default() {
    let home = Home::new();
    let server = Server::start();
    let root = slow_suite_project(&home, &server.base());

    let out = home.run_json(&["suite", "-p", s(&root)]);
    assert_ok(&out, "suite");
    let v = json(&out);
    assert_eq!(v["jobs"], 1);
    assert_eq!(result_slugs(&v), ["main/a-slow", "main/b-slow", "main/c-slow", "main/d-ok"]);
    assert_eq!(server.max_in_flight(), 1);
}

/// Spec 2026-11-13 §6: the plain heading names the jobs only when more
/// than one ran at once; with one it is exactly the old line.
#[test]
fn suite_plain_heading_names_jobs_only_above_one() {
    let home = Home::new();
    let server = Server::start();
    let root = slow_suite_project(&home, &server.base());

    let one = home.run(&["suite", "-p", s(&root)]);
    assert_ok(&one, "suite");
    let text = String::from_utf8_lossy(&one.stdout);
    assert!(text.starts_with("suite  environment dev  space (all)\n"), "{text}");
    let three = home.run(&["suite", "-p", s(&root), "-j", "3"]);
    assert_ok(&three, "suite -j 3");
    let text = String::from_utf8_lossy(&three.stdout);
    assert!(text.starts_with("suite  environment dev  space (all)  jobs 3\n"), "{text}");
}

/// Spec 2026-11-13 §4: `-i` needs a terminal to pick in; the harness has
/// none, so it is a usage error and nothing runs.
#[test]
fn suite_interactive_needs_a_terminal() {
    let home = Home::new();
    let server = Server::start();
    let root = slow_suite_project(&home, &server.base());

    let out = home.run(&["suite", "-p", s(&root), "-i"]);
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("-i needs a terminal to pick in"), "{err}");
    assert!(out.stdout.is_empty());
}

/// Triage spec 2026-12-30 I9: `--inspect` waits for a key, so where there is
/// none to wait for it is a usage error and nothing is sent.
#[test]
fn suite_inspect_needs_a_terminal() {
    let home = Home::new();
    let server = Server::start();
    let root = slow_suite_project(&home, &server.base());

    let needs = "--inspect needs a terminal to show the results in";
    let refusals: [(&[&str], &str); 4] = [
        (&[], needs),
        (&["--plain"], "--inspect waits for a key, and --plain never does"),
        (&["--json"], "--inspect waits for a key, and --json never does"),
        (&["--compare", "exact"], "--inspect is for a run of one side, not a compare run"),
    ];
    for (more, says) in refusals {
        let out = home.run(&[&["suite", "-p", s(&root), "--inspect"], more].concat());
        assert_eq!(out.status.code(), Some(2), "{more:?}");
        let (err, text) =
            (String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout));
        assert!(err.contains(says) || text.contains(says), "{more:?}: {err}{text}");
    }
    assert!(server.seen().is_empty());
}

#[test]
fn suite_one_space() {
    let home = Home::new();
    let server = Server::start();
    let root = suite_project(&home, &server.base());

    let out = home.run_json(&["suite", "--space", "admin", "-p", s(&root)]);
    assert_ok(&out, "suite --space admin");
    let v = json(&out);
    assert_eq!(v["space"], "admin");
    assert_eq!(v["results"].as_array().unwrap().len(), 1);
    assert_eq!(server.seen(), ["GET /ok"]);

    let out = home.run_json(&["suite", "--space", "nope", "-p", s(&root)]);
    assert_eq!(out.status.code(), Some(2));
    assert!(json(&out)["error"].as_str().unwrap().contains("nope"));
}

/// Task #366: only the requests named are sent, once each and in sidebar
/// order; a broken file named is its own failed result, as in a full run.
/// The report says it wasn't the whole project.
#[test]
fn suite_sends_only_the_requests_named() {
    let home = Home::new();
    let server = Server::start();
    let root = suite_project(&home, &server.base());

    let names = ["admin/x", "main/d-broken", "main/b-missing", "admin/x"];
    let suite = [&["suite"][..], &names, &["-p", s(&root)]].concat();
    let out = home.run_json(&suite);
    assert_eq!(out.status.code(), Some(1));
    let v = json(&out);
    assert_eq!(result_slugs(&v), ["main/b-missing", "main/d-broken", "admin/x"]);
    assert_eq!((&v["space"], &v["named"]), (&serde_json::Value::Null, &true.into()));
    assert_eq!(v["totals"]["requests"], 3);
    assert_eq!(server.seen(), ["GET /missing", "GET /ok"]);

    let text = String::from_utf8(home.run(&suite).stdout).unwrap();
    assert!(text.starts_with("suite  environment dev  requests (named)\n"), "{text}");
    assert!(text.contains("\n3 requests, 1 passed, 2 failed, "), "{text}");

    let out = home.run_json(&["suite", "main/a-ok", "-p", s(&root)]);
    assert_ok(&out, "suite main/a-ok");
    let v = json(&home.run_json(&["suite", "-p", s(&root)]));
    assert_eq!(v["named"], false);
}

/// Task #366, triage spec N5: a name that matches nothing stops the run
/// before anything is sent, in an ordinary run and a compare run, naming
/// every such one.
#[test]
fn suite_sends_nothing_when_a_name_is_unknown() {
    let home = Home::new();
    let server = Server::start();
    let root = suite_project(&home, &server.base());
    for compare in [&[][..], &["--compare", "exact"]] {
        let args = ["suite", "main/a-ok", "main/nope", "nope-2", "-p", s(&root)];
        let out = home.run_json(&[&args[..], compare].concat());
        assert_eq!(out.status.code(), Some(2));
        assert_eq!(
            json(&out)["error"],
            "no request or folder \"main/nope\", \"nope-2\"; postui requests lists them"
        );
    }
    assert!(server.seen().is_empty(), "{:?}", server.seen());
}

/// [`suite_project`], with a folder `main/f` of two requests, one of them
/// in a folder of its own, and the space admin called "Back office".
fn folder_project(home: &Home, base: &str) -> PathBuf {
    let root = suite_project(home, base);
    let put = |rel: &str, text: &str| {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    put("requests/main/f/one.toml", &format!("name = \"The first\"\n{}", get("/ok")));
    put("requests/main/f/deep/two.toml", &format!("name = \"The second\"\n{}", get("/ok")));
    let meta = std::fs::read_to_string(root.join("project.toml")).unwrap();
    put("project.toml", &format!("{meta}\n[space.admin]\nname = \"Back office\"\n"));
    root
}

/// Triage spec N1 to N3, N6: a folder sends what is in it and in its
/// folders, by its path or the path inside its space, with `--space` or
/// without; a request goes by its display name; each is sent once and in
/// sidebar order, however it was named.
#[test]
fn suite_takes_folders_and_names() {
    let home = Home::new();
    let server = Server::start();
    let root = folder_project(&home, &server.base());
    let suite = |names: &[&str]| {
        let sent = server.seen().len();
        let out = home.run_json(&[&["suite"][..], names, &["-p", s(&root)]].concat());
        assert_ok(&out, "suite of names");
        let v = json(&out);
        assert_eq!(v["named"], true, "{names:?}");
        assert_eq!(server.seen().len() - sent, v["results"].as_array().unwrap().len(), "{names:?}");
        (result_slugs(&v), v["space"].clone())
    };
    let none = serde_json::Value::Null;
    let folder = ["main/f/one", "main/f/deep/two"].map(String::from).to_vec();
    assert_eq!(suite(&["main/f"]), (folder.clone(), none.clone()));
    assert_eq!(suite(&["f"]), (folder.clone(), none.clone()));
    assert_eq!(suite(&["--space", "main", "f"]), (folder.clone(), "main".into()));
    assert_eq!(suite(&["The second"]), (vec!["main/f/deep/two".into()], none.clone()));
    // Out of order, and one of them named three ways.
    let named = ["admin", "main/f/one", "The first", "main/f/", "a-ok"];
    let all = ["main/a-ok", "main/f/one", "main/f/deep/two", "admin/x"].map(String::from);
    assert_eq!(suite(&named), (all.to_vec(), none));
}

/// Triage spec N2: with `--space`, a name is looked up in that space only,
/// and the error says so: the listing it points to has the request.
#[test]
fn suite_space_holds_the_names_to_it() {
    let home = Home::new();
    let server = Server::start();
    let root = folder_project(&home, &server.base());
    for compare in [&[][..], &["--compare", "exact"]] {
        let args = ["suite", "--space", "admin", "main/a-ok", "-p", s(&root)];
        let out = home.run_json(&[&args[..], compare].concat());
        assert_eq!(out.status.code(), Some(2));
        assert_eq!(
            json(&out)["error"],
            "no request or folder \"main/a-ok\" in space \"admin\"; postui requests lists them"
        );
    }
    assert!(server.seen().is_empty(), "{:?}", server.seen());
}

/// Triage spec N4: a name that matches more than one thing sends nothing,
/// in an ordinary run and a compare run, and says what it matches.
/// `--space` is one way to tell them apart.
#[test]
fn suite_name_that_matches_several_sends_nothing() {
    let home = Home::new();
    let server = Server::start();
    let root = write_suite_project(
        &home,
        &server.base(),
        &[("main/get", &get("/ok")), ("admin/get", &get("/missing"))],
    );
    for compare in [&[][..], &["--compare", "exact"]] {
        let out = home.run_json(&[&["suite", "get", "-p", s(&root)][..], compare].concat());
        assert_eq!(out.status.code(), Some(2));
        assert_eq!(
            json(&out)["error"],
            "\"get\" names 2 things: main/get, admin/get; give one of those, or --space"
        );
    }
    assert!(server.seen().is_empty(), "{:?}", server.seen());

    let out = home.run_json(&["suite", "get", "--space", "main", "-p", s(&root)]);
    assert_ok(&out, "suite get --space main");
    assert_eq!(server.seen(), ["GET /ok"]);
}

/// Triage spec N4: `--space` is offered only where it can tell the matches
/// apart, not when they are all in one space.
#[test]
fn suite_name_that_matches_several_in_one_space_does_not_offer_space() {
    let home = Home::new();
    let server = Server::start();
    let list = format!("name = \"List\"\n{}", get("/ok"));
    let root = write_suite_project(
        &home,
        &server.base(),
        &[("main/a/list", &list), ("main/b/list", &list), ("admin/x", &get("/ok"))],
    );
    let out = home.run_json(&["suite", "List", "-p", s(&root)]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        json(&out)["error"],
        "\"List\" names 2 things: main/a/list, main/b/list; give one of those"
    );
    assert!(server.seen().is_empty(), "{:?}", server.seen());
}

/// A secret's value typed as `--space` is masked in the error, whether no
/// space or several have it as their name, or one that lacks the request
/// named, in an ordinary run and a compare run. `--show-secrets` prints it.
#[test]
fn suite_masks_a_secret_typed_as_the_space() {
    let home = Home::new();
    let server = Server::start();
    let root = write_suite_project(
        &home,
        &server.base(),
        &[("main/get", &get("/ok")), ("admin/get", &get("/ok"))],
    );
    let error = |flags: &[&str]| {
        let args = ["suite", "--space", SECRET, "--env", "dev", "-p", s(&root)];
        let out = home.run_json(&[&args[..], flags].concat());
        assert_eq!(out.status.code(), Some(2), "{flags:?}");
        json(&out)["error"].as_str().unwrap().to_string()
    };
    let compare = &["--compare", "exact"][..];
    for flags in [&[][..], compare] {
        assert_eq!(error(flags), format!("no such space \"{MASK}\" in this project"));
    }

    let meta = std::fs::read_to_string(root.join("project.toml")).unwrap();
    let put_meta = |named: &str| {
        std::fs::write(root.join("project.toml"), format!("{meta}\n{named}\n")).unwrap();
    };
    put_meta(&format!("[space.main]\nname = \"{SECRET}\""));
    let lacks = |shown: &str| {
        format!("no request or folder \"nope\" in space \"{shown}\"; postui requests lists them")
    };
    for flags in [&[][..], compare] {
        assert_eq!(error(&[&["nope"][..], flags].concat()), lacks(MASK));
    }
    assert_eq!(error(&["nope", "--show-secrets"]), lacks(SECRET));

    put_meta(&format!("[space.main]\nname = \"{SECRET}\"\n\n[space.admin]\nname = \"{SECRET}\""));
    let several =
        |shown: &str| format!("\"{shown}\" names 2 spaces: main, admin; give one of those");
    for flags in [&[][..], compare] {
        assert_eq!(error(flags), several(MASK));
    }
    assert_eq!(error(&["--show-secrets"]), several(SECRET));
    assert!(server.seen().is_empty(), "{:?}", server.seen());
}

/// Triage spec N7: `run` finds its request by the same rules, and reports
/// it by its slug; a folder or a space is an error, as is a name that
/// matches several. `run` has no `--space` to suggest.
#[test]
fn run_takes_a_name() {
    let home = Home::new();
    let server = Server::start();
    let root = folder_project(&home, &server.base());
    let out = send(&home, &root, "The first", &[]);
    assert_ok(&out, "run by display name");
    let v = json(&out);
    assert_eq!(v["request"], "main/f/one");
    assert_eq!(v["file"], s(&root.join("requests/main/f/one.toml")));
    assert_eq!(server.seen(), ["GET /ok"]);

    let refused = |name: &str| {
        let out = send(&home, &root, name, &[]);
        assert_eq!(out.status.code(), Some(2), "{name}");
        json(&out)["error"].as_str().unwrap().to_string()
    };
    assert_eq!(
        refused("main/f"),
        "\"main/f\" is a folder; run sends one request (postui suite sends a folder)"
    );
    assert_eq!(
        refused("Back office"),
        "\"Back office\" is a space; run sends one request (postui suite sends a space)"
    );
    assert_eq!(refused("nope"), "no request \"nope\"; postui requests lists them");
    std::fs::write(root.join("requests/admin/a-ok.toml"), get("/ok")).unwrap();
    assert_eq!(
        refused("a-ok"),
        "\"a-ok\" names 2 things: main/a-ok, admin/a-ok; give one of those"
    );
    assert_eq!(server.seen().len(), 1, "nothing more was sent");
}

/// Triage spec N9: `--space` takes a space's display name, ignoring case
/// too; the report gives its slug.
#[test]
fn space_takes_its_display_name() {
    let home = Home::new();
    let server = Server::start();
    let root = suite_project(&home, &server.base());
    let meta = std::fs::read_to_string(root.join("project.toml")).unwrap();
    std::fs::write(
        root.join("project.toml"),
        format!("{meta}\n[space.admin]\nname = \"Admin\"\n\n[space.main]\nname = \"Front desk\"\n"),
    )
    .unwrap();
    let out = home.run_json(&["suite", "--space", "Admin", "-p", s(&root)]);
    assert_ok(&out, "suite --space Admin");
    let v = json(&out);
    assert_eq!((&v["space"], &v["named"]), (&"admin".into(), &false.into()));
    assert_eq!(result_slugs(&v), ["admin/x"]);

    let listed = |space: &str| {
        let out = home.run_json(&["requests", "--space", space, "-p", s(&root)]);
        assert_ok(&out, "requests --space");
        json(&out)["requests"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["space"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(listed("Admin"), ["admin"]);
    assert_eq!(listed("front DESK"), ["main"; 5]);
}

/// Task #366: a full run's `--var` for one request's own `[variables]` is
/// still taken when the names leave that request out; a misspelt one is
/// still refused.
#[test]
fn suite_with_names_takes_the_full_runs_vars() {
    let home = Home::new();
    let server = Server::start();
    let own = format!("{}\n[variables]\nsku = \"1\"\n", get("/ok"));
    let root =
        write_suite_project(&home, &server.base(), &[("main/a", &get("/ok")), ("main/b", &own)]);
    let run = |var: &str| home.run(&["suite", "main/a", "--var", var, "-p", s(&root)]);
    assert_ok(&run("sku=2"), "a --var for a request left out");
    assert_eq!(run("skuu=2").status.code(), Some(2));
}

/// Task #366: a compare run of the requests named: each on both sides, and
/// the same report.
#[test]
fn suite_compare_sends_only_the_requests_named() {
    let home = Home::new();
    let (a, b) = (Server::start(), Server::start());
    let root = compare_project(&home, &a.base(), &b.base());
    let suite = ["suite", "main/diff", "-p", s(&root), "--env", "v1", "--against", "v2"];
    let out = home.run_json(&suite);
    assert_eq!(out.status.code(), Some(1));
    let v = json(&out);
    assert_eq!(result_slugs(&v), ["main/diff"]);
    assert_eq!((&v["space"], &v["named"]), (&serde_json::Value::Null, &true.into()));
    assert_eq!((a.seen(), b.seen()), (vec!["GET /ok".to_string()], vec!["GET /other".into()]));
    let text = String::from_utf8(home.run(&suite).stdout).unwrap();
    assert!(
        text.starts_with("suite  environment v1 / v2  requests (named)  compare exact\n"),
        "{text}"
    );
}

#[test]
fn suite_output_file_matches_stdout() {
    let home = Home::new();
    let server = Server::start();
    let root = suite_project(&home, &server.base());
    let file = home.path().join("r.json");

    let out = home.run_json(&["suite", "--space", "admin", "-o", s(&file), "-p", s(&root)]);
    assert_ok(&out, "suite -o");
    assert_eq!(std::fs::read(&file).unwrap(), out.stdout);
    assert_eq!(json(&out)["output_file"], s(&file));

    let out = home.run(&["suite", "--space", "admin", "-o", s(&file), "-p", s(&root)]);
    assert_ok(&out, "suite -o, text");
    assert_eq!(std::fs::read(&file).unwrap(), out.stdout);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("admin/x") && text.contains("200") && text.contains("1 passed"),
        "{text}"
    );
    // R19: the text says where the report went, as the JSON's output_file.
    assert!(text.contains(&format!("\nwritten to {}\n", s(&file))), "{text}");

    // A file where a directory must be.
    let bad = file.join("r.json");
    let out = home.run_json(&["suite", "--space", "admin", "-o", s(&bad), "-p", s(&root)]);
    // The requests were sent: one document, the report, with a warning.
    assert_eq!(out.status.code(), Some(1));
    let v = json(&out);
    assert_eq!(v["results"].as_array().unwrap().len(), 1);
    assert!(v["output_file"].is_null());
    let warnings = v["warnings"].as_array().unwrap();
    assert!(
        warnings.iter().any(|w| w.as_str().unwrap().starts_with("could not write")
            && w.as_str().unwrap().contains("r.json")),
        "{v}"
    );
    assert!(v["error"].is_null());

    // The write warning is masked like the rest: a path holding a secret.
    let secret_path = file.join(SECRET).join("r.json");
    let out = home.run_json(&["suite", "--space", "admin", "-o", s(&secret_path), "-p", s(&root)]);
    assert_eq!(out.status.code(), Some(1));
    let printed = String::from_utf8_lossy(&out.stdout);
    assert!(!printed.contains(SECRET) && printed.contains(MASK), "{printed}");
}

/// #379: the text and `-o`'s file have the URL only when `--columns` asks
/// for it, a request that never went out included; the JSON always has it.
#[test]
fn suite_columns_choose_what_the_text_shows() {
    let home = Home::new();
    let server = Server::start();
    let base = server.base();
    let root = suite_project(&home, &base);
    let file = home.path().join("r.txt");
    let row = |more: &[&str], slug: &str| -> Vec<String> {
        let out = home.run(&[&["suite", "-p", s(&root), "-o", s(&file)], more].concat());
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert_eq!(std::fs::read(&file).unwrap(), out.stdout);
        let text = String::from_utf8(out.stdout).unwrap();
        assert_eq!(text.contains("total of 3"), more != ["--columns=none"], "{text}");
        let row = text.lines().find(|l| l.split_whitespace().any(|w| w == slug)).expect(&text);
        // The time is whatever it took.
        let words: Vec<String> = row.split_whitespace().map(str::to_string).collect();
        match words.iter().position(|w| w == "ms") {
            Some(ms) => [&words[..ms - 1], &words[ms..]].concat(),
            None => words,
        }
    };
    let url = format!("{base}/ok");
    let usual = ["200", "ms", "GET", "main/a-ok", "9", "bytes"];
    assert_eq!(row(&[], "main/a-ok"), usual);
    assert_eq!(row(&["--columns", "size,time,method"], "main/a-ok"), usual);
    assert_eq!(
        row(&["--columns", "all"], "main/a-ok"),
        ["200", "ms", "GET", "main/a-ok", &url, "9", "bytes"]
    );
    assert_eq!(row(&["--columns=none"], "main/a-ok"), ["200", "main/a-ok"]);
    assert_eq!(row(&[], "main/c-unresolved"), ["error", "GET", "main/c-unresolved"]);
    assert_eq!(
        row(&["--columns", "url,time"], "main/c-unresolved"),
        ["error", "main/c-unresolved", "{{bsae}}/x"]
    );

    for more in [&[][..], &["--columns", "none"]] {
        let v = json(&home.run_json(&[&["suite", "-p", s(&root)], more].concat()));
        let result = v["results"].as_array().unwrap().iter().find(|r| r["request"] == "main/a-ok");
        assert_eq!(result.unwrap()["url"], url, "{v}");
        assert!(v.get("columns").is_none(), "{v}");
    }
}

/// R19, R21: a row a request with its method and size, and an error whole
/// under its row; a broken file's error names it first, absolute.
#[test]
fn suite_text_puts_each_error_under_its_row() {
    let home = Home::new();
    let server = Server::start();
    let root = suite_project(&home, &server.base());

    let v = json(&home.run_json(&["suite", "-p", s(&root)]));
    let broken =
        v["results"].as_array().unwrap().iter().find(|r| r["request"] == "main/d-broken").unwrap()
            ["error"]
            .as_str()
            .unwrap()
            .to_string();
    let file = s(&root.join("requests/main/d-broken.toml")).to_string();
    assert!(broken.starts_with(&format!("{file}: ")), "{broken}");
    assert!(broken.lines().nth(1).is_some(), "a multi-line error: {broken}");

    let out = home.run(&["suite", "-p", s(&root)]);
    let text = String::from_utf8_lossy(&out.stdout);
    let under: String =
        broken.lines().map(|l| format!("    {l}").trim_end().to_string() + "\n").collect();
    assert!(text.contains(&format!("main/d-broken\n{under}")), "{text}");
    assert!(text.contains("GET  main/a-ok          9 bytes\n"), "{text}");
    assert!(text.contains("main/c-unresolved\n    unresolved: bsae\n"), "{text}");
    assert!(!text.contains(&server.base()), "{text}");
}

/// Triage spec E1 to E7: a row its status failed has the start of the body
/// under it, after its failed checks, and in the JSON's `error_body`; one
/// that only another check failed, or that passed, has none. Masked.
#[test]
fn suite_shows_what_a_failure_said() {
    let home = Home::new();
    let server = Server::start();
    let checked = |path: &str, checks: &str| format!("{}\n[checks]\n{checks}\n", get(path));
    let echo = "method = \"POST\"\nurl = \"{{base}}/echo\"\nsubstitute_body = true\n\n\
                [body]\ntype = \"json\"\ntext = '{\"t\": \"{{token}}\"}'\n\n\
                [checks]\nstatus = 201\n";
    let root = write_suite_project(
        &home,
        &server.base(),
        &[
            ("main/a-boom", &get("/boom")),
            ("main/b-check", &checked("/ok", "jq = ['.id == 7']")),
            ("main/c-expected", &checked("/boom", "status = 500")),
            ("main/d-echo", echo),
            ("main/e-trace", &get("/trace")),
            ("main/f-unresolved", "method = \"GET\"\nurl = \"{{bsae}}/x\"\n"),
        ],
    );
    let text = |more: &[&str]| {
        let out = home.run(&[&["suite", "-p", s(&root)], more].concat());
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    // What is under each row, by its slug.
    let under = |text: &str, slug: &str| -> Vec<String> {
        let from = text.lines().skip_while(|l| !l.split_whitespace().any(|w| w == slug)).skip(1);
        from.take_while(|l| l.starts_with("    ")).map(|l| l.trim_start().to_string()).collect()
    };
    let shown = text(&[]);
    assert_eq!(under(&shown, "main/a-boom"), [r#"{ "error": "boom" }"#], "{shown}");
    assert_eq!(under(&shown, "main/b-check"), ["check failed: .id == 7 gave false"], "{shown}");
    assert_eq!(under(&shown, "main/c-expected"), [""; 0], "{shown}");
    let echoed = format!("{{\"t\": \"{MASK}\"}}");
    assert_eq!(
        under(&shown, "main/d-echo"),
        ["check failed: status 200, expected 201", &echoed],
        "{shown}"
    );
    let ten = under(&shown, "main/e-trace");
    assert_eq!((ten.len(), ten[0].as_str(), ten[9].as_str()), (10, "line 1", "line 10…"));
    assert_eq!(under(&shown, "main/f-unresolved"), ["unresolved: bsae"], "{shown}");

    let all = text(&["--error-lines", "0"]);
    let lines: Vec<String> = (1..=12).map(|n| format!("line {n}")).collect();
    assert_eq!(under(&all, "main/e-trace"), lines, "{all}");
    let one = text(&["--error-lines=1"]);
    assert_eq!(under(&one, "main/e-trace"), ["line 1…"], "{one}");
    assert_eq!(under(&one, "main/a-boom"), [r#"{ "error": "boom" }"#], "{one}");

    // The JSON has the text's own lines, whatever `--error-lines` says.
    for more in [&[][..], &["--error-lines", "1"]] {
        let printed = text(&[&["--json"], more].concat());
        assert!(!printed.contains(SECRET), "{printed}");
        let v: serde_json::Value = serde_json::from_str(&printed).unwrap();
        let said: Vec<&serde_json::Value> =
            v["results"].as_array().unwrap().iter().map(|r| &r["error_body"]).collect();
        let trace = ten.join("\n");
        let want = serde_json::json!([r#"{ "error": "boom" }"#, null, null, echoed, trace, null]);
        assert_eq!(serde_json::json!(said), want);
        assert!(v["results"][1].as_object().unwrap().contains_key("error_body"), "{v}");
    }
}

/// Triage spec §4: a compare run's output has none of it, in the text or
/// the JSON.
#[test]
fn a_compare_run_has_no_error_bodies() {
    let home = Home::new();
    let server = Server::start();
    let root = write_suite_project(&home, &server.base(), &[("main/boom", &get("/boom"))]);
    let compared = ["suite", "-p", s(&root), "--compare", "exact"];
    let out = home.run(&compared);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    // The heading, the sides' names, the row, a blank line, the totals.
    let lines: Vec<&str> = text.lines().collect();
    let [_, _, row, "", totals] = lines.as_slice() else { panic!("{text}") };
    assert!(row.contains(" match ") && row.ends_with("  main/boom"), "{text}");
    assert!(totals.starts_with("1 requests, 0 passed, 1 failed, "), "{text}");

    let v = json(&home.run_json(&compared));
    for side in v["results"][0]["sides"].as_array().unwrap() {
        let mut keys: Vec<&str> = side.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            ["checks", "elapsed_ms", "error", "passed", "size", "status", "ttfb_ms", "url"]
        );
    }
}

#[test]
fn suite_masks_a_secret_written_in_a_refused_request() {
    let home = Home::new();
    let leaky = format!("method = \"GET\"\nurl = \"http://h/{SECRET}/{{{{bsae}}}}\"\n");
    let root = write_suite_project(&home, "http://h", &[("main/leaky", &leaky)]);
    for extra in [&[][..], &["--json"][..]] {
        let mut args = vec!["suite", "-p", s(&root)];
        args.extend_from_slice(extra);
        let out = home.run(&args);
        assert_eq!(out.status.code(), Some(1));
        let printed = String::from_utf8_lossy(&out.stdout);
        assert!(!printed.contains(SECRET), "{printed}");
    }
    let v = json(&home.run_json(&["suite", "-p", s(&root)]));
    let url = v["results"][0]["url"].as_str().unwrap();
    assert!(url.contains(MASK) && url.contains("{{bsae}}"), "{url}");
}

#[test]
fn suite_lists_each_requests_prepare_warnings() {
    let home = Home::new();
    let server = Server::start();
    let warned = "method = \"GET\"\nurl = \"{{base}}/ok?a=1\"\n\n[params]\na = \"2\"\n";
    let root = write_suite_project(
        &home,
        &server.base(),
        &[("main/a-ok", &get("/ok")), ("main/w", warned)],
    );
    let out = home.run_json(&["suite", "-p", s(&root)]);
    assert_ok(&out, "suite");
    let warnings = json(&out)["warnings"].clone();
    let warnings = warnings.as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let w = warnings[0].as_str().unwrap();
    assert!(w.starts_with("main/w: ") && w.contains("`a`"), "{w}");
}

#[test]
fn suite_masks_and_writes_nothing() {
    let home = Home::new();
    let server = Server::start();
    let echo = "method = \"POST\"\nurl = \"{{base}}/echo?key={{token}}\"\n\
                substitute_body = true\n\n[headers]\n\
                Authorization = \"Bearer {{token}}\"\n\n[body]\ntype = \"json\"\n\
                text = '{\"t\": \"{{token}}\"}'\n";
    let root = write_suite_project(
        &home,
        &server.base(),
        &[("main/a-ok", &get("/ok")), ("echoes/echo", echo)],
    );
    let before = tree(&root);

    for extra in [&[][..], &["--json"][..]] {
        let mut args = vec!["suite", "-p", s(&root)];
        args.extend_from_slice(extra);
        let out = home.run(&args);
        assert_ok(&out, "suite");
        let printed = String::from_utf8_lossy(&out.stdout);
        assert!(!printed.contains(SECRET), "{printed}");
        assert!(printed.contains("echoes/echo"));
    }
    let v = json(&home.run_json(&["suite", "-p", s(&root)]));
    assert!(v["results"][1]["url"].as_str().unwrap().contains(MASK));
    assert_eq!(server.seen().len(), 6);
    assert_eq!(tree(&root), before);
}

/// Suite compare spec: one space, `main`, and environments `v1` and `v2`
/// pointing `base` at `a` and `b`. `main/same` gets `/ok` on both sides;
/// `main/diff` gets `/{{which}}`: `/ok` (JSON) on v1, `/other` (200,
/// empty) on v2.
fn compare_project(home: &Home, a: &str, b: &str) -> PathBuf {
    let root = home.path().join("compare");
    let put = |rel: &str, text: &str| {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    put(
        "project.toml",
        "name = \"Compare\"\nspaces = [\"main\"]\n\n[environment.v1]\nname = \"v1\"\n\n\
         [environment.v2]\nname = \"v2\"\n",
    );
    put("variables.toml", "[base]\n\n[which]\n");
    put("environments/v1.toml", &format!("base = \"{a}\"\nwhich = \"ok\"\n"));
    put("environments/v2.toml", &format!("base = \"{b}\"\nwhich = \"other\"\n"));
    put("requests/main/diff.toml", "method = \"GET\"\nurl = \"{{base}}/{{which}}\"\n");
    put("requests/main/same.toml", &get("/ok"));
    root
}

/// The line of `text` that has `slug` as a word: its row.
fn row_of<'a>(text: &'a str, slug: &str) -> &'a str {
    text.lines()
        .find(|l| l.split_whitespace().any(|word| word == slug))
        .unwrap_or_else(|| panic!("no row for {slug}: {text}"))
}

/// Suite compare spec §12: a row a request with each side's status and
/// time, whether the two match, the method and slug, and on one that
/// differs how much (task #353); what differs under it, then the totals and
/// each side's time. Exit 1 when a request differs, 0 when every one
/// matches.
#[test]
fn suite_compare_plain_text() {
    let home = Home::new();
    let (a, b) = (Server::start(), Server::start());
    let root = compare_project(&home, &a.base(), &b.base());

    let out = home.run(&["suite", "-p", s(&root), "--env", "v1", "--against", "v2", "--plain"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(text.starts_with("suite  environment v1 / v2  space (all)  compare exact\n"), "{text}");
    // #355: the factor before `match`, the default `--speed`.
    assert_eq!(
        unfactored(row_of(&text, "main/same")),
        [["200", "#", "ms", "200", "#", "ms", "#x", "match", "GET", "main/same"]],
        "{text}"
    );
    // #354: the rows are headed by each side's label, over its status.
    let labels = text.lines().nth(1).unwrap();
    assert_eq!(labels.split_whitespace().collect::<Vec<_>>(), ["v1", "v2"], "{text}");
    for slug in ["main/same", "main/diff"] {
        let row = row_of(&text, slug);
        for label in ["v1", "v2"] {
            assert!(row[labels.find(label).unwrap()..].starts_with("200  "), "{label}: {text}");
        }
    }
    let diff = row_of(&text, "main/diff");
    let diff_row = [
        "200",
        "#",
        "ms",
        "200",
        "#",
        "ms",
        "#x",
        "differs",
        "GET",
        "main/diff",
        "1",
        "header,",
        "body",
    ];
    assert_eq!(unfactored(diff), [diff_row], "{text}");
    assert!(diff.ends_with("  main/diff  1 header, body"), "{text}");
    // What differs is under its row, indented.
    assert!(
        text.contains(&format!(
            "{diff}\n    header content-type only on v1\n    body differs: JSON on v1, not on v2\n"
        )),
        "{text}"
    );
    assert!(text.contains("\n2 requests, 1 passed, 1 failed, "), "{text}");
    // #363: the total row, each side's sum under its times and the factor
    // of the two (#355), then the totals line, the last.
    let lines: Vec<&str> = text.lines().collect();
    let [.., "", total, "", _] = lines.as_slice() else { panic!("{text}") };
    assert_eq!(unfactored(total), [["#", "ms", "#", "ms", "#x", "total"]], "{text}");
    let sorted = |mut seen: Vec<String>| {
        seen.sort();
        seen
    };
    assert_eq!(sorted(a.seen()), ["GET /ok", "GET /ok"]);
    assert_eq!(sorted(b.seen()), ["GET /ok", "GET /other"]);

    // `--speed none`: the rows and the totals as before #355.
    let out = home.run(&[
        "suite",
        "-p",
        s(&root),
        "--env",
        "v1",
        "--against",
        "v2",
        "--plain",
        "--speed",
        "none",
    ]);
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(
        untimed(row_of(&text, "main/same")),
        [["200", "#", "ms", "200", "#", "ms", "match", "GET", "main/same"]],
        "{text}"
    );
    let total = text.lines().find(|line| line.ends_with("  total")).unwrap();
    assert_eq!(untimed(total), [["#", "ms", "#", "ms", "total"]], "{text}");

    // Task #353, #370: `--details none` prints the rows alone, on stdout and
    // in `-o`'s file; the totals are as they were.
    let file = home.path().join("alone.out");
    let alone = ["suite", "-p", s(&root), "--env", "v1", "--against", "v2", "--details", "none"];
    let out = home.run(&[&alone[..], &["--plain", "-o", s(&file)]].concat());
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(std::fs::read(&file).unwrap(), out.stdout);
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(unfactored(row_of(&text, "main/diff")), [diff_row], "{text}");
    // Past the rows and a blank line comes the total row (#363).
    let mut rows = text.lines().take_while(|line| !line.is_empty());
    assert!(!rows.any(|line| line.starts_with("    ")), "{text}");
    assert!(!text.contains("only on") && !text.contains("body differs"), "{text}");
    assert!(text.contains("\n2 requests, 1 passed, 1 failed, "), "{text}");
    // An ordinary run has no such rows: a mistake, and nothing is sent.
    let sent = a.seen().len();
    let out = home.run(&["suite", "-p", s(&root), "--env", "v1", "--details", "none"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(said.contains("--details needs a compare run: give --against or --compare"), "{said}");
    assert_eq!(a.seen().len(), sent);

    // Side B given v1's path: every request matches.
    let out = home.run(&[
        "suite",
        "-p",
        s(&root),
        "--env",
        "v1",
        "--against",
        "v2",
        "--var-b",
        "which=ok",
        "--plain",
    ]);
    assert_ok(&out, "suite --against, all matching");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(!text.contains("differs"), "{text}");
    assert!(row_of(&text, "main/diff").contains(" match "), "{text}");
    assert!(text.contains("\n2 requests, 2 passed, 0 failed, "), "{text}");

    // One environment on both sides: the labels are A and B.
    let out = home.run(&["suite", "-p", s(&root), "--env", "v1", "--compare", "shape", "--plain"]);
    assert_ok(&out, "suite --compare shape, one environment");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(text.starts_with("suite  environment v1  space (all)  compare shape\n"), "{text}");
    let labels = text.lines().nth(1).unwrap();
    assert_eq!(labels.split_whitespace().collect::<Vec<_>>(), ["A", "B"], "{text}");
}

/// Compare details spec §2 (#370): one request that differs, and one that
/// matches, printed with each `--details`. The server's `/echo` sends back
/// the body and `authorization` it got, so each side's are its own.
#[test]
fn suite_compare_details() {
    let home = Home::new();
    let (a, b) = (Server::start(), Server::start());
    let root = compare_project(&home, &a.base(), &b.base());
    let put = |rel: &str, text: &str| std::fs::write(root.join(rel), text).unwrap();
    put("variables.toml", "[base]\n\n[which]\n\n[order]\n");
    put(
        "requests/main/diff.toml",
        "method = \"POST\"\nurl = \"{{base}}/echo\"\nsubstitute_body = true\n\n\
         [headers]\nAuthorization = \"{{which}}\"\n\n\
         [body]\ntype = \"json\"\ntext = '{{order}}'\n",
    );
    let note = "Leave the parcel with the neighbour at number 12 if nobody answers the door,";
    let v1 = format!(
        r#"{{"total":120,"items":[{{"sku":"A-1","qty":2,"price":60}},{{"sku":"B-7","qty":1,"price":40}}],"customer":{{"id":7,"name":"Customer 7","email":"c7@example.com"}},"note":"{note} please","legacy_id":"ord_991"}}"#
    );
    let v2 = format!(
        r#"{{"customer":{{"email":"c7@example.com","id":7,"name":"Customer 7","phone":null}},"discount":{{"code":"XMAS","amount":1.5}},"items":[{{"price":60.0,"sku":"A-1","qty":2}},{{"sku":"B-7","qty":1,"price":38.5}},{{"sku":"C-3","qty":1,"price":0}}],"note":"{note} thanks","total":118.5}}"#
    );
    for (env, base, body) in [("v1", a.base(), &v1), ("v2", b.base(), &v2)] {
        let env_file = format!("base = \"{base}\"\nwhich = \"{env}\"\norder = '{body}'\n");
        put(&format!("environments/{env}.toml"), &env_file);
    }
    // What is under `main/diff`'s row, to the next row.
    let under = |more: &[&str]| -> Vec<String> {
        let args = ["suite", "main/diff", "main/same", "-p", s(&root), "--env", "v1"];
        let out = home.run(&[&args[..], &["--against", "v2", "--plain"], more].concat());
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(row_of(&text, "main/diff").ends_with("  1 header, 7 fields"), "{text}");
        let lines = text
            .lines()
            .skip_while(|line| !line.contains("main/diff"))
            .skip(1)
            .take_while(|line| line.starts_with("    "))
            .map(|line| line[4..].to_string())
            .collect();
        // Nothing under the request that matches: a blank line and the total.
        let same = text.lines().skip_while(|line| !line.contains("main/same")).nth(1);
        assert_eq!(same, Some(""), "{text}");
        lines
    };
    assert_eq!(under(&["--details", "none"]), [""; 0]);
    let summary = ["header x-echo differs: v1 vs v2", "body differs at .total (and 6 more)"];
    assert_eq!(under(&[]), summary);
    assert_eq!(under(&["--details", "summary"]), summary);
    let header = ["header x-echo", "  v1  v1", "  v2  v2"];
    let v1_note = format!("\"{note} please\"");
    let v2_note = format!("\"{note} thanks\"");
    let list = under(&["--details", "list"]);
    assert_eq!(list[..3], header);
    assert_eq!(
        list[3..],
        [
            ".total",
            "  v1  120",
            "  v2  118.5",
            ".items: 2 items vs 3",
            r#"  v2  [2] {"sku":"C-3","qty":1,"price":0}"#,
            ".items[1].price",
            "  v1  40",
            "  v2  38.5",
            ".customer.phone: only on v2",
            "  v2  null",
            ".note",
            &format!("  v1  {v1_note}"),
            &format!("  v2  {v2_note}"),
            ".legacy_id: only on v1",
            r#"  v1  "ord_991""#,
            ".discount: only on v2",
            r#"  v2  {"code":"XMAS","amount":1.5}"#,
        ]
    );
    let diff = under(&["--details", "diff"]);
    assert_eq!(diff[..3], header);
    assert_eq!(
        diff[3..],
        [
            "--- v1",
            "+++ v2",
            "@@ .customer @@",
            r#"      "email": "c7@example.com""#,
            r#"      "id": 7"#,
            r#"      "name": "Customer 7""#,
            r#"+     "phone": null"#,
            "+   }",
            r#"+   "discount": {"#,
            r#"+     "amount": 1.5"#,
            r#"+     "code": "XMAS""#,
            "    }",
            r#"    "items": ["#,
            "      {",
            "@@ .items[1] @@",
            r#"        "sku": "A-1""#,
            "      }",
            "      {",
            r#"-       "price": 40"#,
            r#"+       "price": 38.5"#,
            r#"        "qty": 1"#,
            r#"        "sku": "B-7""#,
            "      }",
            "+     {",
            r#"+       "price": 0"#,
            r#"+       "qty": 1"#,
            r#"+       "sku": "C-3""#,
            "+     }",
            "    ]",
            r#"-   "legacy_id": "ord_991""#,
            &format!(r#"-   "note": {v1_note}"#),
            r#"-   "total": 120"#,
            &format!(r#"+   "note": {v2_note}"#),
            r#"+   "total": 118.5"#,
            "  }",
        ]
    );
    let few = under(&["--details", "diff", "--details-limit", "4"]);
    assert_eq!(few.last().unwrap(), "… 29 more lines (--details-limit 0 for all)");
    let few = under(&["--details", "list", "--details-limit", "2"]);
    assert_eq!(few.last().unwrap(), "… 5 more differences (--details-limit 0 for all)");
}

/// Suite compare spec §12: the JSON names the strictness and the sides,
/// and gives each request's two sides and whether they match.
#[test]
fn suite_compare_json() {
    let home = Home::new();
    let (a, b) = (Server::start(), Server::start());
    let root = compare_project(&home, &a.base(), &b.base());

    let out = home.run_json(&["suite", "-p", s(&root), "--env", "v1", "--against", "v2"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let v = json(&out);
    assert_eq!(v["compare"], "exact");
    assert_eq!(v["sides"][0], serde_json::json!({"label": "v1", "environment": "v1"}));
    assert_eq!(v["sides"][1], serde_json::json!({"label": "v2", "environment": "v2"}));
    assert!(v["space"].is_null() && v["output_file"].is_null(), "{v}");
    assert_eq!(v["jobs"], 1);
    let results = v["results"].as_array().unwrap();
    assert_eq!(results.len(), 2, "{v}");
    let by = |slug: &str| results.iter().find(|r| r["request"] == slug).unwrap();
    assert_eq!(by("main/same")["match"], true);
    assert_eq!(by("main/same")["passed"], true);
    assert_eq!(by("main/diff")["match"], false);
    // #355: which side was faster, on each request and in the totals.
    for slug in ["main/same", "main/diff"] {
        let faster = by(slug)["faster"].as_str().unwrap_or_default();
        assert!(["a", "b", "same"].contains(&faster), "{slug}: {v}");
    }
    let counts = &v["totals"]["faster"];
    let n = |side: &str| counts[side].as_u64().unwrap();
    assert_eq!(n("a") + n("b") + n("same"), 2, "{v}");
    assert_eq!(by("main/diff")["passed"], false);
    assert!(!by("main/diff")["differences"].as_array().unwrap().is_empty(), "{v}");
    assert_eq!(by("main/diff")["sides"][0]["status"], 200);
    assert_eq!(by("main/diff")["sides"][1]["size"], 0);
    assert_eq!(v["totals"]["requests"], 2);
    assert_eq!(v["totals"]["passed"], 1);
    assert_eq!(v["totals"]["failed"], 1);
    assert_eq!(v["totals"]["compared_requests"], 2);

    // Task #353, #370: `--details` is for the text; the JSON keeps every
    // difference and gains nothing.
    let args = ["suite", "-p", s(&root), "--env", "v1", "--against", "v2", "--details", "none"];
    let out = home.run_json(&args);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let alone = json(&out);
    let diff_of = |v: &serde_json::Value| {
        let results = v["results"].as_array().unwrap();
        results.iter().find(|r| r["request"] == "main/diff").unwrap().clone()
    };
    assert_eq!(diff_of(&alone)["differences"], diff_of(&v)["differences"]);
    let keys = |v: &serde_json::Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(keys(&alone), keys(&v));
    assert_eq!(keys(&diff_of(&alone)), keys(&diff_of(&v)));

    let out = home.run_json(&["suite", "-p", s(&root), "--env", "v1", "--compare", "shape"]);
    let v = json(&out);
    assert_eq!(v["compare"], "shape");
    // One environment on both sides: the sides are A and B.
    assert_eq!(v["sides"][0], serde_json::json!({"label": "A", "environment": "v1"}));
    assert_eq!(v["sides"][1], serde_json::json!({"label": "B", "environment": "v1"}));
    assert_ok(&out, "suite --compare shape, one environment");
}

/// R19: `-o` holds what stdout printed, the text or the JSON, and says
/// where it went.
#[test]
fn suite_compare_writes_the_report_with_o() {
    let home = Home::new();
    let (a, b) = (Server::start(), Server::start());
    let root = compare_project(&home, &a.base(), &b.base());
    let file = home.path().join("r.out");

    let args = ["suite", "-p", s(&root), "--env", "v1", "--against", "v2", "-o", s(&file)];
    let out = home.run(&args);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(std::fs::read(&file).unwrap(), out.stdout);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.starts_with("suite  environment v1 / v2"), "{text}");
    assert!(text.contains(&format!("\nwritten to {}\n", s(&file))), "{text}");

    let out = home.run_json(&args);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(std::fs::read(&file).unwrap(), out.stdout);
    let v = json(&out);
    assert_eq!(v["output_file"], s(&file));
    assert_eq!(v["compare"], "exact");

    // A file where a directory must be: the report, with a warning.
    let bad = file.join("r.out");
    let out = home.run_json(&[
        "suite",
        "-p",
        s(&root),
        "--env",
        "v1",
        "--compare",
        "exact",
        "-o",
        s(&bad),
    ]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let v = json(&out);
    assert!(v["output_file"].is_null(), "{v}");
    let warnings = v["warnings"].as_array().unwrap();
    assert!(warnings.iter().any(|w| w.as_str().unwrap().starts_with("could not write")), "{v}");
}

/// [`untimed`], with a row's time factor (`1.02x slower`, or `equal`) as
/// `#x` (#355): it changes from run to run.
fn unfactored(text: &str) -> Vec<Vec<String>> {
    let factor = |word: &str| word.strip_suffix('x').is_some_and(|n| n.parse::<f64>().is_ok());
    untimed(text)
        .into_iter()
        .map(|words| {
            let mut out = Vec::new();
            let mut words = words.into_iter().peekable();
            while let Some(word) = words.next() {
                let worded = matches!(words.peek().map(String::as_str), Some("slower" | "faster"));
                if word == "equal" || (factor(&word) && worded) {
                    words.next_if(|w| w == "slower" || w == "faster");
                    out.push("#x".to_string());
                } else {
                    out.push(word);
                }
            }
            out
        })
        .collect()
}

/// `text` with every time (a number before `ms`) as `#` and the columns'
/// spacing gone: two runs' reports as alike as their times allow.
fn untimed(text: &str) -> Vec<Vec<String>> {
    text.lines()
        .map(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            (0..words.len())
                .map(|i| match words.get(i + 1) {
                    Some(&"ms") | Some(&"ms,") => "#".to_string(),
                    _ => words[i].to_string(),
                })
                .collect()
        })
        .collect()
}

/// C24: an ordinary run reads no `[compare]` table: its report is the one
/// the same project gives without them.
#[test]
fn an_ordinary_suite_ignores_compare_tables() {
    let home = Home::new();
    let server = Server::start();
    let root = write_suite_project(
        &home,
        &server.base(),
        &[("main/a-ok", &get("/ok")), ("main/b-missing", &get("/missing"))],
    );
    let without = home.run(&["suite", "-p", s(&root), "--plain"]);
    assert_eq!(without.status.code(), Some(1), "{without:?}");

    let project = root.join("project.toml");
    let text = std::fs::read_to_string(&project).unwrap();
    std::fs::write(&project, format!("{text}\n[compare]\nskip_headers = [\"x-request-id\"]\n"))
        .unwrap();
    let request = root.join("requests/main/a-ok.toml");
    std::fs::write(&request, format!("{}\n[compare]\nskip = [\".id\"]\n", get("/ok"))).unwrap();
    let with = home.run(&["suite", "-p", s(&root), "--plain"]);
    assert_eq!(with.status.code(), Some(1), "{with:?}");
    assert!(with.stderr.is_empty(), "{}", String::from_utf8_lossy(&with.stderr));
    assert_eq!(
        untimed(&String::from_utf8_lossy(&with.stdout)),
        untimed(&String::from_utf8_lossy(&without.stdout))
    );
}
