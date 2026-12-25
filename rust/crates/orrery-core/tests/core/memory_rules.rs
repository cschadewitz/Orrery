//! The memory rules against the TypeScript (rust/vectors/memory/rules.rec.mjs): every input
//! packages/core/test/memory-*.test.ts gives them, and more for the rules that take callbacks.

use std::collections::HashMap;

use orrery_base::{Json, json};
use orrery_core::memory::*;
use orrery_js::json::to_value;
use orrery_model::*;
use orrery_vectors::{Answer, load};
use serde::Deserialize;

use super::captured::{arg, error, need, optional};

const NOW: &str = "2026-12-03T00:00:00.000Z";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Context {
    place: MemorySessionPlace,
    evidence: Vec<MemoryEvidence>,
    owner: Owner,
}

#[derive(Deserialize)]
struct Owner {
    person: String,
    principal: String,
}

#[test]
fn admits_as_the_typescript_does() {
    load("memory/rules.admission").check(|case| {
        let context: Context = need(case, 1);
        let context = MemoryAdmissionContext {
            place: context.place,
            evidence: context.evidence,
            owner: MemoryRecordOwner {
                person: context.owner.person,
                principal: context.owner.principal,
            },
        };
        Answer::json(&match memory_admission(&need(case, 0), &context) {
            MemoryAdmission::Admit => json!({ "admit": true }),
            MemoryAdmission::Wait { reason } => json!({ "admit": false, "reason": reason }),
        })
    });
}

#[test]
fn each_admission_method_decides_and_names_its_policy() {
    let entry: MemoryEntry = need(&load("memory/rules.admission").cases()[0], 0);
    let context = MemoryAdmissionContext {
        place: memory_session_place("ws", None),
        evidence: Vec::new(),
        owner: MemoryRecordOwner {
            person: "casey".into(),
            principal: "casey".into(),
        },
    };
    let decide = |name| {
        let method = memory_admission_method(name);
        let policy = method.policy().map(str::to_owned);
        (futures_now(method.decide(&entry, &context)), policy)
    };
    let (asked, policy) = decide(MemoryAdmissionMethodName::Ask);
    let reason = "admission is set to ask: a person accepts every learned note".to_owned();
    assert_eq!((asked, policy), (MemoryAdmission::Wait { reason }, None));
    let (auto, policy) = decide(MemoryAdmissionMethodName::Auto);
    assert_eq!(auto, memory_admission(&entry, &context));
    assert_eq!(policy.as_deref(), Some("admission-v1"));
    assert_eq!(
        narrowest_place(&context.place),
        MemoryPlaceProject { workspace: "ws".into() }.into()
    );
}

/// What `work` answers without waiting.
fn futures_now<T>(work: impl Future<Output = T>) -> T {
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    match std::pin::pin!(work).poll(&mut context) {
        std::task::Poll::Ready(value) => value,
        std::task::Poll::Pending => panic!("it waits"),
    }
}

fn brief_options(options: &Json) -> BriefOptions<'_> {
    let flag = |key: &str| options.get(key).and_then(Json::as_bool).unwrap_or(false);
    BriefOptions {
        budget_tokens: options.get("budgetTokens").and_then(Json::as_i64),
        allow_private: flag("allowPrivate"),
        strict: flag("strict"),
        ..BriefOptions::at(options["now"].as_str().unwrap())
    }
}

#[test]
fn composes_a_brief_as_the_typescript_does() {
    load("memory/rules.brief").check_values(|case| {
        let entries: Vec<MemoryEntry> = need(case, 0);
        let options: Json = need(case, 1);
        match compose_brief(&entries, &brief_options(&options)) {
            Err(e) => error(&e),
            Ok(brief) => optional(brief.map(|brief| {
                let left = brief.omitted;
                json!({
                    "text": brief.text,
                    "tokens": brief.tokens,
                    "entries": to_value(&brief.record.entries),
                    "hash": brief.record.hash,
                    "omitted": { "over": left.over, "private": left.private, "core": left.core },
                })
            })),
        }
    });
    load("memory/rules.line").check(|case| Answer::json(&brief_line(&need(case, 0), &need::<String>(case, 1))));
}

