//! packages/testing/src/fake-github.ts: a fake GitHub REST API for tests of the feedback-trigger
//! reader and publisher (part of #1852).
//!
//! `FakeGitHub` answers the subset the feature uses, from in-memory state the test scripts: the
//! authenticated user, users by login, repositories by ID and by name, open pull requests (head SHA,
//! head repository ID for fork detection, draft, labels, base ref), their reviews, review comments
//! and issue comments, and creating an issue comment. It is a `Fetch` for a client in this process;
//! `serve` puts it on a port of `127.0.0.1` too, for a client in another one. Responses carry the
//! headers a client has to honour: `Link` paging, weak `ETag` with `304 Not Modified` on a matching
//! `If-None-Match` (which, as on GitHub, costs no rate budget), and `x-ratelimit-*`. A renamed
//! repository answers its old name with a redirect to `/repositories/{id}`: `301` for a read, `307`
//! for a write, which keeps its method and body.
//!
//! Everything is deterministic: IDs come from per-kind counters, timestamps from a fake clock that
//! moves only when the test calls `advance_clock`, and nothing leaves the machine. Faults are queued
//! with `fail` (401, 403 or 429 with retry guidance, 5xx, a reset connection, or a lost response after
//! the write took effect). Every request is kept in `requests` for assertions.
//!
//! It is a test double, not a model of GitHub: it implements what the feature reads and writes, with
//! GitHub's shapes and status codes for those, and nothing else. It fails closed on the rest: an
//! unknown route is 404, and a query parameter a route does not implement (`sort`, `since`, …) or a
//! `state` it does not know is 422, so a client cannot pass against behaviour the fake lacks.
//! Scripted mutations refuse, with a panic, states GitHub cannot reach (dismissing a review that is
//! not an approval or a change request, a reply across pull requests).

mod answers;
mod serve;

use std::cell::{Cell, Ref, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{Json, iso_from_ms};
use orrery_js::regexp;

/// `FakeGitHub::url` until `serve` gives it a port. Nothing listens there.
pub const URL: &str = "http://127.0.0.1:4010";

#[derive(Clone, Debug)]
pub struct FakeUser {
    pub id: i64,
    pub node_id: String,
    pub login: String,
    /// `User`, `Bot` or `Organization`.
    pub r#type: &'static str,
}

#[derive(Clone, Debug)]
pub struct FakeRepository {
    pub id: i64,
    pub node_id: String,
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
    pub node_id: String,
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
    pub title: String,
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
    /// `APPROVED`, `CHANGES_REQUESTED`, `COMMENTED`, `DISMISSED` or `PENDING`.
    pub state: String,
    pub body: String,
    pub commit_id: String,
    /// Absent while `PENDING`.
    pub submitted_at: Option<String>,
}

#[derive(Clone, Debug)]
pub struct FakeReviewComment {
    pub id: i64,
    pub node_id: String,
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
    pub node_id: String,
    pub repository_id: i64,
    pub number: i64,
    pub user_id: i64,
    pub body: String,
    pub created_at: String,
    pub updated_at: String,
}

/// How to open a pull request. Its head is in the repository itself unless said otherwise.
#[derive(Clone, Debug, Default)]
pub struct Pull<'a> {
    pub head: &'a str,
    pub sha: String,
    /// `Some(None)` is a deleted fork.
    pub head_repository: Option<Option<i64>>,
    pub base: Option<&'a str>,
    pub author_id: Option<i64>,
    /// `Pull request <number>` when absent.
    pub title: Option<&'a str>,
    pub draft: bool,
    pub labels: Vec<&'a str>,
    pub number: Option<i64>,
}

#[derive(Clone, Debug, Default)]
pub struct Review<'a> {
    pub user_id: i64,
    /// `PENDING` leaves it unsubmitted.
    pub state: &'a str,
    pub body: &'a str,
    /// The head when absent.
    pub commit_id: Option<&'a str>,
    pub id: Option<i64>,
    /// Inline comments: path, line and body.
    pub comments: Vec<(&'a str, i64, &'a str)>,
}

