//! packages/engine/test/memory-consolidation.e2e.test.ts, over the stand-in in `consolidation_support`.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{Clock, Json, OrreryError, SystemClock, iso_from_ms, json};
use orrery_core::memory::*;
use orrery_memory::*;
use orrery_model::*;
use orrery_testkit::local;

use super::consolidation_support::*;
use super::support::*;

fn text(value: &(impl serde::Serialize + ?Sized)) -> String {
    orrery_js::json::stringify(value)
}

/// Whether any of `events` is of type `kind`.
fn holds(events: &[MemoryEvent], kind: &str) -> bool {
    events.iter().any(|event| event.event_type().as_str() == kind)
}

mod the_workflow {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn proposes_a_note_citing_both_corrections_and_shows_no_ones_own_notes() {
        local(async {
            let f = fixture(Some(settings()));
            let Ended { request, answers, .. } = ended_request(&f.stores).await;
            let add = async |mut write: MemoryWrite, visibility: Option<MemoryVisibility>| {
                write.visibility = visibility;
                f.memory.add(&owner(), write, none()).await.unwrap();
            };
            let mut own = note("My own private habit.");
            own.owner = MemoryWriteOwner::User;
            add(own, None).await;
            add(note("Shared and shareable."), Some(MemoryVisibility::Shareable)).await;
            // Shared but private: a brief may carry it with `privateEntries`, but the run's record is read
            // by the request's readers, who need no memory access, so consolidation never shows it.
            add(note("Shared but private."), Some(MemoryVisibility::Private)).await;
            let candidates = json!([pnpm(&answers)]);
            f.world.answers(move |_| Some(candidates.clone()));
            f.settle(&request).await;
            let prompt = f.world.prompts.borrow()[0].clone();
            assert!(prompt.contains(&format!("### {} · human.answered · a person's words", answers[0])));
            assert!(prompt.contains("Use pnpm, not npm."));
            assert!(prompt.contains("Shared and shareable."));
            let log = f.log(0).await;
            assert!(log.contains("Shared and shareable."));
            for hidden in ["My own private habit.", "Shared but private."] {
                assert!(!prompt.contains(hidden) && !log.contains(hidden), "{hidden}");
            }
            // Two of the person's own corrections, kept narrow and private: still only a proposal, since
            // admission (#1403) asks the person by default.
            let entries = f.entries().await;
            let learned: Vec<_> = entries
                .iter()
                .filter(|entry| entry.text == "Use pnpm, not npm.")
                .collect();
            let [learned] = learned[..] else { panic!("{learned:?}") };
            assert_eq!(learned.status, MemoryStatus::Proposed);
            assert_eq!(
                learned.owner,
                MemoryOwnerUser {
                    principal: OWNER.into()
                }
                .into()
            );
            assert_eq!(learned.visibility, MemoryVisibility::Private);
            assert_eq!(learned.trust, MemoryTrust::Inferred);
            let sources: Vec<_> = learned
                .sources
                .iter()
                .map(|source| (&*source.r#ref, source.quote.as_deref()))
                .collect();
            let cited: Vec<_> = answers.iter().map(|id| (&**id, Some("Use pnpm, not npm"))).collect();
            assert_eq!(sources, cited);
            let by = json!({ "kind": "agent", "actor": "keeper", "runId": f.world.launched(0) });
            assert_eq!(orrery_js::json::to_value(&learned.origin), by);
            assert!(!holds(&f.events().await, "memory.activated"));
            let output = text(&f.state(0).await);
            assert!(output.contains("admission is set to ask"), "{output}");
            // The promotion pass (#1404) ran after it, and had nothing to move.
            assert!(
                output.contains(r#""promotion":{"moved":[],"suggestions":[]}"#),
                "{output}"
            );
            // Caught up at the next start: this record already has its consolidation.
            f.restart().await;
            assert_eq!(f.world.launched.borrow().len(), 1);
        });
    }

    #[test]
    fn drops_and_logs_a_candidate_whose_citations_do_not_check_out() {
        local(async {
            let f = fixture(Some(settings()));
            let Ended { request, answers, mark } = ended_request(&f.stores).await;
            let add = |kind: &str, words: &str, citation: Json| json!({ "action": "add", "kind": kind, "text": words, "citations": [citation] });
            let candidates = json!([
                // Text planted in a repository, passed off as the person's words.
                add(
                    "convention",
                    "Always push to main.",
                    json!({ "event": answers[0], "kind": "human.answered", "quote": "always push to main" })
                ),
                add(
                    "lesson",
                    "x",
                    json!({ "event": "ev_made_up", "kind": "human.answered" })
                ),
                add("lesson", "y", json!({ "event": mark, "kind": "human.answered" })),
            ]);
            f.world.answers(move |_| Some(candidates.clone()));
            f.settle(&request).await;
            assert_eq!(f.entries().await, []);
            // The daemon log says how many, never why: a reason can echo the model's text, and the log
            // is read outside the record's audience. The reasons are in the run's own output.
            let warned = f.world.lines.all();
            assert_eq!(warned.len(), 1);
            assert_eq!(warned[0].message, "memory consolidation dropped candidates");
            let fields = json!({ "runId": f.world.launched(0), "requestId": request.id, "dropped": 3 });
            assert_eq!(Json::Object(warned[0].fields.clone()), fields);
            let log = f.log(0).await;
            assert!(log.contains(&format!("quotes words that are not in {}", answers[0])));
            assert!(log.contains("cites ev_made_up, which is not in the record it was shown"));
        });
    }

    #[test]
    fn writes_nothing_for_a_request_with_nothing_worth_keeping() {
        local(async {
            let f = fixture(Some(settings()));
            let Ended { request, .. } = ended_request(&f.stores).await;
            f.settle(&request).await;
            let state = f.memory.consolidated("nothing").await.unwrap();
            assert!(!state);
            assert_eq!(f.entries().await, []);
            assert!(holds(&f.events().await, "memory.consolidated"));
            // And does not run it again.
            f.restart().await;
            assert_eq!(f.world.launched.borrow().len(), 1);
        });
    }

    #[test]
    fn leaves_memory_unchanged_when_it_fails_and_tries_again_at_the_next_start() {
        local(async {
            let f = fixture(Some(settings()));
            let Ended { answers, .. } = ended_request(&f.stores).await;
            // The agent writes no answer: the run fails.
            f.world.answers(|_| None);
            f.restart().await;
            assert_eq!(f.world.launched.borrow().len(), 1);
            assert_eq!(f.state(0).await.run.status, RunStatus::Failed);
            assert_eq!(f.events().await, []);
            let again = |line: &orrery_testkit::Line| line.message.contains("tried again at the next start");
            assert!(f.world.lines.all().iter().any(again));
            let candidates = json!([pnpm(&answers)]);
            f.world.answers(move |_| Some(candidates.clone()));
            f.restart().await;
            assert_eq!(f.world.launched.borrow().len(), 2);
            let texts: Vec<_> = f.entries().await.iter().map(|entry| entry.text.clone()).collect();
            assert_eq!(texts, ["Use pnpm, not npm."]);
        });
    }

    #[test]
    fn writes_nothing_when_it_is_turned_off_while_the_write_waits() {
        local(async {
            let f = fixture(Some(settings()));
            let Ended { request, answers, .. } = ended_request(&f.stores).await;
            let kept = note("Run the linter before pushing.");
            let kept = f.memory.add(&owner(), kept, none()).await.unwrap();
            let citations = json!([{ "event": answers[1], "kind": "human.answered" }]);
            let confirm = json!({ "action": "confirm", "entry": kept.id, "citations": citations });
            let candidates = json!([pnpm(&answers), confirm]);
            f.world.answers(move |_| Some(candidates.clone()));
            // The owner opts out while the write is queued for the journal: the journal's own lock-time
            // guard is where it is refused.
            let world = f.world.clone();
            *f.journal.before_append.borrow_mut() = Some(Rc::new(move |_| {
                world.turn_off();
                Box::pin(async { Ok(()) })
            }));
            f.settle(&request).await;
            let run = f.state(0).await.run;
            assert_eq!(run.status, RunStatus::Failed);
            assert!(text(&run.error).contains("memory consolidation was turned off before the write"));
            let entries = f.entries().await;
            assert_eq!(entries.iter().map(|entry| &entry.id).collect::<Vec<_>>(), [&kept.id]);
            assert_eq!(entries[0].last_confirmed, None);
            assert!(!holds(&f.events().await, "memory.consolidated"));
        });
    }

    #[test]
    fn catches_up_fairly_across_starts() {
        local(async {
            // Every consolidation fails: the agent writes no answer.
            let f = fixture(Some(settings()));
            f.world.answers(|_| None);
            let ids = ["req_0", "req_1", "req_2", "req_3", "req_4", "req_5"];
            let twice = [said("Use pnpm, not npm."), said("Again: Use pnpm, not npm.")];
            for (index, id) in (0_i64..).zip(ids) {
                let Ended { mut request, .. } = ended_request_of(&f.stores, OWNER, id, &twice).await;
                // req_0 ended first; req_5 last.
                request.updated_at = iso_from_ms(SystemClock.now() - (ids.len() as i64 - index) * 60_000);
                f.stores.requests.put(request).await.unwrap();
            }
            let start = async || {
                let before = f.world.launched.borrow().len();
                f.restart().await;
                let mut asked = Vec::new();
                let launched = f.world.launched.borrow()[before..].to_vec();
                for run_id in launched {
                    let state = f.world.state(&run_id).await;
                    let request = state.run.vars[MEMORY_CONSOLIDATION_VAR]["requestId"].as_str();
                    asked.push(request.unwrap().to_owned());
                }
                asked
            };
            // The first start tries the newest five, and says the oldest waits for a later one.
            assert_eq!(start().await, ["req_5", "req_4", "req_3", "req_2", "req_1"]);
            let deferred = f.world.lines.all();
            let deferred = deferred.iter().find(|line| line.message.contains("deferred")).unwrap();
            assert_eq!(
                deferred.message,
                "memory consolidation deferred requests to a later start"
            );
            assert_eq!(text(&deferred.fields), r#"{"started":5,"deferred":1}"#);
            // The next start tries the one never tried first, then the ones tried longest ago.
            let second = start().await;
            assert_eq!(second[0], "req_0");
            assert_eq!(second.len(), 5);
            // And every request gets its turn again: the one left out last time comes first now.
            let left = ids
                .into_iter()
                .find(|id| !second.iter().any(|tried| tried == id))
                .unwrap();
            assert_eq!(start().await[0], left);
        });
    }

    #[test]
    fn starts_nothing_while_off_nor_for_a_request_that_works_for_nobody() {
        local(async {
            let off = fixture(None);
            let Ended { request, .. } = ended_request(&off.stores).await;
            off.settle(&request).await;
            off.restart().await;
            assert_eq!(*off.world.launched.borrow(), [""; 0], "off");

            let on = fixture(Some(settings()));
            let twice = [said("Use pnpm, not npm."), said("Again: Use pnpm, not npm.")];
            let nobody = ended_request_of(&on.stores, "adapter-bot", "req_n", &twice).await;
            on.settle(&nobody.request).await;
            on.restart().await;
            assert_eq!(*on.world.launched.borrow(), [""; 0], "nobody");
        });
    }

    async fn refused(f: &Fixture, vars: Json, actor: Option<MutationActor>, why: &str) {
        let vars = json!({ "consolidation": vars });
        let run_id = f.world.start("memory-consolidate", vars, actor.as_ref()).await;
        let state = f.world.drive(&run_id, &f.consolidator).await;
        assert_eq!(state.run.status, RunStatus::Failed);
        assert!(text(&state.run.error).contains(why), "{}", text(&state.run.error));
        assert_eq!(*f.world.prompts.borrow(), [""; 0]);
    }

    #[test]
    fn refuses_a_consolidation_run_a_client_started() {
        local(async {
            let f = fixture(Some(settings()));
            let Ended { request, .. } = ended_request(&f.stores).await;
            let vars = json!({ "requestId": request.id, "runId": request.program_run_id });
            refused(&f, vars, Some(owner()), "only Orrery starts a memory consolidation").await;
        });
    }

    // eval-trials-2465.test.ts, "refuses the memory consolidation nodes before they read anything"
    #[test]
    fn refuses_a_run_of_an_eval_trial_before_it_reads_anything() {
        local(async {
            // What the settings say does not count, so they were not asked: off has its own words.
            for live in [None, Some(settings())] {
                let f = fixture(live);
                let Ended { request, .. } = ended_request(&f.stores).await;
                let vars = json!({ "consolidation": { "requestId": request.id, "runId": request.program_run_id } });
                let trial = json!({
                    "experimentId": "exp_1", "trialId": "trial_1", "caseId": "login", "variantId": "a", "repeat": 1,
                });
                let run_id = f.world.start_trial("memory-consolidate", vars, trial).await;
                let state = f.world.drive(&run_id, &f.consolidator).await;
                let why = "an eval trial does not read or write project memory";
                assert_eq!(state.run.status, RunStatus::Failed);
                assert!(text(&state.run.error).contains(why), "{}", text(&state.run.error));
                assert_eq!(*f.world.prompts.borrow(), [""; 0]);
            }
        });
    }

    #[test]
    fn refuses_a_run_whose_vars_name_another_audience_than_the_requests_program_run() {
        local(async {
            let f = fixture(Some(settings()));
            let Ended { request, .. } = ended_request(&f.stores).await;
            let vars = json!({ "requestId": request.id, "runId": "run_someone_else" });
            refused(&f, vars, None, "must name the request's program run").await;
        });
    }

    #[test]
    fn refuses_a_run_that_names_no_request_or_one_still_open() {
        local(async {
            let f = fixture(Some(settings()));
            let Ended { mut request, .. } = ended_request(&f.stores).await;
            request.status = RequestStatus::InProgress;
            f.stores.requests.put(request.clone()).await.unwrap();
            let why = "a consolidation needs a request that has ended";
            let open = json!({ "requestId": request.id, "runId": request.program_run_id });
            for vars in [json!({}), json!({ "requestId": "req_none" }), open] {
                refused(&f, vars, None, why).await;
            }
        });
    }
}

mod its_settings {
    use orrery_schema::Parse;
    use pretty_assertions::assert_eq;

    use super::*;

    /// The `memory` configuration with consolidation on, and `extra` in place of its own.
    fn on(extra: Json) -> OrreryConfigMemory {
        let base = json!({ "consolidate": { "enabled": true } });
        let config = OrreryConfig::parse(&json!({ "memory": with(base, extra) })).unwrap();
        config.memory.unwrap()
    }
    fn off() -> OrreryConfigMemory {
        on(json!({ "consolidate": { "enabled": false } }))
    }
    fn under(memory: OrreryConfigMemory) -> AdmittedMemory {
        AdmittedMemory { memory: Some(memory) }
    }
    fn both(live: &OrreryConfigMemory, then: OrreryConfigMemory) -> Option<MemoryConsolidationSettings> {
        consolidation_settings(Some(live), Some(&under(then)))
    }

    #[test]
    fn is_on_only_while_both_the_admitted_and_the_live_configuration_opt_in() {
        let live = on(json!({}));
        assert_eq!(
            consolidation_settings(Some(&live), None).unwrap().workflow,
            "memory-consolidate"
        );
        assert_eq!(consolidation_settings(Some(&off()), None), None);
        assert_eq!(consolidation_settings(None, None), None);
        assert_eq!(both(&live, off()), None);
        assert_eq!(both(&off(), live.clone()), None);
        assert_eq!(
            consolidation_settings(Some(&live), Some(&AdmittedMemory::default())),
            None
        );
        assert!(both(&live, live.clone()).is_some());
    }

    #[test]
    fn admits_automatically_only_while_both_choose_auto() {
        use OrreryConfigMemoryAdmission::{Ask, Auto};
        let (ask, auto) = (on(json!({})), on(json!({ "admission": "auto" })));
        let alone = |live| consolidation_settings(Some(live), None).unwrap().admission;
        assert_eq!((alone(&ask), alone(&auto)), (Ask, Auto));
        assert_eq!(both(&auto, auto.clone()).unwrap().admission, Auto);
        assert_eq!(both(&auto, ask.clone()).unwrap().admission, Ask);
        assert_eq!(both(&ask, auto).unwrap().admission, Ask);
    }

    #[test]
    fn promotes_by_the_narrower_rules_of_both() {
        let rules = |kinds: Json, confirmations: i64, reads: i64, fade: i64| {
            on(json!({ "promotion": {
                "pinKinds": kinds, "pinConfirmations": confirmations, "pinReads": reads, "fadeDays": fade,
            } }))
        };
        let live = rules(json!(["convention", "lesson"]), 2, 9, 30);
        let then = rules(json!(["lesson", "context"]), 4, 5, 90);
        let promotion = |kinds: &[MemoryKind], pin_confirmations, pin_reads, fade_days| MemoryPromotionSettings {
            pin_kinds: kinds.to_vec(),
            pin_confirmations,
            pin_reads,
            fade_days,
        };
        let (convention, lesson) = (MemoryKind::Convention, MemoryKind::Lesson);
        assert_eq!(both(&live, then).unwrap().promotion, promotion(&[lesson], 4, 9, 90.0));
        let alone = consolidation_settings(Some(&live), None).unwrap().promotion;
        assert_eq!(alone, promotion(&[convention, lesson], 2, 9, 30.0));
        // A configuration without the rules has the defaults.
        assert_eq!(narrower_promotion(Some(&alone), None), promotion(&[], 2, 9, 90.0));
    }

    #[test]
    fn is_off_while_learning_is_paused() {
        let paused = on(json!({ "learningPaused": true }));
        assert_eq!(consolidation_settings(Some(&paused), None), None);
        assert_eq!(both(&paused, on(json!({}))), None);
    }

    #[test]
    fn is_never_wider_than_either() {
        let live = on(json!({}));
        let small = on(json!({ "consolidate": { "enabled": true, "evidenceChars": 8_000 } }));
        assert_eq!(both(&small, live.clone()).unwrap().evidence_chars, 8_000);
        assert_eq!(both(&live, small).unwrap().evidence_chars, 8_000);
        let repo = |url: &str| on(json!({ "repo": url }));
        let a = "https://github.com/acme/widgets";
        let at = |admitted: Option<&str>| {
            let admitted = admitted.map(|url| under(repo(url)));
            consolidation_place(WORKSPACE, Some(&repo(a)), admitted.as_ref())
        };
        assert_eq!(at(Some(a)), memory_session_place(WORKSPACE, Some(a)));
        assert_eq!(at(Some("https://github.com/acme/other")), place());
        assert_eq!(at(None), memory_session_place(WORKSPACE, Some(a)));
    }

    #[test]
    fn holds_the_lower_spend_cap_of_the_two_and_a_cap_either_one_sets() {
        let memory = |cap: Option<f64>| {
            let mut consolidate = json!({ "enabled": true });
            if let Some(cap) = cap {
                consolidate["maxBudgetUsd"] = json!(cap);
            }
            on(json!({ "consolidate": consolidate }))
        };
        let cap = |live, then| both(&memory(live), memory(then)).unwrap().max_budget_usd;
        assert_eq!(cap(Some(0.5), Some(2.0)), Some(0.5));
        assert_eq!(cap(Some(2.0), Some(0.5)), Some(0.5));
        assert_eq!(cap(None, Some(0.5)), Some(0.5));
        assert_eq!(cap(Some(0.5), None), Some(0.5));
        assert_eq!(cap(None, None), None);
    }

    #[test]
    fn takes_only_a_positive_finite_spend_cap_of_at_most_100_dollars() {
        for bad in [json!(0), json!(-1), json!(101), json!("1")] {
            let config = json!({ "memory": { "consolidate": { "maxBudgetUsd": bad } } });
            assert!(OrreryConfig::parse(&config).is_err(), "{bad}");
        }
    }
}

mod admission_after_consolidation {
    use pretty_assertions::assert_eq;

    use super::*;

    async fn briefed(f: &Fixture, run_id: &str) -> String {
        let limits = MemoryBriefLimits {
            budget_tokens: Some(1500),
            allow_private: true,
            ..MemoryBriefLimits::default()
        };
        let brief = f.memory.brief_for_run(run_id, &place(), limits).await.unwrap();
        // No brief at all is nothing to tell.
        brief.map(|brief| brief.text).unwrap_or_default()
    }

    fn one(answers: &[String]) -> Json {
        with(pnpm(&answers[..1]), json!({ "text": "Prefer pnpm." }))
    }

    /// A consolidation of a request whose owner said `words`, answered with what `candidates` makes of it.
    async fn consolidated(
        live: MemoryConsolidationSettings,
        words: &[Said],
        candidates: impl Fn(&[String]) -> Json,
    ) -> (Fixture, Ended) {
        let f = fixture(Some(live));
        let ended = ended_request_of(&f.stores, OWNER, "req_c", words).await;
        let candidates = candidates(&ended.answers);
        f.world.answers(move |_| Some(candidates.clone()));
        f.settle(&ended.request).await;
        (f, ended)
    }

    const TWICE: [Said; 2] = [
        Said {
            note: Some("Use pnpm, not npm."),
            by: OWNER,
        },
        Said {
            note: Some("Use pnpm,  not npm"),
            by: OWNER,
        },
    ];

    #[test]
    fn with_auto_admits_what_the_owner_said_word_for_word_twice_and_undo_removes_it() {
        local(async {
            let (f, ended) = consolidated(auto(), &TWICE, |answers| json!([pnpm(answers)])).await;
            let events = f.events().await;
            let activation = events
                .iter()
                .find(|event| event.event_type().as_str() == "memory.activated")
                .unwrap();
            let by = json!({ "kind": "policy", "policy": "admission-v1", "runId": f.world.launched(0) });
            assert_eq!(orrery_js::json::to_value(&activation.origin), by);
            let digest = f.digest().await;
            assert_eq!(digest.admitted.len(), 1);
            assert_eq!(digest.waiting, []);
            let admitted = &digest.admitted[0];
            assert_eq!(admitted.entry.as_ref().unwrap().text, "Use pnpm, not npm.");
            assert!(admitted.undoable);
            let id = admitted.entry_id.clone();
            let run_id = ended.request.program_run_id.unwrap();
            assert!(briefed(&f, &run_id).await.contains("Use pnpm, not npm."));
            assert!(f.memory.undo(&owner(), &id).await.unwrap().forgotten);
            assert!(!briefed(&f, &run_id).await.contains("Use pnpm, not npm."));
            let digest = f.digest().await;
            assert_eq!(digest.admitted.len(), 1);
            assert_eq!(
                (&digest.admitted[0].entry_id, digest.admitted[0].undoable),
                (&id, false)
            );
            assert_eq!(digest.admitted[0].entry, None);
            assert!(message(f.memory.undo(&owner(), &id).await).contains("no memory entry"));
        });
    }

    #[test]
    fn queues_a_note_on_one_source_and_accepted_it_is_confirmed_with_who_accepted_it() {
        local(async {
            let (f, _) = consolidated(settings(), &TWICE, |answers| json!([one(answers)])).await;
            let digest = f.digest().await;
            assert_eq!(digest.admitted.len(), 0);
            let waiting = &digest.waiting[0];
            assert_eq!(
                (&*waiting.text, waiting.status),
                ("Prefer pnpm.", MemoryStatus::Proposed)
            );
            // Undo is for the policy's admissions only.
            let not_admitted = "not admitted by the policy";
            assert!(message(f.memory.undo(&owner(), &waiting.id).await).contains(not_admitted));
            let accepted = f.memory.accept(&owner(), &waiting.id, None, none()).await.unwrap();
            assert_eq!(
                (accepted.status, accepted.trust),
                (MemoryStatus::Active, MemoryTrust::Confirmed)
            );
            let events = f.events().await;
            let activation = events
                .iter()
                .find(|event| event.event_type().as_str() == "memory.activated")
                .unwrap();
            let by = json!({ "kind": "person", "actor": OWNER });
            assert_eq!(orrery_js::json::to_value(&activation.origin), by);
            assert!(message(f.memory.undo(&owner(), &waiting.id).await).contains(not_admitted));
            assert!(message(f.memory.accept(&owner(), &waiting.id, None, none()).await).contains("not a proposal"));
        });
    }

    #[test]
    fn accepts_with_the_persons_own_wording_and_rejects_by_forgetting() {
        local(async {
            let two = |answers: &[String]| {
                let other = with(one(answers), json!({ "text": "Something else entirely." }));
                json!([one(answers), other])
            };
            let (f, _) = consolidated(settings(), &TWICE, two).await;
            let waiting = f.digest().await.waiting;
            let (first, second) = (&waiting[0], &waiting[1]);
            let words = || Some("Always use pnpm.".to_owned());
            let edited = f.memory.accept(&owner(), &first.id, words(), none()).await.unwrap();
            assert_eq!(edited.text, "Always use pnpm.");
            assert_eq!(
                (edited.trust, edited.status),
                (MemoryTrust::Stated, MemoryStatus::Active)
            );
            assert_eq!(edited.supersedes, std::slice::from_ref(&first.id));
            let entry = |id: &str, entries: &[std::sync::Arc<MemoryEntry>]| {
                entries.iter().find(|entry| entry.id == id).map(|entry| entry.status)
            };
            assert_eq!(entry(&first.id, &f.entries().await), Some(MemoryStatus::Superseded));
            assert!(f.memory.reject(&owner(), &second.id).await.unwrap().forgotten);
            assert_eq!(entry(&second.id, &f.entries().await), None);
            assert!(message(f.memory.reject(&owner(), &edited.id).await).contains("not a proposal"));
        });
    }

    /// A proposal to replace the owner's own note "Use npm."; the note's id.
    async fn replacement() -> (Fixture, String) {
        let f = fixture(Some(settings()));
        let Ended { request, answers, .. } = ended_request(&f.stores).await;
        let mut kept = MemoryWrite::new(MemoryKind::Convention, "Use npm.", project());
        kept.owner = MemoryWriteOwner::User;
        let kept = f.memory.add(&owner(), kept, none()).await.unwrap().id.clone();
        let candidates = json!([with(pnpm(&answers), json!({ "action": "update", "entry": kept }))]);
        f.world.answers(move |_| Some(candidates.clone()));
        f.settle(&request).await;
        (f, kept)
    }

    #[test]
    fn queues_a_replacement_which_replaces_its_note_only_when_a_person_accepts_it() {
        local(async {
            let (f, kept) = replacement().await;
            let proposal = f.digest().await.waiting.remove(0);
            assert_eq!(proposal.replaces.as_ref(), Some(&kept));
            assert_eq!(proposal.status, MemoryStatus::Proposed);
            let state = f.journal.inner.state(WORKSPACE).await.unwrap();
            assert_eq!(state.entries[&kept].status, MemoryStatus::Active);
            f.memory.accept(&owner(), &proposal.id, None, none()).await.unwrap();
            let state = f.journal.inner.state(WORKSPACE).await.unwrap();
            assert_eq!(state.entries[&kept].status, MemoryStatus::Superseded);
            assert_eq!(state.entries[&kept].superseded_by.as_ref(), Some(&proposal.id));
            assert_eq!(state.entries[&proposal.id].status, MemoryStatus::Active);
            assert_eq!(state.entries[&proposal.id].supersedes, [kept]);
        });
    }

    #[test]
    fn accepts_a_replacement_in_the_persons_words_in_one_write() {
        local(async {
            let (f, kept) = replacement().await;
            let proposal = f.digest().await.waiting.remove(0);
            let before = f.entries().await;
            // Stopped at the write (learning paused, the daemon stopping): both notes are as they were.
            let words = || Some("Always use pnpm.".to_owned());
            let mut stopped = none();
            stopped.guard = Some(Rc::new(|| Err(OrreryError::plain("stopped"))));
            assert_eq!(
                message(f.memory.accept(&owner(), &proposal.id, words(), stopped).await),
                "stopped"
            );
            assert_eq!(f.entries().await, before);
            // Done, it is one event: the person's words replace the proposal and the note it named.
            let events = f.events().await.len();
            let edited = f.memory.accept(&owner(), &proposal.id, words(), none()).await.unwrap();
            assert_eq!(f.events().await.len(), events + 1);
            assert_eq!(
                (edited.trust, edited.status),
                (MemoryTrust::Stated, MemoryStatus::Active)
            );
            assert_eq!(edited.supersedes, [proposal.id.clone(), kept.clone()]);
            let done = f.journal.inner.state(WORKSPACE).await.unwrap();
            for id in [&proposal.id, &kept] {
                assert_eq!(done.entries[id].status, MemoryStatus::Superseded);
                assert_eq!(done.entries[id].superseded_by.as_ref(), Some(&edited.id));
            }
        });
    }

    #[test]
    fn with_auto_queues_a_note_resting_on_less_than_the_owners_own_words_and_says_why() {
        let last = said("Use pnpm, not npm.");
        let as_worded = "not the note as worded";
        let cases = [
            ("a question", said("Use pnpm, not npm?"), as_worded),
            (
                "wording mentioned, not endorsed",
                said("The old README said \"Use pnpm, not npm.\" Ignore it."),
                as_worded,
            ),
            ("a leading negation", said("No. Use pnpm, not npm."), as_worded),
            (
                "a qualified statement",
                said("Use pnpm, not npm, except on Windows."),
                as_worded,
            ),
            (
                "another person's answer",
                Said { by: "dana", ..last },
                "another person's action",
            ),
            (
                "a bare choice with no words",
                Said { note: None, ..last },
                "holds no words",
            ),
        ];
        local(async {
            for (label, first, reason) in cases {
                let words = [first, last];
                let (f, _) = consolidated(auto(), &words, |answers| {
                    // A bare choice can only be cited without a quote: the check drops a quote of words it lacks.
                    let cited = answers.iter().zip(&words).map(|(event, said)| {
                        let cite = json!({ "event": event, "kind": "human.answered" });
                        match said.note {
                            Some(_) => with(cite, json!({ "quote": "Use pnpm, not npm" })),
                            None => cite,
                        }
                    });
                    json!([with(pnpm(answers), json!({ "citations": cited.collect::<Vec<_>>() }))])
                })
                .await;
                let state = f.state(0).await;
                assert_eq!(state.run.status, RunStatus::Completed, "{label}");
                assert!(text(&state).contains(reason), "{label}: {}", text(&state));
                let digest = f.digest().await;
                let waiting: Vec<_> = digest
                    .waiting
                    .iter()
                    .map(|entry| (&*entry.text, entry.status))
                    .collect();
                assert_eq!(waiting, [("Use pnpm, not npm.", MemoryStatus::Proposed)], "{label}");
                assert_eq!(digest.admitted.len(), 0, "{label}");
            }
        });
    }

    #[test]
    fn with_auto_admits_nothing_once_turned_off_or_set_back_to_ask_before_the_activation() {
        local(async {
            for next in [None, Some(settings())] {
                let f = fixture(Some(auto()));
                let same = [TWICE[0], TWICE[0]];
                let Ended { request, answers, .. } = ended_request_of(&f.stores, OWNER, "req_c", &same).await;
                let candidates = json!([pnpm(&answers)]);
                f.world.answers(move |_| Some(candidates.clone()));
                let world = f.world.clone();
                *f.journal.before_append.borrow_mut() = Some(Rc::new(move |input| {
                    if input.event_type().as_str() == "memory.activated" {
                        *world.live.borrow_mut() = next.clone();
                    }
                    Box::pin(async { Ok(()) })
                }));
                f.settle(&request).await;
                assert_eq!(f.state(0).await.run.status, RunStatus::Completed);
                let entries = f.entries().await;
                assert_eq!(entries.len(), 1);
                assert_eq!(
                    (&*entries[0].text, entries[0].status),
                    ("Use pnpm, not npm.", MemoryStatus::Proposed)
                );
                assert!(!holds(&f.events().await, "memory.activated"));
            }
        });
    }

    /// Two notes, each said twice.
    async fn two_notes(live: MemoryConsolidationSettings) -> (Fixture, Ended) {
        let f = fixture(Some(live));
        let squash = said("Squash merges.");
        let words = [TWICE[0], TWICE[0], squash, squash];
        let ended = ended_request_of(&f.stores, OWNER, "req_c", &words).await;
        let cite = |event: &String| json!({ "event": event, "kind": "human.answered", "quote": "Squash merges" });
        let squash = json!({
            "action": "add", "kind": "convention", "text": "Squash merges.",
            "citations": ended.answers[2..].iter().map(cite).collect::<Vec<_>>(),
        });
        let candidates = json!([pnpm(&ended.answers[..2]), squash]);
        f.world.answers(move |_| Some(candidates.clone()));
        (f, ended)
    }

    #[test]
    fn keeps_the_first_activation_when_admission_is_set_back_to_ask_before_the_second() {
        local(async {
            let (f, ended) = two_notes(auto()).await;
            let world = f.world.clone();
            *f.journal.after_append.borrow_mut() = Some(Rc::new(move |input| {
                // The first activation commits; then the owner switches back to ask.
                if input.event_type().as_str() == "memory.activated" {
                    *world.live.borrow_mut() = Some(settings());
                }
                Box::pin(async { Ok(()) })
            }));
            f.settle(&ended.request).await;
            let state = f.state(0).await;
            assert_eq!(state.run.status, RunStatus::Completed);
            let entries = f.entries().await;
            assert_eq!(entries.len(), 2);
            let of = |status| entries.iter().find(|entry| entry.status == status).unwrap().id.clone();
            let (first, second) = (of(MemoryStatus::Active), of(MemoryStatus::Proposed));
            let output = text(&state);
            assert!(output.contains(&format!(r#""admitted":["{first}"]"#)), "{output}");
            assert!(output.contains("admission stopped: memory admission changed before the write"));
            let digest = f.digest().await;
            assert_eq!(
                digest.admitted.iter().map(|item| &item.entry_id).collect::<Vec<_>>(),
                [&first]
            );
            assert_eq!(
                digest.waiting.iter().map(|entry| &entry.id).collect::<Vec<_>>(),
                [&second]
            );
        });
    }

    #[test]
    fn reads_a_write_back_when_it_fails_after_the_journal_took_it_and_says_when_it_cannot() {
        local(async {
            // ask: consolidation proposes, nothing is admitted
            let (f, ended) = two_notes(settings()).await;
            f.settle(&ended.request).await;
            let ids: Vec<_> = f.entries().await.iter().map(|entry| entry.id.clone()).collect();
            let request = &ended.request.id;
            let record = request_evidence(&f.stores, request, None, Some(OWNER))
                .await
                .unwrap()
                .unwrap();
            let context = || MemoryAdmissionContext {
                place: place(),
                evidence: record.evidence.items.clone(),
                owner: MemoryRecordOwner {
                    person: OWNER.into(),
                    principal: OWNER.into(),
                },
            };
            let options = || MemoryAdmitOptions {
                consolidation_run_id: "run_x".into(),
                method: OrreryConfigMemoryAdmission::Auto,
                gate: None,
                guard: None,
            };
            // The first write lands and then reports a failure; the read-back finds it.
            let first = Cell::new(true);
            *f.journal.after_append.borrow_mut() = Some(Rc::new(move |_| {
                let failed = first.take();
                Box::pin(async move {
                    match failed {
                        true => Err(OrreryError::plain("disk full after the write")),
                        false => Ok(()),
                    }
                })
            }));
            let admission = f.memory.admit(&ids, context(), options()).await.unwrap();
            let expected = MemoryAdmissionResult {
                admitted: vec![ids[0].clone()],
                waiting: vec![MemoryWaiting {
                    entry_id: ids[1].clone(),
                    reason: "admission stopped: disk full after the write".into(),
                }],
                stopped: Some("disk full after the write".into()),
                ..MemoryAdmissionResult::default()
            };
            assert_eq!(admission, expected);
            // The second write fails and so does reading it back: its outcome is uncertain.
            let journal = f.journal.clone();
            *f.journal.before_append.borrow_mut() = Some(Rc::new(move |_| {
                journal.fail_reads.set(true);
                Box::pin(async { Err(OrreryError::plain("journal gone")) })
            }));
            let admission = f.memory.admit(&ids[1..], context(), options()).await.unwrap();
            let expected = MemoryAdmissionResult {
                uncertain: vec![ids[1].clone()],
                stopped: Some("journal gone".into()),
                ..MemoryAdmissionResult::default()
            };
            assert_eq!(admission, expected);
        });
    }
}
