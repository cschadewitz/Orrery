//! packages/engine/test/memory-promotion-1404.test.ts: briefs and searches count reads beside the
//! journal (never in it), forget drops a count, and the pass journals each move under the policy's
//! name with its reason, keeps the core within budget, and stops cleanly when its guard says so.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexSet;
use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_core::memory::{MemoryPromotionMove, MemoryPromotionMoveKind, MemoryPromotionSettings};
use orrery_memory::*;
use orrery_model::*;
use orrery_store::*;
use orrery_testkit::local;
use tempfile::TempDir;

use super::support::*;

const DAY: i64 = 86_400_000;

struct Fixture {
    stores: Stores,
    memory: MemoryService,
    clock: Rc<TestClock>,
    dir: Option<TempDir>,
}

/// A shared preference that may leave Orrery.
fn shareable(text: &str) -> MemoryWrite {
    MemoryWrite {
        visibility: Some(MemoryVisibility::Shareable),
        ..note(text)
    }
}

fn options() -> MemoryPromoteOptions {
    MemoryPromoteOptions {
        consolidation_run_id: "run_consolidate".into(),
        guard: None,
    }
}

/// `MEMORY_PROMOTION_DEFAULTS`, but the policy pins preferences.
fn pins_preferences() -> MemoryPromotionSettings {
    MemoryPromotionSettings {
        pin_kinds: vec![MemoryKind::Preference],
        ..promotion()
    }
}

fn long(text: String) -> String {
    format!("{text}: {}", "keep this in mind. ".repeat(8))
}

impl Fixture {
    async fn new(on_disk: bool) -> Self {
        let clock = TestClock::at("2026-12-03T00:00:00.000Z");
        let dir = on_disk.then(|| TempDir::new().unwrap());
        let stores = match &dir {
            Some(dir) => file_stores(dir.path().to_str().unwrap(), Some(clock.clone()), None).unwrap(),
            None => memory_stores(Some(clock.clone())),
        };
        owners_run(&stores, "run_owner").await;
        let options = MemoryServiceOptions {
            people: people(OWNER, &[OWNER]),
            clock: Some(clock.clone()),
            ..super::support::options(&stores)
        };
        let memory = MemoryService::new(journal(&stores), options).unwrap();
        Fixture {
            stores,
            memory,
            clock,
            dir,
        }
    }

    fn journal(&self) -> Rc<dyn MemoryJournal> {
        journal(&self.stores)
    }
    async fn events(&self) -> Vec<MemoryEvent> {
        self.journal().read(WORKSPACE).await.unwrap()
    }
    async fn entry(&self, id: &str) -> MemoryEntry {
        let state = self.journal().state(WORKSPACE).await.unwrap();
        MemoryEntry::clone(&state.entries[id])
    }
    async fn add(&self, write: MemoryWrite) -> MemoryEntry {
        self.memory.add(&owner(), write, none()).await.unwrap()
    }
    async fn pinned(&self, write: MemoryWrite) -> MemoryEntry {
        let entry = self.add(write).await;
        self.memory
            .pin(&owner(), &entry.id, MemoryLevelOptions::default())
            .await
            .unwrap();
        entry
    }
    async fn brief(&self) -> orrery_core::memory::MemoryBrief {
        let brief = self
            .memory
            .brief_for_run("run_owner", &place(), MemoryBriefLimits::default())
            .await;
        brief.unwrap().unwrap()
    }
    async fn search(&self, query: &str) {
        let query = MemorySearchQuery {
            query: query.to_owned(),
            ..MemorySearchQuery::default()
        };
        self.memory.search_for_run("run_owner", &place(), &query).await.unwrap();
    }
    async fn confirm(&self, id: &str, origin: serde_json::Value) {
        let confirmed = json!({ "type": "memory.confirmed", "origin": origin, "payload": { "entryId": id } });
        journaled(&self.journal(), confirmed).await.unwrap();
    }
    async fn promote(&self, settings: MemoryPromotionSettings) -> MemoryPromotionResult {
        self.memory.promote(OWNER, settings, options()).await.unwrap()
    }
    async fn suggestions(&self) -> MemoryPinSuggestions {
        self.memory.pin_suggestions(&owner(), &promotion()).await.unwrap()
    }
    /// Write what the counters' file cannot be read back from.
    fn damage_the_counters(&self) {
        let dir = self.dir.as_ref().unwrap().path();
        let file = dir
            .join(MEMORY_JOURNAL_DIR)
            .join(MEMORY_USAGE_DIR)
            .join(format!("{WORKSPACE}.json"));
        std::fs::write(file, "{damaged").unwrap();
    }
    /// An inferred note the policy admitted.
    async fn guess(&self) {
        let now = orrery_base::iso_from_ms(self.clock.0.get());
        let origin = json!({ "kind": "policy", "policy": "admission-v1" });
        let entry = json!({
            "id": "mem_guess", "kind": "convention", "owner": { "kind": "shared" },
            "place": { "kind": "project", "workspace": WORKSPACE }, "text": "Run the slow tests nightly.",
            "sources": [{ "kind": "run", "ref": "run_owner" }], "trust": "inferred", "level": "L1",
            "status": "active", "visibility": "shareable", "validFrom": now, "supersedes": [], "copies": [],
            "origin": origin, "createdAt": now, "updatedAt": now,
        });
        let added = json!({ "type": "memory.added", "origin": origin, "payload": { "entry": entry } });
        journaled(&self.journal(), added).await.unwrap();
    }
}

