//! packages/engine/test/memory-service.test.ts: who a run works for, who may write what, where an
//! entry is kept, one writer per journal, and nothing with the flag off.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{AbortController, OrreryError, json};
use orrery_core::features::only_features;
use orrery_core::memory::{ConsolidationCheck, check_consolidation, memory_entries};
use orrery_memory::*;
use orrery_model::*;
use orrery_schema::Parse;
use orrery_store::*;
use orrery_testkit::local;
use serde_json::Value;
use tempfile::TempDir;

use super::support::*;

fn ids(entries: &[MemoryEntry]) -> Vec<&str> {
    entries.iter().map(|entry| entry.id.as_str()).collect()
}

fn own(text: &str) -> MemoryWrite {
    MemoryWrite {
        owner: MemoryWriteOwner::User,
        ..note(text)
    }
}

fn topic(text: &str, topic: &str) -> MemoryWrite {
    MemoryWrite {
        topic: Some(topic.to_owned()),
        ..note(text)
    }
}

fn placed(text: &str, place: MemoryPlace) -> MemoryWrite {
    MemoryWrite { place, ..note(text) }
}

fn repo(name: &str) -> MemoryPlace {
    MemoryPlaceRepo { repo: name.to_owned() }.into()
}

fn the_owner() -> MemoryOwner {
    let principal = OWNER.to_owned();
    MemoryOwnerUser { principal }.into()
}

mod who_a_run_works_for {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn a_child_and_a_grandchild_resolve_to_the_root_runs_person() {
        local(async {
            let stores = memory_stores(None);
            owners_run(&stores, "run_root").await;
            let child = RunSays {
                parent: Some("run_root"),
                ..RunSays::default()
            };
            run(&stores, "run_child", child).await;
            let grandchild = RunSays {
                parent: Some("run_child"),
                actor: Some("adapter-bot"),
                ..RunSays::default()
            };
            run(&stores, "run_grandchild", grandchild).await;
            let memory = service(&stores);
            for id in ["run_root", "run_child", "run_grandchild"] {
                assert_eq!(memory.person_for_run(id).await.unwrap().as_deref(), Some(OWNER));
            }
        });
    }

    #[test]
    fn a_run_a_bounded_client_started_works_for_nobody_and_is_told_shared_entries_only() {
        local(async {
            let stores = memory_stores(None);
            let bot = RunSays {
                actor: Some("adapter-bot"),
                ..RunSays::default()
            };
            run(&stores, "run_bot", bot).await;
            let child = RunSays {
                parent: Some("run_bot"),
                ..RunSays::default()
            };
            run(&stores, "run_bot_child", child).await;
            owners_run(&stores, "run_owner").await;
            let memory = service(&stores);
            let shared = memory.add(&owner(), note("shared note"), none()).await.unwrap();
            let mine = memory.add(&owner(), own("my note"), none()).await.unwrap();
            assert_eq!(memory.person_for_run("run_bot").await.unwrap(), None);
            let told = memory.for_run("run_bot_child", &place()).await.unwrap();
            assert_eq!(ids(&told.entries), [&shared.id]);
            let told = memory.for_run("run_owner", &place()).await.unwrap();
            assert_eq!(ids(&told.entries), [&shared.id, &mine.id]);
        });
    }

    #[test]
    fn a_run_with_no_actor_a_delegated_run_and_an_unknown_run_work_for_nobody() {
        local(async {
            let stores = memory_stores(None);
            run(&stores, "run_cli", RunSays::default()).await;
            let delegated = RunSays {
                actor: Some(OWNER),
                origin: true,
                ..RunSays::default()
            };
            run(&stores, "run_delegated", delegated).await;
            let memory = service(&stores);
            for id in ["run_cli", "run_delegated", "run_missing"] {
                assert_eq!(memory.person_for_run(id).await.unwrap(), None);
            }
        });
    }

    #[test]
    fn a_caller_cannot_name_a_person_in_vars() {
        local(async {
            let stores = memory_stores(None);
            let bot = RunSays {
                actor: Some("adapter-bot"),
                vars: Some(json!({ "person": OWNER, "actor": OWNER, "principalId": OWNER })),
                ..RunSays::default()
            };
            run(&stores, "run_bot", bot).await;
            let memory = service(&stores);
            let mine = memory.add(&owner(), own("the owner's own"), none()).await.unwrap();
            assert_eq!(memory.person_for_run("run_bot").await.unwrap(), None);
            let told = memory.for_run("run_bot", &place()).await.unwrap();
            assert!(!ids(&told.entries).contains(&mine.id.as_str()));
            // A write says "mine" or "shared"; it has nowhere to name a principal.
            let forged = memory.add(&client(), note("forged"), none()).await.unwrap();
            assert_eq!(forged.owner, MemoryOwnerShared {}.into());
            assert_eq!(forged.status, MemoryStatus::Proposed);
            let origin = orrery_js::json::to_value(&forged.origin);
            assert_eq!(origin, json!({ "kind": "person", "actor": "adapter-bot" }));
        });
    }
}

mod writes {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn a_persons_entry_is_active_at_once_with_trust_stated_anyone_elses_is_a_proposal() {
        local(async {
            let memory = service(&memory_stores(None));
            let stated = memory.add(&owner(), note("use pnpm"), none()).await.unwrap();
            assert_eq!(
                (stated.status, stated.trust),
                (MemoryStatus::Active, MemoryTrust::Stated)
            );
            assert_eq!(stated.origin.kind, MemoryOriginKind::Person);
            assert_eq!(stated.origin.actor.as_deref(), Some(OWNER));
            assert_eq!(stated.sources.len(), 1);
            assert_eq!(stated.sources[0].kind, MemorySourceKind::Statement);
            assert_eq!(stated.sources[0].r#ref, OWNER);
            let proposed = memory.add(&client(), note("use yarn"), none()).await.unwrap();
            assert_eq!(
                (proposed.status, proposed.trust),
                (MemoryStatus::Proposed, MemoryTrust::Stated)
            );
            assert_eq!(reason(memory.add(&client(), own("mine"), none()).await), "not-a-person");
        });
    }

