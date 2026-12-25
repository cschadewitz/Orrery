//! The fake GitHub REST API of packages/testing/src/fake-github.ts, answering a `Fetch` in this
//! process instead of a socket. The scripted state, the shapes, the status codes and the faults are
//! the same: an unknown route is 404, and a query parameter a route does not implement is 422.

use crate::github::{GitHubToken, GitHubTransportOptions};
use async_trait::async_trait;
use bytes::Bytes;
use indexmap::IndexMap;
use orrery_base::{Json, Result, iso_from_ms, json};
use orrery_fetch::{Fetch, FetchError, Headers, Request, Response, Url};
use orrery_js::{json, regexp, uri};
use sha2::{Digest, Sha256};
use std::cell::{Cell, Ref, RefCell};
use std::collections::BTreeMap;
use std::future::ready;
use std::rc::Rc;

pub const URL: &str = "http://127.0.0.1:4010";
const HOUR: i64 = 3_600_000;

#[derive(Clone, Debug)]
pub struct FakeUser {
    pub id: i64,
    pub login: String,
    pub r#type: &'static str,
}

#[derive(Clone, Debug)]
pub struct FakeRepository {
    pub id: i64,
    pub owner_id: i64,
    pub owner: String,
    pub name: String,
    pub default_branch: String,
    /// Earlier `owner/name`s, lower-cased; each answers with a redirect to `/repositories/{id}`.
    pub former_names: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct FakeLabel {
    pub id: i64,
    pub repository_id: i64,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct FakePullRequest {
    pub id: i64,
    pub node_id: String,
    pub repository_id: i64,
    pub number: i64,
    pub open: bool,
    pub draft: bool,
    pub author_id: i64,
    pub head_ref: String,
    pub head_sha: String,
    /// Another repository's for a fork, `None` when the fork was deleted.
    pub head_repository_id: Option<i64>,
    pub base_ref: String,
    pub label_ids: Vec<i64>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug)]
pub struct FakeReview {
    pub id: i64,
    pub node_id: String,
    pub repository_id: i64,
    pub pull_number: i64,
    pub user_id: i64,
    pub state: String,
    pub body: String,
    pub commit_id: String,
    /// Absent while `PENDING`.
    pub submitted_at: Option<String>,
}

#[derive(Clone, Debug)]
pub struct FakeReviewComment {
    pub id: i64,
    pub repository_id: i64,
    pub pull_number: i64,
    pub review_id: i64,
    pub user_id: i64,
    pub body: String,
    pub path: String,
    pub line: i64,
    pub commit_id: String,
    pub in_reply_to_id: Option<i64>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug)]
pub struct FakeIssueComment {
    pub id: i64,
    pub repository_id: i64,
    pub number: i64,
    pub user_id: i64,
    pub body: String,
    pub created_at: String,
    pub updated_at: String,
}

/// How to open a pull request. Its head is in the repository itself unless said otherwise.
#[derive(Clone, Debug, Default)]
pub struct Pull {
    pub head: &'static str,
    pub sha: String,
    /// `Some(None)` is a deleted fork.
    pub head_repository: Option<Option<i64>>,
    pub base: Option<&'static str>,
    pub author_id: Option<i64>,
    pub draft: bool,
    pub labels: Vec<&'static str>,
    pub number: Option<i64>,
}

#[derive(Clone, Debug, Default)]
pub struct Review<'a> {
    pub user_id: i64,
    pub state: &'a str,
    pub body: &'a str,
    pub commit_id: Option<&'a str>,
    pub id: Option<i64>,
    /// Inline comments: path, line and body.
    pub comments: Vec<(&'a str, i64, &'a str)>,
}

#[derive(Clone, Debug, Default)]
pub struct Inline<'a> {
    pub user_id: i64,
    pub body: &'a str,
    pub path: &'a str,
    pub line: i64,
    pub review_id: Option<i64>,
    pub in_reply_to_id: Option<i64>,
    pub id: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct TokenOptions {
    pub write: bool,
    pub repositories: Option<Vec<i64>>,
    pub rate_limit: i64,
}

impl Default for TokenOptions {
    fn default() -> Self {
        TokenOptions {
            write: true,
            repositories: None,
            rate_limit: 5000,
        }
    }
}

