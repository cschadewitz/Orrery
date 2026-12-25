//! The GitHub REST transport (#1852, reusable by the tracker import #349 and the publisher's write
//! client): one authenticated request at a time to one API endpoint, through an injected `fetch`.
//!
//! - **One endpoint.** Every request goes to `base_url` (default `https://api.github.com`). A paging
//!   link or a redirect that leaves it (another origin, or outside the base path of a GitHub
//!   Enterprise `/api/v3`) is refused, so the token is never sent anywhere else. Plain `http` is
//!   accepted only on a loopback host (tests).
//! - **The token is read at each request** through `token()`, so a rotated or withdrawn secret is
//!   picked up at once. It goes into the `authorization` header and nowhere else: not into errors,
//!   not into the request log.
//! - **No retries.** A failure is classified (`GitHubRequestError::kind`) with the provider's retry
//!   guidance (`retry_at`, from `retry-after` or the rate-limit reset), and the caller decides when
//!   to try again. Nothing here sleeps.
//! - **Conditional requests.** A caller passes the `etag` it holds; `304 Not Modified` comes back as
//!   `not_modified: true` with no data. Whether that is enough to skip work is the caller's call.
//! - **Bounded.** Each request has a timeout and a response size bound. The bound is counted on
//!   the bytes as they arrive (a chunked or compressed answer has no useful `Content-Length`), and
//!   the stream is cancelled at the bound.
//! - **No provider words in errors.** A `GitHubRequestError` carries the method, the path, the
//!   status and the retry guidance; never the provider's message, which may echo request data.

use indexmap::IndexMap;
use orrery_base::{AbortSignal, Json, LocalBoxFuture, OrreryError, Result};
use orrery_fetch::{Fetch, Headers, Redirect, Request, Response, Url, system_fetch};
use orrery_js::{json, number, regexp, string};
use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;
use std::time::Duration;

pub const GITHUB_API_URL: &str = "https://api.github.com";
/// The REST API version every request asks for.
pub const GITHUB_API_VERSION: &str = "2022-11-28";
pub const GITHUB_REQUEST_TIMEOUT_MS: u64 = 30_000;
pub const GITHUB_MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
/// GitHub's advice when a secondary rate limit names no time: wait at least a minute.
const SECONDARY_LIMIT_WAIT_MS: i64 = 60_000;
const MAX_REDIRECTS: usize = 3;

/// What a token is being read for: the one request about to be sent. The transport calls the token
/// reader only after it has checked that `url` is on `endpoint` (and in `scope`, when set), and it
/// sends the value only to `url`. A reader that holds a destination pin (`feedback_secret_token`)
/// checks `endpoint` and `url` against the pin, so the pin is decided per request, paging links and
/// redirects included.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubTokenUse {
    /// The transport's endpoint, canonical: `https://host[/base]`, no trailing slash.
    pub endpoint: String,
    /// The URL the value goes to, on `endpoint`.
    pub url: String,
    pub method: String,
}

/// Reads the token at the moment of use. Called once per request; never cached here.
pub type GitHubToken = Rc<dyn Fn(GitHubTokenUse) -> LocalBoxFuture<'static, Result<String>>>;

/// Milliseconds since the epoch.
pub type NowMs = Rc<dyn Fn() -> i64>;

/// Where a transport may send its token beyond the endpoint check: with a repository id, only to
/// `/repositories/<id>` and below, and to `/user` (the token's own account). A path outside it is
/// refused before the token is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GitHubRequestScope {
    pub repository_id: i64,
}

#[derive(Clone)]
pub struct GitHubTransportOptions {
    pub token: GitHubToken,
    /// The API endpoint. `https://api.github.com`, or a GitHub Enterprise `https://host/api/v3`.
    pub base_url: Option<String>,
    pub fetch: Option<Rc<dyn Fetch>>,
    pub timeout_ms: Option<u64>,
    pub max_response_bytes: Option<usize>,
    /// For `retry_at`.
    pub now: Option<NowMs>,
    /// Narrow where the token may go, under the endpoint.
    pub scope: Option<GitHubRequestScope>,
}

