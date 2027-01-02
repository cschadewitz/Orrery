//! packages/engine/test/peers-service.test.ts.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use orrery_base::{AbortController, ErrorCode, OrreryError, json};
use orrery_core::peers::*;
use orrery_model::*;
use orrery_peers::{PeerAuditAction, PeerAuditFact, PeerBindingKind, PeerLifecycleEvent, PeerLifecycleKind};
use orrery_testkit::{local, local_paused, settle};
use pretty_assertions::assert_eq;

use super::support::*;

const NOBODY: &str = "msg_ZZZZZZZZZZZZZZZZZZZZZZZZZZ";

// ------------------------------------------------------------ the fake's contract

#[test]
fn gives_the_same_address_to_a_re_registration_and_never_reopens_a_closed_participant() {
    local(async {
        let t = Peers::new();
        let a = t.join("api").await;
        assert_eq!(t.join("api").await.participant_id, a.participant_id);
        t.close(&a, PeerCloseReason::StepCompleted).await.unwrap();
        assert_eq!(code(t.try_join(registration("api")).await), "PEER_CLOSED");
    });
}

#[test]
fn refuses_reserved_kinds() {
    local(async {
        let t = Peers::new();
        let coord = PeerRegistration {
            binding: PeerBindingPrincipal::new("p".into()).into(),
            ..registration("coord")
        };
        assert_eq!(code(t.try_join(coord).await), "PEER_UNSUPPORTED");
        let puller = PeerRegistration {
            delivery_mode: PeerDeliveryMode::Pull,
            ..registration("puller")
        };
        assert_eq!(code(t.try_join(puller).await), "PEER_INVALID");
    });
}

#[test]
fn discovers_only_members_of_shared_groups_and_hides_the_rest_as_missing() {
    local(async {
        let t = Peers::new();
        let (a, b) = (t.join("api").await, t.join("web").await);
        let outsider = PeerRegistration {
            groups: vec!["ops-team".into()],
            ..registration("ops")
        };
        let outsider = t.try_join(outsider).await.unwrap();
        let page = t.service.discover(&a, PeerPageRequest::default()).await.unwrap();
        let ids: Vec<_> = page.items.iter().map(|entry| &entry.participant_id).collect();
        assert_eq!(ids, [&b.participant_id]);
        assert_eq!(code(t.try_send(&a, &[&outsider], "hi", |_| {}).await), "PEER_NOT_FOUND");
        let nobody = PeerCaller {
            participant_id: format!("peer_{}", "Z".repeat(26)),
            ..outsider
        };
        assert_eq!(code(t.try_send(&a, &[&nobody], "hi", |_| {}).await), "PEER_NOT_FOUND");
    });
}

#[test]
fn delivers_once_per_key_refuses_the_key_reused_for_other_content_and_keeps_per_recipient_order() {
    local(async {
        let t = Peers::new();
        let (a, b) = (t.join("api").await, t.join("web").await);
        let send = async |body: &str, key: &str| t.service.send(&a, message(&[&b], body, key)).await;
        let first = send("one", "k1").await.unwrap();
        let again = send("one", "k1").await.unwrap();
        assert_eq!((again.message_id, again.replayed), (first.message_id, true));
        assert_eq!(code(send("two", "k1").await), "PEER_IDEMPOTENCY_CONFLICT");
        // The key comes before the recipient: the delegation bridge asks by this whether one is held.
        let to_itself = async |key: &str| code(t.service.send(&a, message(&[&a], "one", key)).await);
        assert_eq!(to_itself("k1").await, "PEER_IDEMPOTENCY_CONFLICT");
        assert_eq!(to_itself("k2").await, "PEER_NOT_FOUND");
        send("two", "k2").await.unwrap();
        let urgent = PeerSendInput {
            priority: Some(PeerPriority::High),
            ..message(&[&b], "urgent", "k3")
        };
        t.service.send(&a, urgent).await.unwrap();
        let batch = t.claim(&b, PeerDeliveredVia::Tools).await;
        assert_eq!(bodies(&batch), ["urgent", "one", "two"]);
        assert_eq!(batch.messages[0].sender.participant_id, a.participant_id);
    });
}

#[test]
fn moves_a_delivery_through_claimed_received_and_acknowledged_and_fences_an_old_generation() {
    local(async {
        let t = Peers::new();
        let (a, b) = (t.join("api").await, t.join("web").await);
        let id = t.send(&a, &[&b], "hello").await;
        let batch = t.claim(&b, PeerDeliveredVia::Tools).await;
        let replaced = t.advance_generation(&b, "step_web_2").await.unwrap();
        let claim = batch.claim_id.unwrap();
        assert_eq!(code(t.service.confirm(&b, &claim).await), "PEER_STALE");
        let current = PeerCaller {
            generation: replaced.generation,
            ..b.clone()
        };
        let again = t.claim(&current, PeerDeliveredVia::Tools).await;
        assert_eq!(
            (&again.messages[0].message_id, again.messages[0].redelivery),
            (&id, true)
        );
        (t.service.confirm(&current, &again.claim_id.unwrap())).await.unwrap();
        let ack = t.service.acknowledge(&current, &[id.clone(), NOBODY.into()]).await;
        let expected = PeerAckResult {
            acknowledged: vec![id.clone()],
            not_acknowledged: vec![NOBODY.into()],
        };
        assert_eq!(ack.unwrap(), expected);
        assert_eq!(t.delivery_state(&id, &b).await, PeerDeliveryState::Acknowledged);
    });
}

#[test]
fn lapses_an_unconfirmed_claim_at_its_deadline_and_expires_a_message_at_its_time_to_live() {
    local(async {
        let t = Peers::limited(json!({ "claimTtlMs": 1_000, "ttlMs": 10_000 }));
        let (a, b) = (t.join("api").await, t.join("web").await);
        let id = t.send(&a, &[&b], "hello").await;
        let batch = t.claim(&b, PeerDeliveredVia::Checkpoint).await;
        t.clock.advance(1_000);
        assert_eq!(
            code(t.service.confirm(&b, &batch.claim_id.unwrap()).await),
            "PEER_STALE"
        );
        t.clock.advance(10_000);
        t.service.sweep(&scope_id()).await.unwrap();
        assert_eq!(t.delivery_state(&id, &b).await, PeerDeliveryState::Expired);
    });
}

