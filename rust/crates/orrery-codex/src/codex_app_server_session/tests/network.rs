//! The network judge: advice on one access, by host (#1184).

use std::rc::Rc;

use orrery_contracts::agents::{JudgeKinds, JudgePermission, PermissionInfo, PlainRuleJudgeInput};
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::asking::*;
use crate::codex_session_fixture::*;

fn network_rule() -> Value {
    json!({
        "match": { "kind": "fetch" },
        "network": { "hosts": ["registry.npmjs.org"] },
        "judge": { "criterion": "May fetch packages from the npm registry." },
    })
}

/// A command that asks to reach the npm registry too.
fn npm(over: Value) -> Value {
    let registry = json!({ "networkApprovalContext": { "host": "registry.npmjs.org", "protocol": "https" } });
    command(merged(registry, over))
}

/// The same access with no command to decide.
fn npm_alone() -> Value {
    npm(json!({ "command": null, "commandActions": null }))
}

/// Commands are allowed, and `rules` decide the rest.
fn command_allowed(rules: &[Value]) -> Value {
    let allow = json!({ "match": { "kind": "execute" }, "decision": "allow" });
    let rules = [&[allow], rules].concat();
    json!({ "default": "ask", "rules": rules })
}

fn network(judge: Option<JudgePermission>) -> JudgeKinds {
    JudgeKinds {
        network: judge,
        ..JudgeKinds::default()
    }
}

fn decision(answer: &str) -> Value {
    json!({ "decision": answer })
}

/// Each view of the network judge shown to the person: its verdict, and whether it only advises.
fn advice(person: &Person) -> Vec<(String, bool)> {
    let views = person.advised.all().into_iter().map(|judged| {
        let judged = judged.expect("a judge's view");
        assert_eq!(judged.kind.map(|kind| kind.as_str()), Some("network"));
        (judged.verdict, judged.advisory)
    });
    views.collect()
}

/// One turn in which Codex sends `asks`: its answers.
async fn turn_asking(
    asks: Vec<Value>,
    policy: Value,
    person: Option<orrery_contracts::agents::AskPermission>,
    judge: Option<JudgePermission>,
    on_permission: Option<Rc<dyn Fn(PermissionInfo)>>,
) -> Vec<Value> {
    let (codex, answers) = asking(move |_| {
        asks.iter()
            .map(|params| Ask::new(COMMAND_ASK, params.clone()))
            .collect()
    });
    let s = scripted(codex);
    let session = open(&s, |o| {
        o.agent = with_policy(policy);
        o.ask_permission = person;
        o.judge_permission = idle_judge();
        o.judge_kinds = network(judge);
        o.on_permission = on_permission;
    })
    .await
    .unwrap();
    prompt(&session, "go").await.unwrap();
    session.close().await.unwrap();
    answers.all()
}

#[test]
fn gives_a_covered_verdict_to_the_person_as_advice_the_answer_codex_gets_is_the_persons_and_each_access_is_judged() {
    local(async {
        let (judged, decisions, person) = (Seen::new(), Seen::<String>::new(), Person::new());
        let decided = decisions.clone();
        let answers = turn_asking(
            vec![npm(json!({})), npm(json!({ "itemId": "call_2" }))],
            command_allowed(&[network_rule()]),
            person.decides(|n, _| Some(if n == 1 { "decline" } else { "accept" })),
            covering(&judged),
            Some(Rc::new(move |info: PermissionInfo| decided.push(info.decision))),
        )
        .await;
        // The person's answers, as given: the covered verdict allowed nothing by itself.
        assert_eq!(answers, [decision("decline"), decision("accept")]);
        assert_eq!(judged.len(), 2);
        let action = judged.at(0).action;
        assert_eq!(action.kind, "fetch");
        assert!(action.locations.is_empty());
        let access = action.network.clone().unwrap();
        assert_eq!(
            (access.host.as_str(), access.protocol.as_str()),
            ("registry.npmjs.org", "https")
        );
        // Nothing about the command reaches the network judge.
        assert!(!format!("{:?}", judged.at(0)).contains("cat src"));
        let covered = ("covered".to_owned(), true);
        assert_eq!(advice(&person), [covered.clone(), covered]);
        let made = |decision: &str| decisions.all().iter().filter(|one| *one == decision).count();
        assert_eq!(made("judged"), 0);
        assert_eq!(made("judged:advice"), 2);
    });
}