impl GitHubTransportOptions {
    pub fn new(token: GitHubToken) -> Self {
        GitHubTransportOptions {
            token,
            base_url: None,
            fetch: None,
            timeout_ms: None,
            max_response_bytes: None,
            now: None,
            scope: None,
        }
    }
}

/// What the provider said about the token's rate budget, from the `x-ratelimit-*` headers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubRateLimit {
    pub limit: i64,
    pub remaining: i64,
    /// When the window resets, in milliseconds since the epoch.
    pub reset_at: i64,
    pub resource: Option<String>,
}

/// `Link` header targets by relation, already checked to be on this endpoint.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitHubLinks {
    pub next: Option<String>,
    pub prev: Option<String>,
    pub first: Option<String>,
    pub last: Option<String>,
}

#[derive(Clone, Debug)]
pub struct GitHubResponse {
    pub status: u16,
    /// The parsed JSON body; `None` for `304` and for an empty body.
    pub data: Option<Json>,
    pub not_modified: bool,
    pub etag: Option<String>,
    pub rate: Option<GitHubRateLimit>,
    pub links: GitHubLinks,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GitHubMethod {
    #[default]
    Get,
    Post,
    Patch,
    Put,
    Delete,
}

impl GitHubMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            GitHubMethod::Get => "GET",
            GitHubMethod::Post => "POST",
            GitHubMethod::Patch => "PATCH",
            GitHubMethod::Put => "PUT",
            GitHubMethod::Delete => "DELETE",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct GitHubRequest {
    pub method: GitHubMethod,
    /// A path under the endpoint (`/repositories/1/pulls`), or a full URL on it (a paging link).
    pub path: String,
    pub query: IndexMap<String, String>,
    /// Sent as JSON.
    pub body: Option<Json>,
    /// Sent as `If-None-Match`.
    pub etag: Option<String>,
    pub signal: Option<AbortSignal>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitHubErrorKind {
    /// 401: the token is missing, wrong or revoked.
    Unauthorized,
    /// 403 that is not a rate limit: the token lacks access.
    Forbidden,
    /// 404; GitHub also answers this for a repository the token cannot see.
    NotFound,
    /// 429, or 403 with rate-limit guidance. `retry_at` says when.
    RateLimited,
    /// 5xx.
    Unavailable,
    /// No answer. The request may or may not have taken effect.
    Network,
    /// No answer. The request may or may not have taken effect.
    Timeout,
    /// Any other status, or a redirect or link that would leave the endpoint.
    Refused,
    /// An answer that is not what the API documents (not JSON, too large, wrong shape).
    InvalidResponse,
}

impl GitHubErrorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            GitHubErrorKind::Unauthorized => "unauthorized",
            GitHubErrorKind::Forbidden => "forbidden",
            GitHubErrorKind::NotFound => "not-found",
            GitHubErrorKind::RateLimited => "rate-limited",
            GitHubErrorKind::Unavailable => "unavailable",
            GitHubErrorKind::Network => "network",
            GitHubErrorKind::Timeout => "timeout",
            GitHubErrorKind::Refused => "refused",
            GitHubErrorKind::InvalidResponse => "invalid-response",
        }
    }
}

/// Which request an error is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubRequestLabel {
    pub method: String,
    pub path: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitHubErrorDetails {
    pub status: Option<u16>,
    /// The provider's guidance: do not try before this (milliseconds since the epoch).
    pub retry_at: Option<i64>,
    pub rate: Option<GitHubRateLimit>,
}

#[derive(Clone, Debug)]
pub struct GitHubRequestError {
    pub kind: GitHubErrorKind,
    message: String,
    pub request: GitHubRequestLabel,
    pub details: GitHubErrorDetails,
}

impl GitHubRequestError {
    pub fn new(kind: GitHubErrorKind, message: &str, request: &GitHubRequestLabel) -> Self {
        GitHubRequestError {
            kind,
            message: format!("GitHub {} {}: {message}", request.method, request.path),
            request: request.clone(),
            details: GitHubErrorDetails::default(),
        }
    }

    #[must_use]
    pub fn with_details(mut self, details: GitHubErrorDetails) -> Self {
        self.details = details;
        self
    }

    fn with_status(self, status: u16) -> Self {
        self.with_details(GitHubErrorDetails {
            status: Some(status),
            ..Default::default()
        })
    }

