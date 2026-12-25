//! `CoordinatorMemory` (#1905) on its own, over a stand-in memory service: honest outcomes when a
//! proposal's write fails, the per-turn bound, and the flag and authority checks.
//!
//! The TypeScript test of a check that throws has no counterpart: `CoordinatorMemoryAuthority` answers
//! a `bool`, so it cannot.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, OrreryError, Result, json};
use orrery_coordinator::generated::coordinator_memory::ProposeArgs;
use orrery_coordinator::memory::{
    BriefWithheld, CoordinatorMemory, CoordinatorMemoryAnswer, CoordinatorMemoryCall, CoordinatorMemoryOptions,
    CoordinatorMemoryPolicy, CoordinatorMemoryService, CoordinatorMemoryTool, CoordinatorProposalFrom, MemoryFailure,
    MemoryGuard,
};
use orrery_coordinator::{MEMORY_PROPOSALS_PER_TURN, MemoryBriefConfig};
use orrery_core::memory::{
    BriefOmitted, BriefRecord, MemoryBrief, MemoryEntryRef, MemorySearchResult, MemorySessionPlace,
};
use orrery_model::MutationActor;
use orrery_model::features::only_features;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::actor;

fn owner() -> MutationActor {
    actor("laptop", "cred-1")
}

type Propose = Box<dyn Fn(&MemoryGuard) -> Result<String>>;

/// The daemon's memory, as a test wants it to answer.
struct Memory {
    person: RefCell<Option<String>>,
    brief: Box<dyn Fn() -> Option<MemoryBrief>>,
    briefed: Cell<usize>,
    propose: Propose,
    proposed: Cell<usize>,
    landed: Box<dyn Fn() -> Result<Option<String>>>,
    looked_back: Cell<usize>,
}

impl Default for Memory {
    fn default() -> Self {
        Memory {
            person: RefCell::new(Some("owner".to_owned())),
            brief: Box::new(|| None),
            briefed: Cell::new(0),
            propose: Box::new(|_| Ok("mem_1".to_owned())),
            proposed: Cell::new(0),
            landed: Box::new(|| Ok(None)),
            looked_back: Cell::new(0),
        }
    }
}

fn once_more(count: &Cell<usize>) {
    count.set(count.get() + 1);
}

#[async_trait(?Send)]
impl CoordinatorMemoryService for Memory {
    fn person_of(&self, _: &MutationActor) -> Option<String> {
        self.person.borrow().clone()
    }
    async fn brief_for_actor(
        &self,
        _: &MutationActor,
        _: &MemorySessionPlace,
        _: bool,
        _: i64,
    ) -> Result<Option<MemoryBrief>> {
        once_more(&self.briefed);
        Ok((self.brief)())
    }
    async fn search_for_actor(
        &self,
        _: &MutationActor,
        _: &MemorySessionPlace,
        _: &str,
        _: bool,
        _: Option<i64>,
    ) -> Result<MemorySearchResult> {
        Ok(MemorySearchResult {
            text: String::new(),
            entries: Vec::new(),
            omitted: 0,
        })
    }
    async fn propose_from_coordinator(
        &self,
        _: &MutationActor,
        _: CoordinatorProposalFrom,
        _: &MemorySessionPlace,
        _: ProposeArgs,
        _: Vec<String>,
        guard: MemoryGuard,
    ) -> Result<String> {
        once_more(&self.proposed);
        (self.propose)(&guard)
    }
    async fn coordinator_proposal(&self, _: &str, _: &str) -> Result<Option<String>> {
        once_more(&self.looked_back);
        (self.landed)()
    }
}

struct Rig {
    memory: CoordinatorMemory,
    service: Rc<Memory>,
    holds: Rc<RefCell<Box<dyn Fn() -> bool>>>,
    settings: Rc<RefCell<MemoryBriefConfig>>,
}

