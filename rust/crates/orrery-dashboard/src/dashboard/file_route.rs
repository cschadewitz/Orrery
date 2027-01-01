//! packages/daemon/src/dashboard/file-route.ts
//!
//! `GET /dashboard/api/files/<file>` (#2547): the bytes of one file of a run, for a signed-in browser
//! session. `<file>` is what `dashboard.files` gives a row (`files.rs`); it is no secret, and grants
//! nothing. The route exists only with the `daemon-dashboard` and `remote-files` flags both on.
//!
//! Who may read is not decided here. Each piece is the session's own `files.read` through the guarded
//! method table, with the session and its credential read again before it is asked for and before it
//! is written. So a revoked session, a revoked credential, a credential that lost a permission or
//! whose scope changed, or a new protected value ends a download at its next piece: the connection
//! is cut, and the browser sees a failed download rather than a short file. At most one piece is held
//! for each answer; the next one is read when the browser has taken the one before.
//!
//! A dry run is left out of the lists (`dashboard.files` answers as for no run), and only there: the
//! address of a file one recorded gives a caller who may read that run what `files.read` gives the
//! same credential.
//!
//! What a file may do in the browser is decided here, because its content is an agent's:
//!
//! - Only the picture, audio and video types of [`is_displayed`] are sent as what they are. Anything
//!   else, HTML and SVG included, is `application/octet-stream` and a download.
//! - Every answer carries [`FILE_CSP`]. A document made of it has an origin of its own, runs no
//!   script and loads nothing. `nosniff` holds the browser to the type.
//! - No other site gets the bytes. `Cross-Origin-Resource-Policy: same-origin` and the checks of
//!   [`cross_site_file`] say so, beside the cookie's `SameSite=Strict`. An `<img>` or a `<video>`
//!   cannot send the dashboard's own header, so this route does not ask it of a browser that says
//!   where a request came from.

#[cfg(test)]
#[path = "file_route_test.rs"]
mod tests;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::errors::{AuthFailureCode, code_of};
use orrery_auth::guard::RequestMeta;
use orrery_auth::principal::Principal;
use orrery_auth::transport::IncomingRequest;
use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_js::uri::encode_component;
use orrery_js::{buffer, regexp, string};
use orrery_protocol::*;

use super::files::{DashboardFileRef, file_of_token, is_displayed};
use super::gate::{DASHBOARD_HEADER, GateRefusal, dashboard_json, forbid, listener_host, listener_origin, refusal};
use super::headers::set_dashboard_headers;
use super::http::{HttpBody, HttpResponse, PieceSink, body_in_pieces, response, set_header, whole};
use super::options::DashboardListener;
use super::routes::{Checked, Request, Signed, failure, grants_as_much};

/// The two file reads, each made as `principal` through the guarded method table.
#[async_trait(?Send)]
pub trait DashboardFileReads {
    async fn stat(&self, params: FilesStatParams, principal: Principal, meta: RequestMeta) -> Result<FilesStatResult>;
    async fn read(&self, params: FilesReadParams, principal: Principal, meta: RequestMeta) -> Result<FilesReadResult>;
}

/// The policy of a file's own response. The page's policy is `DASHBOARD_CSP`.
pub const FILE_CSP: &str = "default-src 'none'; sandbox";

/// Answers one session may have open at once, each holding at most one piece.
pub const OPEN_FILES_PER_SESSION: usize = 32;

/// What the route needs of its daemon, and which answers are under way.
pub struct DashboardFiles {
    reads: Rc<dyn DashboardFileReads>,
    /// How many answers each session has open, by its public id.
    open: RefCell<HashMap<String, usize>>,
}

impl DashboardFiles {
    pub fn new(reads: Rc<dyn DashboardFileReads>) -> Self {
        DashboardFiles {
            reads,
            open: RefCell::default(),
        }
    }
}

/// One answer under way: a place among those of its session, given back when it is dropped.
struct Opened {
    request: Rc<Request>,
    session_id: String,
}

