//! packages/engine/test/memory-search.e2e.test.ts and memory-marks.e2e.test.ts: what the memory tools
//! themselves do, called as a session's relay calls them. What a session's handlers do is the
//! orchestrator's: orrery-engine tests it, in tests/engine/memory.rs and memory_runs.rs.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{AbortController, AbortSignal, Json, OrreryError, Promise, Resolver, Result, json};
use orrery_contracts::agents::{LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo, LocalMcpToolResult};
use orrery_core::memory::MemorySearchResult;
use orrery_memory::*;
use orrery_model::*;
use orrery_store::*;
use orrery_testkit::{local, settle};

use super::support::*;

const SEARCH_TAKES: &str = r#"memory_search takes {"query": text of 1 to 500 characters, "limit"?: 1 to 20}"#;
const MARK_TAKES: &str = r#"memory_mark takes {"label": 1 to 80 characters, "line"?: up to 300}"#;
const PROPOSE_TAKES: &str = concat!(
    r#"memory_propose takes {"kind": one of preference, convention, lesson, person, rationale, context, "#,
    r#""text": 1 to 1000 characters, "why"?, "topic"?: kebab-case}"#,
);
const SEARCH_OFF: &str = "memory search is turned off for this run";
const MARKS_OFF: &str = "marks are turned off for this run";
const PROPOSALS_OFF: &str = "proposals are turned off for this run";
const MARKS_BOUND: &str = "at most 10 marks per turn; this one was not kept";
const PROPOSALS_BOUND: &str = "at most 3 proposals per turn; this one was not kept";
const ENDED: &str = "the call ended before it was written";

fn text(text: &str) -> LocalMcpToolResult {
    LocalMcpToolResult::text(text)
}

fn error(text: &str) -> LocalMcpToolResult {
    LocalMcpToolResult::error(text)
}

/// The answer to a proposal kept as `id`.
fn proposed(id: &str) -> LocalMcpToolResult {
    text(&format!(
        "proposed as {id}; a person reviews it before any agent is told it"
    ))
}

fn in_turn(turn: &str) -> LocalMcpCallContext {
    LocalMcpCallContext {
        turn_id: Some(turn.to_owned()),
        ..LocalMcpCallContext::default()
    }
}

/// One call in `turn`, which nothing ends.
async fn call_in(server: &MemoryToolsServer, turn: &str, tool: &str, args: Json) -> LocalMcpToolResult {
    let answer = server.call(tool, args, AbortSignal::never(), in_turn(turn)).await;
    answer.unwrap()
}

async fn call(server: &MemoryToolsServer, tool: &str, args: Json) -> LocalMcpToolResult {
    call_in(server, "turn-1", tool, args).await
}

fn a_mark() -> Json {
    json!({ "label": "x" })
}

fn a_note() -> Json {
    json!({ "kind": "lesson", "text": "t" })
}

fn found(text: &str) -> MemorySearchResult {
    MemorySearchResult {
        text: text.to_owned(),
        entries: Vec::new(),
        omitted: 0,
    }
}

fn searching(
    search: impl Fn(SearchArgs, AbortSignal) -> Result<Option<MemorySearchResult>> + 'static,
) -> MemoryToolHandlers {
    let search: SearchHandler = Rc::new(move |args, signal| {
        let found = search(args, signal);
        Box::pin(async { found })
    });
    MemoryToolHandlers {
        search: Some(search),
        ..MemoryToolHandlers::default()
    }
}

fn marking(mark: impl Fn(MarkArgs, MemoryCommit) -> Result<MemoryMarked> + 'static) -> MemoryToolHandlers {
    let mark: MarkHandler = Rc::new(move |args, commit| {
        let marked = mark(args, commit);
        Box::pin(async { marked })
    });
    MemoryToolHandlers {
        mark: Some(mark),
        ..MemoryToolHandlers::default()
    }
}

fn proposing(propose: impl Fn(ProposeArgs, MemoryCommit) -> Result<MemoryProposed> + 'static) -> MemoryToolHandlers {
    let propose: ProposeHandler = Rc::new(move |args, commit| {
        let proposed = propose(args, commit);
        Box::pin(async { proposed })
    });
    MemoryToolHandlers {
        propose: Some(propose),
        ..MemoryToolHandlers::default()
    }
}