    pub fn retryable(&self) -> bool {
        matches!(
            self.kind,
            GitHubErrorKind::RateLimited
                | GitHubErrorKind::Unavailable
                | GitHubErrorKind::Network
                | GitHubErrorKind::Timeout
        )
    }

    pub fn status(&self) -> Option<u16> {
        self.details.status
    }

    pub fn retry_at(&self) -> Option<i64> {
        self.details.retry_at
    }

    /// `error instanceof GitHubRequestError`.
    pub fn of(error: &OrreryError) -> Option<&GitHubRequestError> {
        error.downcast_ref()
    }
}

impl fmt::Display for GitHubRequestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for GitHubRequestError {}

impl From<GitHubRequestError> for OrreryError {
    fn from(error: GitHubRequestError) -> Self {
        OrreryError::foreign(error)
    }
}

/// The host names an endpoint may name with plain `http`.
fn loopback(url: &Url) -> bool {
    matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
}

fn without_trailing_slashes(value: &str) -> &str {
    value.trim_end_matches('/')
}

/// The endpoint as a normalized URL; an error for anything but https (or http on loopback).
fn endpoint_of(base_url: &str) -> Result<Url> {
    let url = Url::parse(without_trailing_slashes(base_url))
        .map_err(|_| OrreryError::plain("the GitHub API URL is not a URL"))?;
    if carries_more(&url) {
        return Err(OrreryError::plain(
            "the GitHub API URL carries no credentials, query or fragment",
        ));
    }
    if url.scheme() != "https" && !(url.scheme() == "http" && loopback(&url)) {
        return Err(OrreryError::plain(
            "the GitHub API URL must be https (http only on a loopback host)",
        ));
    }
    Ok(url)
}

fn has_credentials(url: &Url) -> bool {
    !url.username().is_empty() || url.password().is_some_and(|password| !password.is_empty())
}

/// Whether `url` has credentials, a query or a fragment.
fn carries_more(url: &Url) -> bool {
    let some = |part: Option<&str>| part.is_some_and(|part| !part.is_empty());
    has_credentials(url) || some(url.query()) || some(url.fragment())
}

/// `url.pathname` without one trailing slash.
fn base_path(url: &Url) -> &str {
    url.path().strip_suffix('/').unwrap_or(url.path())
}

fn int(value: Option<String>) -> Option<i64> {
    let value = value?;
    let digits = string::trim(&value);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let n = number::from_string(digits);
    number::is_safe_integer(n).then_some(n as i64)
}

fn rate_of(headers: &Headers) -> Option<GitHubRateLimit> {
    Some(GitHubRateLimit {
        limit: int(headers.get("x-ratelimit-limit"))?,
        remaining: int(headers.get("x-ratelimit-remaining"))?,
        reset_at: int(headers.get("x-ratelimit-reset"))? * 1000,
        resource: headers.get("x-ratelimit-resource").filter(|resource| !resource.is_empty()),
    })
}

/// `<url>; rel="next", <url>; rel="last"`: the relations this transport follows.
fn parse_links(header: Option<String>) -> IndexMap<String, String> {
    let mut links = IndexMap::new();
    for part in header.as_deref().unwrap_or_default().split(',') {
        if let Some(m) = regexp!(r#"^\s*<([^>]*)>\s*;\s*rel="([a-z]+)"\s*$"#).exec(part) {
            let (href, rel) = (m.get(1).unwrap_or_default(), m.get(2).unwrap_or_default());
            links.insert(rel.to_owned(), href.to_owned());
        }
    }
    links
}

pub struct GitHubTransport {
    pub base_url: String,
    endpoint: Url,
    fetch: Rc<dyn Fetch>,
    token: GitHubToken,
    timeout_ms: u64,
    max_response_bytes: usize,
    now: NowMs,
    scope: Option<GitHubRequestScope>,
    rate: RefCell<Option<GitHubRateLimit>>,
}