mod read_counters {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn counts_each_brief_and_search_that_carried_a_note_without_a_journal_event() {
        local(async {
            let f = Fixture::new(false).await;
            let a = f.add(shareable("Use pnpm for installs.")).await;
            let b = f.add(shareable("Keep commits small.")).await;
            let events = f.events().await.len();
            f.brief().await;
            f.search("pnpm").await;
            let counters = f.memory.counts_for(Some(OWNER)).await.unwrap();
            let counts = counters.counts(&a.id);
            assert_eq!((counts.reads, counts.confirmations), (2, 0));
            assert_eq!(counts.last_read.as_deref(), Some("2026-12-03T00:00:00.000Z"));
            let counts = counters.counts(&b.id);
            assert_eq!((counts.reads, counts.confirmations), (1, 0));
            assert_eq!(f.events().await.len(), events);
        });
    }

    #[test]
    fn counts_confirmations_from_the_journal_and_drops_a_forgotten_notes_reads() {
        local(async {
            let f = Fixture::new(false).await;
            let a = f.add(shareable("Use pnpm for installs.")).await;
            f.confirm(&a.id, json!({ "kind": "system" })).await;
            f.brief().await;
            let counts = f.memory.counts_for(Some(OWNER)).await.unwrap().counts(&a.id);
            assert_eq!((counts.reads, counts.confirmations), (1, 1));
            f.memory.forget(&owner(), &a.id).await.unwrap();
            assert!(f.journal().usage().read(WORKSPACE).await.unwrap().is_empty());
        });
    }

    /// Counters on a disk that is gone.
    struct Gone;

    fn gone<T>() -> Result<T> {
        Err(OrreryError::plain("disk gone"))
    }

    #[async_trait(?Send)]
    impl MemoryUsageLog for Gone {
        async fn read(&self, _: &str) -> Result<MemoryUsageCounts> {
            gone()
        }
        async fn record(&self, _: &str, _: &[String], _: &str, _: &IndexSet<String>) -> Result<()> {
            gone()
        }
        async fn forget(&self, _: &str, _: &str) -> Result<()> {
            gone()
        }
        async fn declines(&self, _: &str) -> Result<MemoryPinDeclines> {
            gone()
        }
        async fn decline(&self, _: &str, _: &str, _: MemoryPinDecline, _: &IndexSet<String>) -> Result<()> {
            gone()
        }
    }

    #[test]
    fn still_briefs_when_the_counters_cannot_be_read_or_written() {
        local(async {
            let f = Fixture::new(false).await;
            f.add(shareable("Use pnpm for installs.")).await;
            f.memory.close();
            let journal = Journal::over(f.journal());
            *journal.usage.borrow_mut() = Some(Rc::new(Gone));
            let memory = MemoryService::new(journal, super::super::support::options(&f.stores)).unwrap();
            let brief = memory
                .brief_for_run("run_owner", &place(), MemoryBriefLimits::default())
                .await;
            assert_eq!(brief.unwrap().unwrap().record.entries.len(), 1);
        });
    }
}