/// What a server's handlers were given, in order.
type Given = Rc<RefCell<Vec<Json>>>;

/// Handlers that all succeed at once.
fn willing() -> (MemoryToolHandlers, Given) {
    let given = Given::default();
    let (searched, marked, noted) = (given.clone(), given.clone(), given.clone());
    let handlers = MemoryToolHandlers {
        search: searching(move |args, _| {
            searched.borrow_mut().push(orrery_js::json::to_value(&args));
            Ok(Some(found("found")))
        })
        .search,
        mark: marking(move |args, _| {
            marked.borrow_mut().push(orrery_js::json::to_value(&args));
            Ok(MemoryMarked::Recorded)
        })
        .mark,
        propose: proposing(move |args, _| {
            noted.borrow_mut().push(orrery_js::json::to_value(&args));
            Ok(MemoryProposed::Proposed { id: "mem_1".to_owned() })
        })
        .propose,
    };
    (handlers, given)
}

/// Every one of `refused` is answered `takes` and reaches no handler.
async fn refuses(tool: &str, takes: &str, refused: Vec<Json>) {
    let (handlers, given) = willing();
    let server = memory_tools_server(handlers, None);
    for args in refused {
        assert_eq!(call(&server, tool, args.clone()).await, error(takes), "{args}");
    }
    assert_eq!(*given.borrow(), [] as [Json; 0]);
}

/// Each pair's first is taken, and reaches the handler as its second.
async fn takes(tool: &str, taken: Vec<(Json, Json)>) {
    for (args, reaches) in taken {
        let (handlers, given) = willing();
        let answer = call(&memory_tools_server(handlers, None), tool, args.clone()).await;
        assert_eq!(answer.is_error, None, "{args}");
        assert_eq!(*given.borrow(), [reaches]);
    }
}

/// `args`, reaching the handler as they are.
fn same(args: Json) -> (Json, Json) {
    (args.clone(), args)
}

fn shareable(text: &str) -> MemoryWrite {
    MemoryWrite {
        kind: MemoryKind::Convention,
        visibility: Some(MemoryVisibility::Shareable),
        ..note(text)
    }
}

mod what_the_agent_sees {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn each_tool_is_described_as_the_typescript_describes_it() {
        let server = memory_tools_server(willing().0, None);
        // `JSON.stringify(server.tools)`
        let expected = concat!(
            r#"[{"name":"memory_search","description":"Search Orrery's project memory for notes about this work: "#,
            r#"conventions, preferences, lessons and earlier decisions. Returns matching notes, best first, each with its "#,
            r#"kind, trust and age.","inputSchema":{"type":"object","properties":{"query":{"type":"string","description":"#,
            r#""Words to look for.","maxLength":500},"limit":{"type":"integer","minimum":1,"maximum":20,"description":"#,
            r#""How many notes at most (default 8)."}},"required":["query"],"additionalProperties":false}},"#,
            r#"{"name":"memory_mark","description":"Leave a short mark on the record for later: something worth "#,
            r#"remembering about this work, such as a correction, a surprise or a decision. Cheap; it does not stop your "#,
            r#"work. Marks are reviewed later and never shown to agents as they are. At most 10 per turn.","#,
            r#""inputSchema":{"type":"object","properties":{"label":{"type":"string","description":"A few words.","#,
            r#""maxLength":80},"line":{"type":"string","description":"One optional line of detail.","maxLength":300}},"#,
            r#""required":["label"],"additionalProperties":false}},"#,
            r#"{"name":"memory_propose","description":"Propose a note for Orrery's project memory: a convention, "#,
            r#"preference, lesson, rationale or context that later work here should know. A person reviews it before any "#,
            r#"agent is told it. At most 3 per turn.","inputSchema":{"type":"object","properties":{"kind":{"type":"string","#,
            r#""enum":["preference","convention","lesson","person","rationale","context"]},"text":{"type":"string","#,
            r#""description":"The note, as an agent should be told it.","maxLength":1000},"why":{"type":"string","#,
            r#""description":"Why it holds.","maxLength":500},"topic":{"type":"string","description":"A kebab-case topic, "#,
            r#"such as test-runner.","maxLength":64}},"required":["kind","text"],"additionalProperties":false}}]"#,
        );
        assert_eq!(orrery_js::json::stringify(server.tools()), expected);
    }