impl Rig {
    fn new(service: Memory) -> Self {
        let service = Rc::new(service);
        let holds: Rc<RefCell<Box<dyn Fn() -> bool>>> = Rc::new(RefCell::new(Box::new(|| true)));
        let settings = Rc::new(RefCell::new(MemoryBriefConfig {
            search: Some(true),
            marks: Some(true),
            ..MemoryBriefConfig::default()
        }));
        let (holds_now, settings_now) = (holds.clone(), settings.clone());
        let memory = CoordinatorMemory::new(CoordinatorMemoryOptions {
            service: service.clone(),
            workspace: "ws".to_owned(),
            settings: Rc::new(move || Some(settings_now.borrow().clone())),
            secrets: None,
            holds: Rc::new(move |_, _| holds_now.borrow()()),
        });
        Rig {
            memory,
            service,
            holds,
            settings,
        }
    }

    fn allow(&self, allowed: bool) {
        *self.holds.borrow_mut() = Box::new(move || allowed);
    }

    async fn propose(
        &self,
        call: Option<CoordinatorMemoryCall>,
        policy: impl Fn() -> CoordinatorMemoryPolicy + 'static,
    ) -> CoordinatorMemoryAnswer {
        let note = json!({ "kind": "lesson", "text": "a note" });
        self.call(CoordinatorMemoryTool::Propose, note, call, policy).await
    }

    async fn call(
        &self,
        tool: CoordinatorMemoryTool,
        args: Json,
        call: Option<CoordinatorMemoryCall>,
        policy: impl Fn() -> CoordinatorMemoryPolicy + 'static,
    ) -> CoordinatorMemoryAnswer {
        let policy = Rc::new(policy);
        self.memory.call(&owner(), tool, Some(&args), call, policy).await
    }

    fn tools(&self, policy: CoordinatorMemoryPolicy) -> Vec<String> {
        let tools = self.memory.tools(&owner(), policy);
        tools.into_iter().map(|tool| tool.name).collect()
    }
}

const fn may(reads: bool, mutations: bool) -> CoordinatorMemoryPolicy {
    CoordinatorMemoryPolicy { reads, mutations }
}

fn allow() -> CoordinatorMemoryPolicy {
    may(true, true)
}

fn call_of(id: &str, turn: &str) -> Option<CoordinatorMemoryCall> {
    Some(CoordinatorMemoryCall {
        thread_id: "thr_1".to_owned(),
        turn_id: turn.to_owned(),
        call_id: id.to_owned(),
        agent_id: None,
        live: Rc::new(|| true),
    })
}

fn call() -> Option<CoordinatorMemoryCall> {
    call_of("call_1", "turn_1")
}

#[track_caller]
fn assert_failed(answer: CoordinatorMemoryAnswer, outcome: MemoryFailure, code: Option<&str>) {
    let CoordinatorMemoryAnswer::Failed {
        outcome: got,
        code: why,
        ..
    } = &answer
    else {
        panic!("{answer:?}");
    };
    assert_eq!(*got, outcome, "{answer:?}");
    if let Some(code) = code {
        assert_eq!(why, code, "{answer:?}");
    }
}

#[track_caller]
fn assert_ok(answer: CoordinatorMemoryAnswer) -> Vec<String> {
    match answer {
        CoordinatorMemoryAnswer::Ok { refs, .. } => refs,
        failed => panic!("{failed:?}"),
    }
}

/// Runs a test with project memory on.
fn with_memory<T>(test: impl Future<Output = T>) -> T {
    local(async {
        let _on = only_features(&["coordinator", "project-memory"]);
        test.await
    })
}

#[test]
fn a_write_that_fails_after_its_last_check_is_read_back_landed_it_is_reported_proposed() {
    with_memory(async {
        let at = Rig::new(Memory {
            propose: Box::new(|guard| {
                guard()?;
                Err(OrreryError::plain("disk went away"))
            }),
            landed: Box::new(|| Ok(Some("mem_landed".to_owned()))),
            ..Memory::default()
        });
        assert_eq!(assert_ok(at.propose(call(), allow).await), ["mem_landed"]);
    });
}

