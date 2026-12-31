//! A request's checks as `run` and `suite` print them (suite checks spec
//! 2026-11-14 §2.3): each [`Outcome`] masked, for the text and the JSON,
//! and the one rule both pass a response by ([`passed`]). The rule and
//! each check's wording are core's (`postui_core::checks`), which the app
//! reads too.

use super::mask::Mask;
pub(super) use postui_core::checks::FIRST_FAILING_STATUS;
use postui_core::checks::{Measure, Outcome};
use postui_core::model::StatusTerm;
use serde::Serialize;

/// The status check's verdict; `None` when the request has none. Read
/// from the masked checks, which are what a report keeps.
pub(super) fn status_check(checks: &[ShownCheck]) -> Option<bool> {
    checks.iter().find_map(|c| match c.kind {
        Kind::Status { .. } => Some(c.passed()),
        Kind::Time { .. } | Kind::Jq { .. } => None,
    })
}

/// Whether the `max_elapsed_ms` check of `checks` failed (spec §2.7): the
/// live view paints its time, the total, red.
pub(super) fn total_failed(checks: &[ShownCheck]) -> bool {
    checks
        .iter()
        .any(|c| matches!(c.kind, Kind::Time { measure: Measure::Total, .. }) && !c.passed())
}

/// Whether a response with `status` passes, given its `checks`: its status
/// passes the status check, or is below 400 when there is none (R3), and
/// every check passed.
pub(super) fn passed(status: u16, checks: &[ShownCheck]) -> bool {
    let all = checks.iter().all(ShownCheck::passed);
    postui_core::checks::passes(status, status_check(checks), all)
}

/// Whether the status itself fails: the status check says so, or there is
/// none and it is 400 or more.
pub(super) fn status_failed(status: u16, checks: &[ShownCheck]) -> bool {
    !postui_core::checks::passes(status, status_check(checks), true)
}

/// One check's outcome, every string in it through the run's mask.
#[derive(Clone, Debug)]
pub(super) struct ShownCheck {
    kind: Kind,
    /// What `run -v` lists for it ([`Outcome::summary`]): `Ok` what
    /// passed, `Err` why it failed, the line after `check failed: `. The
    /// JSON's `failure` is the `Err` line, `null` for a check that passed:
    /// clipped as the text is, rather than a filter's outputs, which can
    /// be as large as the body (§2.3).
    line: Result<String, String>,
}

/// The JSON of a check: its kind's fields, then `passed` and `failure`.
impl Serialize for ShownCheck {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Json<'a> {
            #[serde(flatten)]
            kind: &'a Kind,
            passed: bool,
            failure: Option<&'a String>,
        }
        let failure = self.line.as_ref().err();
        Json { kind: &self.kind, passed: self.passed(), failure }.serialize(s)
    }
}

/// The JSON's three shapes (§2.3, §2.7), each followed by `"passed",
/// "failure"`: `{"check": "status", "expected", "got"}`, `{"check":
/// "max_ttfb_ms" or "max_elapsed_ms", "limit", "got"}` and `{"check":
/// FILTER}`.
#[derive(Clone, Debug, Serialize)]
#[serde(untagged)]
enum Kind {
    Status {
        check: &'static str,
        /// Each term as the file writes it (status ranges spec S10).
        expected: Vec<StatusTerm>,
        got: u16,
    },
    Time {
        #[serde(rename = "check", serialize_with = "measure_key")]
        measure: Measure,
        limit: u64,
        got: u64,
    },
    Jq {
        check: String,
    },
}

/// A time check's `check`: the key that set it.
fn measure_key<S: serde::Serializer>(measure: &Measure, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(measure.key())
}

impl ShownCheck {
    pub(super) fn passed(&self) -> bool {
        self.line.is_ok()
    }

    /// What `run -v` lists for the check: its failure, else what passed
    /// (`status 200`, `first byte 45 ms, limit 500 ms`, or the filter).
    pub(super) fn summary(&self) -> String {
        let (Ok(line) | Err(line)) = &self.line;
        line.clone()
    }

    /// The check with `mask` on it as well.
    pub(super) fn masked(&self, mask: &Mask) -> ShownCheck {
        let kind = match &self.kind {
            Kind::Jq { check } => Kind::Jq { check: mask.apply(check) },
            kind => kind.clone(),
        };
        let line = self.line.as_ref().map(|l| mask.apply(l)).map_err(|l| mask.apply(l));
        ShownCheck { kind, line }
    }
}