impl GitHubTransport {
    pub fn new(options: GitHubTransportOptions) -> Result<Self> {
        let endpoint = endpoint_of(options.base_url.as_deref().unwrap_or(GITHUB_API_URL))?;
        // The same canonical form a feedback-trigger pin is written in, so the two compare by identity.
        let base_url = canonical_api_destination(endpoint.as_str())
            .ok_or_else(|| OrreryError::plain("the GitHub API URL is not a canonical endpoint"))?;
        if options
            .scope
            .is_some_and(|scope| !(number::is_safe_integer(scope.repository_id as f64) && scope.repository_id > 0))
        {
            return Err(OrreryError::plain(
                "a GitHub request scope names a positive repository id",
            ));
        }
        Ok(GitHubTransport {
            base_url,
            endpoint,
            fetch: options.fetch.unwrap_or_else(system_fetch),
            token: options.token,
            timeout_ms: options.timeout_ms.unwrap_or(GITHUB_REQUEST_TIMEOUT_MS),
            max_response_bytes: options.max_response_bytes.unwrap_or(GITHUB_MAX_RESPONSE_BYTES),
            now: options.now.unwrap_or_else(|| Rc::new(orrery_js::date::now)),
            scope: options.scope,
            rate: RefCell::new(None),
        })
    }

    /// The rate budget the last answer reported, if any did.
    pub fn last_rate(&self) -> Option<GitHubRateLimit> {
        self.rate.borrow().clone()
    }

    /// Whether `url` is on this endpoint: same origin, under the base path.
    pub fn on_endpoint(&self, url: &Url) -> bool {
        let base = base_path(&self.endpoint);
        url.origin() == self.endpoint.origin()
            && !has_credentials(url)
            && (base.is_empty() || url.path() == base || under(url.path(), base))
    }

    /// Whether `url` (already on the endpoint) is inside the scope, when there is one.
    pub fn in_scope(&self, url: &Url) -> bool {
        let Some(scope) = self.scope else { return true };
        let path = url.path().get(base_path(&self.endpoint).len()..).unwrap_or_default();
        let repository = format!("/repositories/{}", scope.repository_id);
        path == "/user" || path == repository || under(path, &repository)
    }

    fn resolve(&self, path: &str, query: &IndexMap<String, String>, label: &GitHubRequestLabel) -> Result<Url> {
        let mut url = if regexp!(r"^https?:\/\/", "i").test(path) {
            Url::parse(path).map_err(OrreryError::foreign)?
        } else {
            if !path.starts_with('/') || path.contains("//") || regexp!(r"(^|\/)\.\.?(\/|$)").test(path) {
                return Err(refused("not a path under the endpoint", label).into());
            }
            Url::parse(&format!("{}{path}", self.base_url)).map_err(OrreryError::foreign)?
        };
        if !self.on_endpoint(&url) {
            return Err(refused("the URL is not on the GitHub endpoint", label).into());
        }
        for (key, value) in query {
            set_search_param(&mut url, key, value);
        }
        Ok(url)
    }

    pub async fn request(&self, req: GitHubRequest) -> Result<GitHubResponse> {
        let method = req.method;
        let asked = GitHubRequestLabel {
            method: method.as_str().to_owned(),
            path: req.path.split('?').next().unwrap_or_default().to_owned(),
        };
        let mut url = self.resolve(&req.path, &req.query, &asked)?;
        let mut redirects = 0;
        loop {
            let label = GitHubRequestLabel {
                method: method.as_str().to_owned(),
                path: url.path().to_owned(),
            };
            let response = self.send(method, &url, &req, &label).await?;
            let status = response.status;
            if (300..400).contains(&status) && status != 304 {
                let location = response.headers.get("location");
                drop(response);
                let target = location.and_then(|location| url.join(&location).ok());
                // Only a read follows a redirect, only on this endpoint, and only a few times.
                match target {
                    Some(target)
                        if method == GitHubMethod::Get && self.on_endpoint(&target) && redirects < MAX_REDIRECTS =>
                    {
                        url = target;
                    }
                    _ => {
                        return Err(refused(&format!("a {status} redirect was not followed"), &label)
                            .with_status(status)
                            .into());
                    }
                }
                redirects += 1;
                continue;
            }
            return self.answer(response, &label).await;
        }
    }