/// A comment on a line. `review_id` and `in_reply_to_id` must be on the same pull request.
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
    /// May create comments. Without it a write answers 403.
    pub write: bool,
    /// The repositories the token can see; others answer 404, as GitHub hides them. All when absent.
    pub repositories: Option<Vec<i64>>,
    /// Requests per window.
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
    /// 500 when absent. Ignored with `reset`.
    pub status: Option<u16>,
    /// Lose the connection instead of answering.
    pub reset: bool,
    /// Let the request take effect first, then lose or replace its answer.
    pub after_effect: bool,
    /// Seconds, sent as `retry-after`.
    pub retry_after: Option<i64>,
    /// A primary rate limit: spends the token's budget for the window, so this and every later request
    /// answer `x-ratelimit-remaining: 0` until the window resets (`advance_clock`).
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
    /// From 1, unique for the fake's life: `clear_requests` does not restart it.
    pub seq: u64,
    pub method: String,
    pub path: String,
    pub query: IndexMap<String, String>,
    /// The bearer token as sent, if any.
    pub token: Option<String>,
    pub if_none_match: Option<String>,
    /// The parsed JSON body of a write.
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

/// Where the fake's clock starts, and its page size.
#[derive(Clone, Debug)]
pub struct FakeGitHubOptions {
    /// 2026-01-01T00:00:00Z unless said otherwise.
    pub start_time: i64,
    /// The page size when a request names none: 30, as GitHub's, unless said otherwise.
    pub default_per_page: usize,
}

impl Default for FakeGitHubOptions {
    fn default() -> Self {
        FakeGitHubOptions {
            start_time: 1_767_225_600_000,
            default_per_page: 30,
        }
    }
}

pub struct FakeGitHub {
    clock: Cell<i64>,
    default_per_page: usize,
    state: RefCell<State>,
    requests: RefCell<Vec<LoggedRequest>>,
    request_seq: Cell<u64>,
    served: RefCell<Option<serve::Served>>,
}

impl FakeGitHub {
    pub fn start() -> Rc<Self> {
        Self::with(FakeGitHubOptions::default())
    }