/// A fault for the next `times` requests that match.
#[derive(Clone, Debug, Default)]
pub struct Fault {
    pub method: Option<&'static str>,
    /// The URL path, exactly. Any path when absent.
    pub path: Option<String>,
    /// A pattern the path must match, instead of `path`.
    pub pattern: Option<&'static str>,
    pub status: Option<u16>,
    /// Lose the connection instead of answering.
    pub reset: bool,
    /// Let the request take effect first, then lose or replace its answer.
    pub after_effect: bool,
    pub retry_after: Option<i64>,
    /// Spends the token's budget for the window.
    pub rate_limit_exhausted: bool,
    pub message: Option<&'static str>,
    /// 1 when 0.
    pub times: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LoggedStatus {
    Answered(u16),
    Reset,
}

#[derive(Clone, Debug)]
pub struct LoggedRequest {
    pub method: String,
    pub path: String,
    pub query: IndexMap<String, String>,
    pub token: Option<String>,
    pub if_none_match: Option<String>,
    pub body: Option<Json>,
    pub status: LoggedStatus,
}

struct Token {
    user_id: i64,
    write: bool,
    repositories: Option<Vec<i64>>,
    limit: i64,
    remaining: i64,
    window_start: i64,
}

#[derive(Default)]
struct State {
    next: BTreeMap<&'static str, i64>,
    users: IndexMap<i64, FakeUser>,
    tokens: IndexMap<String, Token>,
    repositories: IndexMap<i64, FakeRepository>,
    labels: IndexMap<i64, FakeLabel>,
    pulls: IndexMap<(i64, i64), FakePullRequest>,
    reviews: BTreeMap<i64, FakeReview>,
    review_comments: BTreeMap<i64, FakeReviewComment>,
    issue_comments: BTreeMap<i64, FakeIssueComment>,
    faults: Vec<Fault>,
}

struct Answer {
    status: u16,
    body: Option<Json>,
    headers: Vec<(&'static str, String)>,
}

impl Answer {
    fn ok(body: Json) -> Self {
        Answer {
            status: 200,
            body: Some(body),
            headers: Vec::new(),
        }
    }

    fn error(status: u16, message: impl Into<String>) -> Self {
        Answer {
            status,
            body: Some(json!({ "message": message.into() })),
            headers: Vec::new(),
        }
    }
}

type Routed = std::result::Result<Answer, Answer>;

fn not_found() -> Answer {
    Answer::error(404, "Not Found")
}

struct Call {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    user_id: i64,
    write: bool,
    visible: Option<Vec<i64>>,
    body: Option<Json>,
}

impl Call {
    fn query(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    fn sees(&self, repository_id: i64) -> bool {
        self.visible.as_ref().is_none_or(|ids| ids.contains(&repository_id))
    }
}

/// A token source that always gives `token`.
pub fn fixed_token(token: impl Into<String>) -> GitHubToken {
    let token = token.into();
    Rc::new(move |_| Box::pin(ready(Ok(token.clone()))))
}

pub struct FakeGitHub {
    clock: Cell<i64>,
    default_per_page: usize,
    state: RefCell<State>,
    requests: RefCell<Vec<LoggedRequest>>,
}

impl FakeGitHub {
    pub fn start() -> Rc<Self> {
        Self::with_page(30)
    }

    /// `default_per_page` is the page size when a request names none.
    pub fn with_page(default_per_page: usize) -> Rc<Self> {
        let state = State {
            next: [
                ("user", 100),
                ("repository", 2_000),
                ("label", 30_000),
                ("pull", 400_000),
                ("review", 5_000_000),
                ("reviewComment", 60_000_000),
                ("issueComment", 700_000_000),
            ]
            .into(),
            ..Default::default()
        };
        Rc::new(FakeGitHub {
            clock: Cell::new(1_767_225_600_000),
            default_per_page,
            state: RefCell::new(state),
            requests: RefCell::default(),
        })
    }

    /// Options for a client of this fake, on its clock.
    pub fn options(self: &Rc<Self>, token: &str) -> GitHubTransportOptions {
        let (clock, token) = (self.clone(), token.to_owned());
        GitHubTransportOptions {
            base_url: Some(URL.to_owned()),
            fetch: Some(self.clone()),
            now: Some(Rc::new(move || clock.now())),
            ..GitHubTransportOptions::new(fixed_token(token))
        }
    }

    pub fn requests(&self) -> Vec<LoggedRequest> {
        self.requests.borrow().clone()
    }

    pub fn clear_requests(&self) {
        self.requests.borrow_mut().clear();
    }

    pub fn now(&self) -> i64 {
        self.clock.get()
    }

    pub fn advance_clock(&self, ms: i64) {
        assert!(ms >= 0, "the clock only moves forward");
        self.clock.set(self.clock.get() + ms);
    }

    fn iso(&self) -> String {
        iso_from_ms(self.now())
    }

    fn allocate(&self, kind: &'static str, id: Option<i64>, taken: impl Fn(&State, i64) -> bool) -> i64 {
        let mut state = self.state.borrow_mut();
        if let Some(id) = id {
            assert!(!taken(&state, id), "{kind} {id} already exists");
            return id;
        }
        let mut next = state.next[kind];
        while taken(&state, next) {
            next += 1;
        }
        state.next.insert(kind, next + 1);
        next
    }

    pub fn add_user(&self, login: &str, r#type: &'static str) -> FakeUser {
        assert!(self.user_by_login(login).is_none(), "user {login} already exists");
        let id = self.allocate("user", None, |state, id| state.users.contains_key(&id));
        let user = FakeUser {
            id,
            login: login.to_owned(),
            r#type,
        };
        self.state.borrow_mut().users.insert(id, user.clone());
        user
    }