#[test]
fn names_the_limit_it_refuses_with() {
    local(async {
        let t = Peers::limited(json!({ "mailboxDepth": 1, "maxBodyBytes": 4 }));
        let (a, b) = (t.join("api").await, t.join("web").await);
        t.send(&a, &[&b], "ok").await;
        let full = t.try_send(&a, &[&b], "ok", |_| {}).await;
        assert!(refused_with(full, ErrorCode::PeerLimit, "limit", "mailboxDepth"));
        let long = t.service.send(&a, message(&[&b], "too long", "long")).await;
        assert!(refused_with(long, ErrorCode::PeerLimit, "limit", "maxBodyBytes"));
    });
}

#[test]
fn lets_cancel_win_before_receipt_and_refuses_it_after() {
    local(async {
        let t = Peers::new();
        let (a, b) = (t.join("api").await, t.join("web").await);
        let first = t.send(&a, &[&b], "one").await;
        let operator = PeerCancelActor::Operator {
            principal_id: "owner".into(),
        };
        t.service.cancel(&scope_id(), &first, operator).await.unwrap();
        assert_eq!(t.claim(&b, PeerDeliveredVia::Tools).await.messages, []);
        let second = t.send(&a, &[&b], "two").await;
        let batch = t.claim(&b, PeerDeliveredVia::Tools).await;
        t.service.confirm(&b, &batch.claim_id.unwrap()).await.unwrap();
        let sender = PeerCancelActor::Sender { caller: a };
        assert_eq!(code(t.service.cancel(&scope_id(), &second, sender).await), "PEER_STATE");
    });
}

#[test]
fn makes_pending_deliveries_undeliverable_when_the_recipient_closes() {
    local(async {
        let t = Peers::new();
        let (a, b) = (t.join("api").await, t.join("web").await);
        let id = t.send(&a, &[&b], "late").await;
        t.close(&b, PeerCloseReason::StepCompleted).await.unwrap();
        let delivery = t.delivery(&id, &b).await;
        assert_eq!(delivery.state, PeerDeliveryState::Undeliverable);
        assert_eq!(
            delivery.undeliverable_reason,
            Some(PeerUndeliverableReason::RecipientClosed)
        );
        assert_eq!(code(t.try_send(&a, &[&b], "again", |_| {}).await), "PEER_CLOSED");
    });
}

fn waiting(t: &Peers, caller: &PeerCaller, options: PeerWaitOptions) -> WaitHandle {
    let (service, caller) = (t.service.clone(), caller.clone());
    start(async move { service.wait(&caller, options).await })
}

type WaitHandle = tokio::task::JoinHandle<orrery_base::Result<PeerWaitOutcome>>;

const A_MINUTE: PeerWaitOptions = PeerWaitOptions {
    timeout_ms: 60_000,
    signal: None,
};

#[test]
fn wakes_a_waiter_on_a_new_message_times_out_as_an_answer_and_ends_on_abort() {
    local_paused(async {
        let t = Peers::new();
        let (a, b) = (t.join("api").await, t.join("web").await);
        let short = PeerWaitOptions {
            timeout_ms: 5,
            signal: None,
        };
        assert_eq!(t.service.wait(&b, short).await.unwrap(), PeerWaitOutcome::Timeout);
        // The signal ends a wait before it began, and one that waits.
        for begun in [false, true] {
            let controller = AbortController::new();
            let options = PeerWaitOptions {
                signal: Some(controller.signal()),
                ..A_MINUTE
            };
            let cancelled = waiting(&t, &b, options);
            if begun {
                settle().await;
            }
            controller.abort_default();
            assert_eq!(cancelled.await.unwrap().unwrap(), PeerWaitOutcome::Cancelled);
        }
        for begun in [false, true] {
            let woken = waiting(&t, &b, A_MINUTE);
            if begun {
                settle().await;
            }
            t.send(&a, &[&b], "ping").await;
            assert_eq!(woken.await.unwrap().unwrap(), PeerWaitOutcome::Ready { pending: 1 });
            let batch = t.claim(&b, PeerDeliveredVia::Tools).await;
            t.service.confirm(&b, &batch.claim_id.unwrap()).await.unwrap();
        }
    });
}

#[test]
fn answers_a_wait_whose_message_arrives_between_its_first_look_and_its_waiting() {
    local_paused(async {
        let t = Rc::new(Peers::new());
        let (a, b) = (t.join("api").await, t.join("web").await);
        // The wait reads the scope twice before it waits: to admit its caller, then to look for mail.
        let sent = {
            let (t, b) = (t.clone(), b.clone());
            async move { drop(t.send(&a, &[&b], "hello").await) }
        };
        *t.journal.after_reads.borrow_mut() = Some((2, Box::pin(sent)));
        let options = PeerWaitOptions {
            timeout_ms: 500,
            signal: None,
        };
        let answered = t.service.wait(&b, options).await.unwrap();
        assert_eq!(answered, PeerWaitOutcome::Ready { pending: 1 });
    });
}

#[test]
fn keeps_bodies_out_of_the_operators_message_list_and_reports_presence_and_queue_depth() {
    local(async {
        let presence = Rc::new(RefCell::new(HashMap::new()));
        let t = Peers::with(|options| {
            let presence = presence.clone();
            options.presence = Some(Rc::new(move |participant: std::sync::Arc<PeerParticipant>, _| {
                let known = presence.borrow().get(&participant.participant_id).copied();
                Box::pin(async move { Ok(known.unwrap_or(PeerPresence::Unknown)) })
            }));
        });
        let (a, b) = (t.join("api").await, t.join("web").await);
        t.send(&a, &[&b], "the body").await;
        (presence.borrow_mut()).insert(b.participant_id.clone(), PeerPresence::Busy);
        let filter = PeerMessageFilter {
            participant_id: Some(b.participant_id.clone()),
            ..PeerMessageFilter::default()
        };
        let page = t.service.messages(&scope_id(), filter).await.unwrap();
        assert_eq!(page.items[0].envelope.body, "");
        let snapshots = t.service.participants(&scope_id()).await.unwrap();
        let b = (snapshots.iter()).find(|s| s.participant.participant_id == b.participant_id);
        let b = b.unwrap();
        assert_eq!((b.presence, b.queue_depth), (PeerPresence::Busy, Some(1)));
        assert_eq!(b.oldest_pending_at, Some(Some("2026-12-10T00:00:00.000Z".into())));
    });
}

