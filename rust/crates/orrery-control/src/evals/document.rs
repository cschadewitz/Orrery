//! A suite's file and its document (#2476): read as it was written, and changed only where the
//! document differs, so that a suite kept by hand keeps its comments, its order and its layout.
//!
//! The difference is worked out here and not taken from the client. Cases, variants and graders are
//! matched by their id, so one that was moved keeps what was written about it. Each change is first
//! made in the text itself; where the layout does not allow that, the YAML document is changed and
//! written out again, which keeps the comments and may respace the rest. Whatever way it went, the
//! new text has to read back as exactly the document that was asked for, or it is refused.

use std::collections::{HashMap, HashSet};
use std::slice;

use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result, json};
use orrery_config::config_collection_edits::lower_config_edits;
use orrery_js::json::{self as js, Exotic};
use orrery_js::regexp;
use orrery_js::string::{len, trim, trim_start};
use orrery_protocol::{
    ConfigEditIntent, ConfigEditIntentInsert, ConfigEditIntentMove, ConfigEditIntentRemove, ConfigEditIntentSet,
    ConfigEditPathItem, EvalSuiteDocument,
};
use orrery_yaml::{Document, Key, Node, Object, ParseOptions, ScalarType, TokenType, Value, WriteOptions};

const FORMAT: WriteOptions = WriteOptions { line_width: 0 };
/// Changes times characters. Each change made in the text reads the whole of it again, so past this
/// the file is written once from its YAML document instead.
const SPLICE_BUDGET: usize = 500_000;

/// An object that is no list, one of a class included.
fn is_object(value: &Value) -> bool {
    value.is_object_like() && value.as_array().is_none()
}

/// The object's own fields. One of a class has none.
fn fields(value: &Value) -> impl Iterator<Item = (&String, &Value)> {
    value.as_object().into_iter().flat_map(Object::iter)
}

fn id_of(value: &Value) -> Option<&str> {
    value.get("id")?.as_str()
}

fn refused(message: &str, reason: &str) -> OrreryError {
    let issues = json!([{ "path": "", "message": message }]);
    OrreryError::new(ErrorCode::EvalInvalid, message).with_details(json!({ "issues": issues, "reason": reason }))
}

/// What the text says, when that is an object. What a parser has to say of a text that is not even its
/// format is dropped: it quotes the text, which may hold a protected value.
fn read(text: &str, file: &str) -> Option<Value> {
    let value = if file.ends_with(".json") {
        Value::from(js::parse(text).ok()?)
    } else {
        orrery_yaml::parse_value(text).ok()?
    };
    Some(value).filter(is_object)
}

/// The file's text as a document. `None`: it is not one, and only an editor can put it right.
pub fn read_suite_document(text: &str, file: &str) -> Option<EvalSuiteDocument> {
    let value = read(text, file)?.into_json();
    // An ordered map or a set at the top has no fields.
    let whole = Exotic::of(&value).is_none();
    let fields = value.as_object().filter(|_| whole).cloned().unwrap_or_default();
    Some(fields.into_iter().collect())
}

fn written(value: impl Into<Value>) -> Result<String> {
    Ok(Document::new(value).write_with(FORMAT)?)
}

/// The text of a new suite file, in the format its name says.
pub fn new_suite_text(document: &EvalSuiteDocument, file: &str) -> Result<String> {
    if file.ends_with(".json") {
        return Ok(format!("{}\n", js::stringify_indent(document, 2)));
    }
    written(value_of(document))
}

fn value_of(document: &EvalSuiteDocument) -> Json {
    Json::Object(document.clone().into_iter().collect::<JsonObject>())
}

