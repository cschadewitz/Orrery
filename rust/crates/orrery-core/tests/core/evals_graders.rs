//! The built-in graders (#2467): each with a pass, a fail and a cannot-tell, bounded patterns, and safe
//! reasons. Port of packages/core/test/evals-graders-2467.test.ts.
//!
//! Left out: an artifact whose data throws when it is read, for nothing here can.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use orrery_core::evals::{
    EVAL_PATTERN_LIMITS, EVAL_PATTERNS_ARGUMENT, EvalArtifact, EvalCheckOptions, EvalPatternLimits, EvalPatternProgram,
    GradableTrial, find_eval_artifact, grade_with_built_in_checks,
};
use orrery_js::json::{self, to_value};
use orrery_js::string;
use orrery_model::{EVAL_GRADE_SCHEMA, EVAL_GRADER_SCHEMA, EvalCase, EvalGrade, EvalGrader, EvalUsage, RunState};
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const AT: &str = "2026-12-25T00:00:00.000Z";

/// `fields` change the artifact, or its body under `content`; `null` there is one that cannot be read.
fn artifact(name: &str, fields: Value) -> EvalArtifact {
    let mut whole = json!({
        "id": format!("art_{name}_{}", fields["version"].as_i64().unwrap_or(1)),
        "kind": "review",
        "name": name,
        "mediaType": "text/markdown",
        "contentHash": "x",
        "size": 1,
        "version": 1,
        "producedBy": { "runId": "run_1", "stepRunId": "step_1", "nodeId": "review" },
        "parents": [],
        "data": {},
        "createdAt": AT,
        "content": "",
    });
    let whole = whole.as_object_mut().expect("an object");
    whole.extend(fields.as_object().expect("an object").clone());
    let content = whole.remove("content").expect("a body");
    EvalArtifact {
        artifact: json::from_value(Value::Object(whole.clone())).expect("an artifact"),
        content: content.as_str().map(str::to_owned),
    }
}

fn review() -> EvalArtifact {
    artifact(
        "review",
        json!({
            "content": "Line 3: a NULL dereference.\nPlease fix.",
            "data": {
                "verdict": "changes-requested",
                "score": 7,
                "words": "12",
                "nested": { "risk": "high" },
                "a.b": "exact",
                "none": null,
                "list": [1],
            },
        }),
    )
}

fn state() -> RunState {
    json::from_value(json!({
        "run": {
            "id": "run_1",
            "workflowId": "quick-review",
            "workflowVersion": "1",
            "status": "completed",
            "outcome": "success",
            "workspace": { "hostId": "local", "cwd": "/w" },
            "vars": { "diff": "d" },
            "createdAt": AT,
        },
        "steps": {
            "step_1": {
                "id": "step_1",
                "runId": "run_1",
                "nodeId": "review",
                "nodeType": "agent",
                "attempt": 1,
                "inputArtifactIds": [],
                "childRunIds": [],
                "children": [],
                "parked": false,
                "dispatched": true,
                "skippedBranches": [],
                "scheduledAt": AT,
                "status": "completed",
            },
        },
        "stepOrder": ["step_1"],
        "artifacts": {},
        "humanInputs": {},
        "lastSeq": 1,
    }))
    .expect("a state")
}

fn usage(more: Value) -> EvalUsage {
    let mut whole = json!({ "turns": 3, "costs": [{ "currency": "USD", "amount": 0.5 }], "costComplete": true });
    let whole = whole.as_object_mut().expect("an object");
    whole.extend(more.as_object().expect("an object").clone());
    json::from_value(Value::Object(whole.clone())).expect("a usage")
}

/// A trial and what grades it. `Default` is the run that went well.
#[derive(Clone)]
struct Trial {
    outcome: Option<&'static str>,
    artifacts: Vec<EvalArtifact>,
    duration_ms: Option<i64>,
    usage: Option<EvalUsage>,
    redact: Rc<dyn Fn(&str) -> String>,
    patterns: EvalPatternLimits,
}

