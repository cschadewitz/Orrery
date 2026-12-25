//! `ArtifactStore`: content-addressed blob storage plus an index of artifact metadata. The engine
//! decides ids and versions; the store just persists.
//!
//! **A blob is bytes** (#226). There are two ways to read one back, because there are two kinds of
//! caller: `content(id)` decodes UTF-8 and returns a string, which is unchanged for every text
//! artifact, and `bytes(id)` returns the blob untouched, for a caller that knows it is not text.
//! The index says which one is meaningful: `mediaType` is the producer's claim about the body and
//! `size` is how big it is.

use async_trait::async_trait;
use orrery_base::Result;

use crate::pending::Artifact;

/// A field that is `None` or empty matches everything.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArtifactQuery {
    pub run_id: Option<String>,
    pub kind: Option<String>,
    pub name: Option<String>,
}

#[async_trait(?Send)]
pub trait ArtifactStore {
    /// `content` is the body's bytes. For a string that is its UTF-8, from
    /// [`orrery_js::string::to_utf8`].
    async fn put(&self, artifact: Artifact, content: Vec<u8>) -> Result<()>;
    async fn get(&self, id: &str) -> Result<Option<Artifact>>;
    /// The body decoded as UTF-8. Text callers want this; on a binary artifact it is mojibake,
    /// honestly.
    async fn content(&self, id: &str) -> Result<String>;
    /// The body exactly as it was put, byte for byte.
    async fn bytes(&self, id: &str) -> Result<Vec<u8>>;
    async fn list(&self, query: ArtifactQuery) -> Result<Vec<Artifact>>;
}
