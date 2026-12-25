//! The read-only GitHub client (#1852; reusable by the tracker import #349): the authenticated
//! account, users and repositories, open pull requests, and their reviews, review comments and
//! conversation comments. It only ever sends `GET`.
//!
//! Everything is addressed by numeric id where GitHub allows it (`/repositories/{id}/…`), so a
//! renamed or transferred repository is still the same repository, and a name never decides
//! anything. Names are resolved to ids once, by `user(login)` and `repository_by_name`.
//!
//! Answers are validated: an id JavaScript cannot hold exactly, a commit id that is not a full
//! object id, or a field of the wrong type fails the whole call (`invalid-response`) rather than
//! being guessed at. Lists are paged up to a bound; a list over its bound says so (`complete:
//! false`), and a caller must not read anything into what it did not get.

use super::transport::{
    GitHubErrorKind, GitHubRateLimit, GitHubRequest, GitHubRequestError, GitHubRequestLabel, GitHubTransport,
    GitHubTransportOptions, set_search_param,
};
use super::wire::{Read, Seen, Wire};
use indexmap::IndexMap;
use orrery_base::{AbortSignal, Json, OrreryError, Result};
use orrery_fetch::Url;
use orrery_js::{number, regexp, string, uri};
use orrery_model::FeedbackReviewState;
use std::cell::RefCell;
use std::rc::Rc;

/// GitHub's largest page.
pub const GITHUB_MAX_PER_PAGE: usize = 100;
/// The bound on one list when a caller names none.
pub const GITHUB_DEFAULT_LIST_LIMIT: usize = 1_000;

const TEXT_MAX: usize = 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitHubAccountType {
    User,
    Bot,
    Other,
}