    async fn send(
        &self,
        method: GitHubMethod,
        url: &Url,
        req: &GitHubRequest,
        label: &GitHubRequestLabel,
    ) -> Result<Response> {
        // The hand-off: whatever led here (a path, a paging link, a redirect), the token is read for
        // this URL only once it is on the endpoint and in scope, and goes to this URL only.
        if !self.on_endpoint(url) {
            return Err(refused("the URL is not on the GitHub endpoint", label).into());
        }
        if !self.in_scope(url) {
            return Err(refused("the URL is outside the request scope", label).into());
        }
        let timeout = AbortSignal::timeout(Duration::from_millis(self.timeout_ms));
        let signal = AbortSignal::any(std::iter::once(&timeout).chain(&req.signal));
        let token = (self.token)(GitHubTokenUse {
            endpoint: self.base_url.clone(),
            url: url.as_str().to_owned(),
            method: method.as_str().to_owned(),
        })
        .await?;
        let mut request = Request::new(method.as_str(), url.clone())
            .header("accept", "application/vnd.github+json")
            .header("authorization", format!("Bearer {token}"))
            .header("user-agent", "orrery")
            .header("x-github-api-version", GITHUB_API_VERSION)
            .redirect(Redirect::Manual)
            .signal(signal.clone());
        if let Some(etag) = &req.etag {
            request = request.header("if-none-match", etag);
        }
        if let Some(body) = &req.body {
            request = request
                .header("content-type", "application/json")
                .body(string::to_utf8(&json::stringify(body)).into_owned());
        }
        self.fetch.fetch(request).await.map_err(|error| {
            if req.signal.as_ref().is_some_and(AbortSignal::aborted) {
                return error;
            }
            if signal.aborted() {
                let message = format!("no answer within {} ms", self.timeout_ms);
                return GitHubRequestError::new(GitHubErrorKind::Timeout, &message, label).into();
            }
            GitHubRequestError::new(
                GitHubErrorKind::Network,
                "the request failed before an answer",
                label,
            )
            .into()
        })
    }

    async fn answer(&self, response: Response, label: &GitHubRequestLabel) -> Result<GitHubResponse> {
        let status = response.status;
        let headers = response.headers.clone();
        let invalid = |message: &str| {
            GitHubRequestError::new(GitHubErrorKind::InvalidResponse, message, label).with_status(status)
        };
        let rate = rate_of(&headers);
        if rate.is_some() {
            self.rate.replace(rate.clone());
        }
        if int(headers.get("content-length")).is_some_and(|declared| declared as u64 > self.max_response_bytes as u64) {
            return Err(invalid("the answer is over the size bound").into());
        }
        let bytes = self.body(response, label).await?;
        let text =
            orrery_js::buffer::decode_utf8_fatal(&bytes).ok_or_else(|| invalid("the answer is not UTF-8"))?;
        let mut data = None;
        if !text.is_empty() {
            match json::parse(&text) {
                Ok(value) => data = Some(value),
                Err(_) if status < 400 => return Err(invalid("the answer is not JSON").into()),
                Err(_) => {}
            }
        }
        if status >= 400 {
            return Err(self.failure(status, &headers, data.as_ref(), rate, label).into());
        }
        let mut links = GitHubLinks::default();
        for (rel, href) in parse_links(headers.get("link")) {
            let link = match rel.as_str() {
                "next" => &mut links.next,
                "prev" => &mut links.prev,
                "first" => &mut links.first,
                "last" => &mut links.last,
                _ => continue,
            };
            match Url::parse(&href) {
                Ok(target) if self.on_endpoint(&target) => *link = Some(target.into()),
                _ => {
                    return Err(refused(&format!("a {rel} link is not on the GitHub endpoint"), label)
                        .with_status(status)
                        .into());
                }
            }
        }
        Ok(GitHubResponse {
            status,
            data: data.filter(|_| status != 304),
            not_modified: status == 304,
            etag: headers.get("etag"),
            rate,
            links,
        })
    }