    pub fn with(options: FakeGitHubOptions) -> Rc<Self> {
        // IDs per kind start far apart, so a value in a log says what it is; `id` options may collide on
        // purpose.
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
            clock: Cell::new(options.start_time),
            default_per_page: options.default_per_page,
            state: RefCell::new(state),
            requests: RefCell::default(),
            request_seq: Cell::new(0),
            served: RefCell::default(),
        })
    }

    /// Every request answered or failed so far, oldest first.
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

    /// The last request's log entry, for assertions.
    pub fn last_request(&self) -> Ref<'_, LoggedRequest> {
        Ref::map(self.requests.borrow(), |requests| {
            requests.last().expect("no request yet")
        })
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
            node_id: format!("U_{id}"),
            login: login.to_owned(),
            r#type,
        };
        self.state.borrow_mut().users.insert(id, user.clone());
        user
    }

    /// Give a user a new login; the old one is free for another user, as on GitHub.
    pub fn rename_user(&self, user_id: i64, login: &str) -> FakeUser {
        let holder = self.user_by_login(login);
        assert!(
            holder.is_none_or(|holder| holder.id == user_id),
            "user {login} already exists"
        );
        let mut state = self.state.borrow_mut();
        let user = state
            .users
            .get_mut(&user_id)
            .unwrap_or_else(|| panic!("no user {user_id}"));
        user.login = login.to_owned();
        user.clone()
    }

    fn need_user(&self, user_id: i64) {
        assert!(self.state.borrow().users.contains_key(&user_id), "no user {user_id}");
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
        self.need_user(user_id);
        let mut state = self.state.borrow_mut();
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

    /// Set what is left of a token's rate budget in the current window.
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
        self.add_repository_on(owner, name, "main")
    }

    /// `add_repository` with another default branch.
    pub fn add_repository_on(&self, owner: &str, name: &str, default_branch: &str) -> FakeRepository {
        let owner_id = self.owner(owner);
        let id = self.allocate("repository", None, |state, id| state.repositories.contains_key(&id));
        let repository = FakeRepository {
            id,
            node_id: format!("R_{id}"),
            owner_id,
            owner: owner.to_owned(),
            name: name.to_owned(),
            default_branch: default_branch.to_owned(),
            former_names: Vec::new(),
        };
        self.state.borrow_mut().repositories.insert(id, repository.clone());
        repository
    }

    pub fn rename_repository(&self, repository_id: i64, owner: &str, name: &str) -> FakeRepository {
        let owner_id = self.owner(owner);
        let mut state = self.state.borrow_mut();
        let repository = &mut state.repositories[&repository_id];
        let former = format!("{}/{}", repository.owner, repository.name).to_lowercase();
        repository.former_names.push(former);
        repository.owner_id = owner_id;
        repository.owner = owner.to_owned();
        repository.name = name.to_owned();
        repository.clone()
    }

    /// The repository's label called `name`, created on first use.
    pub fn label(&self, repository_id: i64, name: &str) -> FakeLabel {
        let found = {
            let state = self.state.borrow();
            assert!(
                state.repositories.contains_key(&repository_id),
                "no repository {repository_id}"
            );
            let mut labels = state.labels.values();
            labels
                .find(|label| label.repository_id == repository_id && label.name == name)
                .cloned()
        };
        found.unwrap_or_else(|| {
            let id = self.allocate("label", None, |state, id| state.labels.contains_key(&id));
            let label = FakeLabel {
                id,
                node_id: format!("LA_{id}"),
                repository_id,
                name: name.to_owned(),
            };
            self.state.borrow_mut().labels.insert(id, label.clone());
            label
        })
    }

    pub fn open_pull_request(&self, repository_id: i64, pull: Pull<'_>) -> FakePullRequest {
        commit_id(&pull.sha);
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
            assert!(
                !state.pulls.contains_key(&(repository_id, number)),
                "pull request {number} already exists"
            );
            if let Some(Some(head)) = pull.head_repository {
                assert!(state.repositories.contains_key(&head), "no repository {head}");
            }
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
            title: pull
                .title
                .map_or_else(|| format!("Pull request {number}"), str::to_owned),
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

    fn change_pull(
        &self,
        repository_id: i64,
        number: i64,
        change: impl FnOnce(&mut FakePullRequest),
    ) -> FakePullRequest {
        let mut state = self.state.borrow_mut();
        let pull = state
            .pulls
            .get_mut(&(repository_id, number))
            .unwrap_or_else(|| panic!("no pull request {repository_id}#{number}"));
        change(pull);
        pull.updated_at = self.iso();
        pull.clone()
    }

    pub fn move_head(&self, repository_id: i64, number: i64, sha: &str) -> FakePullRequest {
        commit_id(sha);
        self.change_pull(repository_id, number, |pull| pull.head_sha = sha.to_owned())
    }

    pub fn set_draft(&self, repository_id: i64, number: i64, draft: bool) -> FakePullRequest {
        self.change_pull(repository_id, number, |pull| pull.draft = draft)
    }

    pub fn set_labels(&self, repository_id: i64, number: i64, names: &[&str]) -> FakePullRequest {
        let ids = names.iter().map(|name| self.label(repository_id, name).id).collect();
        self.change_pull(repository_id, number, |pull| pull.label_ids = ids)
    }

    pub fn close_pull_request(&self, repository_id: i64, number: i64) -> FakePullRequest {
        self.change_pull(repository_id, number, |pull| pull.open = false)
    }

    pub fn reopen_pull_request(&self, repository_id: i64, number: i64) -> FakePullRequest {
        self.change_pull(repository_id, number, |pull| pull.open = true)
    }

    pub fn pull_request(&self, repository_id: i64, number: i64) -> FakePullRequest {
        let state = self.state.borrow();
        let pull = state.pulls.get(&(repository_id, number));
        pull.unwrap_or_else(|| panic!("no pull request {repository_id}#{number}"))
            .clone()
    }

    /// Submit a review (or leave it `PENDING`), with its inline comments.
    pub fn submit_review(&self, repository_id: i64, number: i64, review: Review<'_>) -> FakeReview {
        let head = self.pull_request(repository_id, number).head_sha;
        self.need_user(review.user_id);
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

    pub fn edit_review(&self, review_id: i64, body: &str) -> FakeReview {
        let mut state = self.state.borrow_mut();
        let review = state.reviews.get_mut(&review_id).expect("no such review");
        review.body = body.to_owned();
        review.clone()
    }

    /// Only a submitted `APPROVED` or `CHANGES_REQUESTED` review can be dismissed.
    pub fn dismiss_review(&self, review_id: i64) -> FakeReview {
        let mut state = self.state.borrow_mut();
        let review = state.reviews.get_mut(&review_id).expect("no such review");
        assert!(
            matches!(review.state.as_str(), "APPROVED" | "CHANGES_REQUESTED"),
            "a {} review cannot be dismissed",
            review.state
        );
        review.state = "DISMISSED".to_owned();
        review.clone()
    }

    /// Remove a review and its comments.
    pub fn delete_review(&self, review_id: i64) {
        let mut state = self.state.borrow_mut();
        state.reviews.remove(&review_id).expect("no such review");
        state
            .review_comments
            .retain(|_, comment| comment.review_id != review_id);
    }

    /// A comment outside a review gets a `COMMENTED` review of its own, as on GitHub.
    pub fn add_review_comment(&self, repository_id: i64, number: i64, inline: Inline<'_>) -> FakeReviewComment {
        self.pull_request(repository_id, number);
        self.need_user(inline.user_id);
        let here = (repository_id, number);
        if let Some(id) = inline.in_reply_to_id {
            let state = self.state.borrow();
            let comment = state.review_comments.get(&id).expect("no such review comment");
            assert_eq!(
                (comment.repository_id, comment.pull_number),
                here,
                "the comment replied to is on another pull request"
            );
        }
        let review = match inline.review_id {
            Some(id) => {
                let state = self.state.borrow();
                let review = state.reviews.get(&id).expect("no such review");
                assert_eq!(
                    (review.repository_id, review.pull_number),
                    here,
                    "the review is on another pull request"
                );
                review.clone()
            }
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
        let id = self.allocate("reviewComment", inline.id, |state, id| {
            state.review_comments.contains_key(&id)
        });
        let comment = FakeReviewComment {
            id,
            node_id: format!("PRRC_{id}"),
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

    pub fn edit_review_comment(&self, comment_id: i64, body: &str) -> FakeReviewComment {
        let mut state = self.state.borrow_mut();
        let comment = state
            .review_comments
            .get_mut(&comment_id)
            .expect("no such review comment");
        comment.body = body.to_owned();
        comment.updated_at = self.iso();
        comment.clone()
    }

    pub fn delete_review_comment(&self, comment_id: i64) {
        let removed = self.state.borrow_mut().review_comments.remove(&comment_id);
        assert!(removed.is_some(), "no such review comment");
    }

    pub fn add_issue_comment(&self, repository_id: i64, number: i64, user_id: i64, body: &str) -> FakeIssueComment {
        self.add_issue_comment_as(None, repository_id, number, user_id, body)
    }

    /// `add_issue_comment` with a chosen `id`.
    pub fn add_issue_comment_as(
        &self,
        id: Option<i64>,
        repository_id: i64,
        number: i64,
        user_id: i64,
        body: &str,
    ) -> FakeIssueComment {
        self.pull_request(repository_id, number);
        self.need_user(user_id);
        let id = self.allocate("issueComment", id, |state, id| state.issue_comments.contains_key(&id));
        let comment = FakeIssueComment {
            id,
            node_id: format!("IC_{id}"),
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

    pub fn edit_issue_comment(&self, comment_id: i64, body: &str) -> FakeIssueComment {
        let mut state = self.state.borrow_mut();
        let comment = state
            .issue_comments
            .get_mut(&comment_id)
            .expect("no such issue comment");
        comment.body = body.to_owned();
        comment.updated_at = self.iso();
        comment.clone()
    }

    pub fn delete_issue_comment(&self, comment_id: i64) {
        let removed = self.state.borrow_mut().issue_comments.remove(&comment_id);
        assert!(removed.is_some(), "no such issue comment");
    }

    pub fn reviews(&self, repository_id: i64, number: i64) -> Vec<FakeReview> {
        let state = self.state.borrow();
        let on = |review: &&FakeReview| review.repository_id == repository_id && review.pull_number == number;
        state.reviews.values().filter(on).cloned().collect()
    }

    pub fn review_comments(&self, repository_id: i64, number: i64) -> Vec<FakeReviewComment> {
        let state = self.state.borrow();
        let on = |comment: &&FakeReviewComment| comment.repository_id == repository_id && comment.pull_number == number;
        state.review_comments.values().filter(on).cloned().collect()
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
}

fn commit_id(sha: &str) {
    let form = regexp!("^[0-9a-f]{40}([0-9a-f]{24})?$");
    assert!(form.test(sha), "not a commit id: {sha}");
}
