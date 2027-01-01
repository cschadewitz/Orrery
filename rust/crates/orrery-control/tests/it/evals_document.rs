//! A suite's file changed by its document (#2476): what somebody wrote by hand stays as it was. From
//! packages/daemon/test/evals-document-2476.test.ts, and what the TypeScript makes of random texts
//! (rust/vectors/server/suite-documents.rec.mjs).

use std::time::{Duration, Instant};

use orrery_base::{Json, Result, json};
use orrery_control::evals::document::{new_suite_text, read_suite_document, rewrite_suite_text};
use orrery_js::json as js;
use orrery_vectors::Answer;
use pretty_assertions::assert_eq;

const FILE: &str = "# Why this suite is here.
name: Refunds # shown in the list
id: refunds

target: { workflow: support-answer }   # the live one
graders:
  # The run has to end well.
  - id: ended
    type: outcome
  - id: polite
    type: judge
    agent: { role: critic }
    rubric: |
      Is it polite?
      Is it short?
    artifacts: [answer]
cases:
  # From the March complaint.
  - id: late
    vars:
      question: 'Where is my refund?'   # their words
      days: 40
  - id: gift
    vars: { question: Can I return a gift? }
repeats: 4
";

fn read(text: &str, file: &str) -> Option<Json> {
    let document = read_suite_document(text, file)?;
    Some(Json::Object(document.into_iter().collect()))
}

fn rewritten(text: &str, file: &str, wanted: &Json) -> Result<String> {
    let wanted = wanted.as_object().unwrap().clone().into_iter().collect();
    rewrite_suite_text(text, file, &wanted)
}

#[track_caller]
fn edited_in(text: &str, file: &str, change: impl FnOnce(&mut Json)) -> String {
    let mut document = read(text, file).unwrap();
    change(&mut document);
    let next = rewritten(text, file, &document).unwrap();
    assert_eq!(read(&next, file), Some(document));
    next
}

#[track_caller]
fn edited(change: impl FnOnce(&mut Json)) -> String {
    edited_in(FILE, "refunds.yaml", change)
}

#[track_caller]
fn holds(text: &str, part: &str) {
    assert!(text.contains(part), "{part:?} is not in:\n{text}");
}

fn items(list: &mut Json) -> &mut Vec<Json> {
    list.as_array_mut().unwrap()
}

fn remove(object: &mut Json, key: &str) {
    object.as_object_mut().unwrap().shift_remove(key).unwrap();
}

#[test]
fn is_the_same_bytes_when_nothing_changed() {
    assert_eq!(edited(|_| ()), FILE);
}

#[test]
fn changes_one_value_and_nothing_around_it() {
    let later = edited(|d| d["cases"][0]["vars"]["days"] = json!(41));
    assert_eq!(later, FILE.replace("days: 40", "days: 41"));
    let more = edited(|d| d["repeats"] = json!(5));
    assert_eq!(more, FILE.replace("repeats: 4", "repeats: 5"));
}

#[test]
fn adds_and_removes_a_case_with_every_comment_that_is_not_that_cases_own() {
    let added = edited(|d| items(&mut d["cases"]).push(json!({ "id": "new", "vars": { "question": "a\nb" } })));
    assert!(added.starts_with(FILE.split("repeats:").next().unwrap()), "{added}");
    let removed = edited(|d| drop(items(&mut d["cases"]).remove(1)));
    let gift = "  - id: gift\n    vars: { question: Can I return a gift? }\n";
    assert_eq!(removed, FILE.replace(gift, ""));
}

#[test]
fn moves_a_case_with_what_was_written_about_it() {
    let moved = edited(|d| items(&mut d["cases"]).reverse());
    assert!(moved.find("- id: gift") < moved.find("- id: late"), "{moved}");
    holds(&moved, "question: 'Where is my refund?'   # their words");
    // Above the first item, a comment may be about the whole list, so it stays there.
    holds(&moved, "cases:\n  # From the March complaint.\n");
}

#[test]
fn keeps_a_cases_comments_when_its_id_changes() {
    let renamed = edited(|d| d["cases"][0]["id"] = json!("very-late"));
    assert_eq!(renamed, FILE.replace("id: late", "id: \"very-late\""));
}

#[test]
fn writes_text_of_several_lines_as_lines() {
    let longer = edited(|d| d["graders"][1]["rubric"] = json!("Is it polite?\nIs it true?\n\nIs it kind?\n"));
    let lines = "    rubric: |\n      Is it polite?\n      Is it true?\n\n      Is it kind?\n    artifacts: [answer]\n";
    holds(&longer, lines);
    let shorter = edited(|d| d["graders"][1]["rubric"] = json!("Is it polite?"));
    holds(&shorter, "rubric: Is it polite?\n    artifacts");
    let named = edited(|d| d["name"] = json!("x"));
    holds(&named, "name: \"x\" # shown in the list");
}