impl Default for Trial {
    fn default() -> Self {
        Trial {
            outcome: Some("success"),
            artifacts: vec![review()],
            duration_ms: Some(1_000),
            usage: Some(usage(json!({}))),
            redact: Rc::new(str::to_owned),
            patterns: EVAL_PATTERN_LIMITS,
        }
    }
}

fn grader(mut fields: Value) -> EvalGrader {
    if fields.get("id").is_none() {
        fields["id"] = json!("g");
    }
    let parsed = EVAL_GRADER_SCHEMA.parse(&fields).expect("a grader");
    json::from_value(parsed).expect("a grader")
}

impl Trial {
    async fn grades(&self, graders: &[Value]) -> Vec<EvalGrade> {
        let case: EvalCase = json::from_value(json!({
            "id": "one",
            "vars": { "diff": "d" },
            "expected": { "verdict": "changes-requested" },
            "graders": [],
            "answers": {},
        }))
        .expect("a case");
        let state = state();
        let trial = GradableTrial {
            case: &case,
            state: &state,
            outcome: self.outcome.map(|outcome| outcome.parse().expect("an outcome")),
            artifacts: &self.artifacts,
            duration_ms: self.duration_ms,
            usage: self.usage.as_ref(),
            redact: &*self.redact,
        };
        let options = EvalCheckOptions {
            program: Some(EvalPatternProgram {
                file: env!("CARGO_BIN_EXE_orrery-eval-patterns").to_owned(),
                args: vec![EVAL_PATTERNS_ARGUMENT.to_owned()],
            }),
            patterns: self.patterns,
        };
        let graders: Vec<EvalGrader> = graders.iter().cloned().map(grader).collect();
        let grades = grade_with_built_in_checks(&graders, &trial, &options).await;
        for grade in &grades {
            EVAL_GRADE_SCHEMA.parse(&to_value(grade)).expect("a grade");
        }
        grades
    }

    async fn grade(&self, grader: &Value) -> EvalGrade {
        self.grades(std::slice::from_ref(grader)).await.remove(0)
    }

    async fn verdict(&self, grader: &Value) -> String {
        self.grade(grader).await.verdict.to_string()
    }

    async fn says(&self, grader: &Value) -> (String, String) {
        let grade = self.grade(grader).await;
        (grade.verdict.to_string(), grade.reason)
    }
}

fn verdicts(grades: &[EvalGrade]) -> Vec<&str> {
    grades.iter().map(|grade| grade.verdict.as_str()).collect()
}

fn said(verdict: &str, reason: &str) -> (String, String) {
    (verdict.to_owned(), reason.to_owned())
}

fn with(mut fields: Value, more: &Value) -> Value {
    for (key, value) in more.as_object().expect("an object") {
        fields[key] = value.clone();
    }
    fields
}

fn unreadable() -> Trial {
    let mut artifact = review();
    artifact.content = None;
    Trial {
        artifacts: vec![artifact],
        ..Trial::default()
    }
}

fn holding(content: impl Into<String>) -> Trial {
    let artifact = artifact("review", json!({ "content": content.into() }));
    Trial {
        artifacts: vec![artifact],
        ..Trial::default()
    }
}

#[test]
fn outcome_passes_on_the_one_it_expects_and_cannot_tell_without_one() {
    local(async {
        let outcome = json!({ "type": "outcome" });
        let went_well = Trial::default().says(&outcome).await;
        assert_eq!(went_well, said("pass", "the run ended in success"));
        let failed = Trial {
            outcome: Some("failure"),
            ..Trial::default()
        };
        let reason = "the run ended in failure, not success";
        assert_eq!(failed.says(&outcome).await, said("fail", reason));
        let expects_it = json!({ "type": "outcome", "expect": "failure" });
        assert_eq!(failed.verdict(&expects_it).await, "pass");
        let unknown = Trial {
            outcome: None,
            ..Trial::default()
        };
        assert_eq!(unknown.verdict(&outcome).await, "ungraded");
    });
}