    async fn events(journal: &Rc<dyn MemoryJournal>) -> Vec<(String, String)> {
        let events = journal.read(WORKSPACE).await.unwrap();
        (events.into_iter())
            .map(|event| (event.event_type().as_str().to_owned(), event.origin.actor.unwrap()))
            .collect()
    }

    fn by<'a>(expected: &[(&'a str, &'a str)]) -> Vec<(String, String)> {
        expected
            .iter()
            .map(|(kind, actor)| ((*kind).to_owned(), (*actor).to_owned()))
            .collect()
    }

    #[test]
    fn journals_every_write_with_its_actor() {
        local(async {
            let stores = memory_stores(None);
            let journal = journal(&stores);
            let memory = service(&stores);
            let a = memory
                .add(&owner(), topic("first", "pkg-manager"), none())
                .await
                .unwrap();
            let second = topic("second", "pkg-manager");
            let b = memory.supersede(&owner(), &a.id, second, none()).await.unwrap();
            memory
                .pin(&owner(), &b.id, MemoryLevelOptions::default())
                .await
                .unwrap();
            memory
                .unpin(&owner(), &b.id, MemoryLevelOptions::default())
                .await
                .unwrap();
            memory.add(&client(), note("proposal"), none()).await.unwrap();
            let before = [
                ("memory.added", OWNER),
                ("memory.added", OWNER),
                ("memory.level-moved", OWNER),
                ("memory.level-moved", OWNER),
                ("memory.added", "adapter-bot"),
            ];
            assert_eq!(events(&journal).await, by(&before));
            assert!(stored(&journal).await.contains("second"));
            memory.forget(&owner(), &b.id).await.unwrap();
            // Forget purges: the forgotten entry's content is gone from the stored journal, and every
            // event, the tombstone too, still names its actor.
            let after = [
                ("memory.added", OWNER),
                ("memory.redacted", OWNER),
                ("memory.redacted", OWNER),
                ("memory.redacted", OWNER),
                ("memory.added", "adapter-bot"),
                ("memory.forgotten", OWNER),
            ];
            assert_eq!(events(&journal).await, by(&after));
            assert!(!stored(&journal).await.contains("second"));
            let state = journal.state(WORKSPACE).await.unwrap();
            assert_eq!(state.entries[&a.id].status, MemoryStatus::Superseded);
            assert_eq!(state.entries[&a.id].superseded_by.as_ref(), Some(&b.id));
            assert!(state.forgotten.contains_key(&b.id));
        });
    }

    #[test]
    fn only_a_person_changes_an_entry_and_only_a_shared_one_or_their_own() {
        local(async {
            let stores = memory_stores(None);
            let journal = journal(&stores);
            let memory = service(&stores);
            let shared = memory.add(&owner(), note("shared"), none()).await.unwrap();
            let level = MemoryLevelOptions::default;
            assert_eq!(reason(memory.pin(&client(), &shared.id, level()).await), "not-a-person");
            assert_eq!(
                reason(memory.unpin(&client(), &shared.id, level()).await),
                "not-a-person"
            );
            assert_eq!(reason(memory.forget(&client(), &shared.id).await), "not-a-person");
            let replaced = memory.supersede(&client(), &shared.id, note("x"), none()).await;
            assert_eq!(reason(replaced), "not-a-person");
            // Another person's entry, written straight to the journal.
            let mut theirs = shared.clone();
            theirs.id = "mem_theirs".into();
            theirs.owner = MemoryOwnerUser {
                principal: "someone-else".into(),
            }
            .into();
            let added = json!({
                "type": "memory.added",
                "origin": { "kind": "person", "actor": "someone-else" },
                "payload": { "entry": orrery_js::json::to_value(&theirs) },
            });
            journaled(&journal, added).await.unwrap();
            assert_eq!(reason(memory.forget(&owner(), "mem_theirs").await), "not-yours");
            assert_eq!(reason(memory.pin(&owner(), "mem_theirs", level()).await), "not-yours");
            assert_eq!(reason(memory.pin(&owner(), "mem_missing", level()).await), "not-found");
        });
    }

    #[test]
    fn refuses_a_project_place_in_another_workspace_and_a_topic_holding_a_secret() {
        local(async {
            let memory = service(&memory_stores(None));
            let workspace = "other".to_owned();
            let elsewhere = placed("x", MemoryPlaceProject { workspace }.into());
            assert_eq!(reason(memory.add(&owner(), elsewhere, none()).await), "other-workspace");
            let token = topic("x", "token-hunter2");
            let refused = memory.add(&owner(), token, secrets(&["hunter2"])).await;
            assert_eq!(reason(refused), "secret-in-metadata");
            let told = note("the token is hunter2");
            let redacted = memory.add(&owner(), told, secrets(&["hunter2"])).await.unwrap();
            assert_eq!(redacted.text, "the token is [REDACTED]");
        });
    }
}

mod review_fixes_1395 {
    use pretty_assertions::assert_eq;

    use super::*;

    struct Seen(RefCell<Vec<MutationActor>>);

    impl MemoryPeople for Seen {
        fn person_for(&self, actor: &MutationActor) -> Option<String> {
            self.0.borrow_mut().push(actor.clone());
            (actor.principal_id == OWNER).then(|| OWNER.to_owned())
        }
    }

    #[test]
    fn decides_from_the_sealed_actor_and_its_credential_never_from_a_public_only_log() {
        local(async {
            let stores = memory_stores(None);
            owners_run(&stores, "run_sealed").await;
            let public = RunSays {
                public_actor: Some(OWNER),
                ..RunSays::default()
            };
            run(&stores, "run_public", public).await;
            let seen = Rc::new(Seen(RefCell::default()));
            let options = MemoryServiceOptions {
                people: seen.clone(),
                ..options(&stores)
            };
            let memory = MemoryService::new(journal(&stores), options).unwrap();
            assert_eq!(
                memory.person_for_run("run_sealed").await.unwrap().as_deref(),
                Some(OWNER)
            );
            assert_eq!(memory.person_for_run("run_public").await.unwrap(), None);
            assert_eq!(*seen.0.borrow(), [owner()]);
        });
    }