mod the_promotion_pass {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn unpins_the_least_read_notes_until_the_core_is_within_budget_journaled_under_the_policy() {
        local(async {
            let f = Fixture::new(false).await;
            let mut newest = String::new();
            for i in 0..12 {
                newest = f.pinned(shareable(&long(format!("Pinned rule number {i}")))).await.id;
            }
            // Read the newest note often: it is kept.
            for _ in 0..3 {
                f.search("number 11").await;
            }
            let result = f.promote(promotion()).await;
            assert_eq!(result.stopped, None);
            assert!(!result.moved.is_empty());
            assert!(
                result
                    .moved
                    .iter()
                    .all(|change| change.kind == MemoryPromotionMoveKind::Unpin)
            );
            assert!(result.moved.iter().all(|change| change.entry_id != newest));
            let mut moves = 0;
            for event in f.events().await {
                let MemoryEventPayload::MemoryLevelMoved(moved) = &event.payload else {
                    continue;
                };
                if event.origin.kind != MemoryOriginKind::Policy {
                    continue;
                }
                moves += 1;
                let origin = orrery_js::json::to_value(&event.origin);
                let by = json!({ "kind": "policy", "policy": MEMORY_PROMOTION_POLICY, "runId": "run_consolidate" });
                assert_eq!(origin, by);
                let start =
                    format!("unpinned: the pinned core is over its budget of {MEMORY_CORE_BUDGET_TOKENS} tokens ");
                assert!(moved.reason.starts_with(&start), "{}", moved.reason);
                let (_, said) = moved.reason.rsplit_once("least-read note (").unwrap();
                let (reads, rest) = said.split_once(' ').unwrap();
                assert!(reads.parse::<i64>().is_ok());
                assert!(
                    ["read, 0 confirmations)", "reads, 0 confirmations)"].contains(&rest),
                    "{rest}"
                );
            }
            assert_eq!(moves, result.moved.len());
            let limits = MemoryBriefLimits {
                budget_tokens: Some(8000),
                ..MemoryBriefLimits::default()
            };
            let brief = f
                .memory
                .brief_for_run("run_owner", &place(), limits)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(brief.omitted.core, 0);
            // A second pass has nothing left to do.
            assert_eq!(f.promote(promotion()).await.moved, []);
        });
    }

    #[test]
    fn fades_an_inferred_note_nobody_confirmed_or_read_and_a_persons_confirmation_brings_it_back() {
        local(async {
            let f = Fixture::new(false).await;
            f.guess().await;
            assert_eq!(f.promote(promotion()).await.moved, []);
            f.clock.add(91 * DAY);
            let result = f.promote(promotion()).await;
            assert_eq!(result.moved.len(), 1);
            assert_eq!(result.moved[0].kind, MemoryPromotionMoveKind::Fade);
            assert_eq!(result.moved[0].entry_id, "mem_guess");
            assert_eq!(f.entry("mem_guess").await.status, MemoryStatus::Stale);
            let events = f.events().await;
            let Some(MemoryEventPayload::MemoryMarkedStale(stale)) = events.last().map(|event| &event.payload) else {
                panic!("the last event is not a stale mark");
            };
            assert!(stale.reason.starts_with("faded: an inferred note"), "{}", stale.reason);
            f.confirm("mem_guess", json!({ "kind": "person", "actor": OWNER }))
                .await;
            let back = f.entry("mem_guess").await;
            assert_eq!(
                (back.status, back.trust),
                (MemoryStatus::Active, MemoryTrust::Confirmed)
            );
        });
    }

    #[test]
    fn pins_a_named_kind_read_and_confirmed_often_enough_and_only_suggests_otherwise() {
        local(async {
            let f = Fixture::new(false).await;
            let a = f.add(shareable("Use pnpm for installs.")).await;
            for _ in 0..2 {
                f.confirm(&a.id, json!({ "kind": "system" })).await;
            }
            for _ in 0..5 {
                f.brief().await;
            }
            let suggested = f.promote(promotion()).await;
            assert_eq!(suggested.moved, []);
            let ids: Vec<_> = suggested.suggestions.iter().map(|one| &one.entry_id).collect();
            assert_eq!(ids, [&a.id]);
            let pinned = f.promote(pins_preferences()).await;
            assert_eq!(pinned.moved.len(), 1);
            assert_eq!(
                (pinned.moved[0].kind, &pinned.moved[0].entry_id),
                (MemoryPromotionMoveKind::Pin, &a.id)
            );
            assert_eq!(f.entry(&a.id).await.level, MemoryLevel::L3);
        });
    }