#[test]
fn searches_as_the_typescript_does() {
    load("memory/rules.search").check_values(|case| {
        let entries: Vec<MemoryEntry> = need(case, 0);
        let options: Json = need(case, 1);
        let found = search_memory(
            &entries,
            &MemorySearchOptions {
                allow_private: options.get("allowPrivate").and_then(Json::as_bool).unwrap_or(false),
                limit: options.get("limit").and_then(Json::as_i64),
                max_chars: options.get("maxChars").and_then(Json::as_i64),
                ..MemorySearchOptions::new(options["query"].as_str().unwrap(), options["now"].as_str().unwrap())
            },
        );
        Answer::json(&json!({ "text": found.text, "entries": to_value(&found.entries), "omitted": found.omitted }))
    });
    load("memory/rules.terms").check(|case| Answer::json(&search_terms(&need::<String>(case, 0))));
}

/// Every search near its cap keeps the whole answer, footer included, within it.
#[test]
fn a_search_near_its_cap_fits_it() {
    let entries: Vec<MemoryEntry> = need(&load("memory/rules.search").cases()[0], 0);
    let entry = MemoryEntry {
        status: MemoryStatus::Active,
        visibility: MemoryVisibility::Shareable,
        ..entries[0].clone()
    };
    for width in (300..420).step_by(3) {
        let entries: Vec<_> = (0..30)
            .map(|i| MemoryEntry {
                id: format!("w{i}"),
                text: format!("deploy {}", "y".repeat(width)),
                ..entry.clone()
            })
            .collect();
        let found = search_memory(
            &entries,
            &MemorySearchOptions {
                limit: Some(20),
                ..MemorySearchOptions::new("deploy", NOW)
            },
        );
        assert!(orrery_js::string::len(&found.text) as i64 <= MEMORY_SEARCH_MAX_CHARS);
        assert_eq!(found.omitted, 30 - found.entries.len() as i64);
        assert!(
            found
                .text
                .contains(&format!("({} more matching notes left out.)", found.omitted))
        );
    }
}

#[test]
fn names_places_as_the_typescript_does() {
    load("memory/rules.repo").check(|case| optional(repo_identity(arg::<String>(case, 0).as_deref())));
    load("memory/rules.session").check(|case| {
        let remote: Option<String> = arg(case, 1);
        Answer::json(&memory_session_place(&need::<String>(case, 0), remote.as_deref()))
    });
    let nowhere = memory_session_place("ws-a", None);
    let repo = MemoryPlaceRepo {
        repo: "github.com/o/r".into(),
    };
    assert!(!place_contains(&repo.into(), &nowhere));
    let project = |workspace: &str| MemoryPlaceProject {
        workspace: workspace.into(),
    };
    assert!(place_contains(&project("ws-a").into(), &nowhere));
    assert!(!place_contains(&project("ws-b").into(), &nowhere));
}

fn reader(reader: Json) -> MemoryReader {
    MemoryReader {
        person: reader.get("person").and_then(Json::as_str).map(str::to_owned),
        place: serde_json::from_value(reader["place"].clone()).unwrap(),
    }
}

