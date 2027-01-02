//! Keeps the pictures and audio a run's agents returned (#2536, incubating flag `remote-files`): checks each
//! against the limits and the run's protected values, stores its bytes, and answers what the `agent.update`
//! that held them says of them. The bytes are durable before this answers, so an event that names them never
//! outlives them. An item that cannot be kept is listed as left out with the reason, and the step goes on:
//! nothing here fails.
//!
//! From packages/engine/src/run-media.ts.

use std::rc::Rc;

use orrery_base::{Clock, Promise, describe_error, json};
use orrery_contracts::agents::UpdateMedia;
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_core::util::hash::sha256_bytes;
use orrery_js::{buffer, string};
use orrery_model::agent_media::checked_media_type;
use orrery_model::{
    AGENT_MEDIA_ITEM_MAX_BYTES, AGENT_MEDIA_PER_UPDATE, AGENT_MEDIA_RUN_MAX_BYTES, AgentMedia, AgentMediaOmitted,
};
use orrery_run::run_context::RunContext;
use orrery_store::MediaStore;

const MIB: i64 = 1024 * 1024;
const PER_UPDATE: usize = AGENT_MEDIA_PER_UPDATE as usize;
/// The longest base64 text whose bytes can be within the limit.
const ITEM_MAX_CHARS: usize = (AGENT_MEDIA_ITEM_MAX_BYTES as usize).div_ceil(3) * 4;

/// What an update says of the media it held.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeptMedia {
    pub media: Option<Vec<AgentMedia>>,
    pub media_omitted: Option<Vec<AgentMediaOmitted>>,
}

/// Why one item was left out.
enum LeftOut {
    TooLarge,
    RunLimit,
    Malformed,
    Protected,
    NotStored,
    /// What the item itself said.
    Said(AgentMediaOmitted),
}

impl LeftOut {
    /// What the log says of an item of `media_type`.
    fn omitted(self, media_type: &str) -> AgentMediaOmitted {
        let (reason, why) = match self {
            LeftOut::TooLarge => (
                "tooLarge",
                format!("it is larger than {} MiB", AGENT_MEDIA_ITEM_MAX_BYTES / MIB),
            ),
            LeftOut::RunLimit => {
                let most = AGENT_MEDIA_RUN_MAX_BYTES / MIB;
                (
                    "runLimit",
                    format!("a run keeps at most {most} MiB of pictures and audio"),
                )
            }
            LeftOut::Malformed => ("malformed", "it was not valid base64".to_owned()),
            LeftOut::Protected => ("protected", "it holds a value this run protects".to_owned()),
            LeftOut::NotStored => ("notStored", "it could not be stored".to_owned()),
            LeftOut::Said(omitted) => return omitted,
        };
        let audio = media_type.to_lowercase().starts_with("audio/");
        let what = if audio { "A recording" } else { "A picture" };
        AgentMediaOmitted {
            reason: reason.to_owned(),
            detail: format!("{what} was left out: {why}."),
        }
    }
}

/// The bytes `data` encodes, or `None` when it is not plain, padded base64.
fn decoded(data: &str) -> Option<Vec<u8>> {
    let bytes = buffer::from_base64(data);
    (buffer::to_base64(&bytes) == data).then_some(bytes)
}

/// Keeps media for `run`. Every step of the run counts against the same limit.
pub struct RunMediaKeeper {
    run: Rc<RunContext>,
    store: Rc<dyn MediaStore>,
    clock: Rc<dyn Clock>,
}

impl RunMediaKeeper {
    pub fn new(run: Rc<RunContext>, store: Rc<dyn MediaStore>, clock: Rc<dyn Clock>) -> Self {
        RunMediaKeeper { run, store, clock }
    }

    pub async fn keep(&self, items: &[UpdateMedia]) -> KeptMedia {
        let mut media = Vec::new();
        let mut omitted = Vec::new();
        for item in items.iter().take(PER_UPDATE) {
            match self.keep_one(item).await {
                Ok(kept) => media.push(kept),
                Err(left_out) => omitted.push(left_out.omitted(item.media_type())),
            }
        }
        if items.len() > PER_UPDATE {
            let more = items.len() - PER_UPDATE;
            omitted.push(AgentMediaOmitted {
                reason: "tooMany".to_owned(),
                detail: format!(
                    "{more} more left out: at most {PER_UPDATE} pictures and recordings of one update are kept."
                ),
            });
        }
        KeptMedia {
            media: (!media.is_empty()).then_some(media),
            media_omitted: (!omitted.is_empty()).then_some(omitted),
        }
    }

    async fn keep_one(&self, item: &UpdateMedia) -> Result<AgentMedia, LeftOut> {
        let bytes = match item {
            UpdateMedia::Remote(item) => item.bytes.fetch().await.map_err(LeftOut::Said)?,
            UpdateMedia::Sent(item) if string::len(&item.data) > ITEM_MAX_CHARS => return Err(LeftOut::TooLarge),
            UpdateMedia::Sent(item) => decoded(&item.data).ok_or(LeftOut::Malformed)?,
        };
        if bytes.is_empty() {
            return Err(LeftOut::Malformed);
        }
        let size = bytes.len() as i64;
        if size > AGENT_MEDIA_ITEM_MAX_BYTES {
            return Err(LeftOut::TooLarge);
        }
        if self.run.holds_protected_bytes(&bytes) {
            return Err(LeftOut::Protected);
        }
        let content_hash = sha256_bytes(&bytes);
        let media_type = checked_media_type(Some(item.media_type()), &bytes).to_owned();
        if !self.write(&content_hash, bytes)?.await {
            return Err(LeftOut::NotStored);
        }
        Ok(AgentMedia {
            id: new_id_at(IdPrefix::Media, self.clock.now() as u64),
            media_type,
            size,
            content_hash,
            name: item.name().map(str::to_owned),
        })
    }

    /// Whether the bytes with this hash are stored, once that is known. Steps that return the same bytes at the
    /// same time share one write. So the space it took in the limit is given back only when no write of those
    /// bytes can still succeed.
    fn write(&self, content_hash: &str, bytes: Vec<u8>) -> Result<Promise<bool>, LeftOut> {
        let under_way = self.run.media_writes.borrow().get(content_hash).cloned();
        if let Some(write) = under_way {
            return Ok(write);
        }
        // Counted before the write, so that steps running side by side cannot pass the limit together.
        let counted = {
            let mut media = self.run.media.borrow_mut();
            let counted = media.contains_key(content_hash);
            if !counted {
                let size = bytes.len() as i64;
                if size + media.values().sum::<i64>() > AGENT_MEDIA_RUN_MAX_BYTES {
                    return Err(LeftOut::RunLimit);
                }
                media.insert(content_hash.to_owned(), size);
            }
            counted
        };
        let (run, store, hash) = (self.run.clone(), self.store.clone(), content_hash.to_owned());
        // Its own task: it begins only once it is noted below as under way.
        let write = Promise::spawn(async move {
            let stored = store.put(bytes).await;
            if let Err(error) = &stored {
                if !counted {
                    run.media.borrow_mut().shift_remove(&hash);
                }
                let said = json!({ "runId": run.id, "error": describe_error(error) });
                run.logger().warn("media an agent returned was not stored", said);
            }
            run.media_writes.borrow_mut().remove(&hash);
            stored.is_ok()
        });
        self.run
            .media_writes
            .borrow_mut()
            .insert(content_hash.to_owned(), write.clone());
        Ok(write)
    }
}
