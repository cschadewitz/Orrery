//! `memory_search` and `memory_propose`: the project memory tools of a coordinator's session, over the
//! daemon of `memory`.
//!
//! From packages/daemon/test/coordinator-memory-1905.test.ts.

use orrery_base::json;
use orrery_coordinator::gateway::ActionApproval;
use orrery_core::memory::MemorySessionPlace;
use orrery_js::json::{parse, stringify, to_value};
use orrery_memory::MemoryBriefLimits;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::memory::{SECRET, SHARED_NOTE, Setup, both_on, revoke, setup};
use crate::scripted::{call, say, text_of};
use crate::support::{AGENT, WORKSPACE, assert_includes};

// `memory_search`.

#[test]
fn a_search_is_a_read_over_what_the_brief_could_draw_on_journaled_by_digest_and_entry_ids() {
    local(async {
        let _on = both_on();
        let search = call("memory_search", json!({ "query": "integration suite" }));
        let options = Setup {
            turns: vec![vec![search, say("ok")]],
            ..Setup::default()
        };
        let s = setup(options).await;
        let thread = s.open().await;
        s.turn(&thread, "What do we know?").await;
        let session = s.first();
        for tool in ["memory_search", "memory_propose"] {
            assert!(
                session.tools.iter().any(|offered| offered == tool),
                "{:?}",
                session.tools
            );
        }
        {
            let calls = session.calls.borrow();
            let answer = &calls[0].1;
            assert_eq!(answer.is_error, None);
            assert!(text_of(answer).contains("integration suite"), "{}", text_of(answer));
        }
        let made = s.journal.first_call(&thread).await;
        assert_eq!(made["tool"], json!("memory_search"));
        assert_eq!(made["result"]["outcome"], json!("ok"));
        let digest = made["result"]["resultDigest"].as_str().unwrap();
        assert!(digest.starts_with("sha256:"), "{digest}");
        let refs = made["result"]["refs"].as_array().unwrap();
        let [found] = refs.as_slice() else { panic!("{refs:?}") };
        assert!(found.as_str().unwrap().starts_with("mem_"), "{found}");
        assert_eq!(made["delivery"]["outcome"], json!("delivered"));
        let raw = stringify(&to_value(&s.journal.events(&thread).await));
        assert!(!raw.contains(SHARED_NOTE), "{raw}");
        s.close().await;
    });
}

#[test]
fn a_search_is_not_offered_while_the_owner_keeps_search_off_for_steps_and_a_call_is_refused() {
    local(async {
        let _on = both_on();
        let mut options = Setup::hanging();
        options.memory.search = Some(false);
        let s = setup(options).await;
        let session = s.hanging().await;
        assert!(!session.tools().contains(&"memory_search"), "{:?}", session.tools());
        let answer = session.refused("memory_search", json!({ "query": "suite" })).await;
        assert!(answer.contains("NOT_SUPPORTED"), "{answer}");
        s.close().await;
    });
}

#[test]
fn a_search_is_refused_once_turned_off_after_the_session_opened() {
    local(async {
        let _on = both_on();
        let s = setup(Setup::hanging()).await;
        let session = s.hanging().await;
        s.settings.borrow_mut().search = Some(false);
        session.refused("memory_search", json!({ "query": "suite" })).await;
        s.close().await;
    });
}

// `memory_propose`.

#[test]
fn a_proposal_lands_for_the_owner_to_accept_private_inferred_and_traceable_to_the_call() {
    local(async {
        let _on = both_on();
        let s = setup(Setup::hanging()).await;
        let session = s.hanging().await;
        let note = json!({
            "kind": "lesson",
            "text": format!("Never paste {SECRET} into a prompt."),
            "why": "it leaked once",
            "topic": "secrets",
        });
        let answer = session.call("memory_propose", note).await;
        assert_eq!(answer.is_error, None, "{}", text_of(&answer));
        let proposed = parse(&text_of(&answer)).unwrap()["proposed"].clone();

        let listed = s.owner("memory.list", json!({})).await;
        let entries = listed["entries"].as_array().unwrap();
        let entry = entries.iter().find(|entry| entry["id"] == proposed).unwrap();
        assert_includes(
            entry,
            json!({
                "status": "proposed",
                "trust": "inferred",
                "visibility": "private",
                "owner": { "kind": "user" },
                "origin": { "kind": "agent", "actor": AGENT },
            }),
        );
        let text = entry["text"].as_str().unwrap();
        assert!(!text.contains(SECRET), "{text}");
        assert!(text.contains("[REDACTED]"), "{text}");
        let made = s.journal.first_call(&session.thread).await;
        let of_the_call = format!("{}/{}", session.thread, made["id"].as_str().unwrap());
        assert_eq!(entry["sources"].as_array().map(Vec::len), Some(1));
        assert_includes(&entry["sources"][0], json!({ "kind": "event", "ref": of_the_call }));
        assert_includes(&made["result"], json!({ "outcome": "ok", "refs": [proposed] }));
        // It waits for a person: in the digest's waiting list, and in no brief or search.
        let digest = s.owner("memory.digest", json!({})).await;
        let waiting = digest["waiting"].as_array().unwrap();
        assert!(waiting.iter().any(|entry| entry["id"] == proposed), "{waiting:?}");
        let place = MemorySessionPlace {
            workspace: WORKSPACE.to_owned(),
            repo: None,
        };
        let limits = MemoryBriefLimits {
            allow_private: true,
            ..MemoryBriefLimits::default()
        };
        let brief = s.service.brief_for_actor(&s.owner_actor, &place, limits).await;
        let told = to_value(&brief.unwrap().expect("a brief").record.entries);
        let told = told.as_array().unwrap();
        assert!(!told.iter().any(|entry| entry["id"] == proposed), "{told:?}");
        // A person accepts it through the memory review's own method.
        let accepted = s.owner("memory.accept", json!({ "id": proposed })).await;
        assert_eq!(accepted["entry"]["status"], json!("active"));
        s.close().await;
    });
}

