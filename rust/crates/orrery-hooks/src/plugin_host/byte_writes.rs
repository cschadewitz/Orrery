//! Writing a file's exact bytes (#2543) on a host that a plugin made or changed. The plugin host writes them, and
//! asks for each piece in a call of its own once it has dealt with the one before.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use orrery_base::{AbortSignal, ErrorCode, Json, OrreryError, Result, json};
use orrery_contracts::agents::host::WriteBytesSource;
use orrery_js::buffer::to_base64;
use tokio::sync::{mpsc, oneshot};

use super::agent_host::misshapen;
use super::client::PluginHost;

const METHOD: &str = "host.fs.writeFileBytes";

/// Who waits for the next piece: `null` after the last one.
type Asked = oneshot::Sender<Result<Json>>;

/// Who gives the pieces of each write that is under way, by the number the daemon gave it.
#[derive(Default)]
pub(super) struct ByteWrites {
    last: Cell<u64>,
    under_way: RefCell<HashMap<u64, mpsc::UnboundedSender<Asked>>>,
}

thread_local! {
    /// One table for all hosts, as for the exits of their processes.
    static WRITES: Rc<ByteWrites> = Rc::default();
}

impl ByteWrites {
    /// The writes of all hosts, and from now on the pieces that `host` asks for.
    pub fn of(host: &PluginHost) -> Rc<ByteWrites> {
        let writes = WRITES.with(Rc::clone);
        let asked = writes.clone();
        host.on_call(
            "host.fs.writeFileBytes.piece",
            Rc::new(move |call| {
                let piece = asked.ask(&call.params);
                Box::pin(async move {
                    // Dropped without a word: the write it belongs to is over.
                    piece?.await.unwrap_or_else(|_| Err(over())).map(Some)
                })
            }),
        );
        writes
    }

    fn ask(&self, params: &Json) -> Result<oneshot::Receiver<Result<Json>>> {
        let write = params.get("write").and_then(Json::as_u64);
        let write = write.ok_or_else(|| misshapen(METHOD))?;
        let (asked, piece) = oneshot::channel();
        let under_way = self.under_way.borrow();
        let write = under_way.get(&write).ok_or_else(over)?;
        write.send(asked).map_err(|_| over())?;
        Ok(piece)
    }

    fn begin(self: &Rc<Self>) -> UnderWay {
        let number = self.last.get() + 1;
        self.last.set(number);
        let (to, asked) = mpsc::unbounded_channel();
        self.under_way.borrow_mut().insert(number, to);
        let writes = self.clone();
        UnderWay { writes, number, asked }
    }

    /// Have the host `id` write `path`. Once `signal` aborts the plugin hears of it and gets no more pieces, and the
    /// caller is let go at once, whatever the plugin does.
    pub async fn write(
        self: Rc<Self>,
        plugins: PluginHost,
        id: String,
        path: String,
        source: WriteBytesSource,
    ) -> Result<()> {
        let signal = source.signal.clone().unwrap_or_else(AbortSignal::never);
        signal.check()?;
        let under_way = self.begin();
        let params = json!({ "host": id, "path": path, "size": source.size, "write": under_way.number });
        let answer = plugins.call(METHOD, params, Some(&signal));
        let written = async { under_way.give(source, async { answer.await.map(drop) }).await };
        let written = signal.race(written).await;
        written.unwrap_or_else(|reason| Err(reason.to_error()))
    }
}

/// One write, until it is dropped.
struct UnderWay {
    writes: Rc<ByteWrites>,
    number: u64,
    asked: mpsc::UnboundedReceiver<Asked>,
}

impl UnderWay {
    /// Gives `source` a piece at a time, until the write has `ended`.
    async fn give(mut self, mut source: WriteBytesSource, ended: impl Future<Output = Result<()>>) -> Result<()> {
        // What the source failed with is told as it is: it crosses to the plugin and back as another error.
        let mut own = None;
        tokio::pin!(ended);
        loop {
            tokio::select! {
                biased;
                Some(asked) = self.asked.recv() => {
                    let piece = match &own {
                        Some(failed) => Err(OrreryError::clone(failed)),
                        None => source.pieces.next().await,
                    };
                    if let Err(error) = &piece {
                        own = Some(error.clone());
                    }
                    let piece = piece.map(|piece| piece.map_or(Json::Null, |piece| to_base64(&piece).into()));
                    // A plugin that no longer waits for it has given up on the write, and says so itself.
                    let _ = asked.send(piece);
                }
                written = &mut ended => return match own {
                    Some(error) => Err(error),
                    None => written,
                },
            }
        }
    }
}

impl Drop for UnderWay {
    fn drop(&mut self) {
        self.writes.under_way.borrow_mut().remove(&self.number);
    }
}

fn over() -> OrreryError {
    OrreryError::new(ErrorCode::Internal, "the write of this file is over")
}