fn field(name: &str, more: &Value) -> Value {
    with(json!({ "type": "field", "artifact": "review", "field": name }), more)
}

#[test]
fn field_compares_as_a_decision_does() {
    local(async {
        for (name, more, expected) in [
            ("verdict", json!({ "equals": "changes-requested" }), "pass"),
            ("verdict", json!({ "equals": "approve" }), "fail"),
            ("nested.risk", json!({ "equals": "high" }), "pass"),
            ("a.b", json!({ "equals": "exact" }), "pass"),
            ("score", json!({ "equals": "7" }), "pass"),
            ("none", json!({ "equals": null }), "pass"),
            ("none", json!({ "equals": "null" }), "fail"),
            ("list", json!({ "equals": "1" }), "fail"),
            ("verdict", json!({ "oneOf": ["approve", "changes-requested"] }), "pass"),
            ("verdict", json!({ "oneOf": ["approve", "reject"] }), "fail"),
            ("score", json!({ "min": 7, "max": 7 }), "pass"),
            ("score", json!({ "min": 8 }), "fail"),
            ("score", json!({ "max": 6 }), "fail"),
            ("words", json!({ "min": 10 }), "pass"),
            ("verdict", json!({ "min": 0 }), "fail"),
            ("list", json!({ "min": 0 }), "fail"),
            ("none", json!({ "min": 0 }), "fail"),
        ] {
            let verdict = Trial::default().verdict(&field(name, &more)).await;
            assert_eq!(verdict, expected, "{name} {more}");
        }
    });
}

#[test]
fn field_says_what_it_found_and_never_passes_on_what_is_not_there() {
    local(async {
        let approve = field("verdict", &json!({ "equals": "approve" }));
        let reason = "verdict is \"changes-requested\", not \"approve\"";
        assert_eq!(Trial::default().says(&approve).await, said("fail", reason));
        let absent = field("absent", &json!({ "equals": null }));
        let reason = "\"review\" has no field \"absent\"";
        assert_eq!(Trial::default().says(&absent).await, said("fail", reason));
        let nothing_made = Trial {
            artifacts: Vec::new(),
            ..Trial::default()
        };
        let reason = "the run made no artifact called \"review\"";
        assert_eq!(nothing_made.says(&approve).await, said("fail", reason));
    });
}

#[test]
fn text_holds_every_condition() {
    local(async {
        let text = |more: &Value| with(json!({ "type": "text", "artifact": "review" }), more);
        for (more, expected) in [
            (json!({ "contains": "dereference" }), "pass"),
            (json!({ "contains": "null" }), "fail"),
            (json!({ "contains": "null", "ignoreCase": true }), "pass"),
            (json!({ "contains": ["Line 3", "missing"] }), "fail"),
            (json!({ "notContains": "looks good" }), "pass"),
            (json!({ "notContains": ["looks good", "Please"] }), "fail"),
            (json!({ "matches": "Line \\d+:" }), "pass"),
            (json!({ "matches": "^Please" }), "fail"),
            (json!({ "matches": "null d", "ignoreCase": true }), "pass"),
            (
                json!({ "contains": "Line", "notContains": "ok", "matches": "fix\\.$" }),
                "pass",
            ),
            (json!({ "contains": "Line", "matches": "nope" }), "fail"),
            (json!({ "matches": "(" }), "ungraded"),
            (json!({ "contains": "missing", "matches": "(" }), "fail"),
        ] {
            assert_eq!(Trial::default().verdict(&text(&more)).await, expected, "{more}");
        }
        // Even for text that should be absent.
        let without = text(&json!({ "notContains": "x" }));
        let nothing_made = Trial {
            artifacts: Vec::new(),
            ..Trial::default()
        };
        assert_eq!(nothing_made.verdict(&without).await, "fail");
        assert_eq!(unreadable().verdict(&without).await, "ungraded");
    });
}