    #[test]
    fn writes_nothing_once_its_guard_refuses_and_says_why() {
        local(async {
            let f = Fixture::new(false).await;
            for i in 0..12 {
                f.pinned(shareable(&long(format!("Pinned rule {i}")))).await;
            }
            let before = f.events().await.len();
            let off = "memory consolidation was turned off before the write";
            let options = MemoryPromoteOptions {
                guard: Some(Rc::new(move || Err(OrreryError::new(ErrorCode::NotSupported, off)))),
                ..options()
            };
            let result = f.memory.promote(OWNER, promotion(), options).await.unwrap();
            assert_eq!((result.moved, result.stopped.as_deref()), (Vec::new(), Some(off)));
            assert_eq!(f.events().await.len(), before);
        });
    }

    /// The shared notes' moves and the shared journal, by text: ids differ between the two stores.
    #[derive(Debug, PartialEq)]
    struct SharedOutcome {
        journaled: Vec<(String, MemoryLevel, String)>,
        moved: Vec<MemoryPromotionMove>,
    }

    async fn shared_outcome(private_pins: usize) -> (SharedOutcome, Vec<MemoryPromotionMove>) {
        let f = Fixture::new(false).await;
        let mut text = HashMap::new();
        for i in 0..12 {
            // A minute apart, so equal counts break by recency, not by the store's random ids.
            f.clock.add(60_000);
            let added = f.pinned(shareable(&long(format!("Shared rule {i}")))).await;
            text.insert(added.id, added.text);
        }
        for i in 0..private_pins {
            let habit = format!("My own habit {i}: {}", "a private detail. ".repeat(8));
            let mine = MemoryWrite {
                owner: MemoryWriteOwner::User,
                ..note(&habit)
            };
            f.pinned(mine).await;
        }
        let result = f.promote(promotion()).await;
        assert_eq!(result.stopped, None);
        let journaled = (f.events().await.into_iter())
            .filter(|event| event.origin.kind == MemoryOriginKind::Policy)
            .filter_map(|event| match event.payload {
                MemoryEventPayload::MemoryLevelMoved(moved) => {
                    Some((text.get(&moved.entry_id)?.clone(), moved.to, moved.reason))
                }
                _ => None,
            })
            .collect();
        let (shared, own): (Vec<_>, Vec<_>) = result
            .moved
            .into_iter()
            .partition(|change| text.contains_key(&change.entry_id));
        let moved = (shared.into_iter())
            .map(|change| MemoryPromotionMove {
                entry_id: text[&change.entry_id].clone(),
                ..change
            })
            .collect();
        (SharedOutcome { journaled, moved }, own)
    }

    #[test]
    fn keeps_each_move_within_its_notes_audience_private_pins_never_decide_a_shared_change() {
        local(async {
            let (without, _) = shared_outcome(0).await;
            let (with, own) = shared_outcome(6).await;
            assert!(!without.journaled.is_empty());
            assert_eq!(with, without);
            // The person's own pins over the shared core are their own pass's to move, and it moved them.
            assert!(!own.is_empty());
            assert!(own.iter().all(|change| change.kind == MemoryPromotionMoveKind::Unpin));
        });
    }

    #[test]
    fn moves_nothing_on_counters_it_cannot_read_unknown_is_not_zero() {
        local(async {
            let f = Fixture::new(true).await;
            // An inferred note read 60 days in, so not unread for 90 days at day 100.
            f.guess().await;
            // And a core over its budget, whose most-read note is the newest.
            for i in 0..12 {
                f.pinned(shareable(&long(format!("Pinned rule {i}")))).await;
            }
            f.clock.add(60 * DAY);
            f.search("slow tests nightly").await;
            f.clock.add(40 * DAY);
            f.damage_the_counters();
            let before = f.events().await;
            let result = f.promote(promotion()).await;
            assert_eq!((result.moved.len(), result.suggestions.len()), (0, 0));
            let stopped = result.stopped.unwrap();
            assert!(
                stopped.contains("read counters ") && stopped.contains(" cannot be read"),
                "{stopped}"
            );
            assert_eq!(f.events().await, before);
            // A brief still goes on, ranked without counts.
            assert!(!f.brief().await.record.entries.is_empty());
        });
    }
}