/// `outcomes` masked by `mask`.
pub(super) fn shown(outcomes: &[Outcome], mask: &Mask) -> Vec<ShownCheck> {
    outcomes
        .iter()
        .map(|outcome| {
            let line = outcome.summary(|text| mask.apply(text));
            let line = if outcome.passed() { Ok(line) } else { Err(line) };
            let kind = match outcome {
                Outcome::Status { expected, got } => {
                    Kind::Status { check: "status", expected: expected.clone(), got: *got }
                }
                Outcome::Time { measure, limit, got } => {
                    Kind::Time { measure: *measure, limit: *limit, got: *got }
                }
                Outcome::Jq { filter, .. } => Kind::Jq { check: mask.apply(filter) },
            };
            ShownCheck { kind, line }
        })
        .collect()
}

/// A `check failed: …` line for each check of `checks` that failed, in
/// order.
pub(super) fn failure_lines(checks: &[ShownCheck]) -> impl Iterator<Item = String> + '_ {
    checks.iter().filter_map(|c| c.line.as_ref().err()).map(|f| format!("check failed: {f}"))
}

/// `checks` run over a response with `status` and `body` that took
/// `timing`, masked by `mask`, with the default jq limit: a test's
/// fixture.
#[cfg(test)]
pub(super) fn over(
    checks: &postui_core::model::Checks,
    status: u16,
    timing: postui_core::checks::Timing,
    body: &str,
    mask: &Mask,
) -> Vec<ShownCheck> {
    let doc = || postui_core::jq::JqDocument::parse(body);
    let limit = postui_core::project::DEFAULT_JQ_LIMIT;
    shown(&postui_core::checks::evaluate(checks, status, timing, limit, doc), mask)
}

/// Checks with `status` codes and `jq` filters run over a response with
/// status `got` and `body` that took no time, unmasked: a test's fixture.
#[cfg(test)]
pub(super) fn checked(status: &[u16], jq: &[&str], got: u16, body: &str) -> Vec<ShownCheck> {
    shown(&judged(status, jq, got, body), &Mask::none())
}

