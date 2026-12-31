//! `PluginHumanInput`: a question's way to a plugin's port, its notes, and its answer.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{AbortController, AbortSignal, ErrorCode, json};
use orrery_hooks::plugin_host::PluginHumanInput;
use orrery_hooks::plugin_host::registered::RegisteredHumanInput;
use orrery_run::human_input::{HumanInputKind, HumanInputPending, HumanInputPort, HumanInputQuery};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::{caught_up, plugins};

const RECORDS: RegisteredHumanInput = RegisteredHumanInput { records_answer: true };

/// A question, with where its notes go and what cancels it.
struct Question {
    query: Rc<HumanInputQuery>,
    notes: Rc<RefCell<Vec<String>>>,
    stop: AbortController,
}

fn question(text: &str) -> Question {
    let notes = Rc::new(RefCell::new(Vec::new()));
    let stop = AbortController::new();
    let query = HumanInputQuery {
        run_id: "run_1".to_owned(),
        step_run_id: "step_1".to_owned(),
        request_id: "hin_1".to_owned(),
        kind: HumanInputKind::Decision,
        question: text.to_owned(),
        options: Vec::new(),
        permission_options: None,
        elicitation: None,
        needs_person: false,
        context: Default::default(),
        presentation: RefCell::default(),
        signal: Some(stop.signal()),
        answer_note: RefCell::default(),
        live: RefCell::default(),
        on_note: Some({
            let notes = notes.clone();
            Rc::new(move |note| notes.borrow_mut().push(note.to_owned()))
        }),
    };
    Question {
        query: Rc::new(query),
        notes,
        stop,
    }
}

/// The port whose `ask` is the text of a JavaScript function `(query, id) => answer`.
async fn port(ask: &str) -> Rc<dyn HumanInputPort> {
    let methods = format!("{{ 'humanInput.ask': ({{ query }}, id) => ({ask})(query, id) }}");
    PluginHumanInput::new(&plugins(&methods).await, RECORDS)
}

#[test]
fn a_question_is_answered_with_text_or_with_nothing() {
    local(async {
        let port =
            port("(query) => (query.question === 'skip' ? undefined : `${query.requestId} ${query.kind}`)").await;
        let answer = port.ask(question("Ship?").query).unwrap().await;
        assert_eq!(answer.unwrap().as_deref(), Some("hin_1 decision"));
        assert_eq!(port.ask(question("skip").query).unwrap().await.unwrap(), None);
    });
}

#[test]
fn an_answer_that_is_no_text_is_an_error() {
    local(async {
        let error = port("() => ({ id: 'a' })")
            .await
            .ask(question("Ship?").query)
            .unwrap()
            .await
            .unwrap_err();
        assert_eq!(
            error.message(),
            "the plugin's human input port answered with something else than a text"
        );
    });
}

#[test]
fn a_port_that_parks_the_run_is_known_by_its_question() {
    local(async {
        let park = "() => { throw { kind: 'orrery', code: 'HUMAN_INPUT_PENDING', message: 'later' } }";
        let error = port(park)
            .await
            .ask(question("Ship?").query)
            .unwrap()
            .await
            .unwrap_err();
        let pending = error.attached::<HumanInputPending>().unwrap();
        assert_eq!(
            (&*pending.request_id, &*pending.step_run_id, &*pending.question),
            ("hin_1", "step_1", "Ship?")
        );
        let refuse = "() => { throw { kind: 'orrery', code: 'NOT_SUPPORTED', message: 'nobody here' } }";
        let error = port(refuse)
            .await
            .ask(question("Ship?").query)
            .unwrap()
            .await
            .unwrap_err();
        assert!(error.is(ErrorCode::NotSupported) && error.attached::<HumanInputPending>().is_none());
    });
}