    #[test]
    fn a_tool_is_offered_for_each_handler_and_the_instructions_name_only_those() {
        const NOTES: &str = "Orrery's project memory: notes people and earlier work left for this project.";
        const SEARCH: &str = " Search it when a convention, preference or earlier decision may bear on your work.";
        const MARK: &str = " Leave a mark when something is worth remembering; it costs little.";
        let every = |search: bool, mark: bool, propose: bool| {
            let handlers = willing().0;
            let handlers = MemoryToolHandlers {
                search: handlers.search.filter(|_| search),
                mark: handlers.mark.filter(|_| mark),
                propose: handlers.propose.filter(|_| propose),
            };
            let server = memory_tools_server(handlers, None);
            assert_eq!(server.name(), "orrery-memory");
            let info = LocalMcpServerInfo {
                name: "orrery-memory".to_owned(),
                version: "1".to_owned(),
            };
            assert_eq!(*server.server_info(), info);
            let tools = server.tools().iter().map(|tool| tool.name.clone()).collect::<Vec<_>>();
            (tools.join(" "), server.instructions().unwrap().to_owned())
        };
        let says = |tools: &str, more: &[&str]| (tools.to_owned(), format!("{NOTES}{}", more.concat()));
        assert_eq!(every(false, false, false), says("", &[]));
        assert_eq!(every(true, false, false), says("memory_search", &[SEARCH]));
        assert_eq!(every(false, true, false), says("memory_mark", &[MARK]));
        assert_eq!(every(false, false, true), says("memory_propose", &[]));
        assert_eq!(every(false, true, true), says("memory_mark memory_propose", &[MARK]));
        let all = "memory_search memory_mark memory_propose";
        assert_eq!(every(true, true, true), says(all, &[SEARCH, MARK]));
    }

    #[test]
    fn a_call_has_five_seconds_unless_the_server_was_given_its_own_limit() {
        let limit = |given| memory_tools_server(MemoryToolHandlers::default(), given).timeout_ms();
        assert_eq!(limit(None), Some(5_000));
        assert_eq!(limit(Some(400)), Some(400));
        assert_eq!(limit(Some(0)), Some(0));
    }

    #[test]
    fn a_tool_without_a_handler_and_a_name_it_does_not_know_are_no_tool() {
        local(async {
            let nothing = memory_tools_server(MemoryToolHandlers::default(), None);
            for tool in [MEMORY_SEARCH_TOOL, MEMORY_MARK_TOOL, MEMORY_PROPOSE_TOOL, "", "x"] {
                // Its arguments are not looked at.
                assert_eq!(call(&nothing, tool, json!({})).await, error(&format!("no tool {tool}")));
            }
            let (handlers, given) = willing();
            let server = memory_tools_server(handlers, None);
            let answer = call(&server, "Memory_search", json!({ "query": "x" })).await;
            assert_eq!(answer, error("no tool Memory_search"));
            assert_eq!(*given.borrow(), [] as [Json; 0]);
        });
    }
}

mod arguments {
    use super::*;

    /// What no tool takes.
    fn not_arguments() -> Vec<Json> {
        vec![json!(null), json!("x"), json!(3), json!([]), json!([{}]), json!({})]
    }

    /// `more` and a field no tool has, under names JavaScript's own objects have too.
    fn with_strays(args: &Json) -> Vec<Json> {
        let stray = |name: &str| {
            let mut args = args.clone();
            args[name] = json!(1);
            args
        };
        ["extra", "__proto__", "constructor"].map(stray).to_vec()
    }

    #[test]
    fn memory_search_answers_a_tool_error_for_arguments_it_does_not_take_without_searching() {
        local(async {
            let mut refused = not_arguments();
            refused.extend(with_strays(&json!({ "query": "x" })));
            refused.extend([
                json!({ "query": "" }),
                json!({ "query": 3 }),
                json!({ "query": null }),
                json!({ "limit": 3 }),
                json!({ "query": "a".repeat(501) }),
                json!({ "query": "😀".repeat(501) }),
            ]);
            let limits = [json!(0), json!(21), json!(-1), json!(1.5), json!("3"), json!(null)];
            refused.extend(limits.map(|limit| json!({ "query": "x", "limit": limit })));
            refuses(MEMORY_SEARCH_TOOL, SEARCH_TAKES, refused).await;
        });
    }