    #[test]
    fn places_a_repo_entry_only_in_the_workspaces_configured_repository() {
        local(async {
            let stores = memory_stores(None);
            let app = "github.com/acme/app";
            let unconfigured = service(&stores);
            let refused = unconfigured.add(&owner(), placed("x", repo(app)), none()).await;
            assert_eq!(reason(refused), "other-repo");
            unconfigured.close();
            let options = MemoryServiceOptions {
                repo: Some(Rc::new(move || Some(app.to_owned()))),
                ..options(&stores)
            };
            let configured = MemoryService::new(journal(&stores), options).unwrap();
            let other = placed("x", repo("github.com/acme/other"));
            assert_eq!(reason(configured.add(&owner(), other, none()).await), "other-repo");
            let kept = configured.add(&owner(), placed("x", repo(app)), none()).await.unwrap();
            assert_eq!(kept.place, repo(app));
        });
    }

    #[test]
    fn refuses_a_secret_in_any_stored_metadata_and_redacts_a_pins_reason() {
        local(async {
            let stores = memory_stores(None);
            let journal = journal(&stores);
            let named = "github.com/acme/hunter2";
            let options = MemoryServiceOptions {
                repo: Some(Rc::new(move || Some(named.to_owned()))),
                ..options(&stores)
            };
            let memory = MemoryService::new(journal.clone(), options).unwrap();
            let hidden = || secrets(&["hunter2"]);
            let refused = memory.add(&owner(), topic("x", "hunter2-topic"), hidden()).await;
            assert_eq!(reason(refused), "secret-in-metadata");
            let refused = memory.add(&owner(), placed("x", repo(named)), hidden()).await;
            assert_eq!(reason(refused), "secret-in-metadata");
            let refused = memory.add(&actor("hunter2-bot"), note("x"), hidden()).await;
            assert_eq!(reason(refused), "secret-in-metadata");
            let entry = memory.add(&owner(), note("pin me"), none()).await.unwrap();
            let because = |reason: &str| MemoryLevelOptions {
                reason: Some(reason.to_owned()),
                append: hidden(),
            };
            memory
                .pin(&owner(), &entry.id, because("pinned: the key is hunter2"))
                .await
                .unwrap();
            memory
                .unpin(&owner(), &entry.id, because("hunter2 again"))
                .await
                .unwrap();
            let stored = stored(&journal).await;
            assert!(!stored.contains("hunter2"));
            assert!(stored.contains("pinned: the key is [REDACTED]"));
        });
    }

    #[test]
    fn finishes_a_forget_whose_purge_failed_when_asked_again_without_a_second_tombstone() {
        local(async {
            let stores = memory_stores(None);
            let failing = Journal::over(journal(&stores));
            let journal: Rc<dyn MemoryJournal> = failing.clone();
            let memory = MemoryService::new(journal.clone(), options(&stores)).unwrap();
            let entry = memory.add(&owner(), note("forget this text"), none()).await.unwrap();
            failing.fail_purge.set(true);
            assert_eq!(message(memory.forget(&owner(), &entry.id).await), "disk went away");
            assert!(stored(&journal).await.contains("forget this text"));
            // A bounded client cannot finish it for the owner.
            assert_eq!(reason(memory.forget(&client(), &entry.id).await), "not-a-person");
            let finished = memory.forget(&owner(), &entry.id).await.unwrap();
            assert_eq!((finished.forgotten, finished.purged), (false, 1));
            let events = journal.read(WORKSPACE).await.unwrap();
            let tombstones = events
                .iter()
                .filter(|event| event.event_type() == MemoryEventType::MemoryForgotten);
            assert_eq!(tombstones.count(), 1);
            assert!(!stored(&journal).await.contains("forget this text"));
            // Asking once more changes nothing.
            let again = memory.forget(&owner(), &entry.id).await.unwrap();
            assert_eq!((again.forgotten, again.purged), (false, 0));
        });
    }

    #[test]
    fn a_home_that_cannot_be_opened_never_blocks_forgetting_a_workspace_entry_or_finishing_its_purge() {
        local(async {
            let stores = memory_stores(None);
            let failing = Journal::over(journal(&stores));
            let journal: Rc<dyn MemoryJournal> = failing.clone();
            let options = MemoryServiceOptions {
                home: Some(Rc::new(|| {
                    Box::pin(async { Err(OrreryError::plain("home is damaged")) })
                })),
                ..options(&stores)
            };
            let memory = MemoryService::new(journal.clone(), options).unwrap();
            let entry = memory.add(&owner(), note("workspace text"), none()).await.unwrap();
            failing.fail_purge.set(true);
            assert_eq!(message(memory.forget(&owner(), &entry.id).await), "disk went away");
            let finished = memory.forget(&owner(), &entry.id).await.unwrap();
            assert_eq!((finished.forgotten, finished.purged), (false, 1));
            assert!(!stored(&journal).await.contains("workspace text"));
            // An id in neither journal still has to look in the home, and says why it could not.
            assert_eq!(
                message(memory.forget(&owner(), "mem_elsewhere").await),
                "home is damaged"
            );
        });
    }

    #[test]
    fn does_not_let_another_person_finish_a_forget_of_an_entry_that_was_not_theirs() {
        local(async {
            let stores = memory_stores(None);
            let journal = journal(&stores);
            let memory = service(&stores);
            let someone = json!({ "kind": "person", "actor": "someone-else" });
            let at = "2026-12-01T00:00:00.000Z";
            let entry = json!({
                "id": "mem_theirs", "kind": "preference", "owner": { "kind": "user", "principal": "someone-else" },
                "place": { "kind": "project", "workspace": WORKSPACE }, "text": "their text",
                "sources": [{ "kind": "statement", "ref": "someone-else" }], "trust": "stated", "level": "L1",
                "status": "active", "visibility": "private", "validFrom": at, "supersedes": [], "copies": [],
                "origin": someone, "createdAt": at, "updatedAt": at,
            });
            let added = json!({ "type": "memory.added", "origin": someone, "payload": { "entry": entry } });
            journaled(&journal, added).await.unwrap();
            let forgotten =
                json!({ "type": "memory.forgotten", "origin": someone, "payload": { "entryId": "mem_theirs" } });
            journaled(&journal, forgotten).await.unwrap();
            assert_eq!(reason(memory.forget(&owner(), "mem_theirs").await), "not-yours");
        });
    }
}

