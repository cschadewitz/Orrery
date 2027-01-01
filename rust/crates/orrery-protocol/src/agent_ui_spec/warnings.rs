//! Advice beside a valid spec: sentence case, and no emoji.

use orrery_js::string;

use super::{Issues, UiReadNode, UiReadSpec, UiSpecIssue, UiSpecIssueCode, ui_nodes};

/// Two or more words that each start with a capital, or a long word all in capitals.
fn not_sentence_case(text: &str) -> bool {
    let words: Vec<&str> = text
        .split(' ')
        .filter(|word| orrery_js::regexp!(r"^\p{L}", "u").test(word))
        .collect();
    let shouts = |word: &&str| string::len(word) >= 4 && **word == word.to_uppercase() && **word != word.to_lowercase();
    if words.iter().any(shouts) {
        return true;
    }
    words.len() >= 3 && words.iter().all(|word| orrery_js::regexp!(r"^\p{Lu}", "u").test(word))
}

#[derive(Default)]
struct Warnings(Issues);

impl Warnings {
    fn text(&mut self, value: &str, path: &str) {
        if orrery_js::regexp!(r"\p{Extended_Pictographic}", "u").test(value) {
            let message = "Orrery's own text has no emoji; say it in words";
            self.0.add(path, UiSpecIssueCode::Emoji, message);
        }
    }

    fn heading(&mut self, value: &str, path: &str) {
        self.text(value, path);
        if not_sentence_case(value) {
            let message = "use sentence case: a capital for the first word and for names only";
            self.0.add(path, UiSpecIssueCode::SentenceCase, message);
        }
    }

    fn label(&mut self, value: Option<&String>, path: &str) {
        if let Some(value) = value {
            self.heading(value, &format!("{path}.label"));
        }
    }

    fn noun(&mut self, value: Option<&String>, path: &str) {
        if let Some(value) = value {
            self.text(value, &format!("{path}.noun"));
        }
    }

    fn empty(&mut self, value: Option<&String>, path: &str) {
        if let Some(value) = value {
            self.text(value, &format!("{path}.empty"));
        }
    }
}

pub(super) fn of(spec: &UiReadSpec) -> Vec<UiSpecIssue> {
    let mut warnings = Warnings::default();
    warnings.heading(&spec.title, "title");
    if let Some(summary) = &spec.summary {
        warnings.text(summary, "summary");
    }
    for entry in ui_nodes(&spec.root) {
        let path = &entry.path;
        match entry.node {
            UiReadNode::Section(node) => warnings.heading(&node.title, &format!("{path}.title")),
            UiReadNode::Note(node) => warnings.text(&node.text, &format!("{path}.text")),
            UiReadNode::Stat(node) => {
                warnings.label(Some(&node.label), path);
                warnings.noun(node.noun.as_ref(), path);
            }
            UiReadNode::StatusCounts(node) => warnings.label(node.label.as_ref(), path),
            UiReadNode::BarList(node) => {
                warnings.noun(node.noun.as_ref(), path);
                warnings.empty(node.empty.as_ref(), path);
            }
            UiReadNode::Table(node) => {
                for (index, column) in node.columns.iter().enumerate() {
                    warnings.label(Some(&column.label), &format!("{path}.columns[{index}]"));
                }
                warnings.empty(node.empty.as_ref(), path);
            }
            UiReadNode::List(node) => warnings.empty(node.empty.as_ref(), path),
            UiReadNode::KeyValue(node) => {
                for (index, pair) in node.pairs.iter().enumerate() {
                    warnings.label(Some(&pair.label), &format!("{path}.pairs[{index}]"));
                }
            }
            UiReadNode::Timeline(node) => {
                warnings.label(node.label.as_ref(), path);
                warnings.noun(node.noun.as_ref(), path);
                warnings.empty(node.empty.as_ref(), path);
            }
            UiReadNode::WorkflowGraph(node) => {
                warnings.label(node.label.as_ref(), path);
                warnings.empty(node.empty.as_ref(), path);
            }
            UiReadNode::DependencyGraph(node) => {
                warnings.label(node.label.as_ref(), path);
                warnings.empty(node.empty.as_ref(), path);
            }
            UiReadNode::Stack(_) | UiReadNode::Grid(_) | UiReadNode::Placeholder(_) => {}
        }
    }
    warnings.0.done()
}