    pub fn rename_user(&self, user_id: i64, login: &str) {
        self.state.borrow_mut().users[&user_id].login = login.to_owned();
    }

    fn user_by_login(&self, login: &str) -> Option<FakeUser> {
        let state = self.state.borrow();
        state
            .users
            .values()
            .find(|user| user.login.eq_ignore_ascii_case(login))
            .cloned()
    }

    /// Accept `token` as `user_id`. A token not added answers 401.
    pub fn add_token(&self, token: &str, user_id: i64, options: TokenOptions) {
        let mut state = self.state.borrow_mut();
        assert!(state.users.contains_key(&user_id), "no user {user_id}");
        let token_state = Token {
            user_id,
            write: options.write,
            repositories: options.repositories,
            limit: options.rate_limit,
            remaining: options.rate_limit,
            window_start: self.now(),
        };
        state.tokens.insert(token.to_owned(), token_state);
    }

    pub fn revoke_token(&self, token: &str) {
        self.state.borrow_mut().tokens.shift_remove(token);
    }

    pub fn set_rate_remaining(&self, token: &str, remaining: i64) {
        self.state.borrow_mut().tokens[token].remaining = remaining;
    }

    fn owner(&self, owner: &str) -> i64 {
        self.user_by_login(owner)
            .unwrap_or_else(|| self.add_user(owner, "User"))
            .id
    }

    /// Add `owner/name`, creating the owner user if it does not exist.
    pub fn add_repository(&self, owner: &str, name: &str) -> FakeRepository {
        let owner_id = self.owner(owner);
        let id = self.allocate("repository", None, |state, id| state.repositories.contains_key(&id));
        let repository = FakeRepository {
            id,
            owner_id,
            owner: owner.to_owned(),
            name: name.to_owned(),
            default_branch: "main".to_owned(),
            former_names: Vec::new(),
        };
        self.state.borrow_mut().repositories.insert(id, repository.clone());
        repository
    }

    pub fn rename_repository(&self, repository_id: i64, owner: &str, name: &str) {
        let owner_id = self.owner(owner);
        let mut state = self.state.borrow_mut();
        let repository = &mut state.repositories[&repository_id];
        let former = format!("{}/{}", repository.owner, repository.name).to_lowercase();
        repository.former_names.push(former);
        repository.owner_id = owner_id;
        repository.owner = owner.to_owned();
        repository.name = name.to_owned();
    }

    /// The repository's label called `name`, created on first use.
    pub fn label(&self, repository_id: i64, name: &str) -> FakeLabel {
        let found = {
            let state = self.state.borrow();
            assert!(state.repositories.contains_key(&repository_id));
            let mut labels = state.labels.values();
            labels
                .find(|label| label.repository_id == repository_id && label.name == name)
                .cloned()
        };
        found.unwrap_or_else(|| {
            let id = self.allocate("label", None, |state, id| state.labels.contains_key(&id));
            let label = FakeLabel {
                id,
                repository_id,
                name: name.to_owned(),
            };
            self.state.borrow_mut().labels.insert(id, label.clone());
            label
        })
    }

    pub fn open_pull_request(&self, repository_id: i64, pull: Pull) -> FakePullRequest {
        assert!(
            regexp!("^[0-9a-f]{40}([0-9a-f]{24})?$").test(&pull.sha),
            "not a commit id: {}",
            pull.sha
        );
        let label_ids = pull
            .labels
            .iter()
            .map(|name| self.label(repository_id, name).id)
            .collect();
        let (repository, number) = {
            let state = self.state.borrow();
            let taken = state
                .pulls
                .keys()
                .filter(|(repository, _)| *repository == repository_id);
            let number = pull
                .number
                .unwrap_or_else(|| taken.map(|(_, n)| *n).max().unwrap_or(0) + 1);
            assert!(!state.pulls.contains_key(&(repository_id, number)));
            (state.repositories[&repository_id].clone(), number)
        };
        let id = self.allocate("pull", None, |state, id| state.pulls.values().any(|pull| pull.id == id));
        let pr = FakePullRequest {
            id,
            node_id: format!("PR_{id}"),
            repository_id,
            number,
            open: true,
            draft: pull.draft,
            author_id: pull.author_id.unwrap_or(repository.owner_id),
            head_ref: pull.head.to_owned(),
            head_sha: pull.sha,
            head_repository_id: pull.head_repository.unwrap_or(Some(repository_id)),
            base_ref: pull.base.unwrap_or(&repository.default_branch).to_owned(),
            label_ids,
            created_at: self.iso(),
            updated_at: self.iso(),
        };
        self.state
            .borrow_mut()
            .pulls
            .insert((repository_id, number), pr.clone());
        pr
    }

    fn change_pull(&self, repository_id: i64, number: i64, change: impl FnOnce(&mut FakePullRequest)) {
        let mut state = self.state.borrow_mut();
        let pull = state.pulls.get_mut(&(repository_id, number)).expect("no pull request");
        change(pull);
        pull.updated_at = self.iso();
    }