mod who_hears_of_a_change_1397 {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn names_the_owners_each_change_touched_and_only_those_may_hear_of_it() {
        local(async {
            let memory = service(&memory_stores(None));
            let changes: Rc<RefCell<Vec<MemoryChange>>> = Rc::default();
            let heard = changes.clone();
            let _listening = memory.on_change(move |change| heard.borrow_mut().push(change.clone()));
            let mine = memory.add(&owner(), own("mine"), none()).await.unwrap();
            memory
                .pin(&owner(), &mine.id, MemoryLevelOptions::default())
                .await
                .unwrap();
            let shared = memory.add(&owner(), note("shared"), none()).await.unwrap();
            // Replacing a person's own entry with a shared one changes what both may see.
            memory
                .supersede(&owner(), &mine.id, note("now shared"), none())
                .await
                .unwrap();
            memory.forget(&owner(), &shared.id).await.unwrap();
            let changes = changes.take();
            let owners: Vec<_> = changes.iter().map(|change| change.owners.clone()).collect();
            let everyone = || MemoryOwner::from(MemoryOwnerShared {});
            let expected = [
                vec![the_owner()],
                vec![the_owner()],
                vec![everyone()],
                vec![everyone(), the_owner()],
                vec![everyone()],
                vec![everyone()],
            ];
            assert_eq!(owners, expected);
            // `client` is nobody: it hears only of changes touching a shared entry.
            let heard: Vec<_> = changes
                .iter()
                .map(|change| memory.sees(Some(&client()), change))
                .collect();
            assert_eq!(heard, [false, false, true, true, true, true]);
            assert!(changes.iter().all(|change| memory.sees(Some(&owner()), change)));
            assert!(!memory.sees(None, &changes[0]));
        });
    }
}

mod an_agents_proposal_1401 {
    use pretty_assertions::assert_eq;

    use super::*;

    fn proposal() -> MemoryNote {
        MemoryNote {
            kind: MemoryKind::Lesson,
            text: "The suite needs a warm cache.".into(),
            why: None,
            topic: None,
        }
    }

    #[test]
    fn is_the_run_persons_own_proposal_a_shared_only_reader_never_lists_it() {
        local(async {
            let stores = memory_stores(None);
            let memory = service(&stores);
            owners_run(&stores, "run_p").await;
            let proposed = memory
                .propose_from_run("run_p", "claude-code", &place(), proposal(), none())
                .await;
            let entry = proposed.unwrap();
            let states = (entry.status, entry.trust, entry.visibility);
            assert_eq!(
                states,
                (MemoryStatus::Proposed, MemoryTrust::Inferred, MemoryVisibility::Private)
            );
            assert_eq!((&entry.owner, &entry.place), (&the_owner(), &project()));
            assert_eq!(entry.sources[0].kind, MemorySourceKind::Run);
            assert_eq!(entry.sources[0].r#ref, "run_p");
            let origin = orrery_js::json::to_value(&entry.origin);
            assert_eq!(
                origin,
                json!({ "kind": "agent", "actor": "claude-code", "runId": "run_p" })
            );
            assert!(
                memory
                    .list(&owner())
                    .await
                    .unwrap()
                    .iter()
                    .any(|listed| listed.id == entry.id)
            );
            // `client` reads shared entries only: the proposal, its text and its run are not among them.
            let seen = told_as_text(&memory.list(&client()).await.unwrap());
            for hidden in [&*entry.id, "warm cache", "run_p"] {
                assert!(!seen.contains(hidden));
            }
            assert_eq!(reason(memory.get(&client(), &entry.id).await), "not-found");
            // Nor does any brief or search tell it while it waits for a person.
            let limits = MemoryBriefLimits {
                allow_private: true,
                ..MemoryBriefLimits::default()
            };
            assert_eq!(memory.brief_for_run("run_p", &place(), limits).await.unwrap(), None);
            let query = MemorySearchQuery {
                query: "cache".into(),
                allow_private: true,
                ..MemorySearchQuery::default()
            };
            assert_eq!(
                memory.search_for_run("run_p", &place(), &query).await.unwrap().entries,
                []
            );
        });
    }

    #[test]
    fn is_refused_for_a_run_that_works_for_nobody() {
        local(async {
            let stores = memory_stores(None);
            let memory = service(&stores);
            let bot = RunSays {
                actor: Some("adapter-bot"),
                ..RunSays::default()
            };
            run(&stores, "run_bot", bot).await;
            for id in ["run_bot", "run_none"] {
                let refused = memory.propose_from_run(id, "x", &place(), proposal(), none()).await;
                assert_eq!(reason(refused), "not-a-person");
            }
            let state = journal(&stores).state(WORKSPACE).await.unwrap();
            assert_eq!(memory_entries(&state), []);
        });
    }

    #[test]
    fn writes_nothing_when_its_guard_refuses_under_the_lock_even_after_a_delay_in_line() {
        local(async {
            let stores = memory_stores(None);
            // A slow journal: each append waits in line before it starts.
            let slow = Journal::over(journal(&stores));
            *slow.before_append.borrow_mut() = Some(Rc::new(|_| {
                Box::pin(async {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    Ok(())
                })
            }));
            let memory = MemoryService::new(slow.clone(), options(&stores)).unwrap();
            owners_run(&stores, "run_g").await;
            let call = AbortController::new();
            let signal = call.signal();
            let guard: WriteGuard = Rc::new(move || match signal.aborted() {
                true => Err(OrreryError::plain("the call ended before it was written")),
                false => Ok(()),
            });
            let append = MemoryAppendOptions {
                secrets: Vec::new(),
                guard: Some(guard),
            };
            let place = place();
            let pending = memory.propose_from_run("run_g", "x", &place, proposal(), append);
            // The turn ends while the append waits.
            let ends = async {
                tokio::time::sleep(Duration::from_millis(10)).await;
                call.abort_default();
            };
            let (refused, ()) = tokio::join!(pending, ends);
            assert_eq!(message(refused), "the call ended before it was written");
            assert_eq!(memory_entries(&slow.state(WORKSPACE).await.unwrap()), []);
        });
    }
}

mod where_an_entry_is_kept {
    use pretty_assertions::assert_eq;