/// What [`checked`] shows, as an exchange keeps it: a test's fixture.
#[cfg(test)]
pub(super) fn judged(status: &[u16], jq: &[&str], got: u16, body: &str) -> Vec<Outcome> {
    let checks = postui_core::model::Checks {
        status: status.iter().map(|c| StatusTerm::Code(*c)).collect(),
        jq: jq.iter().map(|f| f.to_string()).collect(),
        ..Default::default()
    };
    let doc = || postui_core::jq::JqDocument::parse(body);
    let limit = postui_core::project::DEFAULT_JQ_LIMIT;
    postui_core::checks::evaluate(&checks, got, Default::default(), limit, doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use postui_core::checks::Timing;
    use postui_core::model::Checks;

    /// R3: a status check replaces the below-400 rule; without one it
    /// stays. Every check must pass too.
    #[test]
    fn a_status_check_replaces_the_400_rule() {
        assert!(passed(404, &checked(&[404], &[], 404, "")));
        assert_eq!(status_check(&checked(&[404], &[], 404, "")), Some(true));
        assert!(!passed(201, &checked(&[200], &[], 201, "")));
        assert_eq!(status_check(&checked(&[200], &[], 201, "")), Some(false));
        assert!(!passed(500, &checked(&[200, 201], &[], 500, "")));
        // No status check: the rule.
        assert!(passed(399, &[]));
        assert!(!passed(400, &[]));
        assert_eq!(status_check(&checked(&[], &[".ok"], 200, r#"{"ok":true}"#)), None);
        assert!(!passed(404, &checked(&[], &[".ok"], 404, r#"{"ok":true}"#)));
        // A status that passes and a filter that fails.
        assert!(!passed(200, &checked(&[200], &[".ok"], 200, r#"{"ok":false}"#)));
        assert!(passed(200, &checked(&[200], &[".ok"], 200, r#"{"ok":true}"#)));
    }

    /// Triage spec E1, E2: whether the status is what failed, by the status
    /// check when there is one; a jq check's failure is not the status's.
    #[test]
    fn a_status_fails_by_its_check_or_the_400_rule() {
        assert!(status_failed(500, &[]));
        assert!(status_failed(400, &[]));
        assert!(!status_failed(399, &[]));
        assert!(!status_failed(500, &checked(&[500], &[], 500, "")));
        assert!(status_failed(200, &checked(&[201], &[], 200, "")));
        assert!(!status_failed(200, &checked(&[], &[".ok"], 200, "{}")));
        assert!(!status_failed(404, &checked(&[404], &[".ok"], 404, "{}")));
        assert!(status_failed(404, &checked(&[], &[".ok"], 404, r#"{"ok":true}"#)));
    }

    /// §2.3's JSON: the status check's object and a jq check's, in file
    /// order, each with its failure line.
    #[test]
    fn the_json_has_one_object_a_check() {
        let out = checked(&[200], &[".a == 1", ".a"], 404, r#"{"a":2}"#);
        let json = serde_json::to_value(&out).unwrap();
        assert_eq!(
            json,
            serde_json::json!([
                {"check": "status", "expected": [200], "got": 404, "passed": false,
                 "failure": "status 404, expected 200"},
                {"check": ".a == 1", "passed": false, "failure": ".a == 1 gave false"},
                {"check": ".a", "passed": false, "failure": ".a gave 2"},
            ])
        );
        let lines: Vec<String> = failure_lines(&out).collect();
        assert_eq!(lines[0], "check failed: status 404, expected 200");
        let out = checked(&[], &[".a == 2"], 200, r#"{"a":2}"#);
        assert_eq!(
            serde_json::to_value(&out).unwrap(),
            serde_json::json!([{"check": ".a == 2", "passed": true, "failure": null}])
        );
    }

    /// Status ranges spec S10: the status check's `expected` follows the
    /// file, a code as a number and any other term as its string.
    #[test]
    fn the_json_expected_follows_the_file() {
        let checks = Checks {
            status: Checks::parse_status("200, 201-204, <400").unwrap(),
            ..Checks::default()
        };
        let out = over(&checks, 500, Timing::default(), "", &Mask::none());
        assert_eq!(
            serde_json::to_value(&out).unwrap(),
            serde_json::json!([
                {"check": "status", "expected": [200, "201-204", "< 400"], "got": 500,
                 "passed": false, "failure": "status 500, expected 200 or 201-204 or < 400"},
            ])
        );
        assert_eq!(status_check(&out), Some(false));
        let out = over(&checks, 203, Timing::default(), "", &Mask::none());
        assert!(passed(203, &out));
    }

    /// A value or an error in the JSON is clipped as the line clips it, so
    /// a check that forgot its comparison doesn't put the body there.
    #[test]
    fn the_json_clips_what_a_filter_gave() {
        let body = format!(r#"{{"text":"{}"}}"#, "word ".repeat(2000));
        let out = checked(&[], &[".text", ".text | fromjson"], 200, &body);
        let json = serde_json::to_string(&out).unwrap();
        assert!(json.len() < 400, "{json}");
    }

    /// Every string from the response is masked: an output, the failure
    /// line, an error.
    #[test]
    fn a_secret_in_a_value_is_masked() {
        let mask = Mask::new(["hunter22".to_string()]);
        let checks = Checks { jq: vec![".t".into(), ".t | fromjson".into()], ..Checks::default() };
        let out = over(&checks, 200, Timing::default(), r#"{"t":"hunter22"}"#, &mask);
        let json = serde_json::to_string(&out).unwrap();
        assert!(!json.contains("hunter22"), "{json}");
        let lines: Vec<String> = failure_lines(&out).collect();
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|l| !l.contains("hunter22")), "{lines:?}");
    }

    #[test]
    fn a_passed_check_summarises_as_what_passed() {
        let out = checked(&[201], &[".ok"], 201, r#"{"ok":true}"#);
        let summaries: Vec<String> = out.iter().map(ShownCheck::summary).collect();
        assert_eq!(summaries, ["status 201", ".ok"]);
        assert!(out.iter().all(ShownCheck::passed));
        assert_eq!(failure_lines(&out).count(), 0);
    }

    /// Checks tabs spec 2026-11-16 (P2, P3): what `run -v` lists and passes
    /// is what the app's Checks tab reads from core, check for check, over
    /// every kind of outcome and both status rules.
    #[test]
    fn run_and_the_app_give_one_verdict_and_one_set_of_lines() {
        use postui_core::checks::{evaluate, lines, passed as core_passed};
        let body = r#"{"ok":true,"items":[1,2]}"#;
        let jq = vec![".ok".to_string(), ".items | length == 4".into(), ".ok ==".into()];
        let limits =
            Checks { max_ttfb_ms: Some(1), max_elapsed_ms: Some(50), jq, ..Checks::default() };
        let named = Checks { status: Checks::parse_status("200, 201").unwrap(), ..limits.clone() };
        for (checks, status) in [(&limits, 200), (&limits, 500), (&named, 201), (&named, 404)] {
            let timing = Timing { ttfb_ms: 3, elapsed_ms: 40 };
            let doc = || postui_core::jq::JqDocument::parse(body);
            let limit = postui_core::project::DEFAULT_JQ_LIMIT;
            let outcomes = evaluate(checks, status, timing, limit, doc);
            let run = shown(&outcomes, &Mask::none());
            let app = lines(status, &outcomes);
            assert_eq!(passed(status, &run), core_passed(&app), "{status}");
            // The app adds the below-400 line, which `run` says on stderr.
            let app = &app[app.len() - run.len()..];
            let listed: Vec<(bool, String)> =
                run.iter().map(|c| (c.passed(), c.summary())).collect();
            assert_eq!(app, listed, "{status}");
        }
    }

    /// Spec §2.7 (T3): a time check's JSON names its key, limit and time,
    /// after the status check and before the jq ones; a breach fails the
    /// response whatever its status; a first-byte breach alone is not
    /// `total_failed`.
    #[test]
    fn a_time_check_has_its_own_json_and_fails_the_response() {
        let checks = Checks {
            status: vec![StatusTerm::Code(200)],
            max_ttfb_ms: Some(500),
            max_elapsed_ms: Some(2000),
            jq: vec![".ok".into()],
        };
        let timed = |ttfb_ms, elapsed_ms| {
            let timing = Timing { ttfb_ms, elapsed_ms };
            over(&checks, 200, timing, r#"{"ok":true}"#, &Mask::none())
        };
        let out = timed(812, 900);
        assert_eq!(
            serde_json::to_value(&out).unwrap(),
            serde_json::json!([
                {"check": "status", "expected": [200], "got": 200, "passed": true, "failure": null},
                {"check": "max_ttfb_ms", "limit": 500, "got": 812, "passed": false,
                 "failure": "first byte 812 ms, limit 500 ms"},
                {"check": "max_elapsed_ms", "limit": 2000, "got": 900, "passed": true,
                 "failure": null},
                {"check": ".ok", "passed": true, "failure": null},
            ])
        );
        // Each shape's fields in their order.
        assert_eq!(
            serde_json::to_string(&out).unwrap(),
            concat!(
                r#"[{"check":"status","expected":[200],"got":200,"passed":true,"failure":null},"#,
                r#"{"check":"max_ttfb_ms","limit":500,"got":812,"passed":false,"#,
                r#""failure":"first byte 812 ms, limit 500 ms"},"#,
                r#"{"check":"max_elapsed_ms","limit":2000,"got":900,"passed":true,"failure":null},"#,
                r#"{"check":".ok","passed":true,"failure":null}]"#,
            )
        );
        assert!(!passed(200, &out));
        assert!(!total_failed(&out));
        assert_eq!(status_check(&out), Some(true));
        let lines: Vec<String> = failure_lines(&out).collect();
        assert_eq!(lines, ["check failed: first byte 812 ms, limit 500 ms"]);
        let summaries: Vec<String> = out.iter().map(ShownCheck::summary).collect();
        assert_eq!(
            summaries,
            ["status 200", "first byte 812 ms, limit 500 ms", "total 900 ms, limit 2000 ms", ".ok"]
        );

        // Within its limits: passed, and no time failure.
        let out = timed(500, 2000);
        assert!(passed(200, &out));
        assert!(!total_failed(&out));
        // A time check alone keeps the 400 rule.
        let alone = Checks { max_elapsed_ms: Some(10), ..Checks::default() };
        let out = over(&alone, 404, Timing::default(), "", &Mask::none());
        assert_eq!(status_check(&out), None);
        assert!(!passed(404, &out));
        assert!(passed(204, &out));
    }

    /// A filter written over several lines summarises and fails on one.
    #[test]
    fn a_multi_line_filter_is_one_line_of_output() {
        let filter = ".ok\n| . == true";
        let out = checked(&[], &[filter], 200, r#"{"ok":true}"#);
        assert_eq!(out[0].summary(), ".ok | . == true");
        let out = checked(&[], &[filter], 200, r#"{"ok":false}"#);
        let lines: Vec<String> = failure_lines(&out).collect();
        assert_eq!(lines, ["check failed: .ok | . == true gave false"]);
    }
}