/// What a covered verdict grants (Cal on #1643): nothing. These are inert request and response
/// fixtures; they show Orrery's answer to Codex, not what Codex enforces at execution.
#[test]
fn never_answers_codex_from_the_verdict_with_nobody_to_ask_a_covered_access_is_declined() {
    local(async {
        for params in [npm(json!({})), npm_alone()] {
            let judged = Seen::new();
            let policy = command_allowed(&[network_rule()]);
            let answers = turn_asking(vec![params], policy, None, covering(&judged), None).await;
            assert_eq!(judged.len(), 1);
            assert_eq!(answers, [decision("decline")]);
        }
        for answer in ["accept", "decline"] {
            let answers = turn_asking(
                vec![npm(json!({}))],
                command_allowed(&[network_rule()]),
                Person::new().says(answer),
                covering(&Seen::new()),
                None,
            )
            .await;
            // Exactly the one-time decision: never Codex's execpolicy or network-policy amendment.
            assert_eq!(answers, [decision(answer)]);
        }
    });
}

#[test]
fn leaves_the_access_to_the_person_with_the_judges_view_when_the_judge_does_not_cover_it() {
    local(async {
        let person = Person::new();
        let answers = turn_asking(
            vec![npm(json!({}))],
            command_allowed(&[network_rule()]),
            person.says("accept"),
            unsure(&Seen::new()),
            None,
        )
        .await;
        assert_eq!(answers, [decision("accept")]);
        assert_eq!(advice(&person)[0].0, "unsure");
        assert_eq!(person.advised.len(), 1);
    });
}

#[test]
fn never_allows_the_command_itself_a_command_a_person_decides_is_asked_about_without_the_judge() {
    local(async {
        let (person, judged) = (Person::new(), Seen::new());
        let answers = turn_asking(
            vec![npm(json!({}))],
            json!({ "default": "ask", "rules": [network_rule()] }),
            person.says("decline"),
            covering(&judged),
            None,
        )
        .await;
        assert_eq!(answers, [decision("decline")]);
        assert_eq!(person.asked.len(), 1);
        assert!(judged.is_empty());
    });
}

#[test]
fn changes_nothing_with_the_switch_off_a_host_the_rule_does_not_list_or_a_typed_restriction() {
    local(async {
        let evil = json!({ "networkApprovalContext": { "host": "evil.example", "protocol": "https" } });
        let ask = json!({ "match": { "kind": "fetch" }, "decision": "ask" });
        for (policy, on, params) in [
            (command_allowed(&[network_rule()]), false, npm(json!({}))),
            (command_allowed(&[network_rule()]), true, npm(evil)),
            (command_allowed(&[ask, network_rule()]), true, npm(json!({}))),
        ] {
            let (person, judged) = (Person::new(), Seen::new());
            let judge = on.then(|| covering(&judged)).flatten();
            let answers = turn_asking(vec![params], policy, person.says("decline"), judge, None).await;
            assert_eq!(answers, [decision("decline")]);
            assert_eq!(person.asked.len(), 1);
            assert!(judged.is_empty());
        }
    });
}

#[test]
fn asks_the_person_about_a_network_only_ask_with_the_judges_advice() {
    local(async {
        let person = Person::new();
        let answers = turn_asking(
            vec![npm_alone()],
            json!({ "default": "ask", "rules": [network_rule()] }),
            person.says("accept"),
            covering(&Seen::new()),
            None,
        )
        .await;
        assert_eq!(answers, [decision("accept")]);
        assert_eq!(advice(&person), [("covered".to_owned(), true)]);
    });
}

/// Policy changes during the ask (Cal on #1643): Orrery's answers only, inert fixtures.
///
/// The command's allow is the config's (a sidecar never allows a command), so it holds for the whole
/// ask; the sidecar, read again on every check, is where a restriction appears meanwhile.
mod meanwhile {
    use pretty_assertions::assert_eq;

    use super::*;

    /// A sidecar Orrery reads on every ask, whose rules for the agent a test replaces.
    #[derive(Clone)]
    struct Sidecar(Rc<TempWorkspace>);

