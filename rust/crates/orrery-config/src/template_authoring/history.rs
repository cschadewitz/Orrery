//! Which revisions of a template were saved here, and which generation applied them.

use std::path::Path;

use indexmap::IndexMap;
use orrery_base::{Json, OrreryError, Result, json};
use orrery_core::util::legacy_names::path_in_place;
use orrery_js::json as js;
use orrery_js::{date, string};
use orrery_protocol::TemplateHistoryResult;
use orrery_protocol::generated::templates::{Identity, TEMPLATE_HISTORY_RESULT_SCHEMA, TemplateHistoryResultEntries};
use orrery_schema::Kind;
use orrery_sys::fs;
use serde::Serialize;

use super::catalog::Mode;
use super::{Templates, text, text_if_present};
use crate::Check;
use crate::refusals::{invalid, stale};
use crate::source_files::{MAX_TEXT, atomic_source};

/// A revision of the template whose source has this key.
#[derive(Clone, Debug, Serialize)]
struct Entry {
    key: String,
    #[serde(flatten)]
    revision: TemplateHistoryResultEntries,
}

/// The history file with some of its rows changed.
pub(super) struct Rekeyed {
    pub path: String,
    pub text: String,
    pub previous: String,
}

fn malformed() -> OrreryError {
    invalid("Template history metadata is invalid.")
}

fn entry(row: &Json) -> Result<Entry> {
    let Some(Json::String(key)) = row.get("key") else {
        return Err(malformed());
    };
    let entries = TEMPLATE_HISTORY_RESULT_SCHEMA
        .field("entries")
        .map(|entries| &entries.node().kind);
    let Some(Kind::Array(schema)) = entries else {
        unreachable!("a history's entries are a list");
    };
    Ok(Entry {
        key: key.clone(),
        revision: schema.read(row)?,
    })
}

impl Templates {
    /// A workspace with only the history's name from before the rename keeps using it.
    fn history_path(&self) -> String {
        let path = path_in_place(
            Path::new(self.base_dir()),
            ".orrery-template-history.json",
            ".orca-template-history.json", // rename-keep: the history's name before the rename
        );
        path.to_string_lossy().into_owned()
    }

    async fn history_entries(&self) -> Result<Vec<Entry>> {
        let text = match text(&self.history_path()).await {
            Err(error) if error.is_errno("ENOENT") => return Ok(Vec::new()),
            text => text?,
        };
        let Json::Array(rows) = js::parse(&text).map_err(OrreryError::foreign)? else {
            return Err(malformed());
        };
        rows.iter().map(entry).collect()
    }

    /// Adds revisions of sources, each named by its key, that are not in the history yet.
    pub(super) async fn record_history<'a>(
        &self,
        revisions: impl IntoIterator<Item = (&'a str, &'a str)>,
        generation: Option<&str>,
    ) -> Result<()> {
        let path = self.history_path();
        let history = self.history_entries().await?;
        let none_yet = history.is_empty();
        let mut rows: IndexMap<(String, String, Option<String>), Json> = IndexMap::new();
        for entry in history {
            let row = json!(entry);
            let TemplateHistoryResultEntries {
                revision, generation, ..
            } = entry.revision;
            rows.entry((entry.key, revision, generation)).or_insert(row);
        }
        for (key, revision) in revisions {
            let at = date::now_iso();
            let row = match generation {
                Some(generation) => {
                    json!({ "key": key, "revision": revision, "generation": generation, "at": at })
                }
                None => json!({ "key": key, "revision": revision, "at": at }),
            };
            let identity = (key.to_owned(), revision.to_owned(), generation.map(str::to_owned));
            rows.entry(identity).or_insert(row);
        }
        let rows: Vec<Json> = rows.into_values().collect();
        let text = js::stringify(&rows) + "\n";
        if string::len(&text) > MAX_TEXT {
            return Err(invalid(
                "Template revision history reached its bound. Source was saved; read and reconcile before retrying.",
            ));
        }
        self.writable(&path).await?;
        let create = none_yet && fs::lstat(&path).await.is_err();
        atomic_source(&path, &text, create).await
    }

    /// The history file with the renamed template's rows moved to its new file's key, or `None` when it
    /// has none.
    pub(super) async fn rekeyed_history(&self, from: &str, to: &str) -> Result<Option<Rekeyed>> {
        let path = self.history_path();
        let Some(previous) = text_if_present(&path).await? else {
            return Ok(None);
        };
        let mut history = self.history_entries().await?;
        let mut moved = false;
        for entry in history.iter_mut().filter(|entry| entry.key == from) {
            entry.key = to.to_owned();
            moved = true;
        }
        Ok(moved.then(|| Rekeyed {
            path,
            text: js::stringify(&history) + "\n",
            previous,
        }))
    }

    pub(super) async fn history(
        &self,
        key: &str,
        target: &Identity,
        authorize: &Check,
    ) -> Result<TemplateHistoryResult> {
        authorize().await?;
        let loaded = self.loaded(target, Mode::Write).await?;
        if loaded.source(key).is_none() {
            return Err(stale("Template history source is unavailable."));
        }
        let history = self.history_entries().await?.into_iter();
        let entries = history
            .filter(|entry| entry.key == key)
            .map(|entry| entry.revision)
            .collect();
        authorize().await?;
        Ok(TemplateHistoryResult { entries })
    }
}