fn refs(ids: &[&str]) -> Vec<PeerArtifactRef> {
    ids.iter().map(|id| PeerArtifactRef::new((*id).into())).collect()
}

#[test]
fn drops_artifact_references_the_recipient_may_not_read_and_says_how_many() {
    local(async {
        let t = Peers::with(|options| {
            options.artifact_visible = Some(Rc::new(|reference, viewer| {
                Box::pin(async move { Ok(reference.artifact_id != "art_hidden" || viewer.label == "api") })
            }));
        });
        let (a, b) = (t.join("api").await, t.join("web").await);
        let see = PeerSendInput {
            artifact_refs: refs(&["art_seen", "art_hidden"]),
            ..message(&[&b], "see these", "refs")
        };
        t.service.send(&a, see).await.unwrap();
        let batch = t.claim(&b, PeerDeliveredVia::Tools).await;
        assert_eq!(batch.messages[0].artifact_refs, refs(&["art_seen"]));
        assert_eq!(batch.messages[0].dropped_refs, 1);
        // Holding an id grants nothing: the sender must be able to read what it refers to.
        let steal = PeerSendInput {
            artifact_refs: refs(&["art_hidden"]),
            ..message(&[&a], "this one", "steal")
        };
        assert_eq!(code(t.service.send(&b, steal).await), "PEER_NOT_FOUND");
    });
}

#[test]
fn refuses_a_caller_of_a_stale_generation() {
    local(async {
        let t = Peers::new();
        let a = t.join("api").await;
        t.advance_generation(&a, "step_api_2").await.unwrap();
        assert_eq!(
            code(t.service.discover(&a, PeerPageRequest::default()).await),
            "PEER_STALE"
        );
    });
}

#[test]
fn tells_subscribers_a_scope_changed_naming_nothing_else() {
    local(async {
        let t = Peers::new();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let stop = t.service.on_change({
            let changes = changes.clone();
            Rc::new(move |change| changes.borrow_mut().push(change.clone()))
        });
        t.join("api").await;
        stop.end();
        t.join("web").await;
        let scope_id = scope_id();
        assert_eq!(*changes.borrow(), [PeerChange { scope_id, seq: 1 }]);
    });
}

// ------------------------------------------------------------ JournalPeerService

#[test]
fn lets_five_participants_find_each_other_and_talk_each_recipients_queue_in_admission_order() {
    local(async {
        let t = Peers::new();
        let names = ["lead", "api", "web", "db", "docs"];
        let mut peers = Vec::new();
        for name in names {
            peers.push(t.join(name).await);
        }
        for peer in &peers {
            let directory = t.service.discover(peer, PeerPageRequest::default()).await.unwrap();
            assert_eq!(directory.items.len(), 4);
            assert!((directory.items.iter()).all(|entry| entry.receives && entry.groups[0] == "build-team"));
        }
        // Everyone tells everyone else, twice.
        for round in [1, 2] {
            for (from, name) in peers.iter().zip(names) {
                let to: Vec<_> = peers.iter().filter(|to| *to != from).collect();
                t.send(from, &to, &format!("{name}-{round}")).await;
            }
        }
        for (peer, name) in peers.iter().zip(names) {
            let options = PeerClaimOptions {
                max_messages: Some(100),
                ..PeerClaimOptions::via(PeerDeliveredVia::Tools)
            };
            let batch = t.service.claim(peer, options).await.unwrap();
            let others = names.iter().filter(|other| **other != name);
            let expected: Vec<_> = [1, 2]
                .iter()
                .flat_map(|round| others.clone().map(move |other| format!("{other}-{round}")))
                .collect();
            assert_eq!(bodies(&batch), expected);
            let ids: Vec<_> = batch.messages.iter().map(|m| m.message_id.clone()).collect();
            t.service.confirm(peer, &batch.claim_id.unwrap()).await.unwrap();
            let ack = t.service.acknowledge(peer, &ids).await.unwrap();
            assert_eq!(ack.not_acknowledged, [""; 0]);
        }
        let filter = PeerMessageFilter {
            state: Some(PeerDeliveryState::Acknowledged),
            limit: Some(200),
            ..PeerMessageFilter::default()
        };
        let page = t.service.messages(&scope_id(), filter).await.unwrap();
        assert_eq!(page.items.len(), 10);
        let mut deliveries = page.items.iter().flat_map(|message| message.deliveries.values());
        assert!(deliveries.all(|delivery| delivery.state == PeerDeliveryState::Acknowledged));
    });
}

