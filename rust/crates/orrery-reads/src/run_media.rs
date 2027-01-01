//! Looks up a picture or recording an agent returned (#2536) by the run and the media id its
//! `agent.update` gave it, for `files.stat` and `files.read` of a `media` ref. Whether the caller may
//! see the run is the caller's to check first; this checks that the run is the one that names it.
//!
//! From packages/daemon/src/run-media.ts.

use std::rc::Rc;

use orrery_base::Result;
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

/// Whether these can name media at all. Both come from a client, and the first becomes a file name in the
/// store: `/^[A-Za-z0-9_-]{1,128}$/`.
pub fn may_name_media(run_id: &str, media_id: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-');
    (1..=128).contains(&run_id.len()) && run_id.bytes().all(plain) && AGENT_MEDIA_ID.test(media_id)
}

/// What the agent called it, else a name after its type. Untrusted text.
pub fn media_name(media: &AgentMedia) -> String {
    if let Some(name) = &media.name {
        return name.clone();
    }
    match &*media.media_type {
        "image/png" => "image.png",
        "image/jpeg" => "image.jpg",
        "image/gif" => "image.gif",
        "image/webp" => "image.webp",
        "audio/mpeg" => "audio.mp3",
        "audio/wav" => "audio.wav",
        "audio/ogg" => "audio.ogg",
        _ => "file",
    }
    .to_owned()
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
