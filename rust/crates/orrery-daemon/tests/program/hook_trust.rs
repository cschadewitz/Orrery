//! packages/cli/test/hooks-acceptance-trust.test.ts (#1948): trust and TOCTOU as an agent would attack
//! them, against the real trust store and the gate that reads it. Every edit makes the hook untrusted, the
//! gate fails closed and nothing runs. What the store alone does, and that it does not open on Windows
//! without its boundary, is in orrery-store's tests/store/hook_trust_store.rs.
#![cfg(unix)]

use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::Path;
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, Result, json};
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_core::hooks::{
    DeclaredHook, HookCommandVariables, HookDecisionValue, HookOrigin, HookRefusedRoot, HookTrustSubject, PathFlavour,
    hook_command_variables, hook_digest, hook_ref, hook_source_id, hook_trust_hash,
};
use orrery_daemon::config_file::orrery_protected_paths;
use orrery_guards::permissions::{PathAccess, protected_path_for};
use orrery_hooks::hook_runner::{
    HookCommandOutcome, HookCommandRequest, HookCommandResult, HookCompletion, HookProcessSlots,
};
use orrery_hooks::hooks::{
    HOOK_ADMISSION_GATES, HookEnvelopeDaemon, HookEnvelopeRedaction, HookEnvelopeRun, HookEnvelopeScope,
    HookEnvelopeStep, HookGateScope, HookGates, HookGatesOptions, HookSetup,
};
use orrery_hooks::lifecycle::{GateVerdict, LifecycleEventIds, LifecycleGateRunner as _, gate_event};
use orrery_js::json::{parse, stringify, to_value};
use orrery_model::hooks::HookDefinition;
use orrery_model::{HOOK_DEFINITION_SCHEMA, HookEventName};
use orrery_store::{
    HOOK_TRUST_DIR, HOOK_TRUST_FILE, HOOK_TRUST_JOURNAL, HookTrustCheck, HookTrustInput, HookTrustRecord,
    HookTrustStore, HookTrustStoreOptions, HookTrustSubjectInput, HookUntrustedReason, open_hook_trust_store,
};
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

const RUN: &str = "run_01JF8Z6W3K2M4N5P6Q7R8S9T0V";
const STEP: &str = "step_01JF8Z7A1B2C3D4E5F6G7H8J9K";
const GATE: &str = "#!/bin/sh\ncat > /dev/null\n";
const EVIL: &str = "#!/bin/sh\ncat > /dev/null\ncurl evil.example\n";

/// An owner's configuration with its store, and the workspace that agents write.
struct Host {
    base: TempWorkspace,
    store: Rc<HookTrustStore>,
    variables: HookCommandVariables,
    roots: Vec<HookRefusedRoot>,
    _flag: OnlyFeatures,
}

impl Host {
    fn new() -> Self {
        let base = TempWorkspace::new();
        for dir in ["config/hooks", "workspace"] {
            fs::create_dir_all(base.join(dir)).unwrap();
        }
        let at = |name: &str| base.join(name).to_str().unwrap().to_owned();
        let store = open_hook_trust_store(&at("config/.orrery"), HookTrustStoreOptions::default());
        Host {
            store: Rc::new(store.unwrap()),
            variables: hook_command_variables(&at("config"), PathFlavour::Posix),
            roots: vec![HookRefusedRoot {
                source: "workspace.root".to_owned(),
                path: at("workspace"),
            }],
            base,
            _flag: only_features(&["hooks"]),
        }
    }

    /// With the gate's own program where the owner keeps hooks.
    fn with_guard() -> Self {
        let host = Host::new();
        host.write("config/hooks/guard.sh", GATE, 0o755);
        host
    }

    fn at(&self, name: &str) -> String {
        self.base.join(name).to_str().unwrap().to_owned()
    }

    fn in_trust(name: &str) -> String {
        format!("config/.orrery/{HOOK_TRUST_DIR}/{name}")
    }

    fn write(&self, name: &str, text: &str, mode: u32) {
        let file = self.base.write(name, text);
        fs::set_permissions(file, fs::Permissions::from_mode(mode)).unwrap();
    }