    #[test]
    fn memory_search_takes_a_query_as_it_is_up_to_its_bound_in_code_points() {
        local(async {
            let queries = [" ".to_owned(), "  lint  ".to_owned(), "a".repeat(500), "😀".repeat(500)];
            let mut taken: Vec<_> = queries.map(|query| same(json!({ "query": query }))).to_vec();
            taken.extend([1, 20].map(|limit| same(json!({ "query": "x", "limit": limit }))));
            takes(MEMORY_SEARCH_TOOL, taken).await;
        });
    }

    #[test]
    fn memory_mark_answers_a_tool_error_for_arguments_it_does_not_take_without_marking() {
        local(async {
            let mut refused = not_arguments();
            refused.extend(with_strays(&a_mark()));
            refused.extend([
                json!({ "label": "" }),
                // Nothing is left of it once trimmed as JavaScript trims.
                json!({ "label": " \u{a0}\u{feff}\u{2028}" }),
                json!({ "label": 3 }),
                json!({ "line": "x" }),
                json!({ "label": "a".repeat(81) }),
                json!({ "label": "😀".repeat(81) }),
                json!({ "label": "x", "line": "b".repeat(301) }),
                // A line is not trimmed.
                json!({ "label": "x", "line": format!(" {}", "b".repeat(300)) }),
                json!({ "label": "x", "line": null }),
            ]);
            refuses(MEMORY_MARK_TOOL, MARK_TAKES, refused).await;
        });
    }

    #[test]
    fn memory_mark_takes_a_trimmed_label_and_a_line_as_it_is_up_to_their_bounds() {
        local(async {
            let longest = "a".repeat(80);
            let taken = vec![
                (json!({ "label": "\u{a0}\u{feff}x\u{2003}" }), a_mark()),
                (
                    json!({ "label": format!("  {longest}  ") }),
                    json!({ "label": longest }),
                ),
                // Not whitespace to JavaScript.
                same(json!({ "label": "\u{85}" })),
                same(json!({ "label": "😀".repeat(80), "line": "😀".repeat(300) })),
                same(json!({ "label": "x", "line": "" })),
                same(json!({ "label": "x", "line": "  a\nb  " })),
            ];
            takes(MEMORY_MARK_TOOL, taken).await;
        });
    }

    fn with(field: &str, value: impl Into<Json>) -> Json {
        let mut note = a_note();
        note[field] = value.into();
        note
    }

    #[test]
    fn memory_propose_answers_a_tool_error_for_arguments_it_does_not_take_without_proposing() {
        local(async {
            let mut refused = not_arguments();
            refused.extend(with_strays(&a_note()));
            // Where a note goes and who owns it are not an agent's to say.
            refused.extend(["place", "owner", "visibility"].map(|field| with(field, "user")));
            refused.extend(["Lesson", "fact", ""].map(|kind| with("kind", kind)));
            refused.extend([json!({ "kind": "lesson" }), json!({ "text": "t" }), with("text", "  ")]);
            refused.extend([with("text", "a".repeat(1_001)), with("text", "😀".repeat(1_001))]);
            refused.extend([with("why", "a".repeat(501)), with("why", Json::Null)]);
            let topics = ["", "Test", "a--b", "-a", "a-", "a_b", "a b", " a ", "a\n", "é"];
            refused.extend(topics.map(|topic| with("topic", topic)));
            refused.push(with("topic", "a".repeat(65)));
            refuses(MEMORY_PROPOSE_TOOL, PROPOSE_TAKES, refused).await;
        });
    }

