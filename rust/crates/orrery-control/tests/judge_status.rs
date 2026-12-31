//! #701 `judge.status`: where the plain-language rule judge's setup stands, for the app's setup
//! checklist. Read-only: no key, no value, no budget created. From
//! packages/daemon/test/judge-status-701.test.ts, whose cases over RPC are in orrery-server's tests.

use std::ffi::OsString;

use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::principal::{DisclosureGrantEntry, PresetName, ReviewJudge};
use orrery_base::{Json, json};
use orrery_control::judge_budget::{JudgeBudgetInspection, JudgeBudgetUnavailableReason};
use orrery_control::judge_status::{
    JudgeKeyStatus, JudgeStatusAuth, JudgeStatusConfig, JudgeStatusInputs, JudgeStatusMachine, judge_key_status,
    judge_status,
};
use orrery_core::features::only_features;
use orrery_js::json::{from_value, stringify, to_value};
use orrery_judge::judge_budget::{JudgeBudgetRefusal, JudgeBudgetState};
use orrery_judge::plain_rule::PlainRuleActionClass;
use orrery_judge::plain_rule_connection::plain_rule_disclosure_query;
use orrery_model::{AGENT_SPEC_SCHEMA, AgentSpec, HostSpec, OrreryConfigReview, SecretsConfig, SshHost};
use orrery_protocol::{JUDGE_STATUS_RESULT_SCHEMA, JudgeStatusResult};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

const DESTINATION: &str = "https://judge.invalid/v1/messages";
const ELSEWHERE: &str = "https://other.invalid/v1/messages";

const LINUX: JudgeStatusMachine<'static> = JudgeStatusMachine {
    platform: "linux",
    arch: "x64",
};

fn judge_at(destination: &str) -> Json {
    json!({ "provider": { "kind": "anthropic" }, "destination": destination, "credential": "judge-key" })
}

fn judge() -> Json {
    judge_at(DESTINATION)
}

/// `review:` with this judge.
fn review(judge: Json) -> OrreryConfigReview {
    from_value(json!({ "plainRules": { "judge": judge } })).unwrap()
}

fn agent(spec: Json) -> AgentSpec {
    AGENT_SPEC_SCHEMA.read(&spec).unwrap()
}

fn holding(budget: JudgeBudgetState) -> JudgeBudgetInspection {
    JudgeBudgetInspection::Eligible {
        store_dir: "/s".into(),
        anchor_dir: "/a".into(),
        anchor_created: true,
        budget,
    }
}

fn ready() -> JudgeBudgetInspection {
    holding(JudgeBudgetState::Ready {
        day: "2026-11-24".into(),
        initialized_day: "2026-11-24".into(),
        first_day_spent: true,
    })
}

/// What a caller over loopback is told.
fn on_loopback(config: JudgeStatusConfig<'_>, budget: &JudgeBudgetInspection, key: JudgeKeyStatus) -> Json {
    answered(&judge_status(&JudgeStatusInputs {
        config,
        key,
        auth: JudgeStatusAuth::Loopback,
        budget,
        machine: LINUX,
    }))
}

/// The answer as sent, which its schema takes as it is.
fn answered(status: &JudgeStatusResult) -> Json {
    let sent = to_value(status);
    assert_eq!(JUDGE_STATUS_RESULT_SCHEMA.safe_parse(&sent).unwrap(), sent);
    sent
}

#[test]
fn reports_no_judge_an_invalid_one_and_a_configured_one_without_its_key() {
    let status = |config: JudgeStatusConfig<'_>| on_loopback(config, &ready(), JudgeKeyStatus::Present);
    let of = |review: &OrreryConfigReview| {
        status(JudgeStatusConfig {
            review: Some(review),
            ..JudgeStatusConfig::default()
        })
    };
    assert_eq!(
        status(JudgeStatusConfig::default()),
        json!({
            "active": true,
            "enabled": false,
            "config": { "state": "none" },
            "auth": "loopback",
            "grants": [],
            "budget": { "state": "ready", "firstDaySpent": true },
        })
    );
    let invalid = of(&review(judge_at("http://plain.invalid")));
    assert_eq!(invalid["config"], json!({ "state": "invalid" }));
    let configured = of(&review(judge()));
    assert_eq!(
        configured["config"],
        json!({
            "state": "configured",
            "provider": "anthropic",
            "destination": DESTINATION,
            "credential": "judge-key",
            "key": "present",
        })
    );
    assert!(!stringify(&configured).contains("JUDGE_KEY"));
}

