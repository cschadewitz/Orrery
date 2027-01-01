//! The pictures and recordings of a delegated run, for the run that delegated it (#2543, incubating flag
//! `remote-files`). From packages/daemon/src/delegation/remote-media.ts.
//!
//! The remote's log names bytes in the remote's own store, under its ids. So an update that names any is
//! handed on with items that fetch them, and the step keeps what comes as it keeps its own agents'
//! (`RunMediaKeeper` in orrery-engine): under its limits, after its search for protected values, with ids of
//! its own. What did not come is listed as left out, with why.
//!
//! The step waits for no copy longer than [`ITEM_MS`], and once the remote run has ended for all that are left
//! together no longer than [`AFTER_END_MS`].

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{AbortController, AbortSignal, Json, OrreryError, Timeout};
use orrery_contracts::agents::{BytePieces as _, MediaFetch, RemoteMediaItem, UpdateMedia, media_file_name};
use orrery_js::json::to_value;
use orrery_js::{regexp, string};
use orrery_model::{
    AGENT_MEDIA_ID, AGENT_MEDIA_ITEM_MAX_BYTES, AGENT_MEDIA_PER_UPDATE, AgentMedia, AgentMediaOmitted,
    AgentUpdateSummary,
};
use orrery_protocol::{FILE_CONTENT_HASH_SCHEMA, MediaFileRef};
use orrery_schema::Function;
use tokio::time::Instant;

use crate::bring_binary::{cannot_send_files, files_refused};
use crate::generated::delegation_remote_media::NAMED_MEDIA_SCHEMA;
use crate::remote_file::{ConnectionCall, RemoteFileInvalid, RemoteFileLimits, RemoteFilePieces, describe_remote_file};

/// The longest one copy may take.
pub const ITEM_MS: u64 = 60_000;
/// The longest all copies left may take together once the remote run has ended.
pub const AFTER_END_MS: u64 = 60_000;

pub static FUNCTIONS: &[Function] = &[Function::is(
    "daemon/src/delegation/remote-media.ts#NamedMediaSchema",
    "b4d738fb1cad7cef",
    |media: &Json| {
        media["id"].as_str().is_some_and(|id| AGENT_MEDIA_ID.test(id))
            && FILE_CONTENT_HASH_SCHEMA.accepts(&media["contentHash"])
    },
)];

/// The media of one update, as its event carries it.
#[derive(Clone, Debug, Default)]
pub struct RelayedMedia {
    pub media: Rc<[UpdateMedia]>,
    pub media_omitted: Rc<[AgentMediaOmitted]>,
}

pub struct RemoteMediaOptions {
    /// Gives calls that reach only the enrolled daemon (`RemoteDaemonClient::proven_connections`).
    pub proven: Rc<dyn Fn() -> ConnectionCall>,
    pub sends_files: bool,
    pub run_id: String,
    pub remote_name: String,
    pub profile: String,
    /// Ends every copy: the step was cancelled, or the session closed.
    pub signal: AbortSignal,
    pub call_ms: u64,
    pub retry_ms: u64,
    pub lost: Rc<dyn Fn() -> bool>,
    /// Test seams for the two bounds.
    pub item_ms: Option<u64>,
    pub after_end_ms: Option<u64>,
}

pub struct RemoteMedia(Rc<Copies>);

struct Copies {
    options: RemoteMediaOptions,
    late: AbortController,
    /// The step's end, or too long after the remote run's.
    signal: AbortSignal,
    timer: RefCell<Option<Timeout>>,
}

impl RemoteMedia {
    pub fn new(options: RemoteMediaOptions) -> Self {
        let late = AbortController::new();
        RemoteMedia(Rc::new(Copies {
            signal: AbortSignal::any([&options.signal, &late.signal()]),
            options,
            late,
            timer: RefCell::default(),
        }))
    }

    /// What `update` names, as items to fetch, and what the remote had left out itself. Nothing is asked yet.
    pub fn of(&self, update: &AgentUpdateSummary) -> RelayedMedia {
        let named = listed(&update.media).filter(|entry| NAMED_MEDIA_SCHEMA.accepts(&to_value(entry)));
        let omitted = listed(&update.media_omitted).map(|omitted| AgentMediaOmitted {
            reason: line(&omitted.reason, 64),
            detail: line(&omitted.detail, 300),
        });
        RelayedMedia {
            media: named.map(|entry| self.item(entry)).collect(),
            media_omitted: omitted.collect(),
        }
    }