#[test]
fn a_write_whose_outcome_cannot_be_read_back_is_reported_unknown_never_as_either() {
    with_memory(async {
        let at = Rig::new(Memory {
            propose: Box::new(|guard| {
                guard()?;
                Err(OrreryError::plain("disk went away"))
            }),
            landed: Box::new(|| Err(OrreryError::plain("still away"))),
            ..Memory::default()
        });
        let answer = at.propose(call(), allow).await;
        assert_failed(answer, MemoryFailure::Error, Some("OUTCOME_UNKNOWN"));
    });
}

#[test]
fn a_write_refused_before_the_lock_is_an_error_and_is_not_read_back() {
    with_memory(async {
        let at = Rig::new(Memory {
            propose: Box::new(|_| Err(OrreryError::plain("bad kind"))),
            ..Memory::default()
        });
        assert_failed(at.propose(call(), allow).await, MemoryFailure::Error, None);
        assert_eq!(at.service.looked_back.get(), 0);
    });
}

#[test]
fn the_guard_refuses_a_call_whose_turn_ended() {
    with_memory(async {
        let at = Rig::new(Memory {
            propose: Box::new(|guard| guard().map(|()| "mem_x".to_owned())),
            ..Memory::default()
        });
        let ended = call().map(|call| CoordinatorMemoryCall {
            live: Rc::new(|| false),
            ..call
        });
        let answer = at.propose(ended, allow).await;
        assert_failed(answer, MemoryFailure::Error, Some("RUN_STATE"));
    });
}

#[test]
fn keeps_at_most_so_many_proposals_per_turn() {
    with_memory(async {
        let at = Rig::new(Memory::default());
        for n in 0..MEMORY_PROPOSALS_PER_TURN {
            assert_ok(at.propose(call_of(&format!("c{n}"), "turn_1"), allow).await);
        }
        let over = at.propose(call_of("over", "turn_1"), allow).await;
        assert_failed(over, MemoryFailure::Error, Some("LIMIT_EXCEEDED"));
        // A new turn starts again.
        assert_ok(at.propose(call_of("next", "turn_2"), allow).await);
    });
}

#[test]
fn proposes_only_inside_a_journaled_call() {
    with_memory(async {
        let at = Rig::new(Memory::default());
        let answer = at.propose(None, allow).await;
        assert_failed(answer, MemoryFailure::Denied, Some("RUN_STATE"));
    });
}

#[test]
fn offers_nothing_and_briefs_nothing_with_project_memory_off_or_without_the_permission() {
    with_memory(async {
        let briefing = || Memory {
            brief: Box::new(|| Some(composed("t"))),
            ..Memory::default()
        };
        let denied = Rig::new(briefing());
        denied.allow(false);
        assert_eq!(denied.tools(allow()), [""; 0]);
        assert_eq!(denied.memory.brief(&owner()).await.unwrap(), None);
        let off = Rig::new(briefing());
        {
            let _off = only_features(&["coordinator"]);
            assert_eq!(off.tools(allow()), [""; 0]);
            assert_eq!(off.memory.brief(&owner()).await.unwrap(), None);
        }
        assert_eq!((denied.service.briefed.get(), off.service.briefed.get()), (0, 0));
    });
}

#[test]
fn search_is_a_read_refused_while_coordinator_reads_are_denied() {
    with_memory(async {
        let at = Rig::new(Memory::default());
        assert_eq!(at.tools(may(false, true)), ["memory_propose"]);
        let search = json!({ "query": "x" });
        let answer = at
            .call(CoordinatorMemoryTool::Search, search, call(), || may(false, true))
            .await;
        assert_failed(answer, MemoryFailure::Denied, None);
    });
}

#[test]
fn proposing_is_off_while_the_approvals_deny_mutations_and_search_is_not() {
    with_memory(async {
        let at = Rig::new(Memory::default());
        assert_eq!(at.tools(may(true, false)), ["memory_search"]);
        let answer = at.propose(call(), || may(true, false)).await;
        assert_failed(answer, MemoryFailure::Denied, Some("NOT_SUPPORTED"));
        assert_eq!(at.service.proposed.get(), 0);
    });
}