#[test]
fn filters_by_scope_as_the_typescript_does() {
    load("memory/rules.in-scope").check(|case| Answer::json(&memory_in_scope(&need(case, 0), &reader(need(case, 1)))));
    load("memory/rules.select").check_values(|case| {
        let entries: Vec<MemoryEntry> = need(case, 0);
        let options: Option<Json> = arg(case, 2);
        let statuses: Option<Vec<MemoryStatus>> =
            options.map(|options| serde_json::from_value(options["statuses"].clone()).unwrap());
        let scoped = select_memory(&entries, &reader(need(case, 1)), statuses.as_deref());
        Answer::json(&json!({
            "entries": to_value(&scoped.entries),
            "overridden": scoped.overridden.iter().map(|over| {
                json!({ "entry": to_value(&over.entry), "by": over.by })
            }).collect::<Vec<_>>(),
            "conflicts": scoped.conflicts.iter().map(|conflict| {
                json!({ "topic": conflict.topic, "kind": conflict.kind.as_str(), "entryIds": conflict.entry_ids })
            }).collect::<Vec<_>>(),
        }))
    });
}

#[test]
fn reads_a_record_as_the_typescript_does() {
    load("memory/rules.evidence").check_values(|case| {
        let input: Json = need(case, 0);
        let read = |key: &str| input.get(key).filter(|value| value.get("$").is_none()).cloned();
        let request: Option<Request> = read("request").map(|request| serde_json::from_value(request).unwrap());
        let events: Vec<OrreryEvent> = serde_json::from_value(input["events"].clone()).unwrap();
        let options: Option<Json> = arg(case, 1);
        let found = memory_evidence(
            &MemoryRecord {
                request: request.as_ref(),
                request_by: input.get("requestBy").and_then(Json::as_str),
                events: &events,
            },
            options.and_then(|options| options["maxChars"].as_i64()),
        );
        Answer::json(&json!({ "items": to_value(&found.items), "omitted": found.omitted, "key": found.key }))
    });
}

fn checked(check: &ConsolidationCheck) -> Json {
    let kept = check.kept.iter().map(|kept| match kept {
        CheckedCandidate::Confirm(kept) => json!({
            "action": "confirm", "index": kept.index, "entry": kept.entry, "sources": to_value(&kept.sources),
        }),
        CheckedCandidate::Note(kept) => {
            let mut out = json!({
                "action": kept.action.as_str(), "index": kept.index, "kind": kept.kind.as_str(), "text": kept.text,
                "sources": to_value(&kept.sources),
            });
            for (key, value) in [("why", &kept.why), ("topic", &kept.topic), ("entry", &kept.entry)] {
                if let Some(value) = value {
                    out[key] = json!(value);
                }
            }
            out
        }
    });
    let dropped = check.dropped.iter();
    json!({
        "kept": kept.collect::<Vec<_>>(),
        "dropped": dropped.map(|drop| json!({ "index": drop.index, "reason": drop.reason })).collect::<Vec<_>>(),
    })
}

