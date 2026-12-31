//! packages/core/test/feedback-triggers.test.ts: the records' schemas. Every rule a later slice relies
//! on is pinned by one row that breaks exactly that rule. `src/feedback_triggers/tests.rs` pins what
//! each hand-written rule says.

use orrery_js::json::to_value;
use orrery_model::features::{FEATURES, FeatureContext, FeatureStage, feature_enabled_in};
use orrery_model::*;
use orrery_schema::{Parse as _, Schema};
use serde_json::{Value, json};

const AT: &str = "2026-12-10T12:00:00Z";

fn sha(c: &str) -> String {
    c.repeat(40)
}

fn digest(c: &str) -> String {
    format!("sha256:{}", c.repeat(64))
}

fn lane() -> Value {
    json!({ "workspaceId": "ws_1", "repositoryId": 7001, "prNumber": 42 })
}

fn event() -> Value {
    json!({
        "v": 1, "eventId": "fev_1",
        "source": { "provider": "github", "bindingId": "fb_1", "repositoryId": 7001 },
        "subject": { "prNumber": 42, "prNodeId": "PR_kwDOAbc" },
        "kind": "review", "nativeId": 900001, "reviewState": "CHANGES_REQUESTED",
        "actor": { "id": 5001, "login": "reviewer", "type": "user" },
        "observedAt": AT, "observationSeq": 0, "headSha": sha("a"), "contentDigest": digest("b"),
        "payloadRef": "feedback/fev_1", "state": "accepted",
    })
}

fn batch() -> Value {
    json!({
        "v": 1, "batchId": digest("c"), "lane": lane(), "sequence": 1, "headSha": sha("a"),
        "bindingId": "fb_1", "bindingRevision": 1, "profileDigest": digest("d"), "ruleVersion": 1,
        "events": [
            { "eventId": "fev_1", "kind": "review", "nativeId": 900001, "contentDigest": digest("b") },
            { "eventId": "fev_2", "kind": "review_comment", "nativeId": 900002, "contentDigest": digest("e") },
        ],
        "sealedAt": AT,
    })
}

fn idle_lane() -> Value {
    json!({
        "v": 1, "key": lane(), "generation": 0, "fence": 0, "state": "idle", "lastSequence": 0,
        "pending": [], "rounds": 0, "quota": { "day": "2026-12-10", "batches": 0 }, "updatedAt": AT,
    })
}

fn binding() -> Value {
    json!({
        "v": 1, "bindingId": "fb_1", "revision": 1, "provider": "github", "repositoryId": 7001,
        "repositoryName": "cschadewitz/orrery", "workspaceId": "ws_1", "state": "enabled",
        "reviewers": [{ "id": 5001, "login": "reviewer" }], "tokenAccountId": 5002,
        "sourceSecret": "github-feedback-read", "publishSecret": "github-feedback-publish",
        "workflowId": "address-feedback", "agentId": "codex",
        "verify": [["pnpm", "run", "lint"], ["pnpm", "test"]],
        "profileDigest": digest("d"), "baseline": { "maxPrNumber": 41, "completedAt": AT },
    })
}

fn intent() -> Value {
    json!({
        "v": 1, "batchId": digest("c"), "lane": lane(), "idempotencyKey": "feedback:cccc",
        "principalId": "feedback-trigger:fb_1",
        "command": {
            "workflowId": "address-feedback", "expectedWorkflowRevision": "rev_1",
            "gitRef": "refs/heads/claude/fix-thing", "expectedGitRefObject": sha("a"),
            "vars": { "batchId": digest("c"), "repositoryId": 7001, "prNumber": 42 },
        },
        "createdAt": AT,
    })
}

fn push() -> Value {
    json!({
        "v": 1, "effectId": "eff_1", "batchId": digest("c"), "runId": "run_1", "lane": lane(), "createdAt": AT,
        "kind": "push", "ref": "refs/heads/claude/fix-thing", "expectedHead": sha("a"), "candidate": sha("f"),
    })
}

fn pushed() -> Value {
    json!({
        "v": 1, "effectId": "eff_1", "kind": "push", "outcome": "success", "at": AT, "remoteHead": sha("f"),
    })
}