impl Opened {
    fn of(request: &Rc<Request>, files: &DashboardFiles, session_id: &str) -> Option<Self> {
        let mut open = files.open.borrow_mut();
        let held = open.entry(session_id.to_owned()).or_default();
        if *held >= OPEN_FILES_PER_SESSION {
            return None;
        }
        *held += 1;
        Some(Opened {
            request: request.clone(),
            session_id: session_id.to_owned(),
        })
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        let Some(files) = &self.request.runtime.files else {
            return;
        };
        let mut open = files.open.borrow_mut();
        if let Some(held) = open.get_mut(&self.session_id) {
            *held -= 1;
            if *held == 0 {
                open.remove(&self.session_id);
            }
        }
    }
}

/// Cross-site protection for an address that `<img>`, `<video>` and a download link ask for: an
/// `Origin`, when there is one, is the listener's own, and the browser says the request came from
/// the same origin, or from no page at all (a person opened the address). A client that does not
/// say sends the dashboard's own header, as on every other data route; that is the page's `fetch`.
pub fn cross_site_file(
    request: &IncomingRequest,
    listener: DashboardListener,
    ingress_origin: Option<&str>,
) -> Option<GateRefusal> {
    if let Some(origin) = request.header("origin")
        && Some(origin) != listener_origin(request, listener, ingress_origin).as_deref()
    {
        return Some(forbid("dashboard-origin"));
    }
    match request.header("sec-fetch-site") {
        None if request.header(DASHBOARD_HEADER) == Some("1") => None,
        None => Some(forbid("dashboard-header")),
        Some("same-origin" | "none") => None,
        Some(_) => Some(forbid("dashboard-fetch-site")),
    }
}

/// `Content-Disposition` for `name` (RFC 6266): a plain ASCII name for old clients, and the whole one
/// percent-encoded (RFC 8187). Whatever the name holds, it cannot end the parameter or the header.
pub fn content_disposition(kind: &str, name: &str) -> String {
    // A control character, or half of a character.
    let unfit = |one: char| one.is_control() || !string::is_well_formed(one.encode_utf8(&mut [0; 4]));
    let whole: String = name.chars().map(|one| if unfit(one) { '_' } else { one }).collect();
    let plain = whole.chars().map(|one| match one {
        '"' | '\\' | '%' => '_',
        ' '..='~' => one,
        _ => '_',
    });
    let plain: String = plain.collect();
    let mut encoded = encode_component(&whole);
    for (left, by) in [("'", "%27"), ("(", "%28"), (")", "%29"), ("*", "%2A"), ("!", "%21")] {
        encoded = encoded.replace(left, by);
    }
    format!("{kind}; filename=\"{plain}\"; filename*=UTF-8''{encoded}")
}

/// What a `Range` header asks for of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ByteRange {
    /// The whole file, which is also the answer to a header this does not read and to more than one
    /// range.
    Whole,
    /// Its end not included.
    Part {
        start: i64,
        end: i64,
    },
    Unsatisfiable,
}

/// The part of `size` bytes a `Range` header asks for.
pub fn byte_range(range: Option<&str>, size: i64) -> ByteRange {
    let asked = regexp!(r"^bytes=(\d*)-(\d*)$", "i").exec(string::trim(range.unwrap_or_default()));
    let Some(asked) = asked else {
        return ByteRange::Whole;
    };
    let whole = size as f64;
    let number = |group: usize| {
        let digits = asked.get(group).filter(|digits| !digits.is_empty())?;
        digits.parse::<f64>().ok()
    };
    let part = |start: f64, end: f64| ByteRange::Part {
        start: start as i64,
        end: end as i64,
    };
    match (number(1), number(2)) {
        (None, None) => ByteRange::Whole,
        (None, Some(last)) if last.min(whole) == 0.0 => ByteRange::Unsatisfiable,
        (None, Some(last)) => part(whole - last.min(whole), whole),
        (Some(first), Some(last)) if last < first => ByteRange::Whole,
        (Some(first), _) if first >= whole => ByteRange::Unsatisfiable,
        (Some(first), last) => part(first, last.map_or(whole, |last| (last + 1.0).min(whole))),
    }
}

fn refuse_file(status: u16, code: &str, message: &str) -> HttpResponse {
    dashboard_json(status, &failure(json!({ "code": code, "message": message })))
}