    pub fn move_head(&self, repository_id: i64, number: i64, sha: &str) {
        self.change_pull(repository_id, number, |pull| pull.head_sha = sha.to_owned());
    }

    pub fn set_draft(&self, repository_id: i64, number: i64, draft: bool) {
        self.change_pull(repository_id, number, |pull| pull.draft = draft);
    }

    pub fn set_labels(&self, repository_id: i64, number: i64, names: &[&str]) {
        let ids = names.iter().map(|name| self.label(repository_id, name).id).collect();
        self.change_pull(repository_id, number, |pull| pull.label_ids = ids);
    }

    pub fn close_pull_request(&self, repository_id: i64, number: i64) {
        self.change_pull(repository_id, number, |pull| pull.open = false);
    }

    pub fn reopen_pull_request(&self, repository_id: i64, number: i64) {
        self.change_pull(repository_id, number, |pull| pull.open = true);
    }

    pub fn pull_request(&self, repository_id: i64, number: i64) -> FakePullRequest {
        self.state.borrow().pulls[&(repository_id, number)].clone()
    }

    pub fn submit_review(&self, repository_id: i64, number: i64, review: Review<'_>) -> FakeReview {
        let head = self.pull_request(repository_id, number).head_sha;
        let id = self.allocate("review", review.id, |state, id| state.reviews.contains_key(&id));
        let made = FakeReview {
            id,
            node_id: format!("PRR_{id}"),
            repository_id,
            pull_number: number,
            user_id: review.user_id,
            state: review.state.to_owned(),
            body: review.body.to_owned(),
            commit_id: review.commit_id.map_or(head, str::to_owned),
            submitted_at: (review.state != "PENDING").then(|| self.iso()),
        };
        self.state.borrow_mut().reviews.insert(id, made.clone());
        for (path, line, body) in review.comments {
            self.add_review_comment(
                repository_id,
                number,
                Inline {
                    user_id: review.user_id,
                    body,
                    path,
                    line,
                    review_id: Some(id),
                    ..Default::default()
                },
            );
        }
        made
    }

    pub fn edit_review(&self, review_id: i64, body: &str) {
        self.state
            .borrow_mut()
            .reviews
            .get_mut(&review_id)
            .expect("no review")
            .body = body.to_owned();
    }

    /// Only a submitted `APPROVED` or `CHANGES_REQUESTED` review can be dismissed.
    pub fn dismiss_review(&self, review_id: i64) {
        let mut state = self.state.borrow_mut();
        let review = state.reviews.get_mut(&review_id).expect("no review");
        assert!(matches!(review.state.as_str(), "APPROVED" | "CHANGES_REQUESTED"));
        review.state = "DISMISSED".to_owned();
    }

    /// Remove a review and its comments.
    pub fn delete_review(&self, review_id: i64) {
        let mut state = self.state.borrow_mut();
        state.reviews.remove(&review_id).expect("no review");
        state
            .review_comments
            .retain(|_, comment| comment.review_id != review_id);
    }

    /// A comment outside a review gets a `COMMENTED` review of its own, as on GitHub.
    pub fn add_review_comment(&self, repository_id: i64, number: i64, inline: Inline<'_>) -> FakeReviewComment {
        let review = match inline.review_id {
            Some(id) => self.state.borrow().reviews[&id].clone(),
            None => self.submit_review(
                repository_id,
                number,
                Review {
                    user_id: inline.user_id,
                    state: "COMMENTED",
                    ..Default::default()
                },
            ),
        };
        assert_eq!((review.repository_id, review.pull_number), (repository_id, number));
        let id = self.allocate("reviewComment", inline.id, |state, id| {
            state.review_comments.contains_key(&id)
        });
        let comment = FakeReviewComment {
            id,
            repository_id,
            pull_number: number,
            review_id: review.id,
            user_id: inline.user_id,
            body: inline.body.to_owned(),
            path: inline.path.to_owned(),
            line: inline.line,
            commit_id: review.commit_id,
            in_reply_to_id: inline.in_reply_to_id,
            created_at: self.iso(),
            updated_at: self.iso(),
        };
        self.state.borrow_mut().review_comments.insert(id, comment.clone());
        comment
    }

    pub fn edit_review_comment(&self, comment_id: i64, body: &str) {
        let mut state = self.state.borrow_mut();
        let comment = state.review_comments.get_mut(&comment_id).expect("no review comment");
        comment.body = body.to_owned();
        comment.updated_at = self.iso();
    }

    pub fn delete_review_comment(&self, comment_id: i64) {
        let removed = self.state.borrow_mut().review_comments.remove(&comment_id);
        assert!(removed.is_some(), "no review comment");
    }

    pub fn add_issue_comment(&self, repository_id: i64, number: i64, user_id: i64, body: &str) -> FakeIssueComment {
        self.pull_request(repository_id, number);
        let id = self.allocate("issueComment", None, |state, id| state.issue_comments.contains_key(&id));
        let comment = FakeIssueComment {
            id,
            repository_id,
            number,
            user_id,
            body: body.to_owned(),
            created_at: self.iso(),
            updated_at: self.iso(),
        };
        self.state.borrow_mut().issue_comments.insert(id, comment.clone());
        comment
    }