    #[test]
    fn memory_propose_takes_every_kind_and_a_trimmed_text_up_to_each_bound() {
        local(async {
            let kinds = ["preference", "convention", "lesson", "person", "rationale", "context"];
            let mut taken: Vec<_> = kinds.map(|kind| same(with("kind", kind))).to_vec();
            taken.extend([
                (with("text", "\u{feff} t\u{a0}"), a_note()),
                (
                    with("text", format!(" {} ", "a".repeat(1_000))),
                    with("text", "a".repeat(1_000)),
                ),
                same(with("text", "😀".repeat(1_000))),
                same(with("why", "")),
                same(with("why", "  w  ")),
                same(with("why", "😀".repeat(500))),
                same(with("topic", "test-runner-2")),
                same(with("topic", "9")),
                same(with("topic", "a".repeat(64))),
            ]);
            takes(MEMORY_PROPOSE_TOOL, taken).await;
        });
    }
}

mod memory_search_in_an_agent_step {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn answers_that_search_is_off_when_the_source_no_longer_allows_it() {
        local(async {
            let server = memory_tools_server(searching(|_, _| Ok(None)), None);
            let answer = call(&server, MEMORY_SEARCH_TOOL, json!({ "query": "x" })).await;
            assert_eq!(answer, error(SEARCH_OFF));
        });
    }

    #[test]
    fn is_given_the_calls_signal_and_leaves_its_failure_to_the_relay() {
        local(async {
            let call = AbortController::new();
            let expected = call.signal();
            let handlers = searching(move |_, signal| {
                assert!(signal.same_as(&expected));
                Err(OrreryError::plain("search broke"))
            });
            let server = memory_tools_server(handlers, None);
            let args = json!({ "query": "x" });
            let failed = server
                .call(MEMORY_SEARCH_TOOL, args, call.signal(), in_turn("turn-1"))
                .await;
            assert_eq!(message(failed), "search broke");
        });
    }

    #[test]
    fn has_no_bound_on_how_often_a_turn_searches() {
        local(async {
            let (handlers, given) = willing();
            let server = memory_tools_server(handlers, None);
            for _ in 0..30 {
                let answer = call(&server, MEMORY_SEARCH_TOOL, json!({ "query": "x" })).await;
                assert_eq!(answer, text("found"));
            }
            assert_eq!(given.borrow().len(), 30);
        });
    }
}

mod memory_service_search_for_run {
    use super::*;

    #[test]
    fn finds_only_what_the_run_may_be_told_shared_entries_and_private_ones_only_when_allowed() {
        local(async {
            let stores = memory_stores(None);
            let memory = service(&stores);
            let laptop = MemoryWrite {
                owner: MemoryWriteOwner::User,
                ..note("I deploy from my laptop.")
            };
            for write in [
                shareable("Deploy on Tuesdays."),
                note("Deploy keys are rotated monthly."),
                laptop,
            ] {
                memory.add(&owner(), write, none()).await.unwrap();
            }
            // A run nobody started works for nobody: shared entries only.
            let deploy = |allow_private| MemorySearchQuery {
                query: "deploy".to_owned(),
                allow_private,
                ..MemorySearchQuery::default()
            };
            let place = place();
            let shared = memory
                .search_for_run("run_unknown", &place, &deploy(false))
                .await
                .unwrap();
            assert!(shared.text.contains("Deploy on Tuesdays."));
            assert!(!shared.text.contains("rotated"));
            assert!(!shared.text.contains("laptop"));
            let private = memory
                .search_for_run("run_unknown", &place, &deploy(true))
                .await
                .unwrap();
            assert!(private.text.contains("rotated"));
            assert!(!private.text.contains("laptop"));
        });
    }
}

/// Which calls use up a turn's bound: every one that reaches the handler, when it starts.
mod the_bound_of_a_turn {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn a_call_with_arguments_the_tool_does_not_take_is_not_counted() {
        local(async {
            let server = memory_tools_server(willing().0, None);
            for _ in 0..MEMORY_MARKS_PER_TURN {
                assert_eq!(call(&server, MEMORY_MARK_TOOL, json!({})).await, error(MARK_TAKES));
            }
            for _ in 0..MEMORY_MARKS_PER_TURN {
                assert_eq!(call(&server, MEMORY_MARK_TOOL, a_mark()).await, text("marked"));
            }
            assert_eq!(call(&server, MEMORY_MARK_TOOL, a_mark()).await, error(MARKS_BOUND));
            // Its arguments are read before the bound.
            assert_eq!(call(&server, MEMORY_MARK_TOOL, json!({})).await, error(MARK_TAKES));
        });
    }