    /// The body, counted as it arrives: `Content-Length` bounds neither a chunked nor a decompressed
    /// answer, so the bound is enforced on the bytes read, and the stream is cancelled at the bound.
    async fn body(&self, mut response: Response, label: &GitHubRequestLabel) -> Result<Vec<u8>> {
        let status = response.status;
        let mut bytes = Vec::new();
        loop {
            let chunk = response.body.read().await.map_err(|_| {
                GitHubRequestError::new(GitHubErrorKind::Network, "the answer was cut off", label).with_status(status)
            })?;
            let Some(chunk) = chunk else { return Ok(bytes) };
            if bytes.len() + chunk.len() > self.max_response_bytes {
                return Err(GitHubRequestError::new(
                    GitHubErrorKind::InvalidResponse,
                    "the answer is over the size bound",
                    label,
                )
                .with_status(status)
                .into());
            }
            bytes.extend_from_slice(&chunk);
        }
    }

    fn failure(
        &self,
        status: u16,
        headers: &Headers,
        data: Option<&Json>,
        rate: Option<GitHubRateLimit>,
        label: &GitHubRequestLabel,
    ) -> GitHubRequestError {
        // The provider's own words stay here: they are read only to recognise a secondary rate limit
        // (GitHub documents that signal only in the message) and never reach the error, which carries
        // the status and the retry guidance alone.
        let raw = data.and_then(|data| data.get("message")).and_then(Json::as_str);
        let secondary_limit =
            raw.is_some_and(|raw| regexp!("secondary rate limit|rate limit exceeded", "i").test(raw));
        let exhausted = rate.as_ref().filter(|rate| rate.remaining == 0).map(|rate| rate.reset_at);
        let retry_after = int(headers.get("retry-after"));
        let failed = |kind: GitHubErrorKind, retry_at: Option<i64>| {
            GitHubRequestError::new(kind, &format!("HTTP {status}"), label).with_details(GitHubErrorDetails {
                status: Some(status),
                retry_at,
                rate: rate.clone(),
            })
        };
        let after = |seconds: i64| (self.now)() + seconds * 1000;
        // GitHub's documented rate-limit signals, in its order: retry-after, then an exhausted
        // primary budget (wait for its reset), then a secondary limit named only in the message.
        let limited =
            status == 429 || (status == 403 && (retry_after.is_some() || exhausted.is_some() || secondary_limit));
        if limited {
            let retry_at = match (retry_after, exhausted) {
                (Some(seconds), _) => after(seconds),
                (None, Some(reset_at)) => reset_at.max((self.now)()),
                (None, None) => (self.now)() + SECONDARY_LIMIT_WAIT_MS,
            };
            return failed(GitHubErrorKind::RateLimited, Some(retry_at));
        }
        match status {
            401 => failed(GitHubErrorKind::Unauthorized, None),
            403 => failed(GitHubErrorKind::Forbidden, None),
            404 => failed(GitHubErrorKind::NotFound, None),
            500.. => failed(GitHubErrorKind::Unavailable, retry_after.map(after)),
            _ => failed(GitHubErrorKind::Refused, None),
        }
    }
}

fn refused(message: &str, label: &GitHubRequestLabel) -> GitHubRequestError {
    GitHubRequestError::new(GitHubErrorKind::Refused, message, label)
}

fn under(path: &str, base: &str) -> bool {
    path.strip_prefix(base).is_some_and(|rest| rest.starts_with('/'))
}

/// `url.searchParams.set(key, value)`.
pub(crate) fn set_search_param(url: &mut Url, key: &str, value: &str) {
    let mut pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    let first = pairs.iter().position(|(name, _)| name == key);
    match first {
        Some(first) => {
            pairs[first].1 = value.to_owned();
            let mut at = 0;
            pairs.retain(|(name, _)| {
                at += 1;
                at - 1 <= first || name != key
            });
        }
        None => pairs.push((key.to_owned(), value.to_owned())),
    }
    url.query_pairs_mut().clear().extend_pairs(pairs);
}

fn canonical_api_destination(value: &str) -> Option<String> {
    let url = Url::parse(without_trailing_slashes(value)).ok()?;
    let https = url.scheme() == "https" || (url.scheme() == "http" && loopback(&url));
    let odd_path = url.path().contains("//") || regexp!(r"(^|\/)\.\.?(\/|$)").test(url.path());
    if carries_more(&url) || !https || odd_path {
        return None;
    }
    Some(url.as_str().strip_suffix('/').unwrap_or(url.as_str()).to_owned())
}
