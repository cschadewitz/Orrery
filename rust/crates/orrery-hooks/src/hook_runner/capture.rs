//! Hooks (#1935, experimental flag `hooks`; docs/hooks.md "The `command` handler's contract"): what
//! the runner keeps of a command hook's output.
//!
//! - stdout: every byte up to `HOOK_LIMITS.stdout_bytes`. One byte more is over the bound: the
//!   capture says so once, keeps nothing further, and the run fails without waiting for the rest.
//! - stderr: only its head, [`STDERR_HEAD_BYTES`], is kept and the rest is read and dropped, so a
//!   chatty hook never blocks on a full pipe. The head is wide enough that any secret value up to
//!   8 KiB starting inside the 2,000 characters kept is seen whole by redaction ([`stderr_reason`]).

use std::cell::RefCell;
use std::rc::Rc;

use orrery_js::string;
use orrery_model::hooks::HOOK_LIMITS;
use orrery_model::redact::redact_secret_text;
use tokio::io::AsyncReadExt;
use tokio::task::AbortHandle;

use super::containment::HookOutput;

/// The stderr bytes read before redaction: 2,000 characters of up to 4 UTF-8 bytes, plus 8 KiB.
pub const STDERR_HEAD_BYTES: usize = HOOK_LIMITS.stderr_chars * 4 + 8 * 1024;

#[derive(Default)]
struct Kept {
    bytes: Vec<u8>,
    over: bool,
}

/// What is kept of one pipe, while it is read to its end.
pub(super) struct Capture {
    kept: Rc<RefCell<Kept>>,
    reading: AbortHandle,
}

impl Capture {
    fn read(output: HookOutput, mut on_chunk: impl FnMut(&mut Kept, &[u8]) + 'static) -> Self {
        let kept = Rc::new(RefCell::new(Kept::default()));
        let keep = kept.clone();
        let reading = orrery_base::spawn(async move {
            let mut output = output;
            let mut chunk = vec![0; 64 * 1024];
            // A pipe torn down by a kill may report an error; the run's own state says why.
            while let Ok(read @ 1..) = output.stream.read(&mut chunk).await {
                on_chunk(&mut keep.borrow_mut(), &chunk[..read]);
            }
        });
        Capture {
            kept,
            reading: reading.abort_handle(),
        }
    }

    /// Whether more than the bound arrived.
    pub fn over(&self) -> bool {
        self.kept.borrow().over
    }

    /// What was kept; empty once over the bound.
    pub fn bytes(&self) -> Vec<u8> {
        self.kept.borrow().bytes.clone()
    }

    /// Stop reading and close Orrery's end of the pipe.
    pub fn destroy(&self) {
        self.reading.abort();
    }
}

/// Keep `output` up to `limit` bytes; `on_over` is called once if more arrives.
pub(super) fn capture_stdout(output: HookOutput, limit: usize, on_over: impl FnOnce() + 'static) -> Capture {
    let mut on_over = Some(on_over);
    let mut size = 0;
    Capture::read(output, move |kept, chunk| {
        if kept.over {
            return;
        }
        size += chunk.len();
        if size > limit {
            kept.over = true;
            kept.bytes = Vec::new();
            if let Some(on_over) = on_over.take() {
                on_over();
            }
            return;
        }
        kept.bytes.extend_from_slice(chunk);
    })
}

/// Keep the first `limit` bytes of `output` and drain the rest.
pub(super) fn capture_head(output: HookOutput, limit: usize) -> Capture {
    Capture::read(output, move |kept, chunk| {
        let room = limit - kept.bytes.len();
        kept.bytes.extend_from_slice(&chunk[..chunk.len().min(room)]);
    })
}

/// Cut `text` to `max` UTF-16 units without splitting a surrogate pair.
pub(super) fn cut_chars(text: &str, max: usize) -> &str {
    &text[..string::byte_offset(text, max)]
}

/// stderr as kept: decoded, every value in `redact` replaced, then cut to 2,000 characters.
pub(super) fn stderr_reason(head: &[u8], redact: &[String]) -> String {
    let text = redact_secret_text(&String::from_utf8_lossy(head), redact);
    cut_chars(&text, HOOK_LIMITS.stderr_chars).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_never_splits_a_pair() {
        assert_eq!(cut_chars("abc", 3), "abc");
        assert_eq!(cut_chars("abc", 2), "ab");
        assert_eq!(cut_chars("a😀b", 2), "a");
        assert_eq!(cut_chars("a😀b", 3), "a😀");
        assert_eq!(cut_chars("éé", 1), "é");
    }

    #[test]
    fn stderr_is_redacted_before_it_is_cut() {
        let secret = "s".repeat(100);
        let head = format!("{}{secret}", "a".repeat(1_950));
        let kept = stderr_reason(head.as_bytes(), &[secret]);
        assert_eq!(kept, format!("{}[REDACTED]", "a".repeat(1_950)));
        assert_eq!(stderr_reason(&vec![b'x'; 3_000], &[]).len(), 2_000);
        assert_eq!(stderr_reason(b"a\xff", &[]), "a\u{fffd}");
    }
}