/// One answer for a made-up address, a file that is gone from the store and one the caller may not see.
fn not_found() -> HttpResponse {
    refuse_file(404, "ARTIFACT_MISSING", "no such file")
}

/// Answer a read that failed before any byte was sent. Never the error's own text.
fn refuse_read(error: &OrreryError) -> HttpResponse {
    match code_of(error).as_str() {
        "ARTIFACT_MISSING" | "RUN_NOT_FOUND" => not_found(),
        "AUTH_FORBIDDEN" => refuse_file(403, "AUTH_FORBIDDEN", "not permitted"),
        "FILE_CHANGED" => refuse_file(
            409,
            "FILE_CHANGED",
            "the file changed while it was opened; open it again",
        ),
        _ => refuse_file(500, "INTERNAL", "this file could not be read"),
    }
}

/// The head of an answer with `length` bytes of `file`.
fn answer_of(file: &FileView, length: i64, status: u16, body: HttpBody) -> HttpResponse {
    let shown = is_displayed(&file.media_type);
    let mut answer = response(status, body);
    let headers = answer.headers_mut();
    set_dashboard_headers(headers);
    set_header(headers, "content-security-policy", FILE_CSP);
    set_header(headers, "cache-control", "private, no-store");
    let media_type = if shown { &file.media_type } else { OPAQUE_MEDIA_TYPE };
    set_header(headers, "content-type", media_type);
    let kind = if shown { "inline" } else { "attachment" };
    set_header(headers, "content-disposition", &content_disposition(kind, &file.name));
    set_header(headers, "content-length", &length.to_string());
    set_header(headers, "accept-ranges", "bytes");
    // The hash of exactly these bytes, so a browser never joins pieces of two versions.
    set_header(headers, "etag", &format!("\"{}\"", file.content_hash));
    answer
}

/// One answer: whose it is, and the part of the file it sends.
struct Sending {
    /// The place it holds, and the request.
    opened: Opened,
    signed: Signed,
    reads: Rc<dyn DashboardFileReads>,
    reference: DashboardFileRef,
    file: FileView,
    end: i64,
}

/// Why there is no piece.
enum NoPiece {
    /// The caller is not signed in any more, or may do less than when it asked.
    Ended,
    Failed(OrreryError),
}

/// The caller now, if it may do no less than when it asked. Otherwise the answer ends, whatever was
/// sent of it: what was read under the wider grant is not written.
fn caller(request: &Request, signed: &Signed) -> Option<Principal> {
    let principal = request.still_signed_in(signed)?;
    grants_as_much(&signed.principal, &principal).then_some(principal)
}

/// What a caller is refused with before its answer has begun: with the reason, its cookie cleared.
fn refuse_caller(request: &Request, signed: &Signed) -> Box<HttpResponse> {
    match request.still_current(signed) {
        Err(refused) => refused,
        // `caller` has just said otherwise, in this same turn.
        Ok(()) => Box::new(refusal(401, AuthFailureCode::Invalid)),
    }
}

impl Sending {
    /// The piece at `offset`.
    async fn piece(&self, offset: i64) -> std::result::Result<Vec<u8>, NoPiece> {
        let request = &self.opened.request;
        let principal = caller(request, &self.signed).ok_or(NoPiece::Ended)?;
        let params = FilesReadParams {
            r#ref: self.reference.clone().into(),
            content_hash: self.file.content_hash.clone(),
            offset,
            length: FILE_PIECE_MAX_BYTES.min(self.end - offset),
        };
        let read = self.reads.read(params, principal, request.meta.clone()).await;
        let read = read.map_err(NoPiece::Failed)?;
        // The read can outlive the session: what it answered is then withheld.
        caller(request, &self.signed).ok_or(NoPiece::Ended)?;
        Ok(buffer::from_base64(&read.data))
    }

    /// Write what follows the first piece, from `sent` on. Whatever keeps it from its end ends it here, with
    /// the connection: part of it is sent, so there is no status left to say it with.
    async fn send(self, sink: PieceSink, mut sent: i64) {
        while sent < self.end && sink.drained().await {
            // A piece is written in the turn in which the caller was last looked at: nothing runs between.
            match self.piece(sent).await {
                // A file that ended before its size.
                Ok(piece) if piece.is_empty() => return,
                Ok(piece) => {
                    sent += piece.len() as i64;
                    sink.write(piece);
                }
                Err(_) => return,
            }
        }
    }
}