    pub fn edit_issue_comment(&self, comment_id: i64, body: &str) {
        let mut state = self.state.borrow_mut();
        let comment = state.issue_comments.get_mut(&comment_id).expect("no issue comment");
        comment.body = body.to_owned();
        comment.updated_at = self.iso();
    }

    pub fn delete_issue_comment(&self, comment_id: i64) {
        let removed = self.state.borrow_mut().issue_comments.remove(&comment_id);
        assert!(removed.is_some(), "no issue comment");
    }

    pub fn reviews(&self, repository_id: i64, number: i64) -> Vec<FakeReview> {
        let state = self.state.borrow();
        let on = |review: &&FakeReview| review.repository_id == repository_id && review.pull_number == number;
        state.reviews.values().filter(on).cloned().collect()
    }

    pub fn issue_comments(&self, repository_id: i64, number: i64) -> Vec<FakeIssueComment> {
        let state = self.state.borrow();
        let on = |comment: &&FakeIssueComment| comment.repository_id == repository_id && comment.number == number;
        state.issue_comments.values().filter(on).cloned().collect()
    }

    /// Queue a fault; faults are tried in the order queued.
    pub fn fail(&self, mut fault: Fault) {
        fault.times = fault.times.max(1);
        self.state.borrow_mut().faults.push(fault);
    }

    // ---- JSON as GitHub renders it ----

    fn user_json(state: &State, id: i64) -> Json {
        let user = &state.users[&id];
        json!({ "login": user.login, "id": id, "node_id": format!("U_{id}"), "type": user.r#type, "site_admin": false })
    }

    fn repository_json(state: &State, repository: &FakeRepository) -> Json {
        json!({
            "id": repository.id,
            "node_id": format!("R_{}", repository.id),
            "name": repository.name,
            "full_name": format!("{}/{}", repository.owner, repository.name),
            "owner": Self::user_json(state, repository.owner_id),
            "private": false,
            "fork": false,
            "default_branch": repository.default_branch,
        })
    }

    fn pull_json(state: &State, pull: &FakePullRequest) -> Json {
        let base = &state.repositories[&pull.repository_id];
        let head = pull.head_repository_id.and_then(|id| state.repositories.get(&id));
        let labels: Vec<Json> = pull
            .label_ids
            .iter()
            .map(|id| json!({ "id": id, "node_id": format!("LA_{id}"), "name": state.labels[id].name }))
            .collect();
        json!({
            "id": pull.id,
            "node_id": pull.node_id,
            "number": pull.number,
            "state": if pull.open { "open" } else { "closed" },
            "draft": pull.draft,
            "user": Self::user_json(state, pull.author_id),
            "labels": labels,
            "head": {
                "ref": pull.head_ref,
                "sha": pull.head_sha,
                "repo": head.map(|head| Self::repository_json(state, head)),
            },
            "base": { "ref": pull.base_ref, "repo": Self::repository_json(state, base) },
            "created_at": pull.created_at,
            "updated_at": pull.updated_at,
        })
    }

    fn review_json(state: &State, review: &FakeReview) -> Json {
        let mut value = json!({
            "id": review.id,
            "node_id": review.node_id,
            "user": Self::user_json(state, review.user_id),
            "body": review.body,
            "state": review.state,
            "commit_id": review.commit_id,
        });
        if let Some(at) = &review.submitted_at {
            value["submitted_at"] = json!(at);
        }
        value
    }

    fn review_comment_json(state: &State, comment: &FakeReviewComment) -> Json {
        let mut value = json!({
            "id": comment.id,
            "node_id": format!("PRRC_{}", comment.id),
            "pull_request_review_id": comment.review_id,
            "user": Self::user_json(state, comment.user_id),
            "body": comment.body,
            "path": comment.path,
            "line": comment.line,
            "commit_id": comment.commit_id,
            "created_at": comment.created_at,
            "updated_at": comment.updated_at,
        });
        if let Some(id) = comment.in_reply_to_id {
            value["in_reply_to_id"] = json!(id);
        }
        value
    }

    fn issue_comment_json(state: &State, comment: &FakeIssueComment) -> Json {
        json!({
            "id": comment.id,
            "node_id": format!("IC_{}", comment.id),
            "user": Self::user_json(state, comment.user_id),
            "body": comment.body,
            "created_at": comment.created_at,
            "updated_at": comment.updated_at,
        })
    }

    // ---- request handling ----

    fn find_repository(state: &State, call: &Call, prefix: &str) -> std::result::Result<i64, Answer> {
        let found = if let Some(id) = prefix.strip_prefix("/repositories/") {
            id.parse().ok().filter(|id| state.repositories.contains_key(id))
        } else {
            let name = prefix["/repos/".len()..].to_lowercase();
            let full_name = |r: &FakeRepository| format!("{}/{}", r.owner, r.name).to_lowercase();
            let found = state.repositories.values().find(|r| full_name(r) == name).map(|r| r.id);
            if found.is_none()
                && let Some(moved) = state.repositories.values().find(|r| r.former_names.contains(&name))
                && call.sees(moved.id)
            {
                let mut url = Url::parse(URL).unwrap();
                url.set_path(&format!("/repositories/{}{}", moved.id, &call.path[prefix.len()..]));
                if !call.query.is_empty() {
                    url.query_pairs_mut().extend_pairs(&call.query);
                }
                // A client following a 301 may turn a POST into a GET; GitHub answers writes with 307.
                let mut answer = if call.method == "GET" {
                    Answer::error(301, "Moved Permanently")
                } else {
                    Answer::error(307, "Temporary Redirect")
                };
                answer.headers.push(("location", url.into()));
                return Err(answer);
            }
            found
        };
        found.filter(|id| call.sees(*id)).ok_or_else(not_found)
    }

    fn find_pull<'a>(
        state: &'a State,
        call: &Call,
        prefix: &str,
        number: &str,
    ) -> std::result::Result<&'a FakePullRequest, Answer> {
        let repository = Self::find_repository(state, call, prefix)?;
        let number = number.parse().map_err(|_| not_found())?;
        state.pulls.get(&(repository, number)).ok_or_else(not_found)
    }