/// `base` with the fields of `change`; a null takes the field away, as `undefined` does.
fn with(base: &Value, change: Value) -> Value {
    let mut value = base.clone();
    let fields = value.as_object_mut().unwrap();
    for (key, change) in change.as_object().unwrap() {
        match change {
            Value::Null => fields.shift_remove(key),
            _ => fields.insert(key.clone(), change.clone()),
        };
    }
    value
}

fn accepts(schema: &Schema, value: &Value) {
    if let Err(error) = schema.safe_parse(value) {
        panic!("refused {value}: {error}");
    }
}

/// Each row is `base` with one change, and what it breaks.
fn refuses<const N: usize>(schema: &Schema, base: &Value, rows: [(&str, Value); N]) {
    accepts(schema, base);
    for (what, change) in rows {
        assert!(!schema.accepts(&with(base, change)), "accepted {what}");
    }
}

#[test]
fn the_flag_is_experimental_off_by_default_on_only_by_an_owner_opt_in_with_a_warning() {
    let flag = FEATURES.iter().find(|flag| flag.name == "feedback-triggers").unwrap();
    assert_eq!((flag.stage, flag.issue), (FeatureStage::Experimental, 1852));
    let enabled = |variable: (&str, &str), opted_in: bool| {
        let read = |name: &str| (name == variable.0).then(|| variable.1.to_owned());
        let opt_ins = opted_in.then(|| ("feedback-triggers".to_owned(), true));
        let context = FeatureContext {
            env: Some(&read),
            opt_ins: Some(&opt_ins.into_iter().collect()),
        };
        feature_enabled_in("feedback-triggers", &context)
    };
    assert!(!enabled(("", ""), false));
    assert!(enabled(("ORRERY_EXPERIMENTAL", "feedback-triggers"), false));
    assert!(enabled(("", ""), true));
    // The incubating switch no longer reaches it, `all` included.
    assert!(!enabled(("ORRERY_INCUBATING", "feedback-triggers,all"), false));
    // What the owner accepts: unattended runs, pushes to their branches, and no certified guard.
    let warning = flag.warning.unwrap();
    assert!(warning.starts_with("Feedback triggers are experimental."));
    for said in [
        "with nobody watching",
        "push the result to that pull request's own branch",
        "never merges and never forces a push",
        "run code the agent just edited",
        "not certified guards",
    ] {
        assert!(warning.contains(said), "{said}");
    }
}

#[test]
fn accepts_only_exact_numeric_ids_and_full_lowercase_object_ids() {
    const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;
    assert!(GIT_HUB_NUMERIC_ID_SCHEMA.accepts(&json!(MAX_SAFE_INTEGER)));
    for bad in [
        json!(0),
        json!(-1),
        json!(1.5),
        json!(MAX_SAFE_INTEGER + 1),
        json!("7001"),
    ] {
        assert!(!GIT_HUB_NUMERIC_ID_SCHEMA.accepts(&bad), "{bad}");
    }
    assert!(GIT_OBJECT_ID_SCHEMA.accepts(&json!("b".repeat(64))));
    for bad in ["abc1234".to_owned(), "A".repeat(40), "a".repeat(41)] {
        assert!(!GIT_OBJECT_ID_SCHEMA.accepts(&json!(bad)), "{bad}");
    }
}

#[test]
fn takes_a_nested_branch_ref_and_no_other_ref() {
    for bad in [
        "refs/tags/v1",
        "main",
        "refs/heads/",
        "refs/heads/a..b",
        "refs/heads/a b",
        "refs/heads/x.lock",
        "refs/heads/a/.hidden",
        "refs/heads/a@{1}",
        "refs/heads/end.",
        "refs/heads/a:b",
    ] {
        assert!(!FEEDBACK_BRANCH_REF_SCHEMA.accepts(&json!(bad)), "{bad}");
    }
    accepts(
        &FEEDBACK_BRANCH_REF_SCHEMA,
        &json!("refs/heads/claude/feedback-triggers-s0a"),
    );
}

#[test]
fn reason_codes_are_unique_kebab_case_strings() {
    let mut unique = FEEDBACK_REASON_CODES.to_vec();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), FEEDBACK_REASON_CODES.len());
    let lower = |word: &str| !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_lowercase());
    for code in FEEDBACK_REASON_CODES {
        assert!(code.split('-').all(lower), "{code}");
        accepts(&FEEDBACK_REASON_CODE_SCHEMA, &json!(code));
    }
    assert!(!FEEDBACK_REASON_CODE_SCHEMA.accepts(&json!("something-else")));
}