#[test]
fn a_slow_pattern_is_stopped_and_does_not_spoil_the_next_grader() {
    local(async {
        const SLOW: &str = "^(a+)+$";
        let ticks = Rc::new(Cell::new(0));
        let ticking = tokio::task::spawn_local({
            let ticks = ticks.clone();
            async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    ticks.set(ticks.get() + 1);
                }
            }
        });
        let trial = Trial {
            patterns: EvalPatternLimits {
                timeout_ms: 300,
                ..EVAL_PATTERN_LIMITS
            },
            ..holding(format!("{}!", "a".repeat(200_000)))
        };
        let slow_expression = format!("artifacts.review.content matches '{SLOW}'");
        let grades = trial
            .grades(&[
                json!({ "id": "slow", "type": "text", "artifact": "review", "matches": SLOW }),
                json!({ "id": "slow-expression", "type": "expression", "when": slow_expression }),
                json!({ "id": "quick", "type": "text", "artifact": "review", "matches": "!$" }),
            ])
            .await;
        ticking.abort();
        assert_eq!(verdicts(&grades), ["ungraded", "ungraded", "pass"]);
        assert_eq!(grades[0].reason, "matching patterns took too long");
        assert!(ticks.get() > 5);
    });
}

fn times(n: usize) -> Value {
    let when = vec!["artifacts.review.content matches 'x$'"; n].join("&&");
    json!({ "type": "expression", "when": when })
}

fn xs(length: usize, patterns: EvalPatternLimits) -> Trial {
    Trial {
        patterns,
        ..holding("x".repeat(length))
    }
}

#[test]
fn many_ordinary_patterns_share_one_allowance_of_each_kind() {
    local(async {
        let tests = |tests| EvalPatternLimits {
            tests,
            ..EVAL_PATTERN_LIMITS
        };
        assert_eq!(xs(10, tests(20)).verdict(&times(20)).await, "pass");
        let reason = "it needs more pattern matching than one check may do";
        assert_eq!(xs(10, tests(20)).says(&times(21)).await, said("ungraded", reason));

        let chars = EvalPatternLimits {
            chars: 10_100,
            ..EVAL_PATTERN_LIMITS
        };
        assert_eq!(xs(1_000, chars).verdict(&times(10)).await, "pass");
        assert_eq!(xs(1_000, chars).verdict(&times(11)).await, "ungraded");

        // Though none is slow.
        let time = EvalPatternLimits {
            total_ms: 100,
            chars: usize::MAX,
            ..EVAL_PATTERN_LIMITS
        };
        let when = vec!["artifacts.review.content matches 'y'"; 80].join("||");
        let many = json!({ "type": "expression", "when": when });
        let reason = "matching patterns took too long";
        assert_eq!(xs(5_000_000, time).says(&many).await, said("ungraded", reason));

        // And the next grader has its own.
        let two = [
            with(times(3), &json!({ "id": "g0" })),
            with(times(2), &json!({ "id": "g1" })),
        ];
        assert_eq!(verdicts(&xs(10, tests(2)).grades(&two).await), ["ungraded", "pass"]);
    });
}

fn when(source: &str) -> Value {
    json!({ "type": "expression", "when": source })
}