    use super::*;

    #[cfg(unix)]
    async fn open(dir: &str) -> orrery_base::Result<UserMemoryHome> {
        open_user_memory_home(dir, OWNER, UserMemoryHomeOptions::default()).await
    }

    #[cfg(unix)]
    #[test]
    fn a_users_entry_placed_everywhere_goes_to_their_home_everything_else_to_the_workspace() {
        local(async {
            let temp = TempDir::new().unwrap();
            let dir = temp.path().join("home").to_str().unwrap().to_owned();
            let stores = memory_stores(None);
            let opened = Rc::new(std::cell::Cell::new(0));
            let (count, home_dir) = (opened.clone(), dir.clone());
            let options = MemoryServiceOptions {
                home: Some(Rc::new(move || {
                    count.set(count.get() + 1);
                    let dir = home_dir.clone();
                    Box::pin(async move { open(&dir).await })
                })),
                ..options(&stores)
            };
            let memory = MemoryService::new(journal(&stores), options).unwrap();
            owners_run(&stores, "run_owner").await;
            let bot = RunSays {
                actor: Some("adapter-bot"),
                ..RunSays::default()
            };
            run(&stores, "run_bot", bot).await;
            let anywhere = || MemoryPlace::from(MemoryPlaceEverywhere {});
            let terse = MemoryWrite {
                place: anywhere(),
                ..own("terse replies")
            };
            let everywhere = memory.add(&owner(), terse, none()).await.unwrap();
            let project = memory.add(&owner(), own("this repo uses pnpm"), none()).await.unwrap();
            let shared = placed("shared everywhere", anywhere());
            let shared = memory.add(&owner(), shared, none()).await.unwrap();
            assert_eq!(opened.get(), 1);
            let home = open(&dir).await.unwrap();
            let kept: Vec<_> = home.state().await.unwrap().entries.keys().cloned().collect();
            assert_eq!(kept, std::slice::from_ref(&everywhere.id));
            let state = journal(&stores).state(WORKSPACE).await.unwrap();
            let mut here: Vec<_> = state.entries.keys().cloned().collect();
            here.sort();
            let mut expected = [project.id.clone(), shared.id.clone()];
            expected.sort();
            assert_eq!(here, expected);
            let told = memory.for_run("run_owner", &place()).await.unwrap();
            assert!(ids(&told.entries).contains(&everywhere.id.as_str()));
            let told = memory.for_run("run_bot", &place()).await.unwrap();
            assert_eq!(ids(&told.entries), [&shared.id]);
            memory
                .pin(&owner(), &everywhere.id, MemoryLevelOptions::default())
                .await
                .unwrap();
            assert_eq!(
                home.state().await.unwrap().entries[&everywhere.id].level,
                MemoryLevel::L3
            );
            // A replacement stays in the journal of the entry it replaces.
            let narrower = memory
                .supersede(&owner(), &everywhere.id, own("narrower"), none())
                .await;
            assert_eq!(reason(narrower), "other-journal");
            memory.forget(&owner(), &everywhere.id).await.unwrap();
            let stored = orrery_js::json::stringify(&home.read().await.unwrap());
            assert!(!stored.contains("terse replies"));
        });
    }

    #[test]
    fn without_a_home_a_users_entry_placed_everywhere_is_refused() {
        local(async {
            let memory = service(&memory_stores(None));
            let everywhere = MemoryWrite {
                place: MemoryPlaceEverywhere {}.into(),
                ..own("x")
            };
            assert_eq!(reason(memory.add(&owner(), everywhere, none()).await), "no-home");
        });
    }
}

mod one_writer_and_only_with_the_flag_on {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn refuses_a_second_writer_on_the_same_journal_until_the_first_is_closed() {
        local(async {
            let stores = memory_stores(None);
            let first = service(&stores);
            let second = MemoryService::new(journal(&stores), options(&stores)).map(|_| ());
            assert!(message(second).contains("already has a writer"));
            first.close();
            service(&stores);
            assert_eq!(reason(first.add(&owner(), note("after close"), none()).await), "closed");
        });
    }

    #[test]
    fn is_not_constructed_with_the_flag_off() {
        let stores = memory_stores(None);
        let create = || create_memory_service(stores.memory.clone(), options(&stores)).unwrap();
        {
            let _off = only_features(&[]);
            assert!(create().is_none());
        }
        let _on = only_features(&["project-memory"]);
        assert!(create().is_some());
        assert!(create_memory_service(None, options(&stores)).unwrap().is_none());
    }
}

mod brief_scope_1396 {
    use pretty_assertions::assert_eq;

    use super::*;

    const A: &str = "https://github.com/acme/a";
    const B: &str = "https://github.com/acme/b";

    fn scope(run: Option<&MemoryBriefConfig>, live: Option<&MemoryBriefConfig>) -> MemoryBriefScope {
        brief_scope(WORKSPACE, run, live, 1500)
    }

    fn of(remote: &str) -> MemoryBriefConfig {
        MemoryBriefConfig {
            repo: Some(remote.to_owned()),
            ..MemoryBriefConfig::default()
        }
    }