    fn page(&self, call: &Call, items: Vec<Json>) -> Answer {
        let asked = |name: &str| {
            call.query(name)
                .and_then(|n| n.parse::<usize>().ok())
                .filter(|n| *n > 0)
        };
        let per_page = asked("per_page").unwrap_or(self.default_per_page).min(100);
        let current = asked("page").unwrap_or(1);
        let last = items.len().div_ceil(per_page).max(1);
        let link = |page: usize, rel: &str| {
            let mut url = Url::parse(URL).unwrap();
            url.set_path(&call.path);
            let kept = call.query.iter().filter(|(key, _)| key != "page");
            url.query_pairs_mut()
                .extend_pairs(kept)
                .append_pair("page", &page.to_string());
            format!("<{url}>; rel=\"{rel}\"")
        };
        let mut links = Vec::new();
        if current < last {
            links.extend([link(current + 1, "next"), link(last, "last")]);
        }
        if current > 1 {
            links.extend([link(1, "first"), link(current - 1, "prev")]);
        }
        let mut answer = Answer::ok(
            items
                .into_iter()
                .skip((current - 1) * per_page)
                .take(per_page)
                .collect(),
        );
        if !links.is_empty() {
            answer.headers.push(("link", links.join(", ")));
        }
        answer
    }

    fn route(&self, call: &Call) -> Option<Routed> {
        let paging = ["per_page", "page"];
        let with_state = ["per_page", "page", "state"];
        let repo = r"(\/repos\/[^/]+\/[^/]+|\/repositories\/\d+)";
        let m = |tail: &str| {
            orrery_js::regexp::RegExp::new(&format!("^{repo}{tail}$"), "")
                .unwrap()
                .exec(&call.path)
        };
        let supported = |names: &[&str]| -> std::result::Result<(), Answer> {
            let odd: Vec<&str> = call
                .query
                .iter()
                .map(|(key, _)| key.as_str())
                .filter(|key| !names.contains(key))
                .collect();
            if odd.is_empty() {
                return Ok(());
            }
            let odd = odd.join(", ");
            Err(Answer::error(
                422,
                format!("Validation Failed: the fake does not implement {odd}"),
            ))
        };
        let state = self.state.borrow();
        let get = call.method == "GET";
        if get && call.path == "/user" {
            return Some(supported(&[]).map(|()| Answer::ok(Self::user_json(&state, call.user_id))));
        }
        if get && let Some(login) = call.path.strip_prefix("/users/").filter(|login| !login.contains('/')) {
            let user = uri::decode_component(login).and_then(|login| {
                state
                    .users
                    .values()
                    .find(|user| user.login.eq_ignore_ascii_case(&login))
            });
            return Some(
                user.map(|user| Answer::ok(Self::user_json(&state, user.id)))
                    .ok_or_else(not_found),
            );
        }
        if get && let Some(m) = m("") {
            return Some(supported(&[]).and_then(|()| {
                let id = Self::find_repository(&state, call, m.get(1).unwrap())?;
                Ok(Answer::ok(Self::repository_json(&state, &state.repositories[&id])))
            }));
        }
        if get && let Some(m) = m(r"\/labels\/([^/]+)") {
            return Some(supported(&[]).and_then(|()| {
                let id = Self::find_repository(&state, call, m.get(1).unwrap())?;
                let name = uri::decode_component(m.get(2).unwrap()).unwrap();
                let mut labels = state.labels.values();
                let label = labels.find(|label| label.repository_id == id && label.name == name);
                let label = label.ok_or_else(not_found)?;
                Ok(Answer::ok(
                    json!({ "id": label.id, "node_id": "LA", "name": label.name }),
                ))
            }));
        }
        if get && let Some(m) = m(r"\/pulls") {
            return Some(supported(&with_state).and_then(|()| {
                let id = Self::find_repository(&state, call, m.get(1).unwrap())?;
                let wanted = call.query("state").unwrap_or("open");
                if !["open", "closed", "all"].contains(&wanted) {
                    return Err(Answer::error(422, "Validation Failed"));
                }
                let keep = |pull: &&FakePullRequest| {
                    pull.repository_id == id && (wanted == "all" || pull.open == (wanted == "open"))
                };
                let mut pulls: Vec<_> = state.pulls.values().filter(keep).collect();
                pulls.sort_by_key(|pull| std::cmp::Reverse(pull.number));
                Ok(self.page(
                    call,
                    pulls.into_iter().map(|pull| Self::pull_json(&state, pull)).collect(),
                ))
            }));
        }
        if get && let Some(m) = m(r"\/pulls\/(\d+)") {
            return Some(supported(&[]).and_then(|()| {
                let pull = Self::find_pull(&state, call, m.get(1).unwrap(), m.get(2).unwrap())?;
                Ok(Answer::ok(Self::pull_json(&state, pull)))
            }));
        }
        if get && let Some(m) = m(r"\/pulls\/(\d+)\/reviews") {
            return Some(supported(&paging).and_then(|()| {
                let pull = Self::find_pull(&state, call, m.get(1).unwrap(), m.get(2).unwrap())?;
                let on = |review: &&FakeReview| {
                    (review.repository_id, review.pull_number) == (pull.repository_id, pull.number)
                        && (review.state != "PENDING" || review.user_id == call.user_id)
                };
                let reviews = state.reviews.values().filter(on);
                Ok(self.page(call, reviews.map(|review| Self::review_json(&state, review)).collect()))
            }));
        }
        if get && let Some(m) = m(r"\/pulls\/(\d+)\/comments") {
            return Some(supported(&paging).and_then(|()| {
                let pull = Self::find_pull(&state, call, m.get(1).unwrap(), m.get(2).unwrap())?;
                let on = |comment: &&FakeReviewComment| {
                    let pending = state
                        .reviews
                        .get(&comment.review_id)
                        .is_some_and(|r| r.state == "PENDING");
                    (comment.repository_id, comment.pull_number) == (pull.repository_id, pull.number)
                        && (!pending || comment.user_id == call.user_id)
                };
                let comments = state.review_comments.values().filter(on);
                Ok(self.page(call, comments.map(|c| Self::review_comment_json(&state, c)).collect()))
            }));
        }
        let m = m(r"\/issues\/(\d+)\/comments")?;
        if get {
            return Some(supported(&paging).and_then(|()| {
                let pull = Self::find_pull(&state, call, m.get(1).unwrap(), m.get(2).unwrap())?;
                let on = |comment: &&FakeIssueComment| {
                    (comment.repository_id, comment.number) == (pull.repository_id, pull.number)
                };
                let comments = state.issue_comments.values().filter(on);
                Ok(self.page(call, comments.map(|c| Self::issue_comment_json(&state, c)).collect()))
            }));
        }
        if call.method != "POST" {
            return None;
        }
        let target = supported(&[]).and_then(|()| {
            let pull = Self::find_pull(&state, call, m.get(1).unwrap(), m.get(2).unwrap())?;
            if !call.write {
                return Err(Answer::error(403, "Resource not accessible by personal access token"));
            }
            let body = call
                .body
                .as_ref()
                .and_then(|body| body.get("body"))
                .and_then(Json::as_str);
            let body = body.filter(|body| !body.is_empty());
            let body = body.ok_or_else(|| Answer::error(422, "Validation Failed"))?;
            Ok((pull.repository_id, pull.number, body.to_owned()))
        });
        drop(state);
        Some(target.map(|(repository_id, number, body)| {
            let comment = self.add_issue_comment(repository_id, number, call.user_id, &body);
            let mut answer = Answer::ok(Self::issue_comment_json(&self.state.borrow(), &comment));
            answer.status = 201;
            answer
        }))
    }

