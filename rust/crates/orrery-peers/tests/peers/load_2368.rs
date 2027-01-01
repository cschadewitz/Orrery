//! The mailbox under load (#2368): eight participants of one group send at once, through one service over a
//! JSONL journal (one daemon drives a run and writes its mailbox), past the default send rate, mailbox depth
//! and fan-out. Every refusal names its limit and writes nothing, no queue passes its depth, and what was
//! admitted is handed over once, in order, to recipients that read from two calls at the same time. The
//! numbers are the test's size; nothing here measures latency. From
//! packages/engine/test/peers-load-2368.test.ts, whose evidence file stays the TypeScript's.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use futures_util::future::join_all;
use orrery_base::{FakeClock, Result, json, system_clock};
use orrery_core::peers::*;
use orrery_model::*;
use orrery_peers::{JournalPeerService, JournalPeerServiceOptions};
use orrery_store::{JsonlMailboxJournal, MailboxJournal};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use super::support::{T0, registration, scope_id};

const AGENTS: usize = 8;

struct Admitted {
    from: usize,
    to: Vec<String>,
    message_id: String,
}

/// What became of every send.
struct Load {
    service: JournalPeerService,
    agents: Vec<PeerCaller>,
    admitted: RefCell<Vec<Admitted>>,
    /// How many were refused at each limit.
    refused: RefCell<BTreeMap<String, usize>>,
    unnamed: RefCell<Vec<String>>,
}

impl Load {
    async fn send(&self, from: usize, to: Vec<String>, key: String) {
        let input = PeerSendInput {
            to: to.clone(),
            body: key.clone(),
            idempotency_key: key,
            ..Default::default()
        };
        match self.service.send(&self.agents[from], input).await {
            Ok(sent) => self.admitted.borrow_mut().push(Admitted {
                from,
                to,
                message_id: sent.message_id,
            }),
            Err(error) => match error.detail("limit").and_then(|limit| limit.as_str()) {
                Some(limit) if error.code().as_str() == "PEER_LIMIT" => {
                    *self.refused.borrow_mut().entry(limit.to_owned()).or_default() += 1;
                }
                _ => self.unnamed.borrow_mut().push(error.to_string()),
            },
        }
    }

    fn others(&self, n: usize) -> Vec<String> {
        let others = self.agents.iter().enumerate().filter(|(i, _)| *i != n);
        others.map(|(_, agent)| agent.participant_id.clone()).collect()
    }

    /// Every agent makes `count` sends at once; how many of each agent's were admitted.
    async fn burst(&self, name: &str, count: usize, to: impl Fn(usize) -> Vec<String>) -> Vec<usize> {
        let before = self.admitted.borrow().len();
        let sends = (0..AGENTS).flat_map(|n| (0..count).map(move |i| (n, i)));
        join_all(sends.map(|(n, i)| self.send(n, to(n), format!("{name}-{n}-{i}")))).await;
        let admitted = self.admitted.borrow();
        let of = |n| admitted[before..].iter().filter(|message| message.from == n).count();
        (0..AGENTS).map(of).collect()
    }

    fn refused(&self, limit: &str) -> usize {
        self.refused.borrow().get(limit).copied().unwrap_or_default()
    }
}

/// The deliveries nobody received yet, by recipient.
fn queues(state: &PeerScopeState, agents: &[PeerCaller]) -> Vec<usize> {
    let waits = |agent: &PeerCaller| {
        let of = |message: &&PeerMessageRecord| {
            let delivery = message.deliveries.get(&agent.participant_id);
            delivery.is_some_and(|delivery| {
                matches!(delivery.state, PeerDeliveryState::Pending | PeerDeliveryState::Claimed)
            })
        };
        state.messages.values().filter(|message| of(&&***message)).count()
    };
    agents.iter().map(waits).collect()
}