/// `text` changed to say `wanted`, and nothing else that it need not change.
pub fn rewrite_suite_text(text: &str, file: &str, wanted: &EvalSuiteDocument) -> Result<String> {
    let Some(before) = read(text, file) else {
        let message = "the file cannot be read as a suite, so it can only be put right by hand";
        return Err(refused(message, "unreadable"));
    };
    let wanted = Value::from(value_of(wanted));
    if before == wanted {
        return Ok(text.to_owned());
    }
    if file.ends_with(".json") {
        let indent = regexp!(r"^[{[]\r?\n([ \t]+)").exec(trim_start(text));
        let indent = indent.as_ref().and_then(|found| found.get(1));
        let indent = indent.unwrap_or(if trim(text).contains('\n') { "  " } else { "" });
        let whole = js::stringify_indent_with(&in_order_of(Some(&before), &wanted).into_json(), indent);
        return Ok(whole + if text.ends_with('\n') { "\n" } else { "" });
    }
    let mut edits = Vec::new();
    changes(&before, &wanted, &[], &mut edits);
    let next = if edits.len().saturating_mul(len(text)) > SPLICE_BUDGET {
        reprinted(text, &edits)
    } else {
        let one = |text: String, edit| splice(&text, edit).or_else(|| reprinted(&text, slice::from_ref(edit)));
        edits.iter().try_fold(text.to_owned(), one)
    };
    next.filter(|next| read(next, file).as_ref() == Some(&wanted))
        .ok_or_else(|| {
            let message = "this change cannot be made to the file without changing something else in it, such as a value used in two places. Make it in an editor";
            refused(message, "layout")
        })
}

/// The keys `before` had, in its order, then the new ones. The same for whatever is inside.
fn in_order_of(before: Option<&Value>, wanted: &Value) -> Value {
    if let (Some(had), Some(items)) = (before.and_then(Value::as_array), wanted.as_array()) {
        let known: HashMap<&str, &Value> = had.iter().filter_map(|item| Some((id_of(item)?, item))).collect();
        let was = |i: usize, item| id_of(item).and_then(|id| known.get(id).copied()).or_else(|| had.get(i));
        let items = items.iter().enumerate();
        return Value::Array(items.map(|(i, item)| in_order_of(was(i, item), item)).collect());
    }
    let Some(before) = before.filter(|before| is_object(before) && is_object(wanted)) else {
        return wanted.clone();
    };
    let kept = fields(before).filter_map(|(key, _)| Some((key, wanted.get(key)?)));
    let mut ordered = Object::new();
    for (key, value) in kept.chain(fields(wanted)) {
        if !ordered.contains_key(key) {
            ordered.insert(key, in_order_of(before.get(key), value));
        }
    }
    ordered.into()
}

fn below(path: &[ConfigEditPathItem], step: ConfigEditPathItem) -> Vec<ConfigEditPathItem> {
    path.iter().cloned().chain([step]).collect()
}

fn key_below(path: &[ConfigEditPathItem], key: &str) -> Vec<ConfigEditPathItem> {
    below(path, ConfigEditPathItem::String(key.to_owned()))
}

fn item_below(path: &[ConfigEditPathItem], index: usize) -> Vec<ConfigEditPathItem> {
    below(path, ConfigEditPathItem::Number(index as i64))
}

fn set(path: Vec<ConfigEditPathItem>, value: &Value) -> ConfigEditIntent {
    let value = value.clone().into_json();
    ConfigEditIntentSet { path, value }.into()
}

fn remove(path: Vec<ConfigEditPathItem>) -> ConfigEditIntent {
    ConfigEditIntentRemove { path }.into()
}

fn insert(path: &[ConfigEditPathItem], index: usize, value: &Value) -> ConfigEditIntent {
    ConfigEditIntentInsert {
        path: path.to_vec(),
        index: index as i64,
        value: value.clone().into_json(),
    }
    .into()
}

