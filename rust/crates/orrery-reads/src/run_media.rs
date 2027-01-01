//! Looks up a picture or recording an agent returned (#2536) by the run and the media id its
//! `agent.update` gave it, for `files.stat` and `files.read` of a `media` ref. Whether the caller may
//! see the run is the caller's to check first; this checks that the run is the one that names it.
//! `list_run_media` answers which ones a run names (#2547), under the same condition.
//!
//! From packages/daemon/src/run-media.ts.

use std::collections::HashSet;
use std::rc::Rc;

use orrery_base::Result;
use orrery_js::number::MAX_SAFE_INTEGER;
use orrery_model::{AGENT_MEDIA_ID, AgentMedia, OrreryEvent, OrreryEventPayload};
use orrery_store::{EventRange, Stores};

pub struct RunMedia {
    /// What the agent called it, else a name after its type. Untrusted text, without folders.
    pub name: String,
    /// Checked against the first bytes when it was kept; else `application/octet-stream`.
    pub media_type: String,
    pub size: i64,
    pub content_hash: String,
    /// Exactly the bytes with that hash; `None` when the store no longer has them whole.
    pub bytes: Option<Vec<u8>>,
    /// The identity of the file the bytes are in, taken before they were read.
    pub stored: Option<String>,
}

/// Whether these can name media at all. Both come from a client.
pub fn may_name_media(run_id: &str, media_id: &str) -> bool {
    is_run_id(run_id) && AGENT_MEDIA_ID.test(media_id)
}

/// What the agent called it, else a name after its type. Untrusted text.
pub fn media_name(media: &AgentMedia) -> String {
    let named = media.name.clone();
    named.unwrap_or_else(|| name_for_type(&media.media_type).to_owned())
}

/// What may become a file name in the store: `/^[A-Za-z0-9_-]{1,128}$/`.
fn is_run_id(run_id: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-');
    (1..=128).contains(&run_id.len()) && run_id.bytes().all(plain)
}

fn name_for_type(media_type: &str) -> &'static str {
    match media_type {
        "image/png" => "image.png",
        "image/jpeg" => "image.jpg",
        "image/gif" => "image.gif",
        "image/webp" => "image.webp",
        "audio/mpeg" => "audio.mp3",
        "audio/wav" => "audio.wav",
        "audio/ogg" => "audio.ogg",
        _ => "file",
    }
}

fn named<'a>(event: &'a OrreryEvent, media_id: &str) -> Option<&'a AgentMedia> {
    match &event.payload {
        OrreryEventPayload::AgentUpdate(update) => {
            let media = update.update.media.iter().flatten();
            media.into_iter().find(|media| media.id == media_id)
        }
        _ => None,
    }
}

/// The media `media_id` if an event of `run_id` names it. `None` otherwise, the same whether the run
/// does not exist, or another run names it, or nothing does.
pub async fn read_run_media(stores: &Stores, run_id: &str, media_id: &str) -> Result<Option<RunMedia>> {
    if !may_name_media(run_id, media_id) {
        return Ok(None);
    }
    let wanted = media_id.to_owned();
    let range = EventRange {
        types: Some(vec!["agent.update".to_owned()]),
        record_holds: Some(media_id.to_owned()),
        matches: Some(Rc::new(move |event| Ok(named(event, &wanted).is_some()))),
        limit: Some(1),
        ..EventRange::default()
    };
    let events = stores.events.read_range(run_id, range).await?;
    let Some(media) = events.first().and_then(|event| named(event, media_id)) else {
        return Ok(None);
    };
    let (stored, bytes) = match &stores.media {
        Some(store) => {
            let stored = store.identity(&media.content_hash).await?;
            (stored, store.read(&media.content_hash).await?)
        }
        None => (None, None),
    };
    Ok(Some(RunMedia {
        name: media_name(media),
        media_type: media.media_type.clone(),
        size: media.size,
        content_hash: media.content_hash.clone(),
        bytes,
        stored,
    }))
}

/// One media a run's log names, without the agent's own name for it, which nothing has redacted.
#[derive(Clone, Debug, PartialEq)]
pub struct ListedRunMedia {
    pub media_id: String,
    /// After its type (`image.png`). `files.stat` answers what the agent called it.
    pub name: &'static str,
    pub media_type: String,
    pub size: i64,
    pub step_run_id: String,
    pub at: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunMediaList {
    /// Newest first.
    pub media: Vec<ListedRunMedia>,
    /// The run names others too.
    pub more: bool,
}

/// The newest `limit` media `run_id` names.
pub async fn list_run_media(stores: &Stores, run_id: &str, limit: usize) -> Result<RunMediaList> {
    if !is_run_id(run_id) {
        return Ok(RunMediaList::default());
    }
    let names_some = |event: &OrreryEvent| match &event.payload {
        OrreryEventPayload::AgentUpdate(update) => update.update.media.as_ref().is_some_and(|media| !media.is_empty()),
        _ => false,
    };
    let range = EventRange {
        types: Some(vec!["agent.update".to_owned()]),
        // As a `media` that is not empty is written; `matches` decides.
        record_holds: Some("\"media\":[{".to_owned()),
        matches: Some(Rc::new(move |event| Ok(names_some(event)))),
        before: Some(MAX_SAFE_INTEGER),
        limit: Some(limit as i64 + 1),
        ..EventRange::default()
    };
    let events = stores.events.read_range(run_id, range).await?;
    let mut seen = HashSet::new();
    let mut media = Vec::new();
    for event in events.iter().rev() {
        let OrreryEventPayload::AgentUpdate(update) = &event.payload else {
            continue;
        };
        for named in update.update.media.iter().flatten().rev() {
            if seen.insert(named.id.as_str()) {
                media.push(ListedRunMedia {
                    media_id: named.id.clone(),
                    name: name_for_type(&named.media_type),
                    media_type: named.media_type.clone(),
                    size: named.size,
                    step_run_id: update.step_run_id.clone(),
                    at: event.at.clone(),
                });
            }
        }
    }
    let more = media.len() > limit;
    media.truncate(limit);
    Ok(RunMediaList { media, more })
}