#[test]
fn an_event_is_a_review_an_inline_comment_or_a_tombstone() {
    let event = event();
    assert_eq!(to_value(&FeedbackEvent::parse(&event).unwrap()), event);
    let inline = json!({ "kind": "review_comment", "reviewState": null, "reviewId": 900001, "nativeId": 900002 });
    accepts(&FEEDBACK_EVENT_SCHEMA, &with(&event, inline));
    let gone = json!({ "state": "tombstoned", "reason": "review-dismissed", "payloadRef": null });
    accepts(&FEEDBACK_EVENT_SCHEMA, &with(&event, gone));

    refuses(
        &FEEDBACK_EVENT_SCHEMA,
        &event,
        [
            ("another version", json!({ "v": 2 })),
            ("an unknown field", json!({ "body": "please fix" })),
            (
                "a login instead of an id",
                json!({ "actor": { "id": "reviewer", "login": "x", "type": "user" } }),
            ),
            ("an abbreviated head", json!({ "headSha": "abc1234" })),
            ("a bare digest", json!({ "contentDigest": "b".repeat(64) })),
            ("a review without its state", json!({ "reviewState": null })),
            ("an inline comment's review on a review", json!({ "reviewId": 1 })),
            ("an accepted event without its payload", json!({ "payloadRef": null })),
            ("an accepted event with a reason", json!({ "reason": "baseline" })),
            ("a suppressed event without a reason", json!({ "state": "suppressed" })),
            (
                "an unknown provider",
                json!({ "source": { "provider": "gitlab", "bindingId": "fb_1", "repositoryId": 7001 } }),
            ),
            (
                "a timestamp without a zone",
                json!({ "observedAt": "2026-12-10T12:00:00" }),
            ),
            (
                "an inline comment that names no review",
                json!({ "kind": "review_comment", "reviewState": null }),
            ),
        ],
    );
}

#[test]
fn a_batch_is_accepted_as_sealed() {
    let batch = batch();
    assert_eq!(to_value(&FeedbackBatch::parse(&batch).unwrap()), batch);
    let (review, comment) = (&batch["events"][0], &batch["events"][1]);
    refuses(
        &FEEDBACK_BATCH_SCHEMA,
        &batch,
        [
            ("no events", json!({ "events": [] })),
            (
                "one event twice",
                json!({ "events": [review, with(review, json!({ "eventId": "fev_3" }))] }),
            ),
            (
                "one observation twice",
                json!({ "events": [review, with(comment, json!({ "eventId": "fev_1" }))] }),
            ),
            ("sequence 0", json!({ "sequence": 0 })),
            ("a batch id that is not a digest", json!({ "batchId": "batch-1" })),
            ("an extra field", json!({ "prompt": "do this" })),
        ],
    );
}

#[test]
fn a_lane_is_idle_accumulating_running_or_held() {
    let idle = idle_lane();
    let times =
        |state: &str| json!({ "state": state, "pending": ["fev_1"], "pendingFirstAt": AT, "pendingLastAt": AT });
    let running = with(
        &idle,
        json!({ "state": "running", "activeBatchId": digest("c"), "lastSequence": 1 }),
    );
    // Events may arrive while a batch runs, with their times.
    let later = "2026-12-10T12:05:00Z";
    for lane in [
        with(&idle, times("accumulating")),
        running.clone(),
        with(&idle, json!({ "state": "held", "reason": "round-limit" })),
        with(
            &running,
            json!({ "state": "uncertain", "reason": "admission-uncertain" }),
        ),
        with(
            &running,
            json!({ "pending": ["fev_9"], "pendingFirstAt": AT, "pendingLastAt": later }),
        ),
        with(&idle, json!({ "quota": { "day": "2028-02-29", "batches": 0 } })),
    ] {
        accepts(&FEEDBACK_LANE_SCHEMA, &lane);
    }

    refuses(
        &FEEDBACK_LANE_SCHEMA,
        &idle,
        [
            ("a running lane without its batch", json!({ "state": "running" })),
            ("an idle lane with a batch", json!({ "activeBatchId": digest("c") })),
            ("a held lane without a reason", json!({ "state": "held" })),
            (
                "an uncertain lane without a reason",
                json!({ "state": "uncertain", "activeBatchId": digest("c") }),
            ),
            (
                "an uncertain lane without its batch",
                json!({ "state": "uncertain", "reason": "admission-uncertain" }),
            ),
            ("an idle lane with events pending", times("idle")),
            ("nothing pending with a first time", json!({ "pendingFirstAt": AT })),
            ("nothing pending with a last time", json!({ "pendingLastAt": AT })),
            (
                "pending events with only a first time",
                json!({ "state": "accumulating", "pending": ["fev_1"], "pendingFirstAt": AT }),
            ),
            (
                "a last pending time before the first",
                json!({
                    "state": "accumulating", "pending": ["fev_1", "fev_2"],
                    "pendingFirstAt": AT, "pendingLastAt": "2026-12-10T11:59:59Z",
                }),
            ),
            (
                "a quota day that does not exist",
                json!({ "quota": { "day": "2026-99-99", "batches": 0 } }),
            ),
            (
                "a quota day past the month's end",
                json!({ "quota": { "day": "2026-02-30", "batches": 0 } }),
            ),
            ("an idle lane with a reason", json!({ "reason": "round-limit" })),
            (
                "an accumulating lane with nothing pending",
                json!({ "state": "accumulating" }),
            ),
            ("pending events without their times", json!({ "pending": ["fev_1"] })),
            (
                "one event pending twice",
                json!({ "pending": ["fev_1", "fev_1"], "pendingFirstAt": AT, "pendingLastAt": AT }),
            ),
            ("a negative generation", json!({ "generation": -1 })),
            (
                "a quota day that is not a date",
                json!({ "quota": { "day": "today", "batches": 0 } }),
            ),
        ],
    );
}