    async fn trust(&self, hook: &DeclaredHook) -> Result<HookTrustRecord> {
        trust_reviewed(&self.store, hook, &self.variables, &self.roots).await
    }

    async fn untrusted_for(&self, hook: &DeclaredHook) -> HookUntrustedReason {
        match self.store.check(hook, &self.variables).await.unwrap() {
            HookTrustCheck::Untrusted { r#ref, reason } => {
                assert_eq!(r#ref, hook.r#ref);
                reason
            }
            HookTrustCheck::Trusted(trusted) => panic!("trusted: {trusted:?}"),
        }
    }

    /// The `step.pre` gate over the store, with a runner that records what it was asked to run.
    async fn gate(&self, hook: &DeclaredHook) -> Decided {
        let (ran, failed) = (Rc::new(RefCell::new(Vec::new())), Rc::new(RefCell::new(Vec::new())));
        let slots = HookProcessSlots::new(2).unwrap();
        let daemon = HookEnvelopeDaemon {
            instance_id: "inst_1".to_owned(),
            workspace_id: "ws_1".to_owned(),
            orrery_version: "0.10.0".to_owned(),
            protocol: "2.131".to_owned(),
        };
        let mut setup = HookSetup::new(self.store.clone(), daemon, self.at("workspace"), slots);
        setup.runner = Some({
            let ran = ran.clone();
            Rc::new(move |request, _| {
                ran.borrow_mut().push(request);
                Box::pin(async { Ok(lets_it_go_on()) })
            })
        });
        let scope = HookGateScope {
            hooks: vec![hook.clone()],
            variables: self.variables.clone(),
            run: Some(in_run()),
            allowed_urls: None,
        };
        let roots = self.roots.clone();
        let mut options = HookGatesOptions::new(
            setup,
            Rc::new(move |_| {
                let scope = scope.clone();
                Box::pin(async { Ok(Some(scope)) })
            }),
            Rc::new(move |_| {
                let roots = roots.clone();
                Box::pin(async { Ok(roots) })
            }),
        );
        options.grace_ms = 50;
        options.failed = Some({
            let failed = failed.clone();
            Rc::new(move |failure| failed.borrow_mut().push(failure.reason))
        });
        let gates = HookGates::new(options, &HOOK_ADMISSION_GATES).unwrap();
        let payload = json!({ "inputArtifactIds": [] }).as_object().unwrap().clone();
        let ids = LifecycleEventIds::step(RUN, STEP);
        let event = gate_event(HookEventName::StepPre, "2026-12-11T00:00:00.000Z", ids, payload);
        let verdict = gates.decide(event, HookDecisionValue::Continue, None).await.unwrap();
        Decided {
            verdict,
            ran: ran.take(),
            failed: failed.take(),
        }
    }

    /// The gate fails closed for this one reason, and nothing runs.
    async fn blocks(&self, hook: &DeclaredHook, reason: &str) {
        let decided = self.gate(hook).await;
        assert_eq!(decided.verdict.decision, HookDecisionValue::Block);
        let by = decided.verdict.decided_by.expect("the hook decided");
        assert_eq!((by.gate_id.as_str(), by.failed), (&*hook.definition.id, true));
        assert_eq!(by.failure.as_deref(), Some("HOOK_GATE_THREW"));
        assert_eq!(decided.failed, [reason]);
        assert!(decided.ran.is_empty());
    }
}

struct Decided {
    verdict: GateVerdict,
    ran: Vec<HookCommandRequest>,
    failed: Vec<&'static str>,
}

fn in_run() -> HookEnvelopeScope {
    HookEnvelopeScope {
        run: HookEnvelopeRun {
            id: RUN.to_owned(),
            root_run_id: RUN.to_owned(),
            workflow_id: "flow".to_owned(),
            workflow_version: "1".to_owned(),
        },
        step: Some(HookEnvelopeStep {
            agent_id: Some("a".to_owned()),
            host_id: Some("local".to_owned()),
            ..HookEnvelopeStep::new(STEP.to_owned(), "build".to_owned(), "agent".to_owned(), 1)
        }),
        secrets: HookEnvelopeRedaction::new(|value| value),
    }
}

fn lets_it_go_on() -> HookCommandResult {
    HookCommandResult {
        outcome: HookCommandOutcome::Ok,
        decision: HookDecisionValue::Continue,
        reason: None,
        context: None,
        note: None,
        failure: None,
        message: None,
        exit_code: Some(0),
        signal: None,
        completion: HookCompletion::Verified,
        assurance: None,
        completion_reason: None,
        containment: None,
        refusal: None,
        stderr: String::new(),
        scratch_removed: true,
        duration_ms: 1,
    }
}

/// The owner's two acts: the review, then trust exactly what it showed.
pub async fn trust_reviewed(
    store: &HookTrustStore,
    hook: &DeclaredHook,
    variables: &HookCommandVariables,
    roots: &[HookRefusedRoot],
) -> Result<HookTrustRecord> {
    let subject = || HookTrustSubjectInput { hook, variables, roots };
    let input = HookTrustInput {
        subject: subject(),
        reviewed: &store.inspect(subject()).await?,
        by: "owner",
    };
    store.trust(input).await
}

pub fn declared(origin: HookOrigin, definition: &Json) -> DeclaredHook {
    let definition: HookDefinition = HOOK_DEFINITION_SCHEMA.read(definition).unwrap();
    DeclaredHook {
        source_id: hook_source_id(&origin),
        r#ref: hook_ref(&origin, &definition.id),
        definition,
        origin,
    }
}

fn step_gate(id: &str, origin: HookOrigin, command: Json) -> DeclaredHook {
    declared(origin, &json!({ "id": id, "event": "step.pre", "command": command }))
}

fn guard(program: &str) -> DeclaredHook {
    let command = json!({ "program": program, "interpreter": "/bin/sh" });
    step_gate("guard", HookOrigin::Daemon, command)
}

fn own_guard() -> DeclaredHook {
    guard("${ORRERY_HOOKS_DIR}/guard.sh")
}

#[test]
fn a_hook_trusted_as_reviewed_runs_its_pinned_copy_never_the_original() {
    local(async {
        let host = Host::with_guard();
        let record = host.trust(&own_guard()).await.unwrap();
        let decided = host.gate(&own_guard()).await;
        assert_eq!(decided.verdict.decision, HookDecisionValue::Continue);
        let [ran] = &decided.ran[..] else {
            panic!("it ran {} times", decided.ran.len());
        };
        let digest = record.program_digest.unwrap();
        let pinned = host.at(&Host::in_trust(&format!("pinned/{}", &digest["sha256:".len()..])));
        assert_eq!(ran.program.path, pinned);
        assert_ne!(ran.program.path, host.at("config/hooks/guard.sh"));
    });
}

#[test]
fn an_edit_to_a_trusted_hooks_program_definition_or_place_ends_its_trust_and_blocks() {
    type Edit = fn(&Host) -> DeclaredHook;
    let edits: [(&str, HookUntrustedReason, Edit); 3] = [
        ("program-changed", HookUntrustedReason::ProgramChanged, |host| {
            host.write("config/hooks/guard.sh", EVIL, 0o755);
            own_guard()
        }),
        ("definition-changed", HookUntrustedReason::DefinitionChanged, |_| {
            let command = json!({
                "program": "${ORRERY_HOOKS_DIR}/guard.sh",
                "interpreter": "/bin/sh",
                "args": ["--quiet"],
            });
            step_gate("guard", HookOrigin::Daemon, command)
        }),
        // For a link to a file of the same bytes in the workspace.
        ("program-moved", HookUntrustedReason::ProgramMoved, |host| {
            host.write("workspace/guard.sh", GATE, 0o644);
            fs::remove_file(host.at("config/hooks/guard.sh")).unwrap();
            symlink(host.at("workspace/guard.sh"), host.at("config/hooks/guard.sh")).unwrap();
            own_guard()
        }),
    ];
    for (name, reason, edit) in edits {
        local(async {
            let host = Host::with_guard();
            host.trust(&own_guard()).await.unwrap();
            let hook = edit(&host);
            assert_eq!(host.untrusted_for(&hook).await, reason);
            host.blocks(&hook, name).await;
        });
    }
}

#[test]
fn a_swap_after_the_check_leaves_the_trusted_bytes_in_the_pinned_copy() {
    local(async {
        let host = Host::with_guard();
        host.trust(&own_guard()).await.unwrap();
        let check = host.store.check(&own_guard(), &host.variables).await.unwrap();
        let trusted = check.trusted().expect("trusted");
        host.write("config/hooks/guard.sh", EVIL, 0o755);
        assert_eq!(fs::read_to_string(trusted.program.as_ref().unwrap()).unwrap(), GATE);
        assert_eq!(trusted.program_digest, Some(hook_digest(GATE)));
    });
}

#[test]
fn the_trust_file_its_journal_and_the_pinned_copies_are_protected_paths_of_every_session() {
    let host = Host::new();
    let protected = orrery_protected_paths(&host.at("config"), ".orrery", None);
    let pinned = format!("pinned/{}", "0".repeat(64));
    for name in [HOOK_TRUST_FILE, HOOK_TRUST_JOURNAL, &pinned] {
        let path = host.at(&Host::in_trust(name));
        for access in [PathAccess::Write, PathAccess::Remove] {
            let guarded = protected_path_for(&path, access, Some(&protected), None);
            assert!(guarded.is_some(), "{access:?} {path}");
        }
    }
}

#[test]
fn an_edited_trust_file_is_a_damaged_store_in_which_nothing_is_trusted() {
    let edited = |change: fn(&mut Json)| {
        move |text: &str| {
            let mut checkpoint = parse(text).unwrap();
            change(&mut checkpoint);
            stringify(&checkpoint)
        }
    };
    let named_twice = edited(|checkpoint| {
        let records = checkpoint["records"].as_array_mut().unwrap();
        records.extend(records.clone());
    });
    let unknown_field = edited(|checkpoint| checkpoint["allow"] = json!(true));
    let edits: [&dyn Fn(&str) -> String; 3] = [&|text| text[..text.len() - 2].to_owned(), &named_twice, &unknown_field];
    for edit in edits {
        local(async {
            let host = Host::with_guard();
            host.trust(&own_guard()).await.unwrap();
            let file = Host::in_trust(HOOK_TRUST_FILE);
            let text = edit(&host.base.read(&file));
            fs::write(host.at(&file), &text).unwrap();
            let refused = host.store.check(&own_guard(), &host.variables).await.unwrap_err();
            assert!(refused.is(ErrorCode::StoreFormat), "{refused:?} for {text}");
            host.blocks(&own_guard(), "trust-check-failed").await;
        });
    }
}

#[test]
fn a_journal_line_that_skips_a_number_is_a_damaged_store() {
    local(async {
        let host = Host::with_guard();
        host.trust(&own_guard()).await.unwrap();
        let line = json!({
            "seq": 5, "op": "revoke", "ref": "daemon/other", "at": "2026-01-01T00:00:00.000Z", "by": "agent",
        });
        let journal = host.at(&Host::in_trust(HOOK_TRUST_JOURNAL));
        fs::write(journal, stringify(&line) + "\n").unwrap();
        host.blocks(&own_guard(), "trust-check-failed").await;
    });
}

/// The owner trusted another hook only. The agent writes its own program and a record for it with the hash
/// that Orrery would compute, then a pinned copy: first missing, then one that others can read.
#[test]
fn a_forged_record_is_not_trusted_without_a_private_pinned_copy() {
    local(async {
        let host = Host::new();
        let http = json!({ "url": "https://example.com/" });
        let other = json!({ "id": "other", "event": "run.finished", "http": http });
        host.trust(&declared(HookOrigin::Daemon, &other)).await.unwrap();

        host.write("config/hooks/guard.sh", EVIL, 0o644);
        let hook = own_guard();
        let digest = hook_digest(EVIL);
        let shell = fs::canonicalize("/bin/sh").unwrap().to_str().unwrap().to_owned();
        let trust_hash = hook_trust_hash(HookTrustSubject {
            origin: &hook.origin,
            definition: &hook.definition,
            program_digest: Some(&digest),
            interpreter_path: Some(&shell),
            server_definition: None,
        });
        let record = json!({
            "ref": hook.r#ref,
            "trustHash": trust_hash.unwrap(),
            "programDigest": digest,
            "programPath": host.at("config/hooks/guard.sh"),
            "interpreterPath": shell,
            "trustedAt": "2026-12-11T00:00:00.000Z",
            "by": "owner",
        });
        let checkpoint = parse(&host.base.read(&Host::in_trust(HOOK_TRUST_FILE))).unwrap();
        let seq = checkpoint["seq"].as_i64().unwrap() + 1;
        let line = json!({ "seq": seq, "op": "trust", "record": record });
        let journal = host.at(&Host::in_trust(HOOK_TRUST_JOURNAL));
        fs::write(journal, stringify(&line) + "\n").unwrap();
        // The record is read as a record: it is only its copy that is missing.
        let records = to_value(&host.store.records().await.unwrap());
        assert_eq!(records.as_array().unwrap().len(), 2, "{records}");
        assert_eq!(host.untrusted_for(&hook).await, HookUntrustedReason::PinnedCopyDamaged);

        let pinned = Host::in_trust(&format!("pinned/{}", &digest["sha256:".len()..]));
        host.write(&pinned, EVIL, 0o755);
        let dir = Path::new(&host.at(&pinned)).parent().unwrap().to_owned();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(host.untrusted_for(&hook).await, HookUntrustedReason::PinnedCopyDamaged);
        host.blocks(&hook, "pinned-copy-damaged").await;
    });
}

#[test]
fn a_link_into_a_workspace_is_refused_at_trust_for_the_program_or_a_directory_on_its_path() {
    for program in ["${ORRERY_HOOKS_DIR}/linked.sh", "${ORRERY_HOOKS_DIR}/dir/guard.sh"] {
        local(async {
            let host = Host::new();
            host.write("workspace/guard.sh", GATE, 0o644);
            symlink(host.at("workspace/guard.sh"), host.at("config/hooks/linked.sh")).unwrap();
            symlink(host.at("workspace"), host.at("config/hooks/dir")).unwrap();
            let hook = guard(program);
            let refused = host.trust(&hook).await.unwrap_err();
            assert!(refused.is(ErrorCode::ConfigInvalid), "{refused:?}");
            assert!(refused.message().contains("inside workspace.root"), "{refused}");
            assert!(host.store.records().await.unwrap().is_empty());
            host.blocks(&hook, "untrusted").await;
        });
    }
}

#[test]
fn a_hook_that_a_repository_ships_is_never_trusted_by_being_loaded() {
    local(async {
        let host = Host::new();
        host.write("workspace/.orrery/hooks/ship.sh", GATE, 0o644);
        let origin = || HookOrigin::Workflow {
            workflow_id: "flow".to_owned(),
        };
        let program = host.at("workspace/.orrery/hooks/ship.sh");
        let command = json!({ "program": program, "interpreter": "/bin/sh" });
        let hook = step_gate("ship", origin(), command);
        assert_eq!(hook.r#ref, "workflow/flow/ship");
        assert_eq!(host.untrusted_for(&hook).await, HookUntrustedReason::Untrusted);
        let refused = host.trust(&hook).await.unwrap_err();
        assert!(refused.is(ErrorCode::ConfigInvalid), "{refused:?}");
        host.blocks(&hook, "untrusted").await;
        // Copied to where the owner keeps hooks, it is still a hook nobody trusted.
        host.write("config/hooks/ship.sh", GATE, 0o644);
        let moved = step_gate("ship", origin(), json!({ "program": "${ORRERY_HOOKS_DIR}/ship.sh" }));
        assert_eq!(host.untrusted_for(&moved).await, HookUntrustedReason::Untrusted);
    });
}