    fn rate_headers(token: &Token) -> Vec<(&'static str, String)> {
        vec![
            ("x-ratelimit-limit", token.limit.to_string()),
            ("x-ratelimit-remaining", token.remaining.to_string()),
            ("x-ratelimit-used", (token.limit - token.remaining).to_string()),
            (
                "x-ratelimit-reset",
                ((token.window_start + HOUR + 999) / 1000).to_string(),
            ),
            ("x-ratelimit-resource", "core".to_owned()),
        ]
    }

    fn handle(&self, request: &Request, entry: &LoggedRequest) -> Answer {
        let Some(token) = &entry.token else {
            return Answer::error(401, "Requires authentication");
        };
        let call = {
            let mut state = self.state.borrow_mut();
            let Some(known) = state.tokens.get_mut(token) else {
                return Answer::error(401, "Bad credentials");
            };
            if self.now() >= known.window_start + HOUR {
                known.window_start = self.now();
                known.remaining = known.limit;
            }
            if known.remaining <= 0 {
                let mut answer = Answer::error(403, "API rate limit exceeded for user ID.");
                answer.headers = Self::rate_headers(known);
                return answer;
            }
            Call {
                method: entry.method.clone(),
                path: entry.path.clone(),
                query: request.url.query_pairs().into_owned().collect(),
                user_id: known.user_id,
                write: known.write,
                visible: known.repositories.clone(),
                body: entry.body.clone(),
            }
        };
        let routed = self.route(&call).unwrap_or_else(|| Err(not_found()));
        let mut state = self.state.borrow_mut();
        let known = &mut state.tokens[token];
        let mut answer = match routed {
            Err(answer) => {
                known.remaining -= 1;
                answer
            }
            Ok(mut answer) => {
                let text = json::stringify(answer.body.as_ref().unwrap());
                let etag = format!("W/\"{}\"", orrery_js::buffer::to_hex(&Sha256::digest(text)));
                let weak = |tag: &str| tag.trim().trim_start_matches("W/").to_owned();
                let same = entry
                    .if_none_match
                    .iter()
                    .flat_map(|tags| tags.split(','))
                    .any(|tag| weak(tag) == weak(&etag));
                if call.method == "GET" {
                    answer.headers.push(("etag", etag));
                }
                // GitHub does not charge an authenticated 304 to the rate budget.
                if call.method == "GET" && same {
                    answer.status = 304;
                    answer.body = None;
                } else {
                    known.remaining -= 1;
                }
                answer
            }
        };
        answer.headers.extend(Self::rate_headers(known));
        answer
    }

