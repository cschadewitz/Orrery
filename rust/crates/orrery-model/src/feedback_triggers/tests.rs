//! packages/core/test/feedback-triggers.test.ts and feedback-triggers-config-1852.test.ts: the rows
//! that a rule of this module refuses. Every rule a later slice relies on is pinned by one row that
//! breaks exactly that rule.

use serde_json::json;

use super::*;

type Refine = fn(&Value, &mut RefineCtx);

/// `path: message` of each issue `refine` adds.
fn issues(refine: Refine, value: &Value) -> Vec<String> {
    let mut ctx = RefineCtx::default();
    refine(value, &mut ctx);
    ctx.found()
        .into_iter()
        .map(|(path, message)| {
            let path: Vec<String> = path.iter().map(ToString::to_string).collect();
            format!("{}: {message}", path.join("."))
        })
        .collect()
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

fn refuses(refine: Refine, base: &Value, change: Value, expected: &[&str]) {
    assert_eq!(issues(refine, &with(base, change.clone())), expected, "{change}");
}

fn accepts(refine: Refine, value: &Value) {
    assert_eq!(issues(refine, value), [""; 0], "{value}");
}

fn sha(c: &str) -> String {
    c.repeat(40)
}

fn digest(c: &str) -> String {
    format!("sha256:{}", c.repeat(64))
}

const AT: &str = "2026-12-10T12:00:00Z";

fn lane_key() -> Value {
    json!({ "workspaceId": "ws_1", "repositoryId": 7001, "prNumber": 42 })
}

#[test]
fn refuses_a_ref_that_git_would_not_take() {
    for name in [
        "a..b",
        "x.lock",
        "x.lock/y",
        "a/.hidden",
        "a@{1}",
        "end.",
        "a//b",
        "a/",
        "",
    ] {
        assert!(
            !refine_feedback_branch_ref(&json!(format!("refs/heads/{name}"))),
            "{name}"
        );
    }
    for name in ["claude/feedback-triggers-s0a", "x.locked", "a@b", "v1.2"] {
        assert!(
            refine_feedback_branch_ref(&json!(format!("refs/heads/{name}"))),
            "{name}"
        );
    }
}

#[test]
fn an_event_says_what_its_kind_and_state_need() {
    let event = json!({
        "v": 1, "eventId": "fev_1",
        "source": { "provider": "github", "bindingId": "fb_1", "repositoryId": 7001 },
        "subject": { "prNumber": 42, "prNodeId": "PR_kwDOAbc" },
        "kind": "review", "nativeId": 900001, "reviewState": "CHANGES_REQUESTED",
        "actor": { "id": 5001, "login": "reviewer", "type": "user" },
        "observedAt": AT, "observationSeq": 0, "headSha": sha("a"), "contentDigest": digest("b"),
        "payloadRef": "feedback/fev_1", "state": "accepted",
    });
    let check: Refine = refine_feedback_event;
    accepts(check, &event);
    let inline = json!({ "kind": "review_comment", "reviewState": null, "reviewId": 900001 });
    accepts(check, &with(&event, inline));
    let gone = json!({ "state": "tombstoned", "reason": "review-dismissed", "payloadRef": null });
    accepts(check, &with(&event, gone));

    let refuses = |change, expected: &[&str]| refuses(check, &event, change, expected);
    refuses(
        json!({ "reviewState": null }),
        &["reviewState: a review needs its state"],
    );
    refuses(
        json!({ "kind": "issue_comment" }),
        &["reviewState: only a review has a state"],
    );
    refuses(
        json!({ "reviewId": 1 }),
        &["reviewId: only an inline comment names a review"],
    );
    refuses(
        json!({ "kind": "review_comment", "reviewState": null }),
        &["reviewId: an inline comment names its review"],
    );
    refuses(
        json!({ "payloadRef": null }),
        &["payloadRef: an accepted event needs its payload"],
    );
    refuses(
        json!({ "reason": "baseline" }),
        &["reason: an accepted event carries no reason"],
    );
    refuses(
        json!({ "state": "suppressed" }),
        &["reason: a suppressed event says why"],
    );
}

#[test]
fn a_batch_holds_each_event_and_each_observation_once() {
    let review = json!({ "eventId": "fev_1", "kind": "review", "nativeId": 900001 });
    let comment = json!({ "eventId": "fev_2", "kind": "review_comment", "nativeId": 900002 });
    accepts(refine_feedback_batch, &json!({ "events": [review, comment] }));
    let one_event_twice = json!({ "events": [review, with(&review, json!({ "eventId": "fev_3" }))] });
    assert_eq!(
        issues(refine_feedback_batch, &one_event_twice),
        ["events.1: review:900001 is in the batch twice"]
    );
    let one_observation_twice = json!({ "events": [review, with(&comment, json!({ "eventId": "fev_1" }))] });
    assert_eq!(
        issues(refine_feedback_batch, &one_observation_twice),
        ["events.1: event:fev_1 is in the batch twice"]
    );
}

#[test]
fn a_lane_holds_what_its_state_says() {
    let idle = json!({
        "v": 1, "key": lane_key(), "generation": 0, "fence": 0, "state": "idle", "lastSequence": 0,
        "pending": [], "rounds": 0, "quota": { "day": "2026-12-10", "batches": 0 }, "updatedAt": AT,
    });
    let check: Refine = refine_feedback_lane;
    accepts(check, &idle);
    let running = with(&idle, json!({ "state": "running", "activeBatchId": digest("c") }));
    accepts(check, &running);
    // Events may arrive while a batch runs, with their times.
    let later = "2026-12-10T12:05:00Z";
    for (base, change) in [
        (
            &idle,
            json!({ "state": "accumulating", "pending": ["fev_1"], "pendingFirstAt": AT, "pendingLastAt": AT }),
        ),
        (&idle, json!({ "state": "held", "reason": "round-limit" })),
        (
            &running,
            json!({ "state": "uncertain", "reason": "admission-uncertain" }),
        ),
        (&running, json!({ "state": "publishing", "reason": "effect-uncertain" })),
        (&running, json!({ "state": "publishing" })),
        (
            &running,
            json!({ "pending": ["fev_9"], "pendingFirstAt": AT, "pendingLastAt": later }),
        ),
    ] {
        accepts(check, &with(base, change));
    }

    let refuses = |change, expected: &[&str]| refuses(check, &idle, change, expected);
    let batch = digest("c");
    refuses(
        json!({ "state": "running" }),
        &["activeBatchId: a running lane names its batch"],
    );
    refuses(
        json!({ "activeBatchId": batch }),
        &["activeBatchId: an idle lane has no active batch"],
    );
    refuses(json!({ "state": "held" }), &["reason: a held lane says why"]);
    refuses(
        json!({ "state": "uncertain", "activeBatchId": batch }),
        &["reason: an uncertain lane says why"],
    );
    refuses(
        json!({ "state": "uncertain", "reason": "admission-uncertain" }),
        &["activeBatchId: an uncertain lane names its batch"],
    );
    refuses(
        json!({ "pending": ["fev_1"], "pendingFirstAt": AT, "pendingLastAt": AT }),
        &["pending: an idle lane has nothing pending"],
    );
    refuses(
        json!({ "pendingFirstAt": AT }),
        &["pendingFirstAt: nothing pending has no times"],
    );
    refuses(
        json!({ "pendingLastAt": AT }),
        &["pendingLastAt: nothing pending has no times"],
    );
    refuses(
        json!({ "state": "accumulating", "pending": ["fev_1"], "pendingFirstAt": AT }),
        &["pendingLastAt: pending events have their times"],
    );
    refuses(
        json!({
            "state": "accumulating", "pending": ["fev_1", "fev_2"],
            "pendingFirstAt": AT, "pendingLastAt": "2026-12-10T11:59:59Z",
        }),
        &["pendingLastAt: the last pending event is not before the first"],
    );
    refuses(
        json!({ "reason": "round-limit" }),
        &["reason: an idle lane carries no reason"],
    );
    refuses(json!({ "state": "accumulating" }), &["pending: nothing is pending"]);
    refuses(
        json!({ "state": "accumulating", "pending": ["fev_1"] }),
        &[
            "pendingFirstAt: pending events have their times",
            "pendingLastAt: pending events have their times",
        ],
    );
    refuses(
        json!({
            "state": "accumulating", "pending": ["fev_1", "fev_1"], "pendingFirstAt": AT, "pendingLastAt": AT,
        }),
        &["pending: an event is pending twice"],
    );
}

#[test]
fn a_quota_day_is_one_that_exists() {
    for day in ["2026-12-10", "2028-02-29", "2026-02-28"] {
        assert!(refine_calendar_day(&json!(day)), "{day}");
    }
    for day in [
        "2026-99-99",
        "2026-02-30",
        "2026-02-29",
        "2026-00-10",
        "2026-04-31",
        "2026-01-00",
    ] {
        assert!(!refine_calendar_day(&json!(day)), "{day}");
    }
}

#[test]
fn a_binding_needs_a_baseline_two_secrets_and_a_reason_to_stop() {
    let binding = json!({
        "state": "enabled", "reviewers": [{ "id": 5001, "login": "reviewer" }],
        "sourceSecret": "github-feedback-read", "publishSecret": "github-feedback-publish",
        "baseline": { "maxPrNumber": 41, "completedAt": AT },
    });
    let check: Refine = refine_feedback_binding;
    accepts(check, &binding);
    let enrolling = with(&binding, json!({ "state": "enrolling", "baseline": null }));
    accepts(check, &enrolling);
    // A stop during enrollment, before any baseline.
    for reason in ["baseline-incomplete", "source-secret-unavailable", "profile-changed"] {
        accepts(
            check,
            &with(&enrolling, json!({ "state": "suspended", "reason": reason })),
        );
    }
    accepts(check, &with(&enrolling, json!({ "state": "disabled" })));

    let refuses = |change, expected: &[&str]| refuses(check, &binding, change, expected);
    refuses(
        json!({ "reviewers": [{ "id": 5001, "login": "a" }, { "id": 5001, "login": "b" }] }),
        &["reviewers: a reviewer is enrolled twice"],
    );
    refuses(
        json!({ "baseline": null }),
        &["baseline: an enabled binding needs a complete baseline"],
    );
    refuses(
        json!({ "state": "suspended" }),
        &["reason: a suspended binding says why"],
    );
    refuses(
        json!({ "reason": "profile-changed" }),
        &["reason: an enabled binding carries no reason"],
    );
    refuses(
        json!({ "state": "enrolling", "baseline": null, "reason": "baseline-incomplete" }),
        &["reason: an enrolling binding carries no reason"],
    );
    refuses(
        json!({ "publishSecret": "github-feedback-read" }),
        &["publishSecret: reading and publishing use two different secrets"],
    );
}

#[test]
fn a_command_is_named_and_holds_no_nul() {
    assert!(refine_feedback_argv(&json!(["pnpm", "test"])));
    assert!(refine_feedback_argv(&json!(["pnpm", ""])));
    assert!(!refine_feedback_argv(&json!(["", "test"])));
    assert!(refine_feedback_argument(&json!("")));
    assert!(!refine_feedback_argument(&json!("a\0b")));
}

#[test]
fn launch_vars_name_the_intents_own_batch_and_pull_request() {
    let intent = |vars: Value| {
        let own = json!({ "batchId": digest("c"), "repositoryId": 7001, "prNumber": 42 });
        json!({ "batchId": digest("c"), "lane": lane_key(), "command": { "vars": with(&own, vars) } })
    };
    let check: Refine = refine_feedback_dispatch_intent;
    accepts(check, &intent(json!({})));
    for (change, expected) in [
        (
            json!({ "batchId": digest("9") }),
            "command.vars.batchId: the launch vars name the intent's batch",
        ),
        (
            json!({ "repositoryId": 7002 }),
            "command.vars.repositoryId: the launch vars name the lane's repository",
        ),
        (
            json!({ "prNumber": 43 }),
            "command.vars.prNumber: the launch vars name the lane's pull request",
        ),
    ] {
        assert_eq!(issues(check, &intent(change)), [expected]);
    }
}

#[test]
fn a_push_moves_the_ref() {
    let push = json!({ "kind": "push", "expectedHead": sha("a"), "candidate": sha("f") });
    accepts(refine_feedback_effect_intent, &push);
    accepts(refine_feedback_effect_intent, &json!({ "kind": "comment" }));
    refuses(
        refine_feedback_effect_intent,
        &push,
        json!({ "candidate": sha("a") }),
        &["candidate: a push moves the ref"],
    );
}

#[test]
fn an_outcome_records_what_it_decided() {
    let pushed = json!({ "effectId": "eff_1", "kind": "push", "outcome": "success", "remoteHead": sha("f") });
    let check: Refine = refine_feedback_effect_outcome;
    accepts(check, &pushed);
    let posted = json!({ "effectId": "eff_2", "kind": "comment", "outcome": "success", "commentId": 77 });
    accepts(check, &posted);
    for (outcome, reason) in [
        ("failed", "head-moved"),
        ("uncertain", "effect-uncertain"),
        ("held", "protected-path"),
    ] {
        let change = json!({ "outcome": outcome, "reason": reason, "remoteHead": null });
        accepts(check, &with(&pushed, change));
    }
    refuses(
        check,
        &pushed,
        json!({ "remoteHead": null }),
        &["remoteHead: a pushed effect records the remote head"],
    );
    refuses(
        check,
        &pushed,
        json!({ "reason": "head-moved" }),
        &["reason: a success carries no reason"],
    );
    refuses(
        check,
        &pushed,
        json!({ "outcome": "uncertain" }),
        &["reason: an uncertain effect says why"],
    );
    refuses(
        check,
        &posted,
        json!({ "commentId": null }),
        &["commentId: a posted comment records its id"],
    );
}

#[test]
fn refuses_a_directory_a_verify_command_may_never_read() {
    let refused = "/ /opt /usr /usr/local /etc /etc/node /home /home/alice /home/alice/.nvm/versions/node/v24 \
        /root /root/.local /var /var/lib/node /tmp /tmp/node /run /srv /mnt/data /media/usb /usr/local/etc \
        /usr/local/etc/x /proc /sys /dev opt/node /opt/node/ /opt//node /opt/./node /opt/../etc /usr/../etc";
    for path in refused.split_whitespace() {
        assert!(feedback_toolchain_path_issue(path).is_some(), "{path}");
    }
    // Inside a whole root is fine; the daemon checks it is a real directory where it runs.
    for path in ["/opt/node", "/usr/local/node", "/usr/bin", "/nix/store/abc-nodejs-24"] {
        assert_eq!(feedback_toolchain_path_issue(path), None);
    }
    // Every root of each list is refused, and so is a directory inside a private one.
    for root in FEEDBACK_TOOLCHAIN_PRIVATE_ROOTS
        .iter()
        .chain(FEEDBACK_TOOLCHAIN_WHOLE_ROOTS)
    {
        assert!(feedback_toolchain_path_issue(root).is_some(), "{root}");
    }
    for root in FEEDBACK_TOOLCHAIN_PRIVATE_ROOTS {
        assert!(feedback_toolchain_path_issue(&format!("{root}/x")).is_some(), "{root}");
    }
    assert_eq!(
        issues(refine_feedback_toolchain_path, &json!("/usr")),
        [": /usr is, holds or is inside a directory a verify command may not read"]
    );
    assert_eq!(
        issues(refine_feedback_toolchain_path, &json!("/dev")),
        [": /dev is, or holds, /opt, /usr/local, /usr, /proc, /sys, /dev whole"]
    );
}

#[test]
fn refuses_the_same_toolchain_directory_twice() {
    assert!(refine_feedback_toolchain(&json!(["/opt/node", "/opt/pnpm/9"])));
    assert!(!refine_feedback_toolchain(&json!(["/opt/node", "/opt/node"])));
}