#[test]
fn expression_passes_only_on_what_it_could_read() {
    local(async {
        for (source, expected) in [
            ("artifacts.review.data.verdict == case.expected.verdict", "pass"),
            ("artifacts.review.data.verdict == 'approve'", "fail"),
            (
                "artifactsByKind.review.data.score > 5 && steps.review.status == 'completed'",
                "pass",
            ),
            (
                "run.outcome == 'success' && vars.diff == case.vars.diff && case.id == 'one'",
                "pass",
            ),
            (
                "artifacts.review.content matches 'NULL' && !(artifacts.review.content matches 'approve')",
                "pass",
            ),
            ("artifacts.review.content matches '('", "ungraded"),
            ("nothing(", "ungraded"),
            ("nothing(1)", "ungraded"),
            ("len(range(1000000000)) > 0", "ungraded"),
            // An artifact the run did not make: a pass has to say that it knew.
            ("artifacts.report.data.verdict != 'bad'", "ungraded"),
            ("artifactsByKind.report.data.verdict != 'bad'", "ungraded"),
            ("artifacts.report.data.verdict == 'good'", "fail"),
            ("!exists(artifacts.report)", "pass"),
            ("!exists(artifacts['report'].data.verdict)", "pass"),
            ("!('report' in artifacts)", "pass"),
            ("exists(artifacts.report) ? artifacts.report.data.ok : true", "pass"),
            ("default(artifacts.report.data.verdict, 'none') == 'none'", "pass"),
            ("artifacts.review.data.score == 7 || artifacts.report.data.ok", "pass"),
            // Only a check that ran counts, and only for the artifact it was about.
            (
                "(true || exists(artifacts.report)) && artifacts.report.data.verdict != 'bad'",
                "ungraded",
            ),
            (
                "(true || 'report' in artifacts) && artifacts.report.data.verdict != 'bad'",
                "ungraded",
            ),
            (
                "!exists(artifacts.other) && artifacts.report.data.verdict != 'bad'",
                "ungraded",
            ),
            (
                "!exists(artifacts.report) && artifacts.report.data.verdict != 'bad'",
                "pass",
            ),
            // The answers to patterns are kept in the order they were asked for.
            (
                "artifacts.review.content matches 'nope' || artifacts.review.content matches 'NULL'",
                "pass",
            ),
            (
                "artifacts.review.content matches 'NULL' && artifacts.review.content matches 'nope'",
                "fail",
            ),
        ] {
            assert_eq!(Trial::default().verdict(&when(source)).await, expected, "{source}");
        }
        // It cannot tell when it reads a body that cannot be read, and only then.
        let reads_it = when("artifacts.review.content != 'x'");
        assert_eq!(unreadable().verdict(&reads_it).await, "ungraded");
        let does_not = when("artifacts.review.data.score == 7");
        assert_eq!(unreadable().verdict(&does_not).await, "pass");
    });
}

#[test]
fn usage_is_a_pass_only_when_all_of_it_was_reported() {
    local(async {
        let some = |more| Some(usage(more));
        let known = || some(json!({}));
        for (more, usage, expected) in [
            (json!({ "maxTurns": 3 }), known(), "pass"),
            (json!({ "maxTurns": 2 }), known(), "fail"),
            (json!({ "maxTurns": 3 }), None, "ungraded"),
            (json!({ "maxDurationMs": 1_000 }), known(), "pass"),
            (json!({ "maxDurationMs": 999 }), known(), "fail"),
            (json!({ "maxCostUsd": 0.5 }), known(), "pass"),
            (json!({ "maxCostUsd": 0.4 }), known(), "fail"),
            (json!({ "maxCostUsd": 1 }), None, "ungraded"),
            (
                json!({ "maxCostUsd": 1 }),
                some(json!({ "costComplete": false })),
                "ungraded",
            ),
            (
                json!({ "maxCostUsd": 0.4 }),
                some(json!({ "costComplete": false })),
                "fail",
            ),
            (json!({ "maxCostUsd": 1 }), some(json!({ "costs": [] })), "ungraded"),
            (
                json!({ "maxCostUsd": 1 }),
                some(json!({ "costs": [], "turns": 0 })),
                "pass",
            ),
            (
                json!({ "maxCostUsd": 1 }),
                some(json!({ "costs": [{ "currency": "EUR", "amount": 0.1 }] })),
                "ungraded",
            ),
            (
                json!({ "maxTurns": 2, "maxCostUsd": 1 }),
                some(json!({ "costComplete": false })),
                "fail",
            ),
            (
                json!({ "maxTurns": 3, "maxCostUsd": 1 }),
                some(json!({ "costComplete": false })),
                "ungraded",
            ),
        ] {
            let grader = with(json!({ "type": "usage" }), &more);
            let trial = Trial {
                usage: usage.clone(),
                ..Trial::default()
            };
            assert_eq!(trial.verdict(&grader).await, expected, "{more} with {usage:?}");
        }
        let untimed = Trial {
            duration_ms: None,
            ..Trial::default()
        };
        let limit = json!({ "type": "usage", "maxDurationMs": 999 });
        assert_eq!(untimed.verdict(&limit).await, "ungraded");
    });
}