    #[test]
    fn is_never_wider_than_what_the_run_was_admitted_with_nor_than_the_live_settings() {
        let none = MemoryBriefConfig::default();
        let named = |run: Option<&MemoryBriefConfig>, live: Option<&MemoryBriefConfig>| {
            let place = scope(run, live).place;
            assert_eq!(place.workspace, WORKSPACE);
            place.repo
        };
        // Same repo both times: that repo.
        assert_eq!(named(Some(&of(A)), Some(&of(A))).as_deref(), Some("github.com/acme/a"));
        // The owner repointed the workspace after admission: neither repo.
        assert_eq!(named(Some(&of(A)), Some(&of(B))), None);
        // A repo added after admission is not the run's.
        assert_eq!(named(Some(&none), Some(&of(A))), None);
        // A run admitted under no generation gets no repo.
        assert_eq!(named(None, Some(&of(A))), None);
        // A repo the live settings dropped is gone.
        assert_eq!(named(Some(&of(A)), None), None);
    }

    #[test]
    fn allows_private_entries_only_when_both_allow_them_and_takes_the_smaller_budget() {
        let private = |allowed| MemoryBriefConfig {
            private_entries: allowed,
            ..MemoryBriefConfig::default()
        };
        let allowed = |run: Option<&MemoryBriefConfig>, live| scope(run, Some(&private(live))).allow_private;
        assert!(allowed(Some(&private(Some(true))), Some(true)));
        // A private opt-in after admission does not reach the run.
        assert!(!allowed(Some(&private(None)), Some(true)));
        assert!(!allowed(Some(&private(Some(true))), Some(false)));
        assert!(!allowed(None, Some(true)));
        let budget = |tokens| MemoryBriefConfig {
            brief_tokens: Some(tokens),
            ..MemoryBriefConfig::default()
        };
        assert_eq!(scope(Some(&budget(800)), Some(&budget(4000))).budget_tokens, 800);
        assert_eq!(scope(Some(&budget(4000)), Some(&budget(600))).budget_tokens, 600);
        assert_eq!(scope(None, None).budget_tokens, 1500);
    }

    #[test]
    fn allows_memory_search_and_apart_from_it_marks_only_when_both_opt_in() {
        let search = |on| MemoryBriefConfig {
            search: on,
            ..MemoryBriefConfig::default()
        };
        let marks = |on| MemoryBriefConfig {
            marks: on,
            ..MemoryBriefConfig::default()
        };
        assert!(scope(Some(&search(Some(true))), Some(&search(Some(true)))).search);
        assert!(!scope(Some(&search(None)), Some(&search(Some(true)))).search);
        assert!(!scope(Some(&search(Some(true))), Some(&search(Some(false)))).search);
        assert!(!scope(Some(&search(Some(true))), None).search);
        assert!(!scope(None, Some(&search(Some(true)))).search);
        let both = scope(Some(&marks(Some(true))), Some(&marks(Some(true))));
        assert!(both.marks && !both.search);
        assert!(!scope(Some(&marks(None)), Some(&marks(Some(true)))).marks);
        assert!(!scope(Some(&marks(Some(true))), Some(&marks(Some(false)))).marks);
        assert!(!scope(None, Some(&marks(Some(true)))).marks);
    }
}

mod consolidation_1402 {
    use pretty_assertions::assert_eq;

    use super::*;

    /// A request whose program run (by the owner) spawned an item run where the owner corrected the
    /// agent twice.
    async fn corrected(stores: &Stores, actor: &'static str) -> Vec<String> {
        let by = RunSays {
            actor: Some(actor),
            ..RunSays::default()
        };
        run(stores, "run_req", by).await;
        let item = RunSays {
            parent: Some("run_req"),
            ..RunSays::default()
        };
        run(stores, "run_item", item).await;
        let at = "2026-12-02T00:00:00.000Z";
        let request = json!({
            "id": "req_c", "title": "Add CI", "body": "Add a CI workflow.", "programRunId": "run_req",
            "createdAt": at, "updatedAt": at,
        });
        stores.requests.put(Request::parse(&request).unwrap()).await.unwrap();
        let spawned = json!({ "stepRunId": "s0", "childRunId": "run_item" });
        append(
            stores,
            json!({ "type": "child.spawned", "runId": "run_req", "payload": spawned }),
        )
        .await;
        let mut answers = Vec::new();
        for (i, note) in ["Use pnpm, not npm.", "Again: pnpm, not npm."].into_iter().enumerate() {
            let asked = json!({
                "stepRunId": format!("s{i}"), "requestId": format!("hr{i}"), "kind": "decision",
                "question": "Approve the plan?", "context": {},
                "options": [{ "id": "approve", "label": "Approve" }, { "id": "reject", "label": "Reject" }],
            });
            append(
                stores,
                json!({ "type": "human.requested", "runId": "run_item", "payload": asked }),
            )
            .await;
            let answered = json!({
                "stepRunId": format!("s{i}"), "requestId": format!("hr{i}"), "answer": "reject", "note": note,
                "actor": { "principalId": OWNER },
            });
            let answered = json!({ "type": "human.answered", "runId": "run_item", "payload": answered });
            answers.push(append(stores, answered).await);
        }
        answers
    }

    fn by(key: &str) -> ConsolidateOptions {
        ConsolidateOptions {
            agent_id: "claude-code".into(),
            consolidation_run_id: "run_consolidate".into(),
            key: key.to_owned(),
            append: none(),
        }
    }

    fn stopped(because: &'static str, key: &str) -> ConsolidateOptions {
        let mut options = by(key);
        options.append.guard = Some(Rc::new(move || Err(OrreryError::plain(because))));
        options
    }

    /// The record, the reader and the check of `candidates`, as a consolidation would make them.
    async fn checked(memory: &MemoryService, stores: &Stores, candidates: &Value) -> (ConsolidationCheck, String) {
        let reader = memory.consolidation_reader("run_req", &place()).await.unwrap().unwrap();
        let record = request_evidence(stores, "req_c", None, Some(&reader.person))
            .await
            .unwrap()
            .unwrap();
        let writable: &dyn Fn(&MemoryEntry) -> bool = &ConsolidationReader::writable;
        let check = check_consolidation(candidates, &record.evidence.items, &reader.entries, Some(writable));
        (check, record.evidence.key)
    }

