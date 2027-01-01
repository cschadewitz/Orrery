//! A code review step through a run (#1176): a step with `review` opens a session of its own, read-only,
//! sends no prompt, asks the session for the agent's own review of the target, records the findings
//! (redacted) as a markdown artifact the next step reads, and fails the step on a review without findings
//! or a session that cannot review. From packages/engine/test/code-review-step-1176.test.ts.

use orrery_base::{ErrorCode, json};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{CodeReviewTarget, TurnResult};
use orrery_core::workflow::parse_workflow;
use orrery_js::json::to_value;
use orrery_model::RunState;
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::sessions::assert_completed;
use crate::typed_output::{Lab, assert_failed, errors};

const REVIEWED: &str = r#"
id: reviewed
name: Reviewed
start: s
nodes:
  s: { type: start }
  code:
    type: agent
    agent: { role: coder }
    prompt: "write it"
  check:
    type: agent
    agent: { role: coder }
    review: { target: uncommitted-changes }
  fix:
    type: agent
    agent: { role: coder }
    prompt: "fix: {{ inputs.check.content }}"
    inputs: [{ name: check }]
  e: { type: end }
edges: [{ from: s, to: code }, { from: code, to: check }, { from: check, to: fix }, { from: fix, to: e }]
"#;

/// A made-up secret value, standing in for one a session of the run read (#336).
const SECRET: &str = "ghp_code-review-synthetic-secret-1176";

/// Sessions that can review when `able`, and then find `findings`.
fn reviewing(source: &str, findings: Option<&str>, able: bool) -> Lab {
    let findings = findings.map(str::to_owned);
    Lab::new(
        source,
        "per-run",
        &[SECRET],
        move |_, session| session.code_review = able,
        move |options, _| {
            let mut result = TurnResult::new(StopReason::EndTurn, 1);
            result.final_answer = findings.clone().filter(|_| options.review.is_some());
            result
        },
    )
}

async fn run(lab: &Lab) -> RunState {
    lab.engine.start_and_run("reviewed", json!({})).await
}

#[test]
fn runs_the_review_in_a_read_only_session_of_its_own_and_records_the_findings_the_next_step_reads() {
    local(async {
        let findings = "- [P1] the loop never ends (src/a.ts:3)";
        let lab = reviewing(REVIEWED, Some(findings), true);
        let state = run(&lab).await;
        assert_completed(&state);
        // The review got a session of its own, read-only; the writing steps' sessions are not.
        let opened = lab.opened.take();
        let read_only: Vec<bool> = opened.iter().map(|session| session.read_only).collect();
        assert_eq!(read_only, [false, true, false]);
        let prompts = lab.prompts.take();
        let review = prompts.iter().find(|prompt| prompt.review.is_some()).unwrap();
        assert_eq!(review.text, "");
        assert_eq!(review.review, Some(CodeReviewTarget::UncommittedChanges));
        assert_eq!(review.output_schema, None);
        for prompt in &prompts {
            assert_eq!(opened[prompt.session - 1].read_only, prompt.review.is_some());
        }
        let last = &prompts.last().unwrap().text;
        assert!(last.contains(&format!("fix: {findings}")), "{last}");
        assert_includes(
            &to_value(&lab.named(&state, "check").await[0]),
            json!({ "kind": "review", "mediaType": "text/markdown" }),
        );
    });
}

#[test]
fn asks_for_the_review_of_a_base_branch_and_of_a_commit() {
    let branch = CodeReviewTarget::BaseBranch {
        branch: "main".to_owned(),
    };
    let commit = CodeReviewTarget::Commit {
        sha: "1a2b3c4d".to_owned(),
        title: Some("Fix it".to_owned()),
    };
    local(async {
        for (review, target) in [
            ("{ target: base-branch, branch: main }", branch),
            ("{ target: commit, sha: 1a2b3c4d, title: Fix it }", commit),
        ] {
            let source = REVIEWED.replace("{ target: uncommitted-changes }", review);
            let lab = reviewing(&source, Some("No findings."), true);
            assert_completed(&run(&lab).await);
            let prompts = lab.prompts.take();
            let asked = prompts.iter().find_map(|prompt| prompt.review.clone());
            assert_eq!(asked, Some(target));
        }
    });
}

