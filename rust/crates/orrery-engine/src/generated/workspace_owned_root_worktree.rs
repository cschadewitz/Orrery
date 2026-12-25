//! Generated from packages/engine/src/workspace/owned-root-worktree.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    pub run_id: String,
    pub repo: String,
    pub common_dir: String,
    pub base_commit: String,
    pub branch: String,
    pub path: String,
    /// The named ref the run was given (#883), fetched once; `baseCommit` is what it named then.
    pub r#ref: Option<String>,
    /// The object the ref named when checked and fetched (an annotated tag's tag object, else `baseCommit`).
    pub ref_object: Option<String>,
}

impl Serialize for Receipt {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("repo", &self.repo)?;
        map.serialize_entry("commonDir", &self.common_dir)?;
        map.serialize_entry("baseCommit", &self.base_commit)?;
        map.serialize_entry("branch", &self.branch)?;
        map.serialize_entry("path", &self.path)?;
        if let Some(value) = &self.r#ref {
            map.serialize_entry("ref", value)?;
        }
        if let Some(value) = &self.ref_object {
            map.serialize_entry("refObject", value)?;
        }
        map.end()
    }
}

impl Receipt {
    pub const VERSION: i64 = 1;
}

impl Receipt {
    /// The fields without a default. The others have theirs.
    pub fn new(
        run_id: String,
        repo: String,
        common_dir: String,
        base_commit: String,
        branch: String,
        path: String,
    ) -> Self {
        Self {
            run_id,
            repo,
            common_dir,
            base_commit,
            branch,
            path,
            r#ref: None,
            ref_object: None,
        }
    }
}

/// `Receipt`
pub static RECEIPT_SCHEMA: Schema = Schema::at(&super::GRAPH, 6);
orrery_schema::parsed!(Receipt, RECEIPT_SCHEMA);