#[test]
fn holds_the_send_rate_mailbox_depth_and_fan_out_and_hands_each_admitted_message_over_once() {
    local(async {
        let dir = tempfile::tempdir().unwrap();
        let on_disk = || JsonlMailboxJournal::new(dir.path().to_str().unwrap(), system_clock(), None);
        let clock = FakeClock::at(T0);
        let limits = PeerLimits::DEFAULTS;
        let service = JournalPeerService::new(JournalPeerServiceOptions {
            clock: Rc::new(clock.clone()),
            ..JournalPeerServiceOptions::new(Rc::new(on_disk()))
        });
        let register = async |n: usize| -> Result<PeerCaller> {
            let bounded = PeerRegistration {
                max_participants: Some([("build-team".to_owned(), AGENTS as i64)].into_iter().collect()),
                ..registration(&format!("agent-{n}"))
            };
            let joined = service.register(bounded).await?;
            Ok(PeerCaller {
                scope_id: scope_id(),
                participant_id: joined.participant_id,
                generation: joined.generation,
            })
        };
        let agents = join_all((0..AGENTS).map(&register)).await;
        let agents: Vec<_> = agents.into_iter().map(Result::unwrap).collect();
        let ninth = register(AGENTS).await.unwrap_err();
        assert_eq!(ninth.detail("limit"), Some(&json!("maxParticipants")));

        let load = Load {
            service: service.clone(),
            agents: agents.clone(),
            admitted: RefCell::default(),
            refused: RefCell::default(),
            unnamed: RefCell::default(),
        };
        let per_minute = usize::try_from(limits.sends_per_minute).unwrap();
        // One minute, one recipient each, five more sends than the rate allows: each participant is admitted
        // exactly its sends per minute, however many it makes at once.
        let next = |n: usize| vec![agents[(n + 1) % AGENTS].participant_id.clone()];
        assert_eq!(load.burst("rate", per_minute + 5, next).await, [per_minute; AGENTS]);
        assert_eq!(load.refused("sendsPerMinute"), 5 * AGENTS);
        // The next minute, everyone to everyone, with nobody reading: a recipient's queue fills to its mailbox
        // depth and never passes it.
        clock.advance(61_000);
        load.burst("depth", per_minute - 5, |n| load.others(n)).await;
        let full = queues(&on_disk().state(&scope_id()).await.unwrap(), &agents);
        assert_eq!(full.iter().copied().max(), usize::try_from(limits.mailbox_depth).ok());
        assert!(load.refused("mailboxDepth") > 0);
        // One message to more recipients than a message may have.
        clock.advance(61_000);
        let to = load.others(0);
        let wide = (0..=usize::try_from(limits.max_fan_out).unwrap()).map(|i| {
            let id = &to[i % to.len()];
            format!("{}{i}", &id[..id.len() - 1])
        });
        load.send(0, wide.collect(), "wide".into()).await;
        assert_eq!(load.refused("maxFanOut"), 1);
        assert_eq!(load.unnamed.take(), Vec::<String>::new());

        // The journal holds the admitted messages and no refused one.
        let stored = on_disk().state(&scope_id()).await.unwrap();
        let admitted = load.admitted.take();
        let ids: BTreeSet<_> = admitted.iter().map(|message| &message.message_id).collect();
        assert_eq!(stored.messages.keys().collect::<BTreeSet<_>>(), ids);
        assert_eq!(ids.len(), admitted.len());

        // Each recipient reads from two calls at the same time, until it is empty.
        let handed: Vec<_> = agents.iter().map(|_| RefCell::new(Vec::new())).collect();
        let (oversized, disordered) = (Cell::new(0), Cell::new(0));
        let read = async |n: usize| {
            let agent = &agents[n];
            loop {
                let batch = service
                    .claim(agent, PeerClaimOptions::via(PeerDeliveredVia::Tools))
                    .await;
                let batch = batch.unwrap();
                let Some(claim) = batch.claim_id else { return };
                let ids: Vec<_> = batch.messages.into_iter().map(|message| message.message_id).collect();
                if ids.len() > usize::try_from(limits.max_batch_messages).unwrap() {
                    oversized.set(oversized.get() + 1);
                }
                let seq = |id: &String| stored.messages[id].deliveries[&agent.participant_id].seq;
                if !ids.iter().map(seq).is_sorted_by(|a, b| a < b) {
                    disordered.set(disordered.get() + 1);
                }
                handed[n].borrow_mut().extend(ids.iter().cloned());
                service.confirm(agent, &claim).await.unwrap();
                service.acknowledge(agent, &ids).await.unwrap();
            }
        };
        join_all((0..AGENTS * 2).map(|call| read(call / 2))).await;
        // Two simultaneous reads of one inbox hand each admitted message over exactly once.
        for (agent, handed) in agents.iter().zip(handed) {
            let owed = admitted
                .iter()
                .filter(|message| message.to.contains(&agent.participant_id));
            let mut owed: Vec<_> = owed.map(|message| message.message_id.clone()).collect();
            let mut handed = handed.into_inner();
            owed.sort();
            handed.sort();
            assert_eq!(handed, owed);
        }
        assert_eq!((oversized.get(), disordered.get()), (0, 0));
        let end = on_disk().state(&scope_id()).await.unwrap();
        let deliveries = end.messages.values().flat_map(|message| message.deliveries.values());
        let states: Vec<_> = deliveries.map(|delivery| delivery.state).collect();
        assert!(!states.is_empty());
        assert!(states.iter().all(|state| *state == PeerDeliveryState::Acknowledged));
    });
}