    #[test]
    fn each_turn_and_each_tool_has_its_own_and_calls_of_no_turn_share_one() {
        local(async {
            let server = memory_tools_server(willing().0, None);
            for _ in 0..MEMORY_MARKS_PER_TURN {
                call_in(&server, "a", MEMORY_MARK_TOOL, a_mark()).await;
            }
            assert_eq!(
                call_in(&server, "a", MEMORY_MARK_TOOL, a_mark()).await,
                error(MARKS_BOUND)
            );
            assert_eq!(
                call_in(&server, "a", MEMORY_PROPOSE_TOOL, a_note()).await,
                proposed("mem_1")
            );
            assert_eq!(call_in(&server, "b", MEMORY_MARK_TOOL, a_mark()).await, text("marked"));
            // The first turn's stays used up.
            assert_eq!(
                call_in(&server, "a", MEMORY_MARK_TOOL, a_mark()).await,
                error(MARKS_BOUND)
            );
            for i in 0..=MEMORY_MARKS_PER_TURN {
                let no_turn = LocalMcpCallContext::default();
                let answer = server.call(MEMORY_MARK_TOOL, a_mark(), AbortSignal::never(), no_turn);
                let kept = i < MEMORY_MARKS_PER_TURN;
                assert_eq!(
                    answer.await.unwrap(),
                    if kept { text("marked") } else { error(MARKS_BOUND) }
                );
            }
            // An empty turn id is no turn.
            assert_eq!(
                call_in(&server, "", MEMORY_MARK_TOOL, a_mark()).await,
                error(MARKS_BOUND)
            );
        });
    }

    #[test]
    fn a_call_that_kept_nothing_is_counted_whether_off_refused_failed_or_ended() {
        local(async {
            let off = memory_tools_server(marking(|_, _| Ok(MemoryMarked::Off)), None);
            for _ in 0..MEMORY_MARKS_PER_TURN {
                assert_eq!(call(&off, MEMORY_MARK_TOOL, a_mark()).await, error(MARKS_OFF));
            }
            assert_eq!(call(&off, MEMORY_MARK_TOOL, a_mark()).await, error(MARKS_BOUND));

            let off = memory_tools_server(proposing(|_, _| Ok(MemoryProposed::Off)), None);
            for _ in 0..MEMORY_PROPOSALS_PER_TURN {
                assert_eq!(call(&off, MEMORY_PROPOSE_TOOL, a_note()).await, error(PROPOSALS_OFF));
            }
            assert_eq!(call(&off, MEMORY_PROPOSE_TOOL, a_note()).await, error(PROPOSALS_BOUND));

            let refusing = memory_tools_server(proposing(|_, _| Ok(MemoryProposed::Refused("no".to_owned()))), None);
            for _ in 0..MEMORY_PROPOSALS_PER_TURN {
                assert_eq!(call(&refusing, MEMORY_PROPOSE_TOOL, a_note()).await, error("no"));
            }
            assert_eq!(
                call(&refusing, MEMORY_PROPOSE_TOOL, a_note()).await,
                error(PROPOSALS_BOUND)
            );

            let writing = |_, commit: MemoryCommit| {
                commit()?;
                Err(OrreryError::plain("disk went away"))
            };
            let never = AbortSignal::never();
            for (signal, why) in [(AbortSignal::aborted_with("gone"), ENDED), (never, "disk went away")] {
                let server = memory_tools_server(proposing(writing), None);
                for _ in 0..MEMORY_PROPOSALS_PER_TURN {
                    let failed = server.call(MEMORY_PROPOSE_TOOL, a_note(), signal.clone(), in_turn("turn-1"));
                    assert_eq!(message(failed.await), why);
                }
                assert_eq!(
                    call(&server, MEMORY_PROPOSE_TOOL, a_note()).await,
                    error(PROPOSALS_BOUND)
                );
            }
        });
    }