#[test]
fn names_the_agent_its_route_and_what_it_may_do_for_a_judge_on_an_agents_own_sign_in() {
    let _off = only_features(&[]);
    let at = |judge: &Json, agents: &[AgentSpec], (platform, arch)| {
        let review = review(judge.clone());
        let config = JudgeStatusConfig {
            review: Some(&review),
            agents,
            ..JudgeStatusConfig::default()
        };
        answered(&judge_status(&JudgeStatusInputs {
            config,
            key: JudgeKeyStatus::Withheld,
            auth: JudgeStatusAuth::Loopback,
            budget: &ready(),
            machine: JudgeStatusMachine { platform, arch },
        }))
    };
    let linux = ("linux", "x64");

    let claude = json!({
        "provider": { "kind": "claude-agent-sdk", "agent": "claude", "model": "claude-haiku-5-5" },
    });
    let agents = [agent(
        json!({ "id": "claude", "driver": "claude-agent-sdk", "command": "" }),
    )];
    let status = at(&claude, &agents, linux);
    assert_eq!(
        status["config"],
        json!({
            "state": "agent",
            "route": "claude-agent-sdk",
            "agent": "claude",
            "model": "claude-haiku-5-5",
            "routeOn": false,
            "mayAllowReads": true,
        })
    );
    assert_eq!(
        status["grants"][0],
        json!({ "kind": "reads", "enabled": true, "granted": false })
    );
    // Where Orrery starts each route's agents, whether or not its feature is on.
    for machine in [("win32", "x64"), ("darwin", "arm64")] {
        assert_eq!(at(&claude, &agents, machine)["config"], status["config"]);
    }

    let codex = json!({
        "provider": { "kind": "codex-app-server", "agent": "codex", "model": "gpt-6-luna" },
    });
    let codexes = [agent(
        json!({ "id": "codex", "driver": "codex-app-server", "command": "codex" }),
    )];
    let config = at(&codex, &codexes, linux)["config"].take();
    assert_eq!(config["state"], "agent");
    assert_eq!(config.get("platformUnsupported"), None);
    for machine in [("linux", "arm64"), ("darwin", "arm64"), ("win32", "x64")] {
        let config = at(&codex, &codexes, machine)["config"].take();
        assert_eq!(config["state"], "agent", "{machine:?}");
        assert_eq!(config["platformUnsupported"], true, "{machine:?}");
    }

    // No such agent: nothing a grant could name.
    assert_eq!(at(&claude, &[], linux)["config"], json!({ "state": "invalid" }));
}

/// What an owner grants for one class of this judge.
fn disclosure(judge: &Json, class: PlainRuleActionClass) -> DisclosureGrantEntry {
    let query = plain_rule_disclosure_query(Some(judge), class, &[]).unwrap();
    assert_eq!(query.purpose, ReviewJudge::TEXT);
    DisclosureGrantEntry {
        purpose: ReviewJudge::ReviewJudge,
        destination: query.destination,
        provider_version: query.provider_version,
        request_schema: query.request_schema,
    }
}

#[test]
fn marks_each_kind_enabled_by_its_switch_and_granted_by_the_callers_own_credentials() {
    local(async {
        let credentials = CredentialStore::in_memory().unwrap();
        let classes = [
            PlainRuleActionClass::Read,
            PlainRuleActionClass::Mcp,
            PlainRuleActionClass::Network,
        ];
        let issued = credentials.issue(IssueOptions {
            principal: "casey".into(),
            preset: Some(PresetName::Owner),
            disclosures: Some(classes.map(|class| disclosure(&judge(), class)).into()),
            ..IssueOptions::default()
        });
        issued.await.unwrap();
        let status = |review: Json| {
            let review: OrreryConfigReview = from_value(review).unwrap();
            answered(&judge_status(&JudgeStatusInputs {
                config: JudgeStatusConfig {
                    review: Some(&review),
                    ..JudgeStatusConfig::default()
                },
                key: JudgeKeyStatus::Present,
                auth: JudgeStatusAuth::Token {
                    principal: "casey",
                    principals: &credentials.current_for_principal("casey"),
                },
                budget: &ready(),
                machine: LINUX,
            }))
        };
        let kinds = json!({ "mcpCalls": true, "edits": true, "networkHosts": true });
        let answer = status(json!({ "plainRules": { "judge": judge(), "experimental": { "kinds": kinds } } }));
        assert_eq!(answer["auth"], "token");
        assert_eq!(answer["principal"], "casey");
        assert_eq!(
            answer["grants"],
            json!([
                { "kind": "reads", "enabled": true, "granted": true },
                { "kind": "edits", "enabled": true, "granted": false },
                { "kind": "mcpCalls", "enabled": true, "granted": true },
                { "kind": "commands", "enabled": false, "granted": false },
                { "kind": "networkHosts", "enabled": true, "granted": true },
                { "kind": "outsidePaths", "enabled": false, "granted": false },
                { "kind": "plans", "enabled": false, "granted": false },
                { "kind": "elicitations", "enabled": false, "granted": false },
                { "kind": "incomingPrompts", "enabled": false, "granted": false },
            ])
        );
        // A grant for another destination is no grant for this one.
        let moved = status(json!({ "plainRules": { "judge": judge_at(ELSEWHERE) } }));
        assert_eq!(
            moved["grants"][0],
            json!({ "kind": "reads", "enabled": true, "granted": false })
        );
    });
}