    fn take_fault(&self, entry: &LoggedRequest) -> Option<Fault> {
        let mut state = self.state.borrow_mut();
        let index = state.faults.iter().position(|fault| {
            fault.method.is_none_or(|method| method == entry.method)
                && fault.path.as_ref().is_none_or(|path| *path == entry.path)
                && fault
                    .pattern
                    .is_none_or(|p| orrery_js::regexp::RegExp::new(p, "").unwrap().test(&entry.path))
        })?;
        let fault = state.faults[index].clone();
        state.faults[index].times -= 1;
        if state.faults[index].times == 0 {
            state.faults.remove(index);
        }
        Some(fault)
    }

    fn respond(&self, request: &Request) -> Result<Response> {
        let bearer = request.headers.get("authorization");
        let mut entry = LoggedRequest {
            method: request.method.clone(),
            path: request.url.path().to_owned(),
            query: request.url.query_pairs().into_owned().collect(),
            token: bearer.and_then(|value| Some(value.strip_prefix("Bearer ")?.to_owned())),
            if_none_match: request.headers.get("if-none-match"),
            body: request
                .body
                .as_ref()
                .map(|body| json::parse_slice(body).expect("a JSON body")),
            status: LoggedStatus::Answered(0),
        };
        let fault = self.take_fault(&entry);
        let mut answer = Answer::error(500, "");
        if fault.as_ref().is_none_or(|fault| fault.after_effect) {
            answer = self.handle(request, &entry);
        }
        if let Some(fault) = fault {
            if fault.reset {
                entry.status = LoggedStatus::Reset;
                self.requests.borrow_mut().push(entry);
                return Err(FetchError::failed("other side closed").into());
            }
            let status = fault.status.unwrap_or(500);
            let message = fault.message.unwrap_or(match status {
                401 => "Bad credentials",
                _ if fault.rate_limit_exhausted => "API rate limit exceeded.",
                403 | 429 => "You have exceeded a secondary rate limit.",
                500.. => "Server Error",
                _ => "Error",
            });
            answer = Answer::error(status, message);
            let mut state = self.state.borrow_mut();
            if let Some(token) = entry.token.as_ref().and_then(|token| state.tokens.get_mut(token)) {
                if fault.rate_limit_exhausted {
                    token.remaining = 0;
                }
                answer.headers.extend(Self::rate_headers(token));
            }
            if let Some(seconds) = fault.retry_after {
                answer.headers.push(("retry-after", seconds.to_string()));
            }
        }
        entry.status = LoggedStatus::Answered(answer.status);
        self.requests.borrow_mut().push(entry);
        let text = answer.body.as_ref().map(json::stringify).unwrap_or_default();
        let headers: Headers = answer.headers.into_iter().collect();
        Ok(Response::new(answer.status, headers, Bytes::from(text)))
    }

    /// The last request's log entry, for assertions.
    pub fn last_request(&self) -> Ref<'_, LoggedRequest> {
        Ref::map(self.requests.borrow(), |requests| {
            requests.last().expect("no request yet")
        })
    }
}

#[async_trait(?Send)]
impl Fetch for FakeGitHub {
    async fn fetch(&self, request: Request) -> Result<Response> {
        request.signal.check()?;
        // A network never answers at once.
        tokio::task::yield_now().await;
        request.signal.check()?;
        self.respond(&request)
    }
}