#[test]
fn keeps_a_replaced_sessions_identity_the_same_participant_at_the_next_generation() {
    local(async {
        let lifecycle = Rc::new(RefCell::new(Vec::new()));
        let t = Peers::with(|options| {
            let lifecycle = lifecycle.clone();
            options.on_lifecycle = Some(Rc::new(move |event: &PeerLifecycleEvent| {
                lifecycle.borrow_mut().push(event.clone());
            }));
        });
        let (a, b) = (t.join("api").await, t.join("web").await);
        t.send(&a, &[&b], "before the replacement").await;
        // The step's session is replaced: the engine registers again (same binding, same address)
        // and advances.
        assert_eq!(t.join("web").await, b);
        let attempt = PeerAttempt {
            session_id: Some("sess_2".into()),
            ..PeerAttempt::new("step_web".into())
        };
        let advance = PeerAdvance {
            scope_id: scope_id(),
            participant_id: b.participant_id.clone(),
            attempt: attempt.clone(),
            delivery_mode: PeerDeliveryMode::Tools,
        };
        let next = t.service.advance_generation(advance).await.unwrap();
        assert_eq!(next.participant_id, b.participant_id);
        assert_eq!((next.generation, next.attempt), (2, attempt));
        let event = |kind| PeerLifecycleEvent {
            kind,
            scope_id: scope_id(),
            participant_id: b.participant_id.clone(),
            generation: 2,
        };
        assert_eq!(*lifecycle.borrow(), [event(PeerLifecycleKind::Generation)]);
        // Its queue survived the replacement; the old generation can no longer read or write.
        let tools = PeerClaimOptions::via(PeerDeliveredVia::Tools);
        assert_eq!(code(t.service.claim(&b, tools).await), "PEER_STALE");
        let old = t.try_send(&b, &[&a], "from the old session", |_| {}).await;
        assert_eq!(code(old), "PEER_STALE");
        let b2 = PeerCaller {
            generation: 2,
            ..b.clone()
        };
        let batch = t.claim(&b2, PeerDeliveredVia::Tools).await;
        assert_eq!(bodies(&batch), ["before the replacement"]);
        // The generation only moves forward: an advance on a closed participant is refused.
        t.close(&b, PeerCloseReason::StepCompleted).await.unwrap();
        assert_eq!(lifecycle.borrow().last(), Some(&event(PeerLifecycleKind::Closed)));
        assert_eq!(code(t.advance_generation(&b, "step_web_3").await), "PEER_CLOSED");
        // Closing twice is a no-op, and says nothing more.
        t.close(&b, PeerCloseReason::RunEnded).await.unwrap();
        assert_eq!(lifecycle.borrow().len(), 2);
    });
}

#[test]
fn keeps_the_journal_as_the_state_across_a_restart_and_never_resurrects_a_closed_participant() {
    local(async {
        let first = Peers::new();
        let (a, b) = (first.join("api").await, first.join("web").await);
        let durable = message(&[&b], "durable", "k");
        let sent = first.service.send(&a, durable.clone()).await.unwrap();
        // A retried send after a restart is answered with the message it admitted.
        let again = Peers::over(first.journal.clone(), first.clock.clone(), |_| {});
        let retried = again.service.send(&a, durable).await.unwrap();
        assert_eq!(
            retried,
            PeerSendResult {
                replayed: true,
                ..sent.clone()
            }
        );
        let page = again.service.messages(&scope_id(), PeerMessageFilter::default()).await;
        assert_eq!(page.unwrap().items.len(), 1);

        first.close(&a, PeerCloseReason::StepCompleted).await.unwrap();
        // A new process over the same store: nothing in memory carried over.
        let second = Peers::over(first.journal.clone(), first.clock.clone(), |_| {});
        assert_eq!(code(second.try_join(registration("api")).await), "PEER_CLOSED");
        let refused = second.service.discover(&a, PeerPageRequest::default()).await;
        assert_eq!(code(refused), "PEER_CLOSED");
        assert_eq!(second.join("web").await.participant_id, b.participant_id);
        let batch = second.claim(&b, PeerDeliveredVia::Tools).await;
        assert_eq!(bodies(&batch), ["durable"]);
        assert_eq!(batch.messages[0].message_id, sent.message_id);
        let snapshots = second.service.participants(&scope_id()).await.unwrap();
        let seen: Vec<_> = (snapshots.iter())
            .map(|s| (s.participant.label.as_str(), s.presence))
            .collect();
        assert_eq!(seen, [("api", PeerPresence::Terminal), ("web", PeerPresence::Unknown)]);
    });
}

#[test]
fn asks_the_owners_live_grant_at_every_operation_and_refuses_once_it_is_gone() {
    local(async {
        let allowed = Rc::new(Cell::new(true));
        let checks = Rc::new(RefCell::new(Vec::new()));
        let t = Peers::with(|options| {
            let (allowed, checks) = (allowed.clone(), checks.clone());
            options.authorize = Some(Rc::new(move |check| {
                let asked = format!("{}:{}:{}", check.operation, check.owner_principal_id, check.root_run_id);
                checks.borrow_mut().push(asked);
                let allowed = allowed.get();
                Box::pin(async move {
                    if allowed {
                        Ok(())
                    } else {
                        Err(OrreryError::plain("credential revoked"))
                    }
                })
            }));
        });
        let (a, b) = (t.join("api").await, t.join("web").await);
        t.send(&a, &[&b], "hi").await;
        let expected = ["register", "register", "send"].map(|operation| format!("{operation}:owner:{ROOT}"));
        assert_eq!(*checks.borrow(), expected);
        allowed.set(false);
        let tools = PeerClaimOptions::via(PeerDeliveredVia::Tools);
        assert_eq!(code(t.service.claim(&b, tools).await), "PEER_FORBIDDEN");
        // Refused once is closed as revoked, with its queue.
        assert_eq!(code(t.service.claim(&b, tools).await), "PEER_CLOSED");
        assert_eq!(
            code(t.service.discover(&a, PeerPageRequest::default()).await),
            "PEER_FORBIDDEN"
        );
        assert_eq!(code(t.try_join(registration("db")).await), "PEER_FORBIDDEN");
    });
}