#[test]
fn a_policy_that_denies_mutations_once_the_call_started_refuses_the_write_under_the_journals_lock() {
    with_memory(async {
        let mutations = Rc::new(Cell::new(true));
        let wrote = Rc::new(Cell::new(false));
        let (now, written) = (mutations.clone(), wrote.clone());
        let at = Rig::new(Memory {
            propose: Box::new(move |guard| {
                // Turned to `mutate: deny` after the call's first checks, as the journal's lock is taken.
                now.set(false);
                guard()?;
                written.set(true);
                Ok("mem_x".to_owned())
            }),
            ..Memory::default()
        });
        let answer = at.propose(call(), move || may(true, mutations.get())).await;
        assert_failed(answer, MemoryFailure::Denied, Some("NOT_SUPPORTED"));
        assert!(!wrote.get());
    });
}

fn composed(text: &str) -> MemoryBrief {
    MemoryBrief {
        text: text.to_owned(),
        tokens: 2,
        record: BriefRecord {
            hash: "00".to_owned(),
            entries: vec![MemoryEntryRef {
                id: "mem_1".to_owned(),
                revision: "r1".to_owned(),
            }],
        },
        omitted: BriefOmitted::default(),
    }
}

/// A brief's dispatch check.
mod at_dispatch {
    use super::*;
    use pretty_assertions::assert_eq;

    fn private(allowed: bool) -> MemoryBriefConfig {
        MemoryBriefConfig {
            private_entries: Some(allowed),
            ..MemoryBriefConfig::default()
        }
    }

    fn briefing() -> Rig {
        let at = Rig::new(Memory {
            brief: Box::new(|| Some(composed("a note"))),
            ..Memory::default()
        });
        *at.settings.borrow_mut() = private(true);
        at
    }

    #[test]
    fn holds_while_nothing_changed_then_names_revocation_memory_off_and_every_scope_change() {
        with_memory(async {
            let at = briefing();
            let brief = at.memory.brief(&owner()).await.unwrap().expect("a brief");
            assert_eq!(brief.text, "a note");
            let withheld = || at.memory.withheld(&owner(), &brief);
            assert_eq!(withheld(), None);

            at.allow(false);
            assert_eq!(withheld(), Some(BriefWithheld::Authority));
            at.allow(true);
            {
                let _off = only_features(&["coordinator"]);
                assert_eq!(withheld(), Some(BriefWithheld::Authority));
            }

            let smaller = MemoryBriefConfig {
                brief_tokens: Some(10),
                ..private(true)
            };
            for changed in [private(false), smaller] {
                *at.settings.borrow_mut() = changed.clone();
                assert_eq!(withheld(), Some(BriefWithheld::Scope), "{changed:?}");
            }
            *at.settings.borrow_mut() = private(true);
            *at.service.person.borrow_mut() = Some("someone-else".to_owned());
            assert_eq!(withheld(), Some(BriefWithheld::Scope));
            *at.service.person.borrow_mut() = Some("owner".to_owned());
            assert_eq!(withheld(), None);
        });
    }

    #[test]
    fn a_brief_whose_scope_changed_while_it_was_composed_is_not_returned_at_all() {
        with_memory(async {
            let settings = Rc::new(RefCell::new(None::<Rc<RefCell<MemoryBriefConfig>>>));
            let live = settings.clone();
            let at = Rig::new(Memory {
                brief: Box::new(move || {
                    if let Some(live) = &*live.borrow() {
                        *live.borrow_mut() = private(false);
                    }
                    Some(composed("a note"))
                }),
                ..Memory::default()
            });
            *at.settings.borrow_mut() = private(true);
            *settings.borrow_mut() = Some(at.settings.clone());
            assert_eq!(at.memory.brief(&owner()).await.unwrap(), None);
        });
    }
}