    #[test]
    fn proposes_a_note_citing_both_of_a_persons_corrections_private_to_them_until_admitted() {
        local(async {
            let stores = memory_stores(None);
            let memory = service(&stores);
            let answers = corrected(&stores, OWNER).await;
            let record = request_evidence(&stores, "req_c", None, None).await.unwrap().unwrap();
            assert_eq!(record.run_ids, ["run_req", "run_item"]);
            let cite = |id| json!({ "event": id, "kind": "human.answered", "quote": "pnpm, not npm" });
            let candidates = json!([{
                "action": "add", "kind": "convention", "text": "Use pnpm, not npm.", "topic": "package-manager",
                "citations": [cite(&answers[0]), cite(&answers[1])],
            }]);
            let (check, key) = checked(&memory, &stores, &candidates).await;
            let written = memory.consolidate("run_req", &place(), check, by(&key)).await.unwrap();
            assert_eq!(
                (written.confirmed.len(), written.refused.len(), written.replayed),
                (0, 0, false)
            );
            let entries = memory_entries(&journal(&stores).state(WORKSPACE).await.unwrap());
            let proposal = orrery_js::json::to_value(&*entries[0]);
            let source = |id| json!({ "kind": "event", "ref": id, "quote": "pnpm, not npm" });
            let mut sources = proposal["sources"].clone();
            for source in sources.as_array_mut().unwrap() {
                source.as_object_mut().unwrap().shift_remove("at");
            }
            assert_eq!(sources, json!([source(&answers[0]), source(&answers[1])]));
            let expected = json!({
                "id": written.proposed[0], "status": "proposed", "trust": "inferred", "visibility": "private",
                "owner": { "kind": "user", "principal": OWNER },
                "place": { "kind": "project", "workspace": WORKSPACE }, "topic": "package-manager",
                "origin": { "kind": "agent", "actor": "claude-code", "runId": "run_consolidate" },
            });
            for (name, value) in expected.as_object().unwrap() {
                assert_eq!(&proposal[name], value, "{name}");
            }
            let seen = told_as_text(&memory.list(&client()).await.unwrap());
            assert!(!seen.contains("pnpm"));
        });
    }

    #[test]
    fn confirms_an_active_note_it_repeats_and_proposes_a_replacement_that_changes_nothing_yet() {
        local(async {
            let stores = memory_stores(None);
            let memory = service(&stores);
            let answers = corrected(&stores, OWNER).await;
            let npm = memory.add(&owner(), note("Use npm."), none()).await.unwrap();
            let same = memory
                .add(&owner(), note("Run lint before a push."), none())
                .await
                .unwrap();
            let citations = json!([{ "event": answers[0], "kind": "human.answered" }]);
            let candidates = json!([
                { "action": "supersede", "entry": npm.id, "kind": "convention", "text": "Use pnpm.",
                    "citations": citations },
                { "action": "add", "kind": "preference", "text": "run lint before a push", "citations": citations },
            ]);
            let (check, key) = checked(&memory, &stores, &candidates).await;
            let written = memory.consolidate("run_req", &place(), check, by(&key)).await.unwrap();
            assert_eq!(written.confirmed, std::slice::from_ref(&same.id));
            let state = journal(&stores).state(WORKSPACE).await.unwrap();
            let proposal = &state.entries[&written.proposed[0]];
            assert_eq!(
                (proposal.status, &proposal.replaces),
                (MemoryStatus::Proposed, &Some(npm.id.clone()))
            );
            assert_eq!(state.entries[&npm.id].status, MemoryStatus::Active);
            // An agent's confirmation records when, never makes a stated note anyone's confirmed one.
            assert_eq!(state.entries[&same.id].trust, MemoryTrust::Stated);
            assert!(state.entries[&same.id].last_confirmed.is_some());
        });
    }

    #[test]
    fn consolidates_nobodys_request_for_no_one() {
        local(async {
            let stores = memory_stores(None);
            let memory = service(&stores);
            let answers = corrected(&stores, "adapter-bot").await;
            assert_eq!(memory.consolidation_reader("run_req", &place()).await.unwrap(), None);
            let record = request_evidence(&stores, "req_c", None, None).await.unwrap().unwrap();
            let candidates = json!([{
                "action": "add", "kind": "convention", "text": "x",
                "citations": [{ "event": answers[0], "kind": "human.answered" }],
            }]);
            let check = check_consolidation(&candidates, &record.evidence.items, &[], None);
            let refused = memory
                .consolidate("run_req", &place(), check, by(&record.evidence.key))
                .await;
            assert_eq!(reason(refused), "not-a-person");
            assert_eq!(memory_entries(&journal(&stores).state(WORKSPACE).await.unwrap()), []);
        });
    }

    fn two(first: &str) -> Value {
        let citations = json!([{ "event": first, "kind": "human.answered" }]);
        json!([
            { "action": "add", "kind": "convention", "text": "Use pnpm.", "citations": citations },
            { "action": "add", "kind": "convention", "text": "Lint first.", "citations": citations },
        ])
    }

    #[test]
    fn writes_neither_a_proposal_nor_a_confirmation_when_it_is_stopped_before_the_write() {
        local(async {
            let stores = memory_stores(None);
            let journal = journal(&stores);
            let memory = service(&stores);
            let answers = corrected(&stores, OWNER).await;
            let same = memory.add(&owner(), note("Lint first."), none()).await.unwrap();
            let (check, key) = checked(&memory, &stores, &two(&answers[0])).await;
            let before = journal.read(WORKSPACE).await.unwrap();
            let options = stopped("the consolidation was cancelled", &key);
            let refused = memory.consolidate("run_req", &place(), check, options).await;
            assert!(message(refused).contains("cancelled"));
            assert_eq!(journal.read(WORKSPACE).await.unwrap(), before);
            assert_eq!(
                journal.state(WORKSPACE).await.unwrap().entries[&same.id].last_confirmed,
                None
            );
        });
    }

    fn replayed() -> ConsolidationWritten {
        ConsolidationWritten {
            replayed: true,
            ..ConsolidationWritten::default()
        }
    }