#[test]
fn a_binding_has_the_agreed_limits_and_protected_branches() {
    let parsed = FeedbackBinding::parse(&binding()).unwrap();
    let agreed = json!({ "runsPerPr": 1, "runsPerRepository": 2, "batchesPerPrPerDay": 6, "rounds": 3 });
    assert_eq!(to_value(&parsed.limits), agreed);
    let defaults = [
        FEEDBACK_LIMIT_DEFAULTS.runs_per_pr,
        FEEDBACK_LIMIT_DEFAULTS.runs_per_repository,
        FEEDBACK_LIMIT_DEFAULTS.batches_per_pr_per_day,
        FEEDBACK_LIMIT_DEFAULTS.rounds,
    ];
    assert_eq!(defaults, [1, 2, 6, 3]);
    assert_eq!(parsed.protected_branches, ["main", "release/*"]);
    assert!(parsed.protected_paths.is_empty());

    let changed = json!({
        "prepare": ["pnpm", "install", "--frozen-lockfile", "--offline"], "limits": { "runsPerRepository": 1 },
    });
    let parsed = FeedbackBinding::parse(&with(&binding(), changed)).unwrap();
    assert_eq!((parsed.limits.runs_per_repository, parsed.limits.rounds), (1, 3));
    assert_eq!(parsed.prepare.map(|argv| argv.len()), Some(4));
}

#[test]
fn a_binding_may_stop_during_enrollment_before_any_baseline() {
    let enrolling = with(&binding(), json!({ "state": "enrolling", "baseline": null }));
    accepts(&FEEDBACK_BINDING_SCHEMA, &enrolling);
    for reason in ["baseline-incomplete", "source-secret-unavailable", "profile-changed"] {
        let suspended = json!({ "state": "suspended", "reason": reason });
        accepts(&FEEDBACK_BINDING_SCHEMA, &with(&enrolling, suspended));
    }
    accepts(
        &FEEDBACK_BINDING_SCHEMA,
        &with(&enrolling, json!({ "state": "disabled" })),
    );
}