mod pin_suggestions_for_a_person_1404_part_2 {
    use pretty_assertions::assert_eq;

    use super::*;

    async fn qualifying() -> (Fixture, MemoryEntry) {
        let f = Fixture::new(true).await;
        let a = f.add(shareable("Use pnpm for installs.")).await;
        for _ in 0..2 {
            f.confirm(&a.id, json!({ "kind": "system" })).await;
        }
        for _ in 0..5 {
            f.brief().await;
        }
        (f, a)
    }

    #[test]
    fn offers_a_person_what_the_promotion_would_suggest_with_why_and_the_counts_writing_nothing() {
        local(async {
            let (f, a) = qualifying().await;
            let before = f.events().await;
            let offered = f.suggestions().await;
            assert_eq!((offered.unknown, offered.cause), (None, None));
            assert_eq!(offered.suggestions.len(), 1);
            let one = &offered.suggestions[0];
            assert_eq!((&one.entry.id, one.entry.level), (&a.id, MemoryLevel::L1));
            let why = "read 5 times and confirmed 2 times; pinning a preference is a person's choice";
            assert_eq!(one.reason, why);
            assert_eq!((one.counts.reads, one.counts.confirmations), (5, 2));
            assert_eq!(f.events().await, before);
            // Nobody pins, so nobody is offered any.
            let nobody = f.memory.pin_suggestions(&client(), &promotion()).await.unwrap();
            assert_eq!(nobody, MemoryPinSuggestions::default());
            // Once pinned it is no longer a suggestion.
            f.memory
                .pin(&owner(), &a.id, MemoryLevelOptions::default())
                .await
                .unwrap();
            assert_eq!(f.suggestions().await.suggestions, []);
        });
    }

    #[test]
    fn keeps_a_declined_suggestion_quiet_and_the_policy_from_pinning_it_until_later_work_confirms_it_again() {
        local(async {
            let (f, a) = qualifying().await;
            let changes: Rc<RefCell<Vec<String>>> = Rc::default();
            let heard = changes.clone();
            let _listening = f
                .memory
                .on_change(move |change| heard.borrow_mut().push(change.at.clone()));
            let before = f.events().await;
            f.memory.decline_pin(&owner(), &a.id).await.unwrap();
            assert_eq!(changes.borrow().len(), 1);
            // Beside the journal, never in it: no entry changes.
            assert_eq!(f.events().await, before);
            let declines = f.journal().usage().declines(WORKSPACE).await.unwrap();
            assert_eq!(declines.len(), 1);
            assert_eq!(declines[&a.id].at, "2026-12-03T00:00:00.000Z");
            assert_eq!(declines[&a.id].confirmations, 2);
            assert_eq!(f.suggestions().await.suggestions, []);
            assert_eq!(f.promote(pins_preferences()).await, MemoryPromotionResult::default());
            f.confirm(&a.id, json!({ "kind": "system" })).await;
            assert_eq!(f.suggestions().await.suggestions.len(), 1);
        });
    }

    #[test]
    fn lets_only_a_person_decline_and_only_an_unpinned_active_note() {
        local(async {
            let (f, a) = qualifying().await;
            assert_eq!(reason(f.memory.decline_pin(&client(), &a.id).await), "not-a-person");
            f.memory
                .pin(&owner(), &a.id, MemoryLevelOptions::default())
                .await
                .unwrap();
            assert_eq!(reason(f.memory.decline_pin(&owner(), &a.id).await), "not-suggested");
            assert_eq!(reason(f.memory.decline_pin(&owner(), "mem_none").await), "not-found");
        });
    }

    #[test]
    fn offers_nothing_on_counters_it_cannot_read_and_says_why() {
        local(async {
            let (f, _) = qualifying().await;
            f.damage_the_counters();
            let offered = f.suggestions().await;
            // A stable sentence for anyone who reads the digest; the detail, with its path, stays here.
            assert_eq!(offered.suggestions, []);
            assert_eq!(offered.unknown, Some(MEMORY_SUGGESTIONS_UNKNOWN));
            let dir = f.dir.as_ref().unwrap().path().to_str().unwrap();
            assert!(offered.cause.unwrap().contains(dir));
            assert!(!MEMORY_SUGGESTIONS_UNKNOWN.contains(dir));
        });
    }
}