#[test]
fn checks_a_consolidation_as_the_typescript_does() {
    load("memory/rules.check").check_values(|case| {
        let evidence: Vec<MemoryEvidence> = need(case, 1);
        let entries: Vec<MemoryEntry> = need(case, 2);
        let candidates: Json = need(case, 0);
        Answer::json(&checked(&check_consolidation(&candidates, &evidence, &entries, None)))
    });
    load("memory/rules.writable").check_values(|case| {
        let input: Json = case.input();
        let evidence: Vec<MemoryEvidence> = serde_json::from_value(input["evidence"].clone()).unwrap();
        let entries: Vec<MemoryEntry> = serde_json::from_value(input["entries"].clone()).unwrap();
        let writable = |entry: &MemoryEntry| {
            !(matches!(entry.owner, MemoryOwner::User(_)) && matches!(entry.place, MemoryPlace::Everywhere(_)))
        };
        let candidates = &input["candidates"];
        Answer::json(&checked(&check_consolidation(
            candidates,
            &evidence,
            &entries,
            Some(&writable),
        )))
    });
    load("memory/rules.malformed").check(|case| {
        let check = check_consolidation(&json!([case.input::<Json>()]), &[], &[], None);
        Answer::json(&check.dropped[0].reason)
    });
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Counts {
    reads: i64,
    confirmations: i64,
    last_read: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    pin_kinds: Vec<MemoryKind>,
    pin_confirmations: i64,
    pin_reads: i64,
    fade_days: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Plan {
    entries: Vec<MemoryEntry>,
    counts: HashMap<String, Counts>,
    settings: Settings,
    declined: HashMap<String, i64>,
    core_budget_tokens: Option<i64>,
    movable: Option<String>,
}

fn counts_json(counts: &MemoryCounts) -> Json {
    let mut out = json!({ "reads": counts.reads, "confirmations": counts.confirmations });
    if let Some(at) = &counts.last_read {
        out["lastRead"] = json!(at);
    }
    out
}

#[test]
fn plans_promotion_as_the_typescript_does() {
    load("memory/rules.plan").check_values(|case| {
        let plan: Plan = case.input();
        let counts = |id: &str| {
            let held = plan.counts.get(id);
            held.map_or_else(MemoryCounts::default, |held| MemoryCounts {
                reads: held.reads,
                last_read: held.last_read.clone(),
                confirmations: held.confirmations,
            })
        };
        let own = |entry: &MemoryEntry| matches!(entry.owner, MemoryOwner::User(_));
        let made = plan_promotion(
            &plan.entries,
            &PlanPromotionOptions {
                now: NOW,
                settings: &MemoryPromotionSettings {
                    pin_kinds: plan.settings.pin_kinds.clone(),
                    pin_confirmations: plan.settings.pin_confirmations,
                    pin_reads: plan.settings.pin_reads,
                    fade_days: plan.settings.fade_days,
                },
                counts: &counts,
                core_budget_tokens: plan.core_budget_tokens,
                movable: plan.movable.as_ref().map(|_| &own as _),
                declined: Some(&|id| plan.declined.get(id).copied()),
            },
        );
        let moves = made.moves.iter().map(|made| {
            let mut out = json!({
                "kind": made.kind.as_str(), "entryId": made.entry_id, "reason": made.reason,
                "counts": counts_json(&made.counts),
            });
            if let Some((from, to)) = made.kind.levels() {
                out["from"] = json!(from.as_str());
                out["to"] = json!(to.as_str());
            }
            out
        });
        Answer::json(&json!({
            "moves": moves.collect::<Vec<_>>(),
            "suggestions": made.suggestions.iter().map(|made| {
                json!({ "entryId": made.entry_id, "reason": made.reason, "counts": counts_json(&made.counts) })
            }).collect::<Vec<_>>(),
        }))
    });
}

#[test]
fn counts_confirmations_and_ranks_by_them_as_the_typescript_does() {
    load("memory/rules.confirmations").check_values(|case| {
        let events: Vec<MemoryEvent> = need(case, 0);
        Answer::json(&memory_confirmations(&events))
    });
    load("memory/rules.ranked").check(|case| {
        let input: Json = case.input();
        let entries: Vec<MemoryEntry> = serde_json::from_value(input["entries"].clone()).unwrap();
        let held: HashMap<String, Counts> = serde_json::from_value(input["counts"].clone()).unwrap();
        let counts = |id: &str| {
            held.get(id)
                .map_or_else(MemoryRankCount::default, |held| MemoryRankCount {
                    reads: held.reads,
                    confirmations: held.confirmations,
                })
        };
        let ids = |entries: Vec<MemoryEntryRef>| entries.into_iter().map(|entry| entry.id).collect::<Vec<_>>();
        let brief = |options: BriefOptions<'_>| {
            let brief = compose_brief(&entries, &options).unwrap().unwrap();
            ids(brief.record.entries)
        };
        let search = search_memory(
            &entries,
            &MemorySearchOptions {
                counts: Some(&counts),
                ..MemorySearchOptions::new("note", NOW)
            },
        );
        Answer::json(&json!({
            "brief": brief(BriefOptions { counts: Some(&counts), ..BriefOptions::at(NOW) }),
            "search": ids(search.entries),
            "plain": brief(BriefOptions::at(NOW)),
        }))
    });
}