#[test]
fn names_the_budgets_state_never_its_paths() {
    let at = |budget: &JudgeBudgetInspection| {
        on_loopback(JudgeStatusConfig::default(), budget, JudgeKeyStatus::Present)["budget"].take()
    };
    let reason = JudgeBudgetUnavailableReason::Platform;
    assert_eq!(
        at(&JudgeBudgetInspection::Unavailable { reason }),
        json!({ "state": "unsupported", "reason": "platform" })
    );
    assert_eq!(
        at(&holding(JudgeBudgetState::Uninitialized)),
        json!({ "state": "uninitialized" })
    );
    let reason = JudgeBudgetRefusal::Anchor;
    assert_eq!(
        at(&holding(JudgeBudgetState::Refused { reason })),
        json!({ "state": "refused" })
    );
    assert_eq!(at(&ready()), json!({ "state": "ready", "firstDaySpent": true }));
    assert!(!stringify(&at(&ready())).contains("/s"));
}

/// What `judge_key_status` says with these secrets, and `JUDGE_KEY` set to `value`.
async fn key(secrets: Json, value: Option<&str>) -> JudgeKeyStatus {
    let review = review(judge());
    let secrets: SecretsConfig = from_value(secrets).unwrap();
    let hosts: [HostSpec; 2] = [
        from_value(json!({ "id": "local", "type": "local" })).unwrap(),
        SshHost::new("box".into(), "box.invalid".into()).into(),
    ];
    let config = JudgeStatusConfig {
        review: Some(&review),
        secrets: Some(&secrets),
        hosts: &hosts,
        ..JudgeStatusConfig::default()
    };
    let env = |name: &str| value.filter(|_| name == "JUDGE_KEY").map(OsString::from);
    judge_key_status(config, env).await.unwrap()
}

fn pinned() -> Json {
    json!({ "host": "local", "provider": "env", "name": "JUDGE_KEY", "destination": DESTINATION })
}

/// The same variable, without a destination.
fn unpinned() -> Json {
    json!({ "host": "local", "provider": "env", "name": "JUDGE_KEY" })
}

#[test]
fn checks_a_usable_environment_key_is_set_and_non_empty_without_keeping_it() {
    local(async {
        let secrets = json!({ "judge-key": pinned() });
        assert_eq!(key(secrets.clone(), Some("sk-test")).await, JudgeKeyStatus::Present);
        assert_eq!(key(secrets.clone(), Some("")).await, JudgeKeyStatus::Missing);
        assert_eq!(key(secrets, None).await, JudgeKeyStatus::Missing);
    });
}

#[test]
fn does_not_call_a_set_key_usable_when_the_runtime_would_refuse_it() {
    local(async {
        let with = |field: &str, value: &str| {
            let mut secret = pinned();
            secret[field] = value.into();
            json!({ "judge-key": secret })
        };
        let file = json!({ "host": "local", "provider": "file", "path": "/k", "destination": DESTINATION });
        for (secrets, status) in [
            // Not pinned, or pinned elsewhere.
            (json!({ "judge-key": unpinned() }), JudgeKeyStatus::DestinationMismatch),
            (with("destination", ELSEWHERE), JudgeKeyStatus::DestinationMismatch),
            // A file, another host, or a source another pinned reference shares.
            (json!({ "judge-key": file }), JudgeKeyStatus::Unusable),
            (with("host", "box"), JudgeKeyStatus::Unusable),
            // The same variable also delivered elsewhere, unpinned: the runtime refuses the shared source.
            (
                json!({ "judge-key": pinned(), "alias": unpinned() }),
                JudgeKeyStatus::Unusable,
            ),
            (json!({}), JudgeKeyStatus::NotFound),
        ] {
            assert_eq!(key(secrets.clone(), Some("sk-test")).await, status, "{secrets}");
        }
    });
}
