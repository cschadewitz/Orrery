//! `hooks-reads-1938.test.ts` (protocol 2.130): `hooks.list` and `hooks.get` behind the real guard, and
//! the change that `hooks.changed` is sent from. Synthetic credentials, ids and programs only.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::Principal;
use orrery_base::{Json, OrreryError, Result, json};
use orrery_control::hooks_model::{HooksChange, HooksModel, HooksModelOptions};
use orrery_core::config::parse_orrery_config;
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_core::hooks::{DeclaredHook, HookCommandVariables, HookDecisionValue, HookHandlerKind};
use orrery_hooks::hook_runner::{HookCompletion, HookContainmentKind};
use orrery_hooks::hooks::HookTrustReader;
use orrery_js::json::{stringify, to_value};
use orrery_model::{HookEventName, LifecycleEvent, OrreryConfig};
use orrery_protocol::generated::hooks as wire;
use orrery_protocol::{HOOKS_LIST_RESULT_SCHEMA, HooksGetResult, HooksListParams, HooksListResult};
use orrery_schema::Parse as _;
use orrery_store::{
    HookAttemptOutcomeCompletion, HookDeliveryHook, HookDeliveryOpen, HookDeliverySettle, HookDeliveryState,
    HookFailureReason, HookJournal, HookJournalCursor, HookJournalCursorSource, HookJournalWriteOptions,
    HookTrustCheck, HookUntrustedReason, InMemoryHookJournal, TrustedHook, hook_journal_id,
};
use orrery_testkit::local;

use crate::harness::{RUN, Served, generation};

const CANARY: &str = "secret-arg-canary";
const DELIVERY: &str = "hd_01JFZ0000000000000000000AB";
const DAEMON_DELIVERY: &str = "hd_01JFZ0000000000000000000AC";
const AT: &str = "2026-12-11T00:00:00.000Z";

fn config() -> OrreryConfig {
    let raw = json!({
        "version": 3,
        "experimental": { "hooks": true },
        "workspace": { "provider": "local", "root": "/work/hooks" },
        "hooks": {
            "http": { "allowedUrls": ["https://hooks.example.test/*"] },
            "list": [
                {
                    "id": "notify",
                    "event": ["run.finished", "step.finished"],
                    "match": { "workflow": "build-*" },
                    "command": { "program": "/opt/hooks/notify.sh", "args": [CANARY] },
                    "env": { "TOKEN": "literal-env-canary" },
                },
                {
                    "id": "webhook",
                    "event": "run.started",
                    "http": { "url": "https://hooks.example.test/in" },
                    "enabled": false,
                },
            ],
        },
    });
    parse_orrery_config(&raw).unwrap()
}

/// A trust store that holds `trusted`, or cannot be read.
struct Trust {
    trusted: Option<&'static str>,
    broken: bool,
}