    /// The remote run ended: from now on the step waits only for copies.
    pub fn ended(&self) {
        self.0.timer.borrow_mut().get_or_insert_with(|| {
            let late = Rc::downgrade(&self.0);
            Timeout::new(self.0.options.after_end_ms.unwrap_or(AFTER_END_MS), move || {
                if let Some(copies) = late.upgrade() {
                    copies.late.abort_default();
                }
            })
        });
    }

    fn item(&self, media: &AgentMedia) -> UpdateMedia {
        UpdateMedia::Remote(RemoteMediaItem {
            media_type: media.media_type.clone(),
            name: media_file_name(media.name.as_deref()),
            bytes: Rc::new(RemoteBytes {
                copies: self.0.clone(),
                media_id: media.id.clone(),
                content_hash: media.content_hash.clone(),
                audio: media.media_type.starts_with("audio/"),
            }),
        })
    }
}

/// One item's bytes, where the remote has them.
struct RemoteBytes {
    copies: Rc<Copies>,
    media_id: String,
    content_hash: String,
    audio: bool,
}

/// Why no bytes come: a sentence's end, and what to do about it.
enum NotCopied {
    Because(String, Option<String>),
    Failed(OrreryError),
}

impl From<OrreryError> for NotCopied {
    fn from(error: OrreryError) -> Self {
        NotCopied::Failed(error)
    }
}

#[async_trait(?Send)]
impl MediaFetch for RemoteBytes {
    async fn fetch(&self) -> Result<Vec<u8>, AgentMediaOmitted> {
        let RemoteMediaOptions {
            remote_name,
            profile,
            signal,
            ..
        } = &self.copies.options;
        self.copy().await.map_err(|why| {
            let (why, more) = match why {
                NotCopied::Because(why, more) => (why, more),
                NotCopied::Failed(_) if signal.aborted() => ("the step ended before it was copied".to_owned(), None),
                NotCopied::Failed(error) => match files_refused(&error, remote_name, profile) {
                    Some(refused) => (format!("{remote_name} did not send it"), Some(refused)),
                    None => (
                        format!("it could not be copied from {remote_name} in time or in one piece"),
                        None,
                    ),
                },
            };
            let what = if self.audio { "A recording" } else { "A picture" };
            let more = more.map_or_else(String::new, |more| format!(" {more}"));
            AgentMediaOmitted {
                reason: "notCopied".to_owned(),
                detail: format!("{what} was left out: {why}.{more}"),
            }
        })
    }
}

impl RemoteBytes {
    async fn copy(&self) -> Result<Vec<u8>, NotCopied> {
        let options = &self.copies.options;
        let name = &options.remote_name;
        if !options.sends_files {
            let why = format!("{name} did not send it");
            return Err(NotCopied::Because(why, Some(cannot_send_files(name))));
        }
        let item_ms = options.item_ms.unwrap_or(ITEM_MS);
        let limits = RemoteFileLimits {
            signal: Some(self.copies.signal.clone()),
            deadline: Some(Instant::now() + Duration::from_millis(item_ms)),
            stall_ms: item_ms,
            call_ms: options.call_ms,
            retry_ms: options.retry_ms,
            lost: Some(options.lost.clone()),
        };
        let r#ref = MediaFileRef {
            run_id: options.run_id.clone(),
            media_id: self.media_id.clone(),
        }
        .into();
        let call = (options.proven)();
        let Some(file) = describe_remote_file(&call, &r#ref, &limits).await?.file else {
            return Err(NotCopied::Because(format!("{name} does not send it"), None));
        };
        if file.content_hash != self.content_hash {
            return Err(RemoteFileInvalid::error("digest").into());
        }
        if file.size > AGENT_MEDIA_ITEM_MAX_BYTES {
            let most = AGENT_MEDIA_ITEM_MAX_BYTES / (1024 * 1024);
            return Err(NotCopied::Because(format!("it is larger than {most} MiB"), None));
        }
        let mut pieces = RemoteFilePieces::new(call, file.r#ref.clone(), &file, limits);
        let mut bytes = Vec::new();
        while let Some(piece) = pieces.next().await? {
            bytes.extend_from_slice(&piece);
        }
        Ok(bytes)
    }
}

/// A list another daemon sent, no longer than an update may have.
fn listed<T>(entries: &Option<Vec<T>>) -> impl Iterator<Item = &T> {
    entries.iter().flatten().take(AGENT_MEDIA_PER_UPDATE as usize + 1)
}

fn line(text: &str, max: isize) -> String {
    let text = regexp!(r"[\s\p{C}]+", "gu").replace(text, " ");
    string::slice(string::trim(&text), 0, Some(max))
}