    #[test]
    fn calls_run_side_by_side_and_are_counted_as_they_start_not_as_they_finish() {
        local(async {
            let started = Rc::new(RefCell::new(Vec::<Resolver<()>>::new()));
            let handlers = {
                let started = started.clone();
                let propose: ProposeHandler = Rc::new(move |note, _| {
                    let (finished, finish) = Promise::with_resolver();
                    started.borrow_mut().push(finish);
                    Box::pin(async move {
                        finished.await;
                        Ok(MemoryProposed::Proposed { id: note.text })
                    })
                });
                MemoryToolHandlers {
                    propose: Some(propose),
                    ..MemoryToolHandlers::default()
                }
            };
            let server = Rc::new(memory_tools_server(handlers, None));
            let propose = |id: &'static str| {
                let server = server.clone();
                let note = json!({ "kind": "lesson", "text": id });
                Promise::spawn(async move { call(&server, MEMORY_PROPOSE_TOOL, note).await })
            };
            let calls = ["1", "2", "3", "4"].map(propose);
            settle().await;
            // The first three run together. The fourth is refused at once, though none has finished.
            assert_eq!(started.borrow().len(), MEMORY_PROPOSALS_PER_TURN);
            let answers = || calls.iter().map(Promise::peek).collect::<Vec<_>>();
            assert_eq!(answers(), [None, None, None, Some(error(PROPOSALS_BOUND))]);
            // Each is answered when it is done, whatever the order.
            started.borrow()[2].resolve(());
            settle().await;
            let third = Some(proposed("3"));
            assert_eq!(answers(), [None, None, third.clone(), Some(error(PROPOSALS_BOUND))]);
            started.borrow()[0].resolve(());
            started.borrow()[1].resolve(());
            settle().await;
            let all = [
                Some(proposed("1")),
                Some(proposed("2")),
                third,
                Some(error(PROPOSALS_BOUND)),
            ];
            assert_eq!(answers(), all);
            assert_eq!(propose("5").await, error(PROPOSALS_BOUND));
            assert_eq!(started.borrow().len(), MEMORY_PROPOSALS_PER_TURN);
        });
    }
}

mod the_write_fence {
    use pretty_assertions::assert_eq;

    use super::*;

    /// A turn whose relay counts how often a write bound it.
    fn counting(bound: &Rc<Cell<usize>>) -> LocalMcpCallContext {
        let bound = bound.clone();
        LocalMcpCallContext {
            committing: Some(Rc::new(move || {
                bound.set(bound.get() + 1);
                Ok(())
            })),
            ..LocalMcpCallContext::default()
        }
    }

    #[test]
    fn lets_no_handler_write_once_its_call_has_ended_and_binds_the_relay_once_it_commits() {
        local(async {
            let written = Rc::new(Cell::new(0));
            let bound = Rc::new(Cell::new(0));
            let writing = written.clone();
            let handlers = marking(move |_, commit| {
                commit()?;
                writing.set(writing.get() + 1);
                Ok(MemoryMarked::Recorded)
            });
            let server = memory_tools_server(handlers, None);
            let ended = AbortController::new();
            ended.abort_default();
            let late = json!({ "label": "late" });
            let refused = server
                .call(MEMORY_MARK_TOOL, late, ended.signal(), counting(&bound))
                .await;
            assert_eq!(message(refused), ENDED);
            assert_eq!((written.get(), bound.get()), (0, 0));
            let on_time = json!({ "label": "on time" });
            let never = AbortSignal::never();
            let answer = server.call(MEMORY_MARK_TOOL, on_time, never, counting(&bound)).await;
            assert_eq!(answer.unwrap(), text("marked"));
            assert_eq!((written.get(), bound.get()), (1, 1));
        });
    }

    #[test]
    fn refuses_a_write_the_relay_does_not_take_on_and_needs_no_relay() {
        local(async {
            let handlers = || marking(|_, commit| commit().map(|()| MemoryMarked::Recorded));
            let server = memory_tools_server(handlers(), None);
            let context = LocalMcpCallContext {
                committing: Some(Rc::new(|| Err(OrreryError::plain("the relay's own")))),
                ..LocalMcpCallContext::default()
            };
            let refused = server
                .call(MEMORY_MARK_TOOL, a_mark(), AbortSignal::never(), context)
                .await;
            assert_eq!(message(refused), "the relay's own");
            assert_eq!(call(&server, MEMORY_MARK_TOOL, a_mark()).await, text("marked"));
        });
    }
}