#[test]
fn a_proposal_names_no_daemon_a_call_that_targets_one_is_refused_and_writes_nothing() {
    local(async {
        let _on = both_on();
        let s = setup(Setup::hanging()).await;
        let session = s.hanging().await;
        let count = async || {
            let listed = s.owner("memory.list", json!({})).await;
            listed["entries"].as_array().unwrap().len()
        };
        let before = count().await;
        for (name, value) in [
            ("target", json!({ "daemonId": "linked-1" })),
            ("daemon", json!("linked-1")),
        ] {
            let mut note = json!({ "kind": "lesson", "text": "x" });
            note[name] = value.clone();
            let answer = session.refused("memory_propose", note).await;
            assert!(answer.contains("PROTOCOL_MESSAGE"), "{answer}");
            let mut query = json!({ "query": "suite" });
            query[name] = value;
            session.refused("memory_search", query).await;
        }
        assert_eq!(count().await, before);
        s.close().await;
    });
}

#[test]
fn a_proposal_is_not_offered_to_a_thread_owner_who_is_nobody_to_memory() {
    local(async {
        let _on = both_on();
        let s = setup(Setup::hanging()).await;
        let session = s.hanging_as(&s.bounded).await;
        assert!(session.tools().contains(&"memory_search"), "{:?}", session.tools());
        assert!(!session.tools().contains(&"memory_propose"), "{:?}", session.tools());
        session
            .refused("memory_propose", json!({ "kind": "lesson", "text": "x" }))
            .await;
        s.close().await;
    });
}

#[test]
fn a_proposal_is_not_offered_while_the_owner_keeps_proposals_off_for_steps() {
    local(async {
        let _on = both_on();
        let mut options = Setup::hanging();
        options.memory.marks = Some(false);
        let s = setup(options).await;
        let session = s.hanging().await;
        assert!(!session.tools().contains(&"memory_propose"), "{:?}", session.tools());
        s.close().await;
    });
}

#[test]
fn a_proposal_is_not_offered_and_a_call_is_refused_while_the_approvals_deny_mutations() {
    local(async {
        let _on = both_on();
        let options = Setup {
            mutate: ActionApproval::Deny,
            ..Setup::hanging()
        };
        let s = setup(options).await;
        let session = s.hanging().await;
        assert!(session.tools().contains(&"memory_search"), "{:?}", session.tools());
        assert!(!session.tools().contains(&"memory_propose"), "{:?}", session.tools());
        let before = s.entries().await;
        let answer = session
            .refused("memory_propose", json!({ "kind": "lesson", "text": "x" }))
            .await;
        assert!(answer.contains("NOT_SUPPORTED"), "{answer}");
        assert_eq!(s.entries().await, before);
        s.close().await;
    });
}

#[test]
fn mutations_denied_as_the_memory_journals_lock_is_taken_refused_there_nothing_is_written() {
    local(async {
        let _on = both_on();
        let s = setup(Setup::hanging()).await;
        let session = s.hanging().await;
        let before = s.entries().await;
        let approvals = s.approvals.clone();
        *s.under_the_lock.borrow_mut() = Some(Box::new(move || {
            approvals.borrow_mut().mutate = Some(ActionApproval::Deny);
        }));
        let answer = session
            .refused("memory_propose", json!({ "kind": "lesson", "text": "late" }))
            .await;
        assert!(s.under_the_lock.borrow().is_none(), "the lock was never taken");
        assert!(answer.contains("NOT_SUPPORTED"), "{answer}");
        assert_eq!(s.entries().await, before);
        let made = s.journal.first_call(&session.thread).await;
        assert_includes(&made["result"], json!({ "outcome": "denied", "code": "NOT_SUPPORTED" }));
        s.close().await;
    });
}

#[test]
fn checks_the_owners_credential_again_under_the_memory_journals_lock_revoked_there_nothing_is_written() {
    local(async {
        let _on = both_on();
        let s = setup(Setup::hanging()).await;
        let session = s.hanging().await;
        let before = s.entries().await;
        // Revoked after every earlier check passed, as the journal's lock is taken: only the guard sees it.
        let (credentials, owner) = (s.s.daemon.credentials.clone(), s.owner_actor.clone());
        *s.under_the_lock.borrow_mut() = Some(Box::new(move || revoke(&credentials, &owner)));
        let answer = session
            .refused("memory_propose", json!({ "kind": "lesson", "text": "late" }))
            .await;
        assert!(s.under_the_lock.borrow().is_none(), "the lock was never taken");
        assert!(answer.contains("AUTH_INVALID"), "{answer}");
        assert_eq!(s.entries_seen_with_another_credential().await, before);
        let made = s.journal.first_call(&session.thread).await;
        assert_includes(&made["result"], json!({ "outcome": "denied", "code": "AUTH_INVALID" }));
        s.close().await;
    });
}

#[test]
fn refuses_a_proposal_made_after_its_turn_ended_and_writes_nothing() {
    local(async {
        let _on = both_on();
        let s = setup(Setup::hanging()).await;
        let session = s.hanging().await;
        let turn = s.journal.thread(&session.thread).await.running_turn.expect("a turn");
        let cancel = json!({ "threadId": session.thread, "turnId": turn });
        s.owner("coordinator.cancelTurn", cancel).await;
        let before = s.entries().await;
        session
            .refused("memory_propose", json!({ "kind": "lesson", "text": "late" }))
            .await;
        assert_eq!(s.entries().await, before);
        s.close().await;
    });
}