/// The edits that turn `before` into `wanted`, each worked out for the state the ones before it leave.
fn changes(before: &Value, wanted: &Value, path: &[ConfigEditPathItem], edits: &mut Vec<ConfigEditIntent>) {
    if before == wanted {
        return;
    }
    if is_object(before) && is_object(wanted) {
        let gone = fields(before).filter(|(key, _)| wanted.get(key).is_none());
        edits.extend(gone.map(|(key, _)| remove(key_below(path, key))));
        for (key, value) in fields(wanted) {
            let path = key_below(path, key);
            match before.get(key) {
                Some(before) => changes(before, value, &path, edits),
                None => edits.push(set(path, value)),
            }
        }
    } else if let (Some(before), Some(wanted)) = (before.as_array(), wanted.as_array()) {
        list_changes(before, wanted, path, edits);
    } else {
        edits.push(set(path.to_vec(), wanted));
    }
}

/// The ids of a list in which every item has one of its own.
fn ids_of(list: &[Value]) -> Option<HashSet<&str>> {
    let ids: HashSet<&str> = list.iter().map(id_of).collect::<Option<_>>()?;
    (ids.len() == list.len()).then_some(ids)
}

fn list_changes(before: &[Value], wanted: &[Value], path: &[ConfigEditPathItem], edits: &mut Vec<ConfigEditIntent>) {
    let mut now: Vec<&Value> = before.iter().collect();
    if let (Some(had), Some(ids)) = (ids_of(before), ids_of(wanted)) {
        let listed = |ids: &HashSet<&str>, item: &Value| id_of(item).is_some_and(|id| ids.contains(id));
        // One whose id is gone where a new id now stands was renamed, unless it was moved as well.
        let renamed = |i: usize| wanted.get(i).is_some_and(|item| !listed(&had, item));
        for i in (0..now.len()).rev() {
            if !listed(&ids, now[i]) && !(before.len() == wanted.len() && renamed(i)) {
                now.remove(i);
                edits.push(remove(item_below(path, i)));
            }
        }
        for (i, item) in wanted.iter().enumerate() {
            let from = now.iter().position(|known| id_of(known) == id_of(item));
            let takes_place = now.get(i).is_some_and(|known| !listed(&ids, known));
            if from.is_none() && !takes_place {
                now.insert(i.min(now.len()), item);
                edits.push(insert(path, i, item));
                continue;
            }
            if let Some(from) = from.filter(|from| *from > i) {
                let moved = now.remove(from);
                now.insert(i, moved);
                let (path, from, to) = (path.to_vec(), from as i64, i as i64);
                edits.push(ConfigEditIntentMove { path, from, to }.into());
            }
            if let Some(known) = now.get_mut(i) {
                changes(known, item, &item_below(path, i), edits);
                *known = item;
            }
        }
        edits.extend((wanted.len()..now.len()).rev().map(|i| remove(item_below(path, i))));
        return;
    }
    let same = |(a, b): &(&Value, &Value)| a == b;
    let start = before.iter().zip(wanted).take_while(same).count();
    let most = before.len().min(wanted.len()) - start;
    let tail = before.iter().rev().zip(wanted.iter().rev());
    let tail = tail.take(most).take_while(same).count();
    let (had, wants) = (before.len() - tail, wanted.len() - tail);
    for i in start..had.min(wants) {
        changes(&before[i], &wanted[i], &item_below(path, i), edits);
    }
    edits.extend((wants.max(start)..had).rev().map(|i| remove(item_below(path, i))));
    let added = wanted.iter().enumerate().take(wants).skip(had.max(start));
    edits.extend(added.map(|(i, item)| insert(path, i, item)));
}

fn parsed(text: &str) -> Document {
    Document::parse(text, ParseOptions::default())
}

/// One edit made in the text, or `None` where that cannot be done or does not say what it should.
fn splice(text: &str, edit: &ConfigEditIntent) -> Option<String> {
    let mut doc = parsed(text);
    change(&mut doc, edit)?;
    let expected = doc.to_js().ok()?;
    let next = lines(text, edit).or_else(|| lower_config_edits(text, slice::from_ref(edit)).ok())?;
    let after = parsed(&next);
    (after.errors.is_empty() && after.to_js().ok()? == expected).then_some(next)
}