#[test]
fn stores_the_findings_redacted_so_no_secret_value_of_the_run_reaches_the_artifact() {
    local(async {
        let findings = format!("the token {SECRET} is committed in .env");
        let lab = reviewing(REVIEWED, Some(&findings), true);
        let state = run(&lab).await;
        assert_completed(&state);
        let body = lab.content(&lab.named(&state, "check").await[0]).await;
        assert!(body.contains("is committed in .env"), "{body}");
        assert!(!body.contains(SECRET), "{body}");
    });
}

#[test]
fn fails_the_step_on_a_review_with_no_findings_or_empty_ones_recording_nothing() {
    local(async {
        for findings in [None, Some("   ")] {
            let lab = reviewing(REVIEWED, findings, true);
            let state = run(&lab).await;
            assert_failed(&state, ErrorCode::ArtifactMissing, "without its findings");
            // The review was asked once; the next step never ran.
            let prompts = lab.prompts.take();
            let reviews = prompts.iter().filter(|prompt| prompt.review.is_some());
            assert_eq!(reviews.count(), 1);
            assert!(prompts.last().unwrap().review.is_some());
            assert_eq!(lab.named(&state, "check").await, []);
        }
    });
}

#[test]
fn refuses_the_step_before_any_review_when_the_session_cannot_run_one() {
    local(async {
        let lab = reviewing(REVIEWED, Some("x"), false);
        let state = run(&lab).await;
        let why = "only the codex-app-server driver can";
        assert_failed(&state, ErrorCode::NotSupported, why);
        assert!(lab.prompts.borrow().iter().all(|prompt| prompt.review.is_none()));
    });
}

fn one_step(review: &str, extra: &str) -> String {
    format!(
        "
id: bad
name: Bad
start: s
nodes:
  s: {{ type: start }}
  a: {{ type: agent, agent: {{ role: coder }}, review: {review}{extra} }}
  e: {{ type: end }}
edges: [{{ from: s, to: a }}, {{ from: a, to: e }}]
"
    )
}

#[test]
fn refuses_a_review_step_that_would_send_a_prompt_read_inputs_write_files_or_ask_for_a_shape() {
    let check = |extra: &str| errors(&one_step("{ target: uncommitted-changes }", extra));
    assert_eq!(check(""), Vec::<String>::new());
    for (extra, why) in [
        (
            r#", prompt: "x""#,
            "a code review step (review) sends no prompt: remove 'template' and 'prompt'",
        ),
        (
            ", inputs: [{ name: x }]",
            "a code review step (review) sends no prompt, so it takes no inputs",
        ),
        (
            ", produces: [{ kind: report, path: r.md }]",
            "a code review step (review) cannot write, so it has no deliverables (produces)",
        ),
        (
            ", output: { schema: { type: object } }",
            "a code review step (review) records its findings; it takes no typed result (output)",
        ),
        (
            ", completion: { mode: artifact-present }",
            "a code review step (review) needs completion.mode 'turn-end'",
        ),
    ] {
        let errors = check(extra);
        assert!(errors.iter().any(|error| error == why), "{extra}: {errors:?}");
    }
}

#[test]
fn rejects_a_malformed_review_target_when_the_workflow_is_read() {
    for review in [
        "{ target: base-branch, branch: --output=x }",
        "{ target: base-branch }",
        "{ target: commit, sha: HEAD }",
        "{ target: custom }",
    ] {
        assert!(parse_workflow(&one_step(review, ""), "workflow").is_err(), "{review}");
    }
    assert!(parse_workflow(&one_step("{ target: commit, sha: 1a2b3c4d }", ""), "workflow").is_ok());
}