#[test]
fn refuses_a_binding_that_breaks_one_rule() {
    refuses(
        &FEEDBACK_BINDING_SCHEMA,
        &binding(),
        [
            (
                "more than one run per pull request",
                json!({ "limits": { "runsPerPr": 2 } }),
            ),
            ("a zero limit", json!({ "limits": { "rounds": 0 } })),
            ("no reviewers", json!({ "reviewers": [] })),
            (
                "a reviewer twice",
                json!({ "reviewers": [{ "id": 5001, "login": "a" }, { "id": 5001, "login": "b" }] }),
            ),
            (
                "a reviewer by login only",
                json!({ "reviewers": [{ "login": "reviewer" }] }),
            ),
            ("an enabled binding without a baseline", json!({ "baseline": null })),
            ("a suspended binding without a reason", json!({ "state": "suspended" })),
            (
                "an enabled binding with a reason",
                json!({ "reason": "profile-changed" }),
            ),
            (
                "an enrolling binding with a reason",
                json!({ "state": "enrolling", "baseline": null, "reason": "baseline-incomplete" }),
            ),
            (
                "one secret to read and publish",
                json!({ "publishSecret": "github-feedback-read" }),
            ),
            ("no verify command", json!({ "verify": [] })),
            ("an empty argv", json!({ "verify": [[]] })),
            ("an unnamed command", json!({ "verify": [["", "test"]] })),
            ("a shell string instead of an argv", json!({ "verify": ["pnpm test"] })),
            ("a NUL in an argument", json!({ "prepare": ["pnpm", "a\0b"] })),
            (
                "a repository id as a name",
                json!({ "repositoryId": "cschadewitz/orrery" }),
            ),
        ],
    );
}

#[test]
fn a_dispatch_intent_names_its_own_batch_and_pull_request() {
    let intent = intent();
    let receipt = json!({ "receipt": { "operationId": "op_1", "admissionId": "adm_1", "runId": "run_1" } });
    accepts(&FEEDBACK_DISPATCH_INTENT_SCHEMA, &with(&intent, receipt));

    let command = |change| json!({ "command": with(&intent["command"], change) });
    let vars = |change| command(json!({ "vars": with(&intent["command"]["vars"], change) }));
    refuses(
        &FEEDBACK_DISPATCH_INTENT_SCHEMA,
        &intent,
        [
            ("text in the launch vars", vars(json!({ "note": "please fix" }))),
            ("a tag as the ref", command(json!({ "gitRef": "refs/tags/v1" }))),
            (
                "an abbreviated expected object",
                command(json!({ "expectedGitRefObject": "abc1234" })),
            ),
            ("no expected object", command(json!({ "expectedGitRefObject": null }))),
            ("another batch", vars(json!({ "batchId": digest("9") }))),
            ("another repository", vars(json!({ "repositoryId": 7002 }))),
            ("another pull request", vars(json!({ "prNumber": 43 }))),
        ],
    );
}

#[test]
fn an_effect_is_a_push_or_a_comment() {
    let push = push();
    let comment = json!({
        "ref": null, "expectedHead": null, "candidate": null, "kind": "comment", "bodyDigest": digest("9"),
    });
    accepts(&FEEDBACK_EFFECT_INTENT_SCHEMA, &with(&push, comment));
    refuses(
        &FEEDBACK_EFFECT_INTENT_SCHEMA,
        &push,
        [
            ("an unknown kind", json!({ "kind": "merge" })),
            ("a push to a tag", json!({ "ref": "refs/tags/v1" })),
            ("a push without its lease", json!({ "expectedHead": null })),
            ("a push with a comment body", json!({ "bodyDigest": digest("9") })),
            ("a force flag", json!({ "force": true })),
            ("a push that does not move the ref", json!({ "candidate": sha("a") })),
        ],
    );
}

#[test]
fn an_outcome_records_what_it_must() {
    let pushed = pushed();
    let posted = json!({
        "v": 1, "effectId": "eff_2", "kind": "comment", "outcome": "success", "at": AT, "commentId": 77,
    });
    accepts(&FEEDBACK_EFFECT_OUTCOME_SCHEMA, &posted);
    for (outcome, reason) in [
        ("failed", "head-moved"),
        ("uncertain", "effect-uncertain"),
        ("held", "protected-path"),
    ] {
        let change = json!({ "outcome": outcome, "reason": reason, "remoteHead": null });
        accepts(&FEEDBACK_EFFECT_OUTCOME_SCHEMA, &with(&pushed, change));
    }
    refuses(
        &FEEDBACK_EFFECT_OUTCOME_SCHEMA,
        &pushed,
        [
            ("a success with no remote head", json!({ "remoteHead": null })),
            ("a success with a reason", json!({ "reason": "head-moved" })),
            ("an uncertain outcome with no reason", json!({ "outcome": "uncertain" })),
            ("an outcome outside the four", json!({ "outcome": "succeeded" })),
        ],
    );
    refuses(
        &FEEDBACK_EFFECT_OUTCOME_SCHEMA,
        &posted,
        [("a comment success with no id", json!({ "commentId": null }))],
    );
}