/// Text of several lines, or text in place of such, written as YAML writes it: `|` and the lines.
fn lines(text: &str, edit: &ConfigEditIntent) -> Option<String> {
    let ConfigEditIntent::Set(edit) = edit else { return None };
    let value = edit.value.as_str()?;
    let options = ParseOptions {
        keep_source_tokens: true,
    };
    let doc = Document::parse(text, options);
    let (ConfigEditPathItem::String(key), above) = edit.path.split_last()? else {
        return None;
    };
    let parent = doc.get_in(&keys(above))?;
    let parent = parent.as_map()?;
    let indent = {
        let data = parent.borrow();
        let source = data.meta.src_token.as_ref()?;
        (source.kind() == TokenType::BlockMap).then(|| source.indent())??
    };
    let old = parent.get(key)?;
    let style = old.as_scalar()?.borrow().style;
    let [from, to, _] = old.range()?;
    let block = matches!(style, Some(ScalarType::BlockLiteral | ScalarType::BlockFolded));
    if !block && !value.contains('\n') {
        return None;
    }
    let rest = text[to..].split('\n').next().unwrap_or_default();
    // A comment after the old value has nowhere to stand beside several lines.
    if !block && !trim(rest).is_empty() {
        return None;
    }
    let indent = " ".repeat(indent);
    let whole = written(json!({ "k": value })).ok()?;
    let mut new = String::new();
    for (i, line) in whole.strip_prefix("k: ")?.split('\n').enumerate() {
        if i > 0 {
            new.push('\n');
            if !line.is_empty() {
                new.push_str(&indent);
            }
        }
        new.push_str(line);
    }
    if !block && new.ends_with('\n') {
        new.pop();
    }
    Some([&text[..from], &new, &text[to..]].concat())
}

/// The edits made to the YAML document, and that written out: comments stay, spacing may not. `None`
/// where the document has no such place.
fn reprinted(text: &str, edits: &[ConfigEditIntent]) -> Option<String> {
    let mut doc = parsed(text);
    for edit in edits {
        change(&mut doc, edit)?;
    }
    doc.write_with(FORMAT).ok()
}

fn keys(path: &[ConfigEditPathItem]) -> Vec<Key> {
    let key = |item: &ConfigEditPathItem| match item {
        ConfigEditPathItem::String(key) => Key::String(key.clone()),
        ConfigEditPathItem::Number(index) => Key::Number(*index as f64),
    };
    path.iter().map(key).collect()
}

/// One edit made to the YAML document, comments and all. `None` where the document has no such place.
fn change(doc: &mut Document, edit: &ConfigEditIntent) -> Option<()> {
    let path = keys(edit.path());
    let shared = |i| matches!(doc.get_in(&path[..i]), Some(Node::Alias(_)));
    if (1..=path.len()).any(shared) {
        return None;
    }
    let list = || doc.get_in(&path)?.as_seq().cloned();
    match edit {
        ConfigEditIntent::Set(edit) => match doc.get_in(&path) {
            Some(Node::Scalar(old)) if !edit.value.is_object() && !edit.value.is_array() => {
                old.borrow_mut().value = Value::from(&edit.value);
            }
            _ => {
                let node = doc.create_node(&edit.value);
                doc.set_in(&path, node).ok()?;
            }
        },
        ConfigEditIntent::Remove(_) => {
            doc.delete_in(&path).ok().filter(|deleted| *deleted)?;
        }
        ConfigEditIntent::Insert(edit) => {
            let node = doc.create_node(&edit.value);
            let list = list()?;
            let items = &mut list.borrow_mut().items;
            let at = usize::try_from(edit.index).ok()?.min(items.len());
            items.insert(at, node);
        }
        ConfigEditIntent::Move(edit) => {
            let list = list()?;
            let items = &mut list.borrow_mut().items;
            let from = usize::try_from(edit.from).ok().filter(|from| *from < items.len())?;
            let moved = items.remove(from);
            let to = usize::try_from(edit.to).ok()?.min(items.len());
            items.insert(to, moved);
        }
    }
    Some(())
}