#[test]
fn a_question_that_is_cancelled_is_dropped_by_the_port() {
    local(async {
        let host = plugins(
            "{ 'humanInput.ask': async (_params, id) => { throw { kind: 'orrery', code: 'CANCELLED', message: await cancellation(id) } } }",
        )
        .await;
        let port = PluginHumanInput::new(&host, RECORDS);
        let Question { query, stop, .. } = question("Ship?");
        let answer = port.ask(query).unwrap();
        caught_up(&host).await;
        assert!(!answer.is_settled());
        stop.abort("the run was cancelled");
        let error = answer.await.unwrap_err();
        assert_eq!(
            (error.is(ErrorCode::Cancelled), error.message()),
            (true, "the run was cancelled")
        );

        // One that was cancelled before it was asked never reaches the plugin.
        let Question { query, stop, .. } = question("Ship?");
        stop.abort("too late");
        host.close().await;
        let error = port.ask(query).unwrap().await.unwrap_err();
        assert_eq!((error.is(ErrorCode::Cancelled), error.message()), (true, "too late"));
    });
}

#[test]
fn the_notes_of_a_question_arrive_before_its_answer() {
    local(async {
        let port = port(
            "(query, id) => {
                notify('query.note', { call: id, note: 'not on a Friday' });
                notify('query.answerNote', { call: id, note: 'see the calendar' });
                return 'no';
            }",
        )
        .await;
        let Question { query, notes, .. } = question("Ship?");
        assert_eq!(port.ask(query.clone()).unwrap().await.unwrap().as_deref(), Some("no"));
        assert_eq!(*notes.borrow(), ["not on a Friday"]);
        assert_eq!(query.answer_note.borrow().as_deref(), Some("see the calendar"));
    });
}

#[test]
fn a_note_reaches_its_own_one_of_two_open_questions() {
    local(async {
        let port = port(
            "async (query, id) => {
                (globalThis.open ??= []).push([query, id]);
                if (globalThis.open.length === 1) return cancellation(id);
                for (const [{ question }, call] of globalThis.open) notify('query.note', { call, note: `about ${question}` });
                notify('query.answerNote', { call: id, note: 'because' });
                return 'yes';
            }",
        )
        .await;
        let (first, second) = (question("Ship?"), question("Delete?"));
        let waiting = port.ask(first.query.clone()).unwrap();
        port.ask(second.query.clone()).unwrap().await.unwrap();
        assert_eq!(*first.notes.borrow(), ["about Ship?"]);
        assert_eq!(*second.notes.borrow(), ["about Delete?"]);
        assert_eq!(*first.query.answer_note.borrow(), None);
        assert_eq!(second.query.answer_note.borrow().as_deref(), Some("because"));
        first.stop.abort("enough");
        assert_eq!(waiting.await.unwrap().as_deref(), Some("enough"));
    });
}

#[test]
fn a_note_for_a_question_that_was_answered_goes_nowhere() {
    local(async {
        let host = plugins(
            "{ 'humanInput.ask': () => 'yes', late: () => notify('query.note', { call: 1, note: 'one more thing' }) }",
        )
        .await;
        let port = PluginHumanInput::new(&host, RECORDS);
        let Question { query, notes, .. } = question("Ship?");
        port.ask(query).unwrap().await.unwrap();
        host.call("late", json!({}), None).await.unwrap();
        assert!(notes.borrow().is_empty());
    });
}

#[test]
fn a_port_says_whether_it_records_the_answer_itself() {
    local(async {
        let methods = "{ 'humanInput.recordsAnswer': ({ query }) => {
            if (query.question === 'throw') throw new Error('no idea');
            return query.question === 'mine' || (query.question === 'odd' ? 'yes' : false);
        } }";
        let host = plugins(methods).await;
        let port = PluginHumanInput::new(&host, RECORDS);
        for (text, records) in [("mine", true), ("yours", false), ("odd", false), ("throw", false)] {
            assert_eq!(port.records_answer(&question(text).query), records, "{text}");
        }
        let without = PluginHumanInput::new(&host, RegisteredHumanInput { records_answer: false });
        assert!(!without.records_answer(&question("mine").query));
        host.close().await;
        assert!(!port.records_answer(&question("mine").query));
        let error = port.ask(question("Ship?").query).unwrap().await.unwrap_err();
        assert_eq!(error.message(), "the plugin host has ended");
    });
}

#[test]
fn a_question_without_a_signal_can_be_asked() {
    local(async {
        let Question { query, .. } = question("Ship?");
        let query = HumanInputQuery {
            signal: None::<AbortSignal>,
            ..Rc::into_inner(query).unwrap()
        };
        let answer = port("() => 'yes'").await.ask(Rc::new(query)).unwrap().await;
        assert_eq!(answer.unwrap().as_deref(), Some("yes"));
    });
}