impl Request {
    /// The file route's own check of where a request comes from: the listener's `Host` rule, then
    /// [`cross_site_file`].
    pub(super) fn file_guard(&self) -> Checked {
        let ingress_origin = self.mount.ingress_origin.as_deref();
        let refused = listener_host(&self.head, self.listener, ingress_origin)
            .or_else(|| cross_site_file(&self.head, self.listener, ingress_origin));
        refused.map_or(Ok(()), |refused| Err(self.refuse(refused, None)))
    }

    /// `GET /dashboard/api/files/<file>`.
    pub(super) async fn file(self: &Rc<Self>) -> Checked<HttpResponse> {
        let signed = self.signed_in()?;
        let token = self.head.path().strip_prefix(DASHBOARD_FILES_PATH).unwrap_or_default();
        let (Some(files), Some(reference)) = (&self.runtime.files, file_of_token(token)) else {
            return Ok(not_found());
        };
        let Some(opened) = Opened::of(self, files, &signed.session.id) else {
            let mut refused = refuse_file(429, DASHBOARD_RATE_LIMITED, "too many files open at once");
            set_header(refused.headers_mut(), "retry-after", "1");
            return Ok(refused);
        };
        let asked = FilesStatParams {
            r#ref: reference.clone().into(),
            known_hash: None,
        };
        let reads = files.reads.clone();
        let described = reads.stat(asked, signed.principal.clone(), self.meta.clone()).await;
        // Why a read failed is also an answer to the caller who asked.
        if caller(self, &signed).is_none() {
            return Err(refuse_caller(self, &signed));
        }
        let file = match described {
            Err(error) => return Ok(refuse_read(&error)),
            Ok(FilesStatResult { file: Some(file), .. }) => file,
            // The sentence is made for the caller, and never quotes what it withholds.
            Ok(FilesStatResult { omitted, .. }) => {
                let error = OrreryError::new(ErrorCode::Internal, "a file neither described nor omitted");
                return Ok(match omitted {
                    Some(omitted) => refuse_file(409, "NOT_SUPPORTED", &omitted.detail),
                    None => refuse_read(&error),
                });
            }
        };
        let get = self.head.method == "GET";
        let size = file.size;
        let etag = format!("\"{}\"", file.content_hash);
        let same = self.head.header("if-range").is_none_or(|same| same == etag);
        let range = match get && same {
            true => byte_range(self.head.header("range"), size),
            false => ByteRange::Whole,
        };
        let (status, start, end) = match range {
            ByteRange::Unsatisfiable => {
                let mut refused = refuse_file(416, "PROTOCOL_MESSAGE", "the file is shorter than that");
                set_header(refused.headers_mut(), "content-range", &format!("bytes */{size}"));
                return Ok(refused);
            }
            ByteRange::Whole => (200, 0, size),
            ByteRange::Part { start, end } => (206, start, end),
        };
        let sending = Sending {
            opened,
            signed,
            reads,
            reference,
            file,
            end,
        };
        let mut answer = if get && start < end {
            let first = match sending.piece(start).await {
                Ok(first) => first,
                Err(NoPiece::Ended) => return Err(refuse_caller(self, &sending.signed)),
                Err(NoPiece::Failed(_)) if caller(self, &sending.signed).is_none() => {
                    return Err(refuse_caller(self, &sending.signed));
                }
                Err(NoPiece::Failed(error)) => return Ok(refuse_read(&error)),
            };
            let (sink, body) = body_in_pieces();
            let answer = answer_of(&sending.file, end - start, status, Box::pin(body));
            // Written here and not by the task, before which the caller could lose the right to it.
            let sent = start + first.len() as i64;
            if sent > start {
                sink.write(first);
                orrery_base::spawn(sending.send(sink, sent));
            }
            answer
        } else {
            answer_of(&sending.file, end - start, status, whole(""))
        };
        if status == 206 {
            let range = format!("bytes {start}-{}/{size}", end - 1);
            set_header(answer.headers_mut(), "content-range", &range);
        }
        Ok(answer)
    }
}