#[async_trait(?Send)]
impl HookTrustReader for Trust {
    async fn check(&self, hook: &DeclaredHook, _: &HookCommandVariables) -> Result<HookTrustCheck> {
        if self.broken {
            return Err(OrreryError::plain(CANARY));
        }
        let r#ref = hook.r#ref.clone();
        if self.trusted != Some(&*r#ref) {
            let reason = HookUntrustedReason::Untrusted;
            return Ok(HookTrustCheck::Untrusted { r#ref, reason });
        }
        Ok(HookTrustCheck::Trusted(TrustedHook {
            r#ref,
            trust_hash: "sha256:x".to_owned(),
            program: None,
            program_digest: None,
            interpreter: None,
            server_definition: None,
        }))
    }
}

async fn journal_with_deliveries() -> InMemoryHookJournal {
    let journal = InMemoryHookJournal::new(None);
    let once = HookJournalWriteOptions::default;
    let opened = |delivery_id: &str, hook: &str, event, source, key: &str| HookDeliveryOpen {
        delivery_id: delivery_id.to_owned(),
        hook: HookDeliveryHook {
            r#ref: format!("daemon/{hook}"),
            id: hook.to_owned(),
        },
        event,
        cursor: HookJournalCursor {
            source,
            key: key.to_owned(),
            seq: 1,
            index: 0,
        },
        run_id: None,
        step_run_id: None,
        lifecycle: None,
        skipped: None,
    };
    let source = HookJournalCursorSource::Run;
    let id = hook_journal_id(source, RUN);
    let of_run = HookDeliveryOpen {
        run_id: Some(RUN.to_owned()),
        ..opened(DELIVERY, "notify", HookEventName::RunStarted, source, RUN)
    };
    journal.open(&id, of_run, once()).await.unwrap();
    journal.start(&id, DELIVERY, 1, once()).await.unwrap();
    let failed = HookDeliverySettle::Failed {
        reason: HookFailureReason::CompletionUnverified,
        outcome: None,
    };
    journal.settle(&id, DELIVERY, 1, failed, once()).await.unwrap();
    // The daemon's own journal: no run, so a config reader may see its outcome.
    let source = HookJournalCursorSource::Daemon;
    let event = json!({ "version": 1, "name": "daemon.started", "at": AT, "payload": {} });
    let of_daemon = HookDeliveryOpen {
        lifecycle: Some(LifecycleEvent::parse(&event).unwrap()),
        ..opened(
            DAEMON_DELIVERY,
            "webhook",
            HookEventName::DaemonStarted,
            source,
            "daemon",
        )
    };
    journal
        .open(&hook_journal_id(source, "daemon"), of_daemon, once())
        .await
        .unwrap();
    journal
}

struct Reads {
    served: Served,
    _flag: OnlyFeatures,
}

impl Reads {
    async fn new() -> Self {
        let flag = only_features(&["hooks"]);
        let options = HooksModelOptions {
            trust: Rc::new(Trust {
                trusted: Some("daemon/notify"),
                broken: false,
            }),
            journal: Some(Rc::new(journal_with_deliveries().await)),
            ..without_journal()
        };
        Reads {
            served: Served::new(options).await,
            _flag: flag,
        }
    }

    async fn list(&self, who: &Principal, params: Json) -> HooksListResult {
        self.served.ask(who, "hooks.list", params).await
    }

    async fn get(&self, who: &Principal, hook_ref: &str) -> HooksGetResult {
        self.served.ask(who, "hooks.get", json!({ "hookRef": hook_ref })).await
    }

    /// The references of the hooks the owner is given.
    async fn refs(&self, params: Json) -> Vec<String> {
        let listed = self.list(&self.served.who.owner, params).await;
        listed.hooks.into_iter().map(|hook| hook.hook_ref).collect()
    }
}

/// A model that has the configuration and nothing else: no hook is trusted and none has run.
fn without_journal() -> HooksModelOptions {
    let active = generation(&config());
    HooksModelOptions {
        generation: Rc::new(move || active.clone()),
        config_dir: "/work/config".to_owned(),
        trust: Rc::new(Trust {
            trusted: None,
            broken: false,
        }),
        journal: None,
        acts: None,
        clock: None,
    }
}

#[test]
fn answers_views_with_trust_and_the_last_outcome_and_never_a_command() {
    local(async {
        let reads = Reads::new().await;
        let owner = &reads.served.who.owner;
        let listed = reads.served.call(owner, "hooks.list", json!({})).await.unwrap();
        HOOKS_LIST_RESULT_SCHEMA.parse(&listed).unwrap();
        let at = |hook: usize| {
            let at = &listed["hooks"][hook]["lastOutcome"]["at"];
            assert!(at.is_string());
            at
        };
        assert_eq!(
            listed["hooks"],
            json!([
                {
                    "hookRef": "daemon/notify",
                    "hookId": "notify",
                    "scope": "daemon",
                    "source": "daemon",
                    "events": ["run.finished", "step.finished"],
                    "match": { "workflow": "build-*" },
                    "handler": "command",
                    "enabled": true,
                    "counted": true,
                    "trust": { "state": "trusted" },
                    "lastOutcome": {
                        "deliveryId": DELIVERY,
                        "event": "run.started",
                        "state": "failed",
                        "reasonCode": "completion-unverified",
                        "attempts": 1,
                        "runId": RUN,
                        "at": at(0),
                    },
                },
                {
                    "hookRef": "daemon/webhook",
                    "hookId": "webhook",
                    "scope": "daemon",
                    "source": "daemon",
                    "events": ["run.started"],
                    "handler": "http",
                    "enabled": false,
                    "counted": true,
                    "trust": { "state": "untrusted", "reason": "untrusted" },
                    "lastOutcome": {
                        "deliveryId": DAEMON_DELIVERY,
                        "event": "daemon.started",
                        "state": "pending",
                        "attempts": 0,
                        "at": at(1),
                    },
                },
            ])
        );
        let text = stringify(&listed);
        for leak in [CANARY, "literal-env-canary", "/opt/hooks", "hooks.example.test"] {
            assert!(!text.contains(leak), "{leak}");
        }

        assert_eq!(reads.refs(json!({ "event": "run.started" })).await, ["daemon/webhook"]);
        assert_eq!(reads.refs(json!({ "scope": "workflow" })).await, [""; 0]);

        let got = reads.get(owner, "daemon/notify").await;
        assert_eq!(got.hook.unwrap().hook_id, "notify");
        assert_eq!(reads.get(owner, "workflow/build-app/notify").await.hook, None);
    });
}

#[test]
fn gives_a_last_outcome_from_a_run_only_to_a_caller_that_may_read_that_run() {
    local(async {
        let reads = Reads::new().await;
        // What `who` sees: each hook's last delivery, that of `hooks.get`, and all the text of both.
        let outcomes = async |who: &Principal| {
            let listed = reads.list(who, json!({})).await;
            let got = reads.get(who, "daemon/notify").await;
            let text = format!("{}{}", to_value(&listed), to_value(&got));
            let hooks = listed.hooks.into_iter();
            let list: Vec<_> = hooks
                .map(|hook| (hook.hook_ref, hook.last_outcome.map(|last| last.delivery_id)))
                .collect();
            let get = got.hook.unwrap().last_outcome.map(|last| last.delivery_id);
            (list, get, text)
        };
        let of = |notify: Option<&str>| {
            vec![
                ("daemon/notify".to_owned(), notify.map(str::to_owned)),
                ("daemon/webhook".to_owned(), Some(DAEMON_DELIVERY.to_owned())),
            ]
        };
        let who = &reads.served.who;
        // `config.read` needs a whole-workspace scope, so the restricted reader is one without
        // `runs.read`. Definitions stay visible; the run's delivery, its run id and its activity do not.
        let (list, get, text) = outcomes(&who.config_only).await;
        assert_eq!((list, get), (of(None), None));
        assert!(!text.contains(RUN));
        assert!(!text.contains(DELIVERY));
        for who in [&who.config_all, &who.owner] {
            let (list, get, _) = outcomes(who).await;
            assert_eq!((list, get.as_deref()), (of(Some(DELIVERY)), Some(DELIVERY)));
        }
    });
}

#[test]
fn needs_the_permission_to_read_the_configuration() {
    local(async {
        let reads = Reads::new().await;
        for (method, params) in [
            ("hooks.list", json!({})),
            ("hooks.get", json!({ "hookRef": "daemon/notify" })),
        ] {
            let refusal = reads.served.refusal(&reads.served.who.reader, method, params).await;
            assert_eq!(refusal["code"], "AUTH_FORBIDDEN", "{method}");
        }
    });
}

#[test]
fn says_a_change_with_the_time_it_was_seen() {
    let _flag = only_features(&["hooks"]);
    let model = HooksModel::new(without_journal());
    let heard: Rc<RefCell<Vec<HooksChange>>> = Rc::default();
    let hears = heard.clone();
    let listening = model.on_change(move |change| hears.borrow_mut().push(change.clone()));
    model.changed_at(AT);
    assert_eq!(*heard.borrow(), [HooksChange { at: AT.to_owned() }]);
    drop(listening);
    model.changed();
    assert_eq!(heard.borrow().len(), 1);
}

#[test]
fn without_a_journal_no_hook_has_a_last_outcome_and_an_unreadable_trust_store_is_said_so() {
    local(async {
        let _flag = only_features(&["hooks"]);
        let model = HooksModel::new(HooksModelOptions {
            trust: Rc::new(Trust {
                trusted: None,
                broken: true,
            }),
            ..without_journal()
        });
        let listed = model.list(HooksListParams::default(), None).await.unwrap();
        assert_eq!(listed.hooks.len(), 2);
        for hook in &listed.hooks {
            assert_eq!(hook.last_outcome, None);
            assert_eq!(to_value(&hook.trust), json!({ "state": "unknown" }));
        }
        assert!(!stringify(&listed).contains(CANARY));
    });
}

/// A view says the journal's, the trust store's and the runner's words. A word that the wire does not
/// have would make the whole read fail.
#[test]
fn every_word_a_view_takes_from_elsewhere_is_one_of_the_wires() {
    macro_rules! known {
        ($($ours:ty => $($wire:ty),+;)+) => {
            $(for word in <$ours>::ALL {
                $(assert!(<$wire>::parse(word.as_str()).is_some(), "{word} in {}", stringify!($wire));)+
            })+
        };
    }
    known! {
        HookDeliveryState => wire::HookDeliveryViewState, wire::HookLastOutcomeState;
        HookJournalCursorSource => wire::HookDeliveryViewSource;
        HookAttemptOutcomeCompletion => wire::HookDeliveryViewCompletion;
        HookUntrustedReason => wire::HookTrustViewUntrustedReason;
        HookHandlerKind => wire::HookViewHandler;
        HookCompletion => wire::HooksTestResultCompletion;
        HookContainmentKind => wire::HooksTestResultContainment;
        HookDecisionValue => wire::HooksTestResultDecision;
    }
}

#[test]
fn every_field_of_a_matcher_is_shown_so_that_a_client_can_read_the_whole_list() {
    local(async {
        let _flag = only_features(&["hooks"]);
        let command = json!({ "program": "/opt/hooks/notify.sh" });
        let raw = json!({
            "version": 3,
            "experimental": { "hooks": true },
            "workspace": { "provider": "local", "root": "/work/hooks" },
            "hooks": { "list": [
                {
                    "id": "follow-ups",
                    "event": "prompt.pre",
                    "match": { "followUp": true, "node": ["write", "re*"] },
                    "command": command,
                },
                { "id": "firsts", "event": "prompt.pre", "match": { "followUp": false }, "command": command },
            ] },
        });
        let active = generation(&parse_orrery_config(&raw).unwrap());
        let served = Served::new(HooksModelOptions {
            generation: Rc::new(move || active.clone()),
            ..without_journal()
        })
        .await;
        let listed = served.call(&served.who.owner, "hooks.list", json!({})).await.unwrap();
        HOOKS_LIST_RESULT_SCHEMA.parse(&listed).unwrap();
        assert_eq!(
            [&listed["hooks"][0]["match"], &listed["hooks"][1]["match"]],
            [
                &json!({ "followUp": "true", "node": ["write", "re*"] }),
                &json!({ "followUp": "false" }),
            ]
        );
    });
}