#[test]
fn keeps_the_comments_where_only_the_whole_document_can_be_written_again() {
    let next = edited(|d| {
        d["target"] = json!({ "workflow": "other", "version": "2" });
        d["cases"][1]["vars"]["question"] = json!("And\nnow?");
        remove(&mut d["graders"][0], "id");
        d["graders"][0]["id"] = json!("done");
        remove(&mut d["cases"][0], "vars");
    });
    for comment in [
        "# Why this suite is here.",
        "# shown in the list",
        "# The run has to end well.",
        "# From the March complaint.",
    ] {
        holds(&next, comment);
    }
}

#[test]
fn does_many_things_at_once_and_says_exactly_what_was_asked() {
    edited(|d| {
        let [late, gift] = [0, 1].map(|i| d["cases"][i].clone());
        let mut graded = late;
        graded["graders"] = json!([{ "id": "g", "type": "outcome" }]);
        d["cases"] = json!([{ "id": "z" }, gift, { "id": "y", "vars": {} }, graded]);
        d["graders"] = json!([d["graders"][1]]);
        d["graders"][0]["artifacts"] = json!(["one", "answer", "two"]);
        d["variants"] = json!([{ "id": "baseline" }, { "id": "b", "overrides": { "roles": { "critic": "a" } } }]);
        remove(d, "repeats");
        d["limits"] = json!({ "maxCostUsd": 2.5 });
    });
}

#[test]
fn empties_and_fills_lists() {
    let none = edited(|d| d["cases"] = json!([]));
    assert_eq!(read(&none, "a.yaml").unwrap()["cases"], json!([]));
    edited_in(&none, "refunds.yaml", |d| {
        d["cases"] = json!([{ "id": "a" }, { "id": "b" }]);
    });
}

#[test]
fn changes_a_value_used_in_two_places_in_neither_of_them() {
    let shared = "id: a\ntarget: { workflow: w }\ncases:\n  - id: x\n    vars: &v { q: 1 }\n  - id: y\n    vars: *v\n";
    let mut wanted = read(shared, "a.yaml").unwrap();
    wanted["cases"][0]["vars"]["q"] = json!(2);
    let refused = rewritten(shared, "a.yaml", &wanted).unwrap_err();
    holds(refused.message(), "without changing something else");
    edited_in(shared, "a.yaml", |d| d["repeats"] = json!(2));
}

#[test]
fn keeps_a_json_suites_order_and_indent() {
    let text = "{\n    \"name\": \"N\",\n    \"id\": \"a\",\n    \"cases\": [{ \"vars\": {}, \"id\": \"x\" }]\n}\n";
    let next = edited_in(text, "a.json", |d| {
        d["name"] = json!("M");
        d["repeats"] = json!(2);
    });
    let start = "{\n    \"name\": \"M\",\n    \"id\": \"a\",\n    \"cases\": [";
    assert!(next.starts_with(start), "{next}");
    assert!(next.find("\"vars\"") < next.find("\"x\""), "{next}");
    assert!(next.ends_with("\"repeats\": 2\n}\n"), "{next}");
}

#[test]
fn stays_quick_on_a_large_suite() {
    let words = "word ".repeat(400);
    let cases = (0..200).map(|i| json!({ "id": format!("c-{i}"), "vars": { "text": words } }));
    let cases: Json = cases.collect();
    let suite = json!({ "id": "a", "cases": cases });
    let suite = suite.as_object().unwrap().clone().into_iter().collect();
    let text = format!("# kept\n{}", new_suite_text(&suite, "a.yaml").unwrap());
    let started = Instant::now();
    let next = edited_in(&text, "a.yaml", |d| {
        for case in items(&mut d["cases"]) {
            case["vars"]["n"] = json!(1);
        }
    });
    holds(&next, "# kept");
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
}

#[test]
fn reads_nothing_as_a_document_that_is_not_a_map() {
    for text in ["- a\n", "a: [\n", "", "text"] {
        assert_eq!(read(text, "a.yaml"), None, "{text}");
    }
    assert_eq!(read("{", "a.json"), None);
}

fn answered(text: Result<String>) -> Answer {
    match text {
        Ok(text) => Answer::json(&text),
        Err(error) => {
            let details = error.details().map(js::stringify);
            Answer::error(Some(error.code().as_str()), error.message(), details.as_deref())
        }
    }
}

#[test]
fn rewrites_random_suites_as_typescript_does() {
    orrery_vectors::load("server/suite-documents.rewrite").check(|case| {
        let input: Json = case.input();
        let of = |name: &str| input[name].as_str().unwrap();
        answered(rewritten(of("text"), of("file"), &input["wanted"]))
    });
    orrery_vectors::load("server/suite-documents.new").check(|case| {
        let input: Json = case.input();
        let document = input["document"].as_object().unwrap().clone().into_iter().collect();
        answered(new_suite_text(&document, input["file"].as_str().unwrap()))
    });
}