    impl Sidecar {
        fn new() -> Sidecar {
            let sidecar = Sidecar(Rc::new(TempWorkspace::new()));
            sidecar.write(&[]);
            sidecar
        }
        fn write(&self, rules: &[Value]) {
            let agents = json!({ "codex": { "rules": rules } });
            self.0.write(
                "orrery.permissions.json",
                &json!({ "version": 4, "agents": agents }).to_string(),
            );
        }
        fn path(&self) -> String {
            self.0.join("orrery.permissions.json").to_str().unwrap().to_owned()
        }
    }

    fn fetch(decision: &str) -> Value {
        json!({ "match": { "kind": "fetch" }, "decision": decision })
    }

    #[derive(Default)]
    struct Meanwhile {
        judge: Option<Vec<Value>>,
        person: Option<Vec<Value>>,
    }

    struct Outcome {
        answers: Vec<Value>,
        person: Person,
        judged: Seen<PlainRuleJudgeInput>,
    }

    /// One ask, with the sidecar changed while the judge (which covers it) decides, and while the
    /// person, who accepts, does.
    async fn ask_once(side: &Sidecar, params: Value, policy: Value, during: Meanwhile) -> Outcome {
        let (person, judged) = (Person::new(), Seen::new());
        let judge = covering(&judged).unwrap();
        let (codex, answers) = asking(move |_| vec![Ask::new(COMMAND_ASK, params.clone())]);
        let s = scripted(codex);
        let session = open(&s, |o| {
            o.agent = with_policy(policy);
            o.permission_files = vec![side.path()];
            let (writing, rules) = (side.clone(), during.person);
            o.ask_permission = person.decides(move |_, _| {
                if let Some(rules) = &rules {
                    writing.write(rules);
                }
                Some("accept")
            });
            o.judge_permission = idle_judge();
            let (writing, rules) = (side.clone(), during.judge);
            o.judge_kinds = network(Some(Rc::new(move |input, signal| {
                if let Some(rules) = &rules {
                    writing.write(rules);
                }
                judge(input, signal)
            })));
        })
        .await
        .unwrap();
        prompt(&session, "go").await.unwrap();
        session.close().await.unwrap();
        Outcome {
            answers: answers.all(),
            person,
            judged,
        }
    }

    #[test]
    fn refuses_the_bundle_when_a_typed_deny_appears_while_the_judge_decides_asking_nobody() {
        local(async {
            let during = Meanwhile {
                judge: Some(vec![fetch("deny")]),
                ..Meanwhile::default()
            };
            let policy = command_allowed(&[network_rule()]);
            let r = ask_once(&Sidecar::new(), npm(json!({})), policy, during).await;
            assert_eq!(r.judged.len(), 1);
            assert_eq!(r.answers, [decision("decline")]);
            assert!(r.person.asked.is_empty());
        });
    }

    #[test]
    fn refuses_a_network_only_ask_denied_while_the_judge_decided_asking_nobody() {
        local(async {
            let during = Meanwhile {
                judge: Some(vec![fetch("deny")]),
                ..Meanwhile::default()
            };
            let policy = json!({ "default": "ask", "rules": [network_rule()] });
            let r = ask_once(&Sidecar::new(), npm_alone(), policy, during).await;
            assert_eq!(r.judged.len(), 1);
            assert_eq!(r.answers, [decision("decline")]);
            assert!(r.person.asked.is_empty());
        });
    }

    #[test]
    fn asks_the_person_when_a_typed_ask_appears_meanwhile_and_refuses_a_deny_that_comes_while_they_are_asked() {
        local(async {
            let side = Sidecar::new();
            let policy = || command_allowed(&[network_rule()]);
            let during = Meanwhile {
                judge: Some(vec![fetch("ask")]),
                ..Meanwhile::default()
            };
            let asked = ask_once(&side, npm(json!({})), policy(), during).await;
            assert_eq!(asked.judged.len(), 1);
            assert_eq!(asked.answers, [decision("accept")]);
            assert_eq!(advice(&asked.person)[0].0, "changed-since");
            assert_eq!(asked.person.advised.len(), 1);
            side.write(&[]);
            let during = Meanwhile {
                judge: Some(vec![fetch("ask")]),
                person: Some(vec![fetch("deny"), fetch("ask")]),
            };
            let denied = ask_once(&side, npm(json!({})), policy(), during).await;
            assert_eq!(denied.person.asked.len(), 1);
            assert_eq!(denied.answers, [decision("decline")]);
        });
    }
}