    #[test]
    fn changes_nothing_when_replayed_after_it_was_written_but_before_it_was_acknowledged() {
        local(async {
            let stores = memory_stores(None);
            let journal = journal(&stores);
            let memory = service(&stores);
            let answers = corrected(&stores, OWNER).await;
            memory.add(&owner(), note("Lint first."), none()).await.unwrap();
            let candidates = two(&answers[0]);
            let (check, key) = checked(&memory, &stores, &candidates).await;
            // Written, and then the process stops before anyone hears of it.
            let once = memory
                .consolidate("run_req", &place(), check.clone(), by(&key))
                .await
                .unwrap();
            assert!(!once.replayed);
            let written = journal.read(WORKSPACE).await.unwrap();
            // The retry checks the same record again: the proposal is now a note it repeats.
            let (_, again) = checked(&memory, &stores, &candidates).await;
            assert_eq!(again, key);
            let retried = memory
                .consolidate("run_req", &place(), check, by(&again))
                .await
                .unwrap();
            assert_eq!(retried, replayed());
            assert_eq!(journal.read(WORKSPACE).await.unwrap(), written);
        });
    }

    #[test]
    fn leaves_out_a_candidate_whose_note_changed_meanwhile_and_writes_the_rest() {
        local(async {
            let stores = memory_stores(None);
            let memory = service(&stores);
            let answers = corrected(&stores, OWNER).await;
            let old = memory.add(&owner(), note("Use npm."), none()).await.unwrap();
            let citations = json!([{ "event": answers[0], "kind": "human.answered" }]);
            let candidates = json!([
                { "action": "update", "entry": old.id, "kind": "convention", "text": "Use pnpm.",
                    "citations": citations },
                { "action": "add", "kind": "convention", "text": "Lint first.", "citations": citations },
            ]);
            let (check, key) = checked(&memory, &stores, &candidates).await;
            // The note it would replace is replaced meanwhile.
            memory
                .supersede(&owner(), &old.id, note("Use yarn."), none())
                .await
                .unwrap();
            let written = memory.consolidate("run_req", &place(), check, by(&key)).await.unwrap();
            let reason = format!("entry {} is superseded", old.id);
            assert_eq!(written.refused, [RefusedCandidate { index: 0, reason }]);
            assert_eq!(written.proposed.len(), 1);
        });
    }

    /// A daemon's stores over a directory, as a restart opens them again.
    mod on_disk_across_a_restart {
        use pretty_assertions::assert_eq;

        use super::*;

        struct Disk {
            dir: TempDir,
            check: ConsolidationCheck,
            key: String,
            lint: String,
        }

        impl Disk {
            fn reopen(dir: &TempDir) -> (Stores, MemoryService) {
                let stores = file_stores(dir.path().to_str().unwrap(), None, None).unwrap();
                let memory = service(&stores);
                (stores, memory)
            }
            async fn prepared() -> Disk {
                let dir = TempDir::new().unwrap();
                let (stores, memory) = Disk::reopen(&dir);
                let answers = corrected(&stores, OWNER).await;
                let lint = memory.add(&owner(), note("Lint first."), none()).await.unwrap().id;
                let (check, key) = checked(&memory, &stores, &two(&answers[0])).await;
                memory.close();
                Disk { dir, check, key, lint }
            }
            fn journal(&self) -> std::path::PathBuf {
                self.dir.path().join("memory").join(format!("{WORKSPACE}.jsonl"))
            }
            fn text(&self) -> String {
                std::fs::read_to_string(self.journal()).unwrap()
            }
        }

        #[test]
        fn leaves_neither_the_proposal_nor_the_confirmation_when_stopped_before_the_commit() {
            local(async {
                let disk = Disk::prepared().await;
                let before = disk.text();
                let (_, memory) = Disk::reopen(&disk.dir);
                let options = stopped("the daemon is stopping", &disk.key);
                let refused = memory
                    .consolidate("run_req", &place(), disk.check.clone(), options)
                    .await;
                assert!(message(refused).contains("stopping"));
                memory.close();
                let (stores, _) = Disk::reopen(&disk.dir);
                assert_eq!(disk.text(), before);
                let state = journal(&stores).state(WORKSPACE).await.unwrap();
                assert!(state.consolidated.is_empty());
                let texts: Vec<_> = memory_entries(&state).iter().map(|entry| entry.text.clone()).collect();
                assert_eq!(texts, ["Lint first."]);
                assert_eq!(state.entries[&disk.lint].last_confirmed, None);
            });
        }

        async fn replays_a_committed_consolidation(torn: bool) {
            let disk = Disk::prepared().await;
            let (_, memory) = Disk::reopen(&disk.dir);
            let done = memory
                .consolidate("run_req", &place(), disk.check.clone(), by(&disk.key))
                .await
                .unwrap();
            assert!(!done.replayed);
            memory.close();
            let committed = disk.text();
            // The process stops after the commit and before anyone hears of it (perhaps mid-newline).
            if torn {
                std::fs::write(disk.journal(), &committed[..committed.len() - 1]).unwrap();
            }
            let (stores, memory) = Disk::reopen(&disk.dir);
            let again = memory
                .consolidate("run_req", &place(), disk.check.clone(), by(&disk.key))
                .await
                .unwrap();
            assert_eq!(again, replayed());
            assert_eq!(disk.text(), committed);
            let state = journal(&stores).state(WORKSPACE).await.unwrap();
            let proposal = &state.entries[&done.proposed[0]];
            assert_eq!(
                (proposal.text.as_str(), proposal.status),
                ("Use pnpm.", MemoryStatus::Proposed)
            );
            let confirmed = state.entries[&disk.lint].last_confirmed.as_ref();
            assert_eq!(confirmed, state.consolidated.get(&disk.key));
            assert!(confirmed.is_some());
        }

        #[test]
        fn replays_a_committed_consolidation_whose_acknowledgment_was_lost_with_its_line_whole() {
            local(replays_a_committed_consolidation(false));
        }

        #[test]
        fn replays_a_committed_consolidation_whose_acknowledgment_was_lost_with_its_lines_newline_lost() {
            local(replays_a_committed_consolidation(true));
        }
    }
}