/// A user, bot or organization. Decisions use `id`; `login` is display only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubAccount {
    pub id: i64,
    pub login: String,
    pub r#type: GitHubAccountType,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubRepository {
    pub id: i64,
    pub node_id: String,
    /// `owner/name` as GitHub reports it now. Display and the fetch-remote check only.
    pub full_name: String,
    pub owner: GitHubAccount,
    pub private: bool,
    pub fork: bool,
    pub default_branch: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubLabel {
    pub id: i64,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitHubPullRequestState {
    Open,
    Closed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubHead {
    pub r#ref: String,
    pub sha: String,
    pub repository_id: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubBase {
    pub r#ref: String,
    pub repository_id: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubPullRequest {
    pub id: i64,
    pub node_id: String,
    pub number: i64,
    pub state: GitHubPullRequestState,
    pub draft: bool,
    /// `None` for a deleted account.
    pub author: Option<GitHubAccount>,
    pub labels: Vec<GitHubLabel>,
    pub head: GitHubHead,
    pub base: GitHubBase,
    pub updated_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubReview {
    pub id: i64,
    pub node_id: String,
    pub author: Option<GitHubAccount>,
    /// `""` when the review has none.
    pub body: String,
    pub state: FeedbackReviewState,
    pub commit_id: Option<String>,
    pub submitted_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubReviewComment {
    pub id: i64,
    pub node_id: String,
    pub review_id: Option<i64>,
    pub in_reply_to_id: Option<i64>,
    pub author: Option<GitHubAccount>,
    pub body: String,
    pub path: String,
    /// `None` when the comment is outdated.
    pub line: Option<i64>,
    pub commit_id: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubIssueComment {
    pub id: i64,
    pub node_id: String,
    pub author: Option<GitHubAccount>,
    pub body: String,
    pub updated_at: String,
}

/// One bounded list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubList<T> {
    pub items: Vec<T>,
    /// False when the list has more than the bound: `items` is then a prefix, never the whole.
    pub complete: bool,
    /// True when the provider answered every page `304 Not Modified` (served from the cache).
    pub not_modified: bool,
}

#[derive(Clone, Debug, Default)]
pub struct GitHubListOptions {
    /// At most this many items. Defaults to `GITHUB_DEFAULT_LIST_LIMIT`.
    pub limit: Option<usize>,
    pub signal: Option<AbortSignal>,
}

/// Validators for paged answers, kept with the URL they came from.
#[derive(Clone, Debug, PartialEq)]
pub struct GitHubEtagEntry {
    pub etag: String,
    pub data: Json,
    /// The page after this one, when there was one.
    pub next: Option<String>,
    /// Whether the page held a full `per_page` of items.
    pub full: bool,
}

pub trait GitHubEtagCache {
    fn get(&self, url: &str) -> Option<GitHubEtagEntry>;
    fn set(&self, url: &str, entry: GitHubEtagEntry);
}

/// A bounded in-memory cache, least recently used out first. Nothing is written anywhere.
pub struct MemoryEtagCache {
    entries: RefCell<IndexMap<String, GitHubEtagEntry>>,
    max: usize,
}

impl MemoryEtagCache {
    pub fn new(max: usize) -> Self {
        MemoryEtagCache {
            entries: RefCell::default(),
            max,
        }
    }
}

impl Default for MemoryEtagCache {
    fn default() -> Self {
        Self::new(2_000)
    }
}

impl GitHubEtagCache for MemoryEtagCache {
    fn get(&self, url: &str) -> Option<GitHubEtagEntry> {
        let mut entries = self.entries.borrow_mut();
        let entry = entries.shift_remove(url)?;
        entries.insert(url.to_owned(), entry.clone());
        Some(entry)
    }

    fn set(&self, url: &str, entry: GitHubEtagEntry) {
        let mut entries = self.entries.borrow_mut();
        entries.shift_remove(url);
        entries.insert(url.to_owned(), entry);
        while entries.len() > self.max {
            entries.shift_remove_index(0);
        }
    }
}

#[derive(Clone, Default)]
pub struct GitHubReadClientOptions {
    /// Defaults to a fresh `MemoryEtagCache`.
    pub etags: Option<Rc<dyn GitHubEtagCache>>,
    /// Items per page, 1 to 100 (the default). Smaller pages are for tests of paging.
    pub per_page: Option<usize>,
}

pub struct GitHubReadClient {
    pub transport: Rc<GitHubTransport>,
    etags: Rc<dyn GitHubEtagCache>,
    per_page: usize,
}

impl GitHubReadClient {
    pub fn new(options: GitHubTransportOptions) -> Result<Self> {
        Self::on(Rc::new(GitHubTransport::new(options)?), GitHubReadClientOptions::default())
    }

    pub fn on(transport: Rc<GitHubTransport>, options: GitHubReadClientOptions) -> Result<Self> {
        let per_page = options.per_page.unwrap_or(GITHUB_MAX_PER_PAGE);
        if !(1..=GITHUB_MAX_PER_PAGE).contains(&per_page) {
            return Err(OrreryError::plain(format!("perPage is 1 to {GITHUB_MAX_PER_PAGE}")));
        }
        Ok(GitHubReadClient {
            transport,
            etags: options.etags.unwrap_or_else(|| Rc::new(MemoryEtagCache::default())),
            per_page,
        })
    }

    /// The rate budget the last answer reported.
    pub fn rate(&self) -> Option<GitHubRateLimit> {
        self.transport.last_rate()
    }

    /// The token's own account.
    pub async fn authenticated_user(&self, signal: Option<&AbortSignal>) -> Result<GitHubAccount> {
        self.one("/user", account, signal).await
    }

    /// Resolve a login to its account, once (enrollment).
    pub async fn user(&self, login: &str, signal: Option<&AbortSignal>) -> Result<GitHubAccount> {
        self.one(&format!("/users/{}", name_segment(login, "login")?), account, signal)
            .await
    }

    pub async fn repository(&self, repository_id: i64, signal: Option<&AbortSignal>) -> Result<GitHubRepository> {
        self.one(&format!("/repositories/{}", id(repository_id)?), repository, signal)
            .await
    }

    /// Resolve `owner/name` to the repository, once (enrollment). A renamed one is followed to its id.
    pub async fn repository_by_name(
        &self,
        owner: &str,
        name: &str,
        signal: Option<&AbortSignal>,
    ) -> Result<GitHubRepository> {
        let path = format!(
            "/repos/{}/{}",
            name_segment(owner, "owner")?,
            name_segment(name, "repository name")?
        );
        self.one(&path, repository, signal).await
    }

    /// Resolve a label by its name in one repository, once (enrollment's opt-out label).
    pub async fn label(&self, repository_id: i64, name: &str, signal: Option<&AbortSignal>) -> Result<GitHubLabel> {
        if name.is_empty() || string::len(name) > 200 {
            return Err(OrreryError::plain("not a GitHub label"));
        }
        let path = format!(
            "/repositories/{}/labels/{}",
            id(repository_id)?,
            uri::encode_component(name)
        );
        self.one(&path, |wire| label(wire, 1), signal).await
    }

    pub async fn pull_request(
        &self,
        repository_id: i64,
        number: i64,
        signal: Option<&AbortSignal>,
    ) -> Result<GitHubPullRequest> {
        let path = format!("/repositories/{}/pulls/{}", id(repository_id)?, id(number)?);
        self.one(&path, pull_request, signal).await
    }

    /// Open pull requests, newest first: GitHub's default order for this list (created, descending),
    /// so no `sort` or `direction` is sent.
    pub async fn open_pull_requests(
        &self,
        repository_id: i64,
        options: GitHubListOptions,
    ) -> Result<GitHubList<GitHubPullRequest>> {
        let path = format!("/repositories/{}/pulls", id(repository_id)?);
        self.list(&path, &[("state", "open")], pull_request, options).await
    }

    /// The highest pull request number of any state, or 0 when the repository has none: one request
    /// for the newest pull request (GitHub's default order for this list is created, newest first,
    /// so no `sort` or `direction` is sent). A baseline records it so that a pull request closed at
    /// enrollment and reopened later is not taken for a new one.
    pub async fn latest_pull_request_number(
        &self,
        repository_id: i64,
        signal: Option<&AbortSignal>,
    ) -> Result<i64> {
        let path = format!("/repositories/{}/pulls", id(repository_id)?);
        let response = self
            .transport
            .request(GitHubRequest {
                path: path.clone(),
                query: [("state", "all"), ("per_page", "1")]
                    .map(|(key, value)| (key.to_owned(), value.to_owned()))
                    .into(),
                signal: signal.cloned(),
                ..Default::default()
            })
            .await?;
        let page = parse(
            |wire| wire.list(|pr| pr.object()?.field("number").id()),
            response.data.as_ref(),
            &path,
        )?;
        Ok(page.into_iter().max().unwrap_or(0))
    }

    /// Submitted reviews, oldest first (a token's own pending review too, as GitHub shows it).
    pub async fn reviews(
        &self,
        repository_id: i64,
        number: i64,
        options: GitHubListOptions,
    ) -> Result<GitHubList<GitHubReview>> {
        let path = format!("/repositories/{}/pulls/{}/reviews", id(repository_id)?, id(number)?);
        self.list(&path, &[], review, options).await
    }

    /// Inline review comments, oldest first: GitHub's default order for this list.
    pub async fn review_comments(
        &self,
        repository_id: i64,
        number: i64,
        options: GitHubListOptions,
    ) -> Result<GitHubList<GitHubReviewComment>> {
        let path = format!("/repositories/{}/pulls/{}/comments", id(repository_id)?, id(number)?);
        self.list(&path, &[], review_comment, options).await
    }

    /// Conversation comments on the pull request, oldest first.
    pub async fn issue_comments(
        &self,
        repository_id: i64,
        number: i64,
        options: GitHubListOptions,
    ) -> Result<GitHubList<GitHubIssueComment>> {
        let path = format!("/repositories/{}/issues/{}/comments", id(repository_id)?, id(number)?);
        self.list(&path, &[], issue_comment, options).await
    }

    async fn one<T>(
        &self,
        path: &str,
        read: impl Fn(&Wire<'_>) -> Read<T>,
        signal: Option<&AbortSignal>,
    ) -> Result<T> {
        let response = self
            .transport
            .request(GitHubRequest {
                path: path.to_owned(),
                signal: signal.cloned(),
                ..Default::default()
            })
            .await?;
        parse(read, response.data.as_ref(), path)
    }

    async fn list<T>(
        &self,
        path: &str,
        query: &[(&str, &str)],
        read: impl Fn(&Wire<'_>) -> Read<T>,
        options: GitHubListOptions,
    ) -> Result<GitHubList<T>> {
        let limit = options.limit.unwrap_or(GITHUB_DEFAULT_LIST_LIMIT);
        if limit < 1 {
            return Err(OrreryError::plain("a list limit is a positive integer"));
        }
        let mut items = Vec::new();
        let mut not_modified = true;
        let mut next = Some(self.first_page(path, query)?);
        let mut seen = Seen::default();
        while let Some(url) = next {
            if seen.again(&url) {
                return Err(invalid("paging loops back", path));
            }
            // A 304 says this page is unchanged, not that no page came after it: a full last page can
            // gain a successor without changing. So only a page that cannot have one is asked about.
            let cached = self
                .etags
                .get(&url)
                .filter(|stored| stored.next.is_some() || !stored.full);
            let response = self
                .transport
                .request(GitHubRequest {
                    path: url.clone(),
                    etag: cached.as_ref().map(|cached| cached.etag.clone()),
                    signal: options.signal.clone(),
                    ..Default::default()
                })
                .await?;
            let (data, following) = if response.not_modified {
                let cached = cached.ok_or_else(|| invalid("304 for a page never read", path))?;
                (Some(cached.data), cached.next)
            } else {
                not_modified = false;
                if let Some(etag) = response.etag {
                    let full = matches!(&response.data, Some(Json::Array(page)) if page.len() >= self.per_page);
                    self.etags.set(
                        &url,
                        GitHubEtagEntry {
                            etag,
                            data: response.data.clone().unwrap_or_default(),
                            full,
                            next: response.links.next.clone(),
                        },
                    );
                }
                (response.data, response.links.next)
            };
            for item in parse(|wire| wire.list(&read), data.as_ref(), path)? {
                if items.len() >= limit {
                    return Ok(GitHubList {
                        items,
                        complete: false,
                        not_modified: false,
                    });
                }
                items.push(item);
            }
            next = following;
        }
        Ok(GitHubList {
            items,
            complete: true,
            not_modified,
        })
    }

    fn first_page(&self, path: &str, query: &[(&str, &str)]) -> Result<String> {
        let mut url = Url::parse(&format!("{}{path}", self.transport.base_url)).map_err(OrreryError::foreign)?;
        for (key, value) in query {
            set_search_param(&mut url, key, value);
        }
        set_search_param(&mut url, "per_page", &self.per_page.to_string());
        Ok(url.into())
    }
}

pub(crate) fn is_id(value: i64) -> bool {
    value > 0 && number::is_safe_integer(value as f64)
}

fn id(value: i64) -> Result<i64> {
    if is_id(value) {
        Ok(value)
    } else {
        Err(OrreryError::plain("a GitHub id is a positive safe integer"))
    }
}

/// A login or repository name segment as GitHub spells them; anything else never reaches a URL.
fn name_segment<'a>(value: &'a str, what: &str) -> Result<&'a str> {
    if regexp!("^[A-Za-z0-9](?:[A-Za-z0-9._-]{0,99})$").test(value) {
        Ok(value)
    } else {
        Err(OrreryError::plain(format!("not a GitHub {what}")))
    }
}

fn invalid(message: &str, path: &str) -> OrreryError {
    let label = GitHubRequestLabel {
        method: "GET".to_owned(),
        path: path.to_owned(),
    };
    GitHubRequestError::new(GitHubErrorKind::InvalidResponse, message, &label).into()
}

fn parse<T>(read: impl Fn(&Wire<'_>) -> Read<T>, data: Option<&Json>, path: &str) -> Result<T> {
    read(&Wire::body(data)).map_err(|place| {
        let place = if place.is_empty() { "body" } else { &place };
        invalid(&format!("the answer does not match the API ({place})"), path)
    })
}

fn account(wire: &Wire<'_>) -> Read<GitHubAccount> {
    let wire = wire.object()?;
    Ok(GitHubAccount {
        id: wire.field("id").id()?,
        login: wire.field("login").text(1, 100)?,
        r#type: match wire.field("type").text(0, 50)?.as_str() {
            "User" => GitHubAccountType::User,
            "Bot" => GitHubAccountType::Bot,
            _ => GitHubAccountType::Other,
        },
    })
}

fn author(wire: &Wire<'_>) -> Read<Option<GitHubAccount>> {
    wire.field("user").nullable(account)
}

fn repository(wire: &Wire<'_>) -> Read<GitHubRepository> {
    let wire = wire.object()?;
    let id = wire.field("id").id()?;
    let node_id = node_id(&wire)?;
    wire.field("name").text(1, 200)?;
    Ok(GitHubRepository {
        id,
        node_id,
        full_name: wire.field("full_name").text(1, 300)?,
        owner: account(&wire.field("owner"))?,
        private: wire.field("private").bool()?,
        fork: wire.field("fork").bool()?,
        default_branch: wire.field("default_branch").text(1, 500)?,
    })
}

fn node_id(wire: &Wire<'_>) -> Read<String> {
    wire.field("node_id").text(1, 200)
}

fn label(wire: &Wire<'_>, shortest: usize) -> Read<GitHubLabel> {
    let wire = wire.object()?;
    Ok(GitHubLabel {
        id: wire.field("id").id()?,
        name: wire.field("name").text(shortest, 200)?,
    })
}

fn pull_request(wire: &Wire<'_>) -> Read<GitHubPullRequest> {
    let wire = wire.object()?;
    Ok(GitHubPullRequest {
        id: wire.field("id").id()?,
        node_id: node_id(&wire)?,
        number: wire.field("number").id()?,
        state: wire.field("state").one_of(|state| match state {
            "open" => Some(GitHubPullRequestState::Open),
            "closed" => Some(GitHubPullRequestState::Closed),
            _ => None,
        })?,
        draft: wire.field("draft").optional(Wire::bool)?.unwrap_or(false),
        author: author(&wire)?,
        labels: wire.field("labels").list(|item| label(item, 0))?,
        head: {
            let head = wire.field("head").object()?;
            GitHubHead {
                r#ref: head.field("ref").text(1, 500)?,
                sha: head.field("sha").object_id()?,
                repository_id: head.field("repo").nullable(|repo| repo.object()?.field("id").id())?,
            }
        },
        base: {
            let base = wire.field("base").object()?;
            GitHubBase {
                r#ref: base.field("ref").text(1, 500)?,
                repository_id: base.field("repo").object()?.field("id").id()?,
            }
        },
        updated_at: wire.field("updated_at").time()?,
    })
}

fn review(wire: &Wire<'_>) -> Read<GitHubReview> {
    let wire = wire.object()?;
    Ok(GitHubReview {
        id: wire.field("id").id()?,
        node_id: node_id(&wire)?,
        author: author(&wire)?,
        body: wire
            .field("body")
            .nullable(|body| body.text(0, TEXT_MAX))?
            .unwrap_or_default(),
        state: wire.field("state").one_of(FeedbackReviewState::parse)?,
        commit_id: wire.field("commit_id").nullable(Wire::object_id)?,
        submitted_at: wire.field("submitted_at").optional(Wire::time)?,
    })
}

fn review_comment(wire: &Wire<'_>) -> Read<GitHubReviewComment> {
    let wire = wire.object()?;
    Ok(GitHubReviewComment {
        id: wire.field("id").id()?,
        node_id: node_id(&wire)?,
        review_id: wire.field("pull_request_review_id").nullable(Wire::id)?,
        in_reply_to_id: wire.field("in_reply_to_id").optional(Wire::id)?,
        author: author(&wire)?,
        body: wire.field("body").text(0, TEXT_MAX)?,
        path: wire.field("path").text(1, 4096)?,
        line: wire
            .field("line")
            .optional(|line| line.nullable(Wire::int))?
            .flatten(),
        commit_id: wire.field("commit_id").object_id()?,
        updated_at: wire.field("updated_at").time()?,
    })
}

fn issue_comment(wire: &Wire<'_>) -> Read<GitHubIssueComment> {
    let wire = wire.object()?;
    Ok(GitHubIssueComment {
        id: wire.field("id").id()?,
        node_id: node_id(&wire)?,
        author: author(&wire)?,
        body: wire
            .field("body")
            .optional(|body| body.nullable(|body| body.text(0, TEXT_MAX)))?
            .flatten()
            .unwrap_or_default(),
        updated_at: wire.field("updated_at").time()?,
    })
}