#[test]
fn writes_nothing_for_a_process_that_lost_the_runs_lease() {
    local(async {
        let leased = Rc::new(Cell::new(true));
        let t = Peers::with(|options| {
            let leased = leased.clone();
            options.guard = Some(Rc::new(move |_| {
                if leased.get() {
                    return Ok(());
                }
                Err(OrreryError::new(
                    ErrorCode::LeaseNotFound,
                    "the run's lease is held elsewhere",
                ))
            }));
        });
        let (a, b) = (t.join("api").await, t.join("web").await);
        leased.set(false);
        assert_eq!(code(t.try_send(&a, &[&b], "too late", |_| {}).await), "LEASE_NOT_FOUND");
        assert_eq!(code(t.close(&b, PeerCloseReason::Cancelled).await), "LEASE_NOT_FOUND");
        let events = orrery_store::MailboxJournal::read(&*t.journal, &scope_id())
            .await
            .unwrap();
        let types: Vec<_> = events.iter().map(|event| event.r#type().to_string()).collect();
        assert_eq!(
            types,
            ["scope.opened", "participant.registered", "participant.registered"]
        );
    });
}

#[test]
fn bounds_a_groups_participants_and_the_participants_own_limits() {
    local(async {
        let t = Peers::new();
        let bounded = |name: &str| PeerRegistration {
            max_participants: Some([("build-team".to_owned(), 2)].into_iter().collect()),
            ..registration(name)
        };
        let a = t.try_join(bounded("api")).await.unwrap();
        t.try_join(bounded("web")).await.unwrap();
        let refusal = t.try_join(bounded("db")).await.unwrap_err();
        assert!(refusal.is(ErrorCode::PeerLimit));
        let details = json!({ "limit": "maxParticipants", "group": "build-team" });
        assert_eq!(refusal.details(), details.as_object());
        // A closed participant frees its place.
        t.close(&a, PeerCloseReason::StepCompleted).await.unwrap();
        let limits = limits_of(json!({ "maxBodyBytes": 3 }));
        let db = PeerRegistration {
            limits: Some(resolve_peer_limits(Some(&limits), None)),
            ..bounded("db")
        };
        let db = t.try_join(db).await.unwrap();
        let web = t.join("web").await;
        assert_eq!(code(t.try_send(&db, &[&web], "four", |_| {}).await), "PEER_LIMIT");
        t.send(&db, &[&web], "ok").await;
    });
}

#[test]
fn refuses_what_the_nodes_grant_leaves_out() {
    local(async {
        let t = Peers::new();
        let quiet = PeerRegistration {
            can: vec![PeerAction::Receive],
            delivery_mode: PeerDeliveryMode::Checkpoint,
            ..registration("reader")
        };
        let quiet = t.try_join(quiet).await.unwrap();
        let deaf = PeerRegistration {
            can: vec![PeerAction::Send],
            delivery_mode: PeerDeliveryMode::None,
            ..registration("writer")
        };
        let deaf = t.try_join(deaf).await.unwrap();
        let discover = t.service.discover(&quiet, PeerPageRequest::default()).await;
        assert_eq!(code(discover), "PEER_FORBIDDEN");
        assert_eq!(code(t.try_send(&quiet, &[&deaf], "hi", |_| {}).await), "PEER_FORBIDDEN");
        assert_eq!(
            code(t.try_send(&deaf, &[&deaf], "self", |_| {}).await),
            "PEER_NOT_FOUND"
        );
        t.send(&deaf, &[&quiet], "for the checkpoint").await;
        let claim = async |caller: &PeerCaller, via| t.service.claim(caller, PeerClaimOptions::via(via)).await;
        assert_eq!(code(claim(&quiet, PeerDeliveredVia::Tools).await), "PEER_UNSUPPORTED");
        assert_eq!(code(claim(&deaf, PeerDeliveredVia::Checkpoint).await), "PEER_FORBIDDEN");
        let batch = claim(&quiet, PeerDeliveredVia::Checkpoint).await.unwrap();
        assert_eq!(batch.messages.len(), 1);
    });
}

const REACHED: PeerReleaseOptions = PeerReleaseOptions {
    may_have_reached: true,
    unused: false,
};

#[test]
fn backs_off_a_released_claim_marks_a_possible_duplicate_and_fails_a_delivery_whose_attempts_are_spent() {
    local(async {
        let t = Peers::with(|options| {
            options.limits = Some(limits_of(json!({ "maxDeliveryAttempts": 2 })));
            options.backoff_ms = Some(1_000);
        });
        let (a, b) = (t.join("api").await, t.join("web").await);
        let id = t.send(&a, &[&b], "flaky").await;
        let claim = async || t.claim(&b, PeerDeliveredVia::Checkpoint).await;
        let first = claim().await.claim_id.unwrap();
        let release = async |claim: &str, options| t.service.release(&b, claim, options).await.unwrap();
        release(&first, PeerReleaseOptions::default()).await;
        assert_eq!(claim().await.messages, []);
        t.clock.advance(1_000);
        let second = claim().await;
        assert_eq!(
            (&second.messages[0].message_id, second.messages[0].redelivery),
            (&id, false)
        );
        release(&second.claim_id.unwrap(), REACHED).await;
        t.clock.advance(60_000);
        assert_eq!(claim().await.messages, []);
        assert_eq!(t.delivery_state(&id, &b).await, PeerDeliveryState::Failed);
    });
}

#[test]
fn gives_back_a_batch_that_never_left_orrery_claimable_at_once_and_unmarked() {
    local(async {
        let t = Peers::with(|options| options.backoff_ms = Some(1_000));
        let (a, b) = (t.join("api").await, t.join("web").await);
        let id = t.send(&a, &[&b], "built, then withheld").await;
        let claim = async || t.claim(&b, PeerDeliveredVia::Checkpoint).await;
        let first = claim().await.claim_id.unwrap();
        let unused = PeerReleaseOptions {
            unused: true,
            ..PeerReleaseOptions::default()
        };
        t.service.release(&b, &first, unused).await.unwrap();
        let second = claim().await;
        assert_eq!(second.messages.len(), 1);
        assert_eq!(
            (&second.messages[0].message_id, second.messages[0].redelivery),
            (&id, false)
        );
        // `unused` never skips the backoff of a batch that may have reached its consumer.
        let reached = PeerReleaseOptions {
            unused: true,
            ..REACHED
        };
        (t.service.release(&b, &second.claim_id.unwrap(), reached))
            .await
            .unwrap();
        assert_eq!(claim().await.messages, []);
    });
}

#[test]
fn audits_ids_codes_and_reasons_only_never_a_body() {
    local(async {
        let t = Peers::limited(json!({ "maxBodyBytes": 16 }));
        let (a, b) = (t.join("api").await, t.join("web").await);
        let id = t.send(&a, &[&b], "a secret body").await;
        let _ = t.try_send(&a, &[&b], &"x".repeat(17), |_| {}).await.unwrap_err();
        let operator = PeerCancelActor::Operator {
            principal_id: "prn_admin".into(),
        };
        t.service.cancel(&scope_id(), &id, operator).await.unwrap();
        let fact = |action| PeerAuditFact {
            action,
            scope_id: scope_id(),
            participant_id: None,
            message_id: None,
            recipients: None,
            code: None,
            reason: None,
            principal_id: None,
        };
        let expected = [
            PeerAuditFact {
                participant_id: Some(a.participant_id.clone()),
                message_id: Some(id.clone()),
                recipients: Some(1),
                ..fact(PeerAuditAction::Admitted)
            },
            PeerAuditFact {
                participant_id: Some(a.participant_id.clone()),
                code: Some("PEER_LIMIT".into()),
                reason: Some("maxBodyBytes".into()),
                ..fact(PeerAuditAction::Refused)
            },
            PeerAuditFact {
                message_id: Some(id),
                reason: Some("operator".into()),
                principal_id: Some("prn_admin".into()),
                ..fact(PeerAuditAction::Cancelled)
            },
        ];
        assert_eq!(*t.audit.borrow(), expected);
    });
}

#[test]
fn lets_only_the_sender_cancel_its_own_message_and_hides_the_rest() {
    local(async {
        let t = Peers::new();
        let (a, b, c) = (t.join("api").await, t.join("web").await, t.join("db").await);
        let id = t.send(&a, &[&b], "mine").await;
        let cancel = async |caller: &PeerCaller| {
            let caller = caller.clone();
            (t.service.cancel(&scope_id(), &id, PeerCancelActor::Sender { caller })).await
        };
        assert_eq!(code(cancel(&c).await), "PEER_NOT_FOUND");
        cancel(&a).await.unwrap();
        assert_eq!(t.delivery_state(&id, &b).await, PeerDeliveryState::Cancelled);
        assert_eq!(t.service.message(&scope_id(), NOBODY).await.unwrap(), None);
    });
}

#[test]
fn bounds_a_claim_by_count_and_bytes_and_reports_what_is_left() {
    local(async {
        let t = Peers::new();
        let (a, b) = (t.join("api").await, t.join("web").await);
        for body in ["aaaa", "bbbb", "cccc", "dddd"] {
            t.send(&a, &[&b], body).await;
        }
        let claim = async |max_messages, max_bytes| {
            let options = PeerClaimOptions {
                via: PeerDeliveredVia::Tools,
                max_messages,
                max_bytes,
            };
            t.service.claim(&b, options).await.unwrap()
        };
        let first = claim(Some(3), Some(8)).await;
        assert_eq!((bodies(&first), first.remaining), (vec!["aaaa", "bbbb"], 2));
        let second = claim(Some(1), None).await;
        assert_eq!((bodies(&second), second.remaining), (vec!["cccc"], 1));
    });
}

#[test]
fn fails_closed_on_artifact_references_with_no_verifier_wired_and_leaves_plain_messages_alone() {
    local(async {
        let unverified = Peers::new();
        let (a, b) = (unverified.join("api").await, unverified.join("web").await);
        let with_ref = |body, key| PeerSendInput {
            artifact_refs: refs(&["art_any"]),
            ..message(&[&b], body, key)
        };
        // Nothing proves the sender may read the reference, so the message is refused as if it
        // were missing.
        let refused = unverified.service.send(&a, with_ref("see this", "ref")).await;
        assert_eq!(code(refused), "PEER_NOT_FOUND");
        let page = unverified
            .service
            .messages(&scope_id(), PeerMessageFilter::default())
            .await;
        assert_eq!(page.unwrap().items, []);
        unverified.send(&a, &[&b], "plain").await;
        // A reference admitted where a verifier was wired is withheld where none is.
        let verified = Peers::over(unverified.journal.clone(), unverified.clock.clone(), |options| {
            options.artifact_visible = Some(Rc::new(|_, _| Box::pin(async { Ok(true) })));
        });
        verified
            .service
            .send(&a, with_ref("with a ref", "ref-ok"))
            .await
            .unwrap();
        let batch = unverified.claim(&b, PeerDeliveredVia::Tools).await;
        let seen: Vec<_> = (batch.messages.iter())
            .map(|m| (m.body.as_str(), m.artifact_refs.len(), m.dropped_refs))
            .collect();
        assert_eq!(seen, [("plain", 0, 0), ("with a ref", 0, 1)]);
    });
}

#[test]
fn reserves_only_steer_requests_for_a_steer_claim_and_only_for_a_participant_that_opted_in() {
    local(async {
        let t = Peers::new();
        let a = t.join("api").await;
        let steerable = PeerRegistration {
            steer: true,
            ..registration("web")
        };
        let b = t.try_join(steerable).await.unwrap();
        let plain = t.join("docs").await;
        let steer = |input: &mut PeerSendInput| input.intent = Some(PeerIntent::Steer);
        t.send(&a, &[&b], "inbox one").await;
        t.try_send(&a, &[&b], "steer me", steer).await.unwrap();
        (t.try_send(&a, &[&b], "inbox two", |input| {
            input.priority = Some(PeerPriority::High)
        }))
        .await
        .unwrap();
        let steered = t.claim(&b, PeerDeliveredVia::Steer).await;
        assert_eq!((bodies(&steered), steered.remaining), (vec!["steer me"], 0));
        assert_eq!(steered.messages[0].intent, PeerIntent::Steer);
        // Nothing else is a steer request: a second steer claim takes nothing, and the inbox
        // messages wait for the checkpoint or the tools.
        assert_eq!(t.claim(&b, PeerDeliveredVia::Steer).await, PeerClaimBatch::default());
        let inbox = t.claim(&b, PeerDeliveredVia::Tools).await;
        assert_eq!(bodies(&inbox), ["inbox two", "inbox one"]);
        t.try_send(&a, &[&plain], "steer you", steer).await.unwrap();
        let refused = t
            .service
            .claim(&plain, PeerClaimOptions::via(PeerDeliveredVia::Steer))
            .await;
        assert_eq!(code(refused), "PEER_FORBIDDEN");
    });
}

#[test]
fn refuses_a_scope_id_its_root_run_does_not_derive_and_a_re_registration_that_names_other_attributes() {
    local(async {
        let t = Peers::new();
        let other = PeerRegistration {
            scope: PeerScope::Run(PeerScopeRun {
                scope_id: peer_run_scope_id("run_OTHER"),
                root_run_id: ROOT.into(),
            }),
            ..registration("api")
        };
        assert_eq!(code(t.try_join(other).await), "PEER_INVALID");
        let a = t.join("api").await;
        let other_owner = PeerRegistration {
            owner_principal_id: "someone-else".into(),
            ..registration("api")
        };
        assert_eq!(code(t.try_join(other_owner).await), "PEER_INVALID");
        let other_group = PeerRegistration {
            groups: vec!["ops-team".into()],
            ..registration("api")
        };
        assert_eq!(code(t.try_join(other_group).await), "PEER_INVALID");
        let retry = PeerRegistration {
            attempt: PeerAttempt::new("step_api_retry".into()),
            ..registration("api")
        };
        assert_eq!(t.try_join(retry).await.unwrap().participant_id, a.participant_id);
        assert_eq!(t.service.participants(&scope_id()).await.unwrap().len(), 1);
    });
}

#[test]
fn a_registration_whose_record_the_schema_refuses_fails_as_the_schemas_own_error() {
    local(async {
        let t = Peers::new();
        for label in [String::new(), "n".repeat(121)] {
            let named = PeerRegistration {
                label,
                ..registration("api")
            };
            // A node's name has no bound in the workflow, and a participant's label has one.
            let error = t.try_join(named).await.unwrap_err();
            let issues = error
                .downcast_ref::<orrery_schema::ZodError>()
                .expect("the schema's error");
            assert!(issues.to_string().contains("label"), "{issues}");
        }
        assert!(
            orrery_store::MailboxJournal::state(&*t.journal, &scope_id())
                .await
                .unwrap()
                .participants
                .is_empty()
        );
    });
}

#[test]
fn keeps_a_key_for_the_retention_it_admitted_the_message_under_whatever_the_next_process_configures() {
    local(async {
        const DAY: i64 = 24 * 60 * 60_000;
        let first = Peers::limited(json!({ "idempotencyRetentionMs": 7 * DAY, "ttlMs": 60_000 }));
        let (a, b) = (first.join("api").await, first.join("web").await);
        first.service.send(&a, message(&[&b], "once", "k")).await.unwrap();
        let claim = first.claim(&b, PeerDeliveredVia::Tools).await.claim_id.unwrap();
        first.service.confirm(&b, &claim).await.unwrap();
        first.clock.advance(2 * DAY);
        // Two days on, a process configured with the default (one day) still holds the key.
        let second = Peers::over(first.journal.clone(), first.clock.clone(), |_| {});
        let different = second.service.send(&a, message(&[&b], "different", "k")).await;
        assert_eq!(code(different), "PEER_IDEMPOTENCY_CONFLICT");
    });
}

#[test]
fn keeps_journal_time_moving_forward_when_the_clock_steps_back() {
    local(async {
        let t = Peers::new();
        let (a, b) = (t.join("api").await, t.join("web").await);
        t.send(&a, &[&b], "before").await;
        t.clock.advance(-60_000);
        t.send(&a, &[&b], "after the step back").await;
        let batch = t.claim(&b, PeerDeliveredVia::Tools).await;
        assert_eq!(bodies(&batch), ["before", "after the step back"]);
    });
}

#[test]
fn ends_a_wait_when_a_newer_generation_takes_the_participant_or_it_closes() {
    local_paused(async {
        let t = Peers::new();
        let b = t.join("web").await;
        let stale = waiting(&t, &b, A_MINUTE);
        settle().await;
        t.advance_generation(&b, "step_web_2").await.unwrap();
        assert_eq!(code(stale.await.unwrap()), "PEER_STALE");
        let current = PeerCaller {
            generation: 2,
            ..b.clone()
        };
        let closing = waiting(&t, &current, A_MINUTE);
        settle().await;
        t.close(&b, PeerCloseReason::StepCompleted).await.unwrap();
        assert_eq!(code(closing.await.unwrap()), "PEER_CLOSED");
    });
}

// ------------------------------------------------------------ principal participants (#1890)

fn principal(name: &str, thread: &str) -> PeerRegistration {
    let mut binding = PeerBindingPrincipal::new("casey".into());
    binding.thread_id = Some(thread.into());
    PeerRegistration {
        binding: binding.into(),
        owner_principal_id: "casey".into(),
        delivery_mode: PeerDeliveryMode::Pull,
        attempt: PeerAttempt::new(thread.into()),
        inbox_turns: 0,
        ..registration(name)
    }
}

#[test]
fn a_principal_joins_an_open_scope_at_its_threads_address_receives_by_pull_and_sends_like_any() {
    local(async {
        let checks = Rc::new(RefCell::new(Vec::new()));
        let t = Peers::with(|options| {
            let checks = checks.clone();
            options.authorize = Some(Rc::new(move |check| {
                let asked = (check.operation.as_str(), check.binding, check.owner_principal_id);
                checks.borrow_mut().push(asked);
                Box::pin(async { Ok(()) })
            }));
        });
        let asked =
            |operation| (checks.borrow()).contains(&(operation, PeerBindingKind::Principal, "casey".to_owned()));
        let a = t.join("api").await;
        let coord = t.try_join(principal("coordinator", "thr_1")).await.unwrap();
        let address = principal_peer_participant_id(&scope_id(), "casey", "thr_1");
        assert_eq!(coord.participant_id, address);
        // The same thread again is the same participant; another thread is another one.
        let again = t.try_join(principal("coordinator", "thr_1")).await.unwrap();
        assert_eq!(again.participant_id, address);
        let other = t.try_join(principal("coordinator", "thr_2")).await.unwrap();
        assert_ne!(other.participant_id, address);
        assert!(asked("register"));

        t.send(&a, &[&coord], "the schema changed").await;
        // Only through the daemon's tools: never a checkpoint or a steer.
        let checkpoint = PeerClaimOptions::via(PeerDeliveredVia::Checkpoint);
        assert_eq!(code(t.service.claim(&coord, checkpoint).await), "PEER_UNSUPPORTED");
        let batch = t.claim(&coord, PeerDeliveredVia::Tools).await;
        assert_eq!(bodies(&batch), ["the schema changed"]);
        let id = batch.messages[0].message_id.clone();
        (t.service.confirm(&coord, &batch.claim_id.unwrap())).await.unwrap();
        let ack = t.service.acknowledge(&coord, std::slice::from_ref(&id)).await.unwrap();
        assert_eq!(ack.acknowledged, [id]);
        t.send(&coord, &[&a], "thanks, rebase on it").await;
        assert!(asked("send"));
        let inbox = t.claim(&a, PeerDeliveredVia::Tools).await;
        assert_eq!(bodies(&inbox), ["thanks, rebase on it"]);
        assert_eq!(inbox.messages[0].sender.label, "coordinator");
    });
}

#[test]
fn refuses_a_principal_with_no_thread_under_another_principal_by_another_mode_or_into_no_scope() {
    local(async {
        let t = Peers::new();
        let join = async |set: fn(&mut PeerRegistration)| {
            let mut registration = principal("c", "thr_1");
            set(&mut registration);
            code(t.try_join(registration).await)
        };
        assert_eq!(join(|_| {}).await, "PEER_NOT_FOUND");
        t.join("api").await;
        let no_thread = |r: &mut PeerRegistration| r.binding = PeerBindingPrincipal::new("casey".into()).into();
        assert_eq!(join(no_thread).await, "PEER_UNSUPPORTED");
        assert_eq!(
            join(|r| r.owner_principal_id = "someone-else".into()).await,
            "PEER_INVALID"
        );
        assert_eq!(
            join(|r| r.delivery_mode = PeerDeliveryMode::Tools).await,
            "PEER_INVALID"
        );
    });
}

#[test]
fn hands_a_principals_received_unacknowledged_messages_again_until_acked_spending_no_attempt() {
    local(async {
        let t = Peers::new();
        let (a, b) = (t.join("api").await, t.join("web").await);
        let coord = t.try_join(principal("coordinator", "thr_1")).await.unwrap();
        let again = async |max_messages| {
            let bounds = PeerBatchBounds {
                max_messages,
                max_bytes: None,
            };
            let again = t.service.unacknowledged(&coord, bounds).await.unwrap();
            assert!(again.messages.iter().all(|message| message.redelivery));
            let ids: Vec<_> = again.messages.into_iter().map(|message| message.message_id).collect();
            (ids, again.remaining)
        };
        let ack = async |ids: &[&String]| {
            let ids: Vec<_> = ids.iter().map(|id| (*id).clone()).collect();
            let result = t.service.acknowledge(&coord, &ids).await.unwrap();
            (result.acknowledged, result.not_acknowledged)
        };
        let first = t.send(&a, &[&coord], "one").await;
        let second = t.send(&a, &[&coord], "two").await;
        // Nothing received yet: nothing to hand over again, and the pending ones are counted.
        assert_eq!(again(None).await, (vec![], 2));
        let batch = t.claim(&coord, PeerDeliveredVia::Tools).await;
        (t.service.confirm(&coord, &batch.claim_id.unwrap())).await.unwrap();
        let third = t.send(&a, &[&coord], "three").await;
        for _ in 0..3 {
            // The one pending after them is counted.
            assert_eq!(again(None).await, (vec![first.clone(), second.clone()], 1));
        }
        // Bounded like a claim; the rest counted.
        assert_eq!(again(Some(1)).await, (vec![first.clone()], 2));
        // A replay writes nothing: still received, one attempt.
        let delivery = t.delivery(&first, &coord).await;
        assert_eq!((delivery.state, delivery.attempts), (PeerDeliveryState::Received, 1));
        // Acknowledging retires it, idempotently; an id never handed over is not acknowledged.
        assert_eq!(ack(&[&first, &third]).await, (vec![first.clone()], vec![third.clone()]));
        assert_eq!(ack(&[&first]).await, (vec![first.clone()], vec![]));
        assert_eq!(again(None).await.0, std::slice::from_ref(&second));
        ack(&[&second]).await;
        assert_eq!(again(None).await, (vec![], 1));
        // Another thread's participant has none of them; a step's receipt is never handed over
        // twice.
        let other = t.try_join(principal("coordinator", "thr_2")).await.unwrap();
        let theirs = t.service.unacknowledged(&other, PeerBatchBounds::default()).await;
        assert_eq!(theirs.unwrap().messages, []);
        let steps = t.service.unacknowledged(&b, PeerBatchBounds::default()).await;
        assert_eq!(code(steps), "PEER_UNSUPPORTED");
    });
}

#[test]
fn closes_a_principal_participant_whose_own_grant_is_gone_and_says_which_grant() {
    local(async {
        let allowed = Rc::new(Cell::new(true));
        let t = Peers::with(|options| {
            let allowed = allowed.clone();
            options.authorize = Some(Rc::new(move |check| {
                let refused = check.binding == PeerBindingKind::Principal && !allowed.get();
                Box::pin(async move {
                    if refused {
                        Err(OrreryError::plain("peers.participate revoked"))
                    } else {
                        Ok(())
                    }
                })
            }));
        });
        t.join("api").await;
        let coord = t.try_join(principal("c", "thr_1")).await.unwrap();
        allowed.set(false);
        let tools = PeerClaimOptions::via(PeerDeliveredVia::Tools);
        assert_eq!(code(t.service.claim(&coord, tools).await), "PEER_FORBIDDEN");
        assert_eq!(code(t.service.claim(&coord, tools).await), "PEER_CLOSED");
        let audit = t.audit.borrow();
        let revoked = audit
            .iter()
            .find(|fact| fact.action == PeerAuditAction::Revoked)
            .unwrap();
        assert_eq!(revoked.reason.as_deref(), Some("peers.participate no longer granted"));
    });
}