const SECRET: &str = "hunter2-hunter2";

fn holding_secret(value: &str) -> Trial {
    Trial {
        artifacts: vec![artifact("review", json!({ "content": value, "data": { "v": value } }))],
        redact: Rc::new(|text| text.replace(SECRET, "[REDACTED]")),
        ..Trial::default()
    }
}

#[test]
fn a_reason_never_holds_a_protected_value_whole_or_cut() {
    local(async {
        // Long enough before it that a cut made first would keep half of the value and hide it from redaction.
        for lead in [String::new(), "x".repeat(70), "x".repeat(490)] {
            let whole = format!("{lead}{SECRET}");
            let trial = holding_secret(&whole);
            for grader in [
                field("v", &json!({ "equals": "other" })),
                field("v", &json!({ "oneOf": [whole] })),
                field("v", &json!({ "min": 1 })),
                json!({ "type": "text", "artifact": "review", "contains": whole }),
                json!({ "type": "text", "artifact": "review", "notContains": whole }),
                when(&format!("artifacts.review.data.v == '{whole}'")),
                when(&format!("artifacts.review.data.v matches '({whole}'")),
            ] {
                let reason = trial.grade(&grader).await.reason;
                assert!(!reason.contains("hunter2"), "{reason}");
            }
        }
    });
}

#[test]
fn a_reason_is_one_bounded_line_whatever_was_written() {
    local(async {
        let one_of: Vec<String> = (0..50).map(|i| format!("{i}😀").repeat(60)).collect();
        let grader = field("v", &json!({ "oneOf": one_of }));
        let trial = holding_secret("a\nb\u{0}\u{1b}[31m\u{2028}");
        let reason = trial.grade(&grader).await.reason;
        assert!(!reason.contains(char::is_control));
        assert!(string::len(&reason) <= 500);
        assert!(string::is_well_formed(&reason));
    });
}

#[test]
fn a_redactor_that_fails_has_the_check_say_nothing() {
    local(async {
        let trial = Trial {
            redact: Rc::new(|_| panic!("{SECRET}")),
            ..Trial::default()
        };
        let outcome = trial.says(&json!({ "type": "outcome" })).await;
        assert_eq!(outcome, said("ungraded", "the check itself failed"));
    });
}

#[test]
fn which_artifact_is_the_newest_of_that_name_then_the_latest_of_that_kind() {
    let later = "2026-12-25T01:00:00.000Z";
    let all = [
        artifact("spec", json!({ "version": 2, "kind": "spec" })),
        artifact("spec", json!({ "version": 1, "kind": "spec", "createdAt": later })),
        artifact("first", json!({ "kind": "notes" })),
        artifact("second", json!({ "kind": "notes", "createdAt": later })),
        artifact("notes-old", json!({ "kind": "first" })),
    ];
    let find = |name| find_eval_artifact(&all, name).map(|found| &found.artifact);
    assert_eq!(find("spec").map(|a| a.version), Some(2));
    assert_eq!(find("notes").map(|a| a.name.as_str()), Some("second"));
    assert_eq!(find("first").map(|a| a.kind.as_str()), Some("notes"));
    assert_eq!(find("absent"), None);
}

#[test]
fn grades_in_order_and_leaves_a_judge_to_the_judge() {
    local(async {
        let judge = json!({
            "id": "j",
            "type": "judge",
            "agent": { "role": "judge" },
            "rubric": "good",
            "artifacts": ["review"],
        });
        let graders = [
            json!({ "id": "a", "type": "outcome" }),
            judge,
            json!({ "id": "b", "type": "text", "artifact": "review", "contains": "Line" }),
        ];
        let grades = Trial::default().grades(&graders).await;
        let ids: Vec<&str> = grades.iter().map(|grade| grade.grader_id.as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
    });
}
