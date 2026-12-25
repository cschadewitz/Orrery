//! The read-only GitHub client and its transport (#1852), against the fake GitHub: ids not names,
//! paging with a bound, conditional requests, classified failures with retry guidance, and a token
//! that never leaves the endpoint.

use super::*;
use crate::github::{GitHubRequestScope, GitHubTokenUse};
use crate::testing::fake_github::{
    ClientOptions as _, FakeGitHub, FakeRepository, FakeUser, Fault, Inline, LoggedStatus, Pull, Review, TokenOptions,
    URL, fixed_token,
};
use bytes::Bytes;
use orrery_base::json;
use orrery_fetch::{Body, BodySource, Fetch, Headers, Request, Response, Url};
use orrery_js::json;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use std::cell::Cell;

fn sha(letter: &str) -> String {
    letter.repeat(40)
}

struct Setup {
    gh: Rc<FakeGitHub>,
    owner: FakeUser,
    reviewer: FakeUser,
    repo: FakeRepository,
}

fn setup() -> Setup {
    let gh = FakeGitHub::start();
    let owner = gh.add_user("octo", "User");
    let reviewer = gh.add_user("reviewer", "Bot");
    let repo = gh.add_repository("octo", "widgets");
    gh.add_token(
        "t-source",
        owner.id,
        TokenOptions {
            write: false,
            ..Default::default()
        },
    );
    Setup {
        gh,
        owner,
        reviewer,
        repo,
    }
}

impl Setup {
    fn options(&self) -> GitHubTransportOptions {
        self.gh.options("t-source")
    }

    fn client(&self) -> GitHubReadClient {
        GitHubReadClient::new(self.options()).unwrap()
    }

    fn paged(&self, per_page: usize) -> GitHubReadClient {
        paged(self.options(), per_page)
    }

    /// Open a pull request on branch `feature` and give its number.
    fn pull(&self) -> i64 {
        let pull = Pull {
            head: "feature",
            sha: sha("a"),
            ..Default::default()
        };
        self.gh.open_pull_request(self.repo.id, pull).number
    }

    fn review(&self, number: i64, state: &str) {
        let review = Review {
            user_id: self.reviewer.id,
            state,
            ..Default::default()
        };
        self.gh.submit_review(self.repo.id, number, review);
    }
}

fn paged(options: GitHubTransportOptions, per_page: usize) -> GitHubReadClient {
    let transport = Rc::new(GitHubTransport::new(options).unwrap());
    let options = GitHubReadClientOptions {
        per_page: Some(per_page),
        ..Default::default()
    };
    GitHubReadClient::on(transport, options).unwrap()
}

/// A client whose every answer comes from `fetch`.
fn answered_by(fetch: impl Fetch + 'static) -> GitHubTransportOptions {
    GitHubTransportOptions {
        fetch: Some(Rc::new(fetch)),
        ..GitHubTransportOptions::new(fixed_token("secret-token"))
    }
}

#[track_caller]
fn failure<T: std::fmt::Debug>(result: Result<T>) -> GitHubRequestError {
    let error = result.unwrap_err();
    GitHubRequestError::of(&error)
        .unwrap_or_else(|| panic!("{error:?}"))
        .clone()
}

#[track_caller]
fn kind<T: std::fmt::Debug>(result: Result<T>) -> GitHubErrorKind {
    failure(result).kind
}

fn all() -> GitHubListOptions {
    GitHubListOptions::default()
}

fn at_most(limit: usize) -> GitHubListOptions {
    GitHubListOptions {
        limit: Some(limit),
        ..Default::default()
    }
}

fn user(status: u16) -> Fault {
    Fault {
        path: Some("/user".to_owned()),
        status: Some(status),
        ..Default::default()
    }
}

#[test]
fn resolves_the_tokens_account_logins_and_repository_names_to_ids() {
    local(async {
        let s = setup();
        let c = s.client();
        let me = c.authenticated_user(None).await.unwrap();
        assert_eq!(
            (me.id, me.login.as_str(), me.r#type),
            (s.owner.id, "octo", GitHubAccountType::User)
        );
        let reviewer = c.user("reviewer", None).await.unwrap();
        assert_eq!((reviewer.id, reviewer.r#type), (s.reviewer.id, GitHubAccountType::Bot));
        let by_name = c.repository_by_name("octo", "widgets", None).await.unwrap();
        assert_eq!(
            (
                by_name.id,
                by_name.full_name.as_str(),
                by_name.default_branch.as_str(),
                by_name.fork
            ),
            (s.repo.id, "octo/widgets", "main", false)
        );
        assert_eq!(c.repository(s.repo.id, None).await.unwrap(), by_name);
        assert_eq!(kind(c.user("nobody", None).await), GitHubErrorKind::NotFound);
        let odd = c.user("../user", None).await.unwrap_err();
        assert!(GitHubRequestError::of(&odd).is_none(), "{odd:?}");
    });
}

#[test]
fn resolves_a_label_by_name_in_one_repository_the_name_escaped_in_the_path() {
    local(async {
        let s = setup();
        let label = s.gh.label(s.repo.id, "no bot/please");
        let c = s.client();
        let read = c.label(s.repo.id, "no bot/please", None).await.unwrap();
        assert_eq!((read.id, read.name.as_str()), (label.id, "no bot/please"));
        let path = format!("/repositories/{}/labels/no%20bot%2Fplease", s.repo.id);
        assert_eq!(s.gh.last_request().path, path);
        assert_eq!(
            kind(c.label(s.repo.id, "absent", None).await),
            GitHubErrorKind::NotFound
        );
        let empty = c.label(s.repo.id, "", None).await.unwrap_err();
        assert!(GitHubRequestError::of(&empty).is_none());
    });
}

#[test]
fn follows_a_renamed_repository_to_its_id_and_reads_it_by_id_from_then_on() {
    local(async {
        let s = setup();
        s.gh.rename_repository(s.repo.id, "octo", "gadgets");
        let c = s.client();
        let found = c.repository_by_name("octo", "widgets", None).await.unwrap();
        assert_eq!((found.id, found.full_name.as_str()), (s.repo.id, "octo/gadgets"));
        s.gh.clear_requests();
        c.repository(s.repo.id, None).await.unwrap();
        let paths: Vec<_> = s.gh.requests().into_iter().map(|r| r.path).collect();
        assert_eq!(paths, [format!("/repositories/{}", s.repo.id)]);
    });
}

#[test]
fn reads_open_pull_requests_by_repository_id_with_head_repository_and_labels_by_id() {
    local(async {
        let s = setup();
        let (gh, repo) = (&s.gh, s.repo.id);
        let fork = gh.add_repository("stranger", "widgets").id;
        let open = |head, letter, head_repository, draft, labels: &[&'static str]| {
            let pull = Pull {
                head,
                sha: sha(letter),
                head_repository,
                draft,
                labels: labels.to_vec(),
                ..Default::default()
            };
            gh.open_pull_request(repo, pull).number
        };
        open("feature", "a", None, false, &["no-bot"]);
        open("theirs", "b", Some(Some(fork)), true, &[]);
        open("gone", "b", Some(None), false, &[]);
        gh.close_pull_request(repo, open("done", "a", None, false, &[]));
        let list = s.client().open_pull_requests(repo, all()).await.unwrap();
        assert!(list.complete);
        let seen: Vec<_> = list
            .items
            .iter()
            .map(|pr| (pr.number, pr.draft, pr.head.repository_id))
            .collect();
        assert_eq!(seen, [(3, false, None), (2, true, Some(fork)), (1, false, Some(repo))]);
        let first = &list.items[2];
        let label = gh.label(repo, "no-bot").id;
        assert_eq!(
            first.labels.iter().map(|l| (l.id, l.name.as_str())).collect::<Vec<_>>(),
            [(label, "no-bot")]
        );
        assert_eq!((first.base.r#ref.as_str(), first.base.repository_id), ("main", repo));
        assert_eq!(&s.client().pull_request(repo, 1, None).await.unwrap(), first);
        let prefix = format!("/repositories/{repo}/");
        assert!(
            gh.requests()
                .iter()
                .all(|r| r.method == "GET" && r.path.starts_with(&prefix))
        );
    });
}

#[test]
fn reads_reviews_inline_comments_and_conversation_comments_with_their_ids() {
    local(async {
        let s = setup();
        let (gh, repo, number) = (&s.gh, s.repo.id, s.pull());
        let review = gh.submit_review(
            repo,
            number,
            Review {
                user_id: s.reviewer.id,
                state: "CHANGES_REQUESTED",
                body: "please fix",
                comments: vec![("src/a.ts", 3, "here")],
                ..Default::default()
            },
        );
        s.review(number, "PENDING");
        let note = gh.add_issue_comment(repo, number, s.owner.id, "thanks");
        let c = s.client();
        let reviews = c.reviews(repo, number, all()).await.unwrap();
        let expected = GitHubReview {
            id: review.id,
            node_id: review.node_id,
            author: Some(GitHubAccount {
                id: s.reviewer.id,
                login: "reviewer".to_owned(),
                r#type: GitHubAccountType::Bot,
            }),
            body: "please fix".to_owned(),
            state: FeedbackReviewState::ChangesRequested,
            commit_id: Some(sha("a")),
            submitted_at: review.submitted_at,
        };
        assert_eq!(reviews.items, [expected]);
        let comments = c.review_comments(repo, number, all()).await.unwrap().items;
        let [comment] = comments.as_slice() else {
            panic!("{comments:?}")
        };
        assert_eq!(
            (
                comment.review_id,
                comment.path.as_str(),
                comment.line,
                comment.body.as_str()
            ),
            (Some(review.id), "src/a.ts", Some(3), "here")
        );
        let notes = c.issue_comments(repo, number, all()).await.unwrap().items;
        let [read] = notes.as_slice() else { panic!("{notes:?}") };
        assert_eq!((read.id, read.body.as_str()), (note.id, "thanks"));
        assert_eq!(read.author.as_ref().unwrap().id, s.owner.id);
    });
}

#[test]
fn pages_to_the_end_and_says_when_a_list_is_over_its_bound() {
    local(async {
        let s = setup();
        let (repo, number) = (s.repo.id, s.pull());
        for _ in 0..7 {
            s.review(number, "COMMENTED");
        }
        let c = s.paged(3);
        let read = c.reviews(repo, number, all()).await.unwrap();
        assert!(read.complete && !read.not_modified);
        let ids: Vec<_> = read.items.iter().map(|r| r.id).collect();
        assert_eq!(ids, s.gh.reviews(repo, number).iter().map(|r| r.id).collect::<Vec<_>>());
        let some = c.reviews(repo, number, at_most(5)).await.unwrap();
        assert_eq!((some.complete, some.items.len()), (false, 5));
        assert!(c.reviews(repo, number, at_most(7)).await.unwrap().complete);
    });
}

#[test]
fn asks_conditionally_serves_an_unchanged_page_from_the_cache_and_sees_a_page_added_after_a_full_one() {
    local(async {
        let s = setup();
        let (gh, repo, number) = (&s.gh, s.repo.id, s.pull());
        for _ in 0..4 {
            s.review(number, "COMMENTED");
        }
        let c = s.paged(2);
        c.reviews(repo, number, all()).await.unwrap();
        gh.clear_requests();
        let again = c.reviews(repo, number, all()).await.unwrap();
        assert_eq!(again.items.len(), 4);
        // Page 1 has a successor, so it is asked about; page 2 is full and was last, so it is read again.
        let pages: Vec<_> = gh
            .requests()
            .into_iter()
            .map(|r| (r.query.get("page").cloned().unwrap_or("1".to_owned()), r.status))
            .collect();
        let page = |n: &str, status| (n.to_owned(), LoggedStatus::Answered(status));
        assert_eq!(pages, [page("1", 304), page("2", 200)]);
        s.review(number, "APPROVED");
        let grown = c.reviews(repo, number, all()).await.unwrap();
        assert_eq!(grown.items.last().unwrap().state, FeedbackReviewState::Approved);
        assert_eq!(grown.items.len(), 5);

        // A partly filled last page cannot gain a successor without changing, so it is asked about too.
        gh.clear_requests();
        let unchanged = c.reviews(repo, number, all()).await.unwrap();
        assert_eq!(unchanged.items.len(), 5);
        let statuses: Vec<_> = gh.requests().into_iter().map(|r| r.status).collect();
        assert_eq!(statuses, vec![LoggedStatus::Answered(304); 3]);
        assert!(unchanged.not_modified);
    });
}

#[test]
fn classifies_failures_with_the_providers_retry_guidance_and_no_retry_of_its_own() {
    local(async {
        let s = setup();
        let (gh, c) = (&s.gh, s.client());
        gh.fail(Fault {
            retry_after: Some(30),
            ..user(403)
        });
        let secondary = failure(c.authenticated_user(None).await);
        assert_eq!(secondary.kind, GitHubErrorKind::RateLimited);
        assert_eq!((secondary.retryable(), secondary.status()), (true, Some(403)));
        assert_eq!(secondary.retry_at(), Some(gh.now() + 30_000));

        gh.fail(Fault {
            rate_limit_exhausted: true,
            ..user(403)
        });
        let primary = failure(c.authenticated_user(None).await);
        assert_eq!(primary.kind, GitHubErrorKind::RateLimited);
        let reset_at = c.rate().unwrap().reset_at;
        assert_eq!(primary.retry_at(), Some(reset_at));
        // The budget stays spent until its window resets; the next answered request starts a new one.
        gh.advance_clock(reset_at - gh.now() + 1_000);
        c.authenticated_user(None).await.unwrap();

        gh.fail(user(429));
        assert_eq!(kind(c.authenticated_user(None).await), GitHubErrorKind::RateLimited);
        gh.fail(user(502));
        let unavailable = failure(c.authenticated_user(None).await);
        assert_eq!(
            (unavailable.kind, unavailable.retryable()),
            (GitHubErrorKind::Unavailable, true)
        );
        gh.fail(Fault {
            reset: true,
            ..user(500)
        });
        let network = failure(c.authenticated_user(None).await);
        assert_eq!((network.kind, network.retryable()), (GitHubErrorKind::Network, true));
        gh.fail(Fault {
            message: Some("Resource not accessible"),
            ..user(403)
        });
        let forbidden = failure(c.authenticated_user(None).await);
        assert_eq!(
            (forbidden.kind, forbidden.retryable()),
            (GitHubErrorKind::Forbidden, false)
        );

        gh.revoke_token("t-source");
        let revoked = failure(c.authenticated_user(None).await);
        assert_eq!(
            (revoked.kind, revoked.retryable()),
            (GitHubErrorKind::Unauthorized, false)
        );
        assert!(!revoked.to_string().contains("t-source"));
        assert_eq!(gh.requests().iter().filter(|r| r.path == "/user").count(), 8);
    });
}

#[test]
fn records_the_rate_budget_the_provider_reports() {
    local(async {
        let s = setup();
        s.gh.set_rate_remaining("t-source", 10);
        let c = s.client();
        c.authenticated_user(None).await.unwrap();
        let rate = c.rate().unwrap();
        assert_eq!(
            (rate.limit, rate.remaining, rate.resource.as_deref()),
            (5000, 9, Some("core"))
        );
    });
}

#[test]
fn refuses_an_answer_that_does_not_match_the_api_instead_of_guessing() {
    local(async {
        let respond = |body: Json| answered_by(async move |_: Request| Ok(Response::json_of(200, &body)));
        let user = |id: Json| json!({ "id": id, "login": "someone", "type": "User" });
        let invalid = GitHubErrorKind::InvalidResponse;
        let r#unsafe = GitHubReadClient::new(respond(user(json!(1_i64 << 60)))).unwrap();
        assert_eq!(kind(r#unsafe.authenticated_user(None).await), invalid);
        let review = json!([
            { "id": 1, "node_id": "R", "user": null, "body": "", "state": "COMMENTED", "commit_id": "abc" },
        ]);
        let short_sha = GitHubReadClient::new(respond(review)).unwrap();
        assert_eq!(kind(short_sha.reviews(1, 1, all()).await), invalid);
        let not_json = answered_by(async |_: Request| Ok(Response::new(200, Headers::new(), "<html>")));
        let not_json = GitHubReadClient::new(not_json).unwrap();
        assert_eq!(kind(not_json.authenticated_user(None).await), invalid);
        let huge = GitHubTransportOptions {
            max_response_bytes: Some(10),
            ..respond(user(json!(1)))
        };
        let huge = GitHubReadClient::new(huge).unwrap();
        assert_eq!(kind(huge.authenticated_user(None).await), invalid);
    });
}

/// A chunked answer with no Content-Length that would never end; dropping it cancels it.
struct Endless {
    chunk: Bytes,
    pulled: Rc<Cell<usize>>,
    cancelled: Rc<Cell<bool>>,
}

#[async_trait::async_trait(?Send)]
impl BodySource for Endless {
    async fn read(&mut self) -> Result<Option<Bytes>> {
        self.pulled.set(self.pulled.get() + self.chunk.len());
        Ok(Some(self.chunk.clone()))
    }
}

impl Drop for Endless {
    fn drop(&mut self) {
        self.cancelled.set(true);
    }
}

#[test]
fn counts_a_streamed_answer_as_it_arrives_and_cancels_it_at_the_bound() {
    local(async {
        let (pulled, cancelled) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(false)));
        let chunk = Bytes::from(format!("[{}", "1,".repeat(511)));
        let source = (chunk.clone(), pulled.clone(), cancelled.clone());
        let endless = answered_by(async move |_: Request| {
            let (chunk, pulled, cancelled) = source.clone();
            let endless = Endless {
                chunk,
                pulled,
                cancelled,
            };
            let headers = [("content-type", "application/json")];
            Ok(Response::new(200, headers, Body::stream(endless)))
        });
        let streamed = GitHubTransportOptions {
            max_response_bytes: Some(4096),
            ..endless
        };
        let error = failure(
            GitHubReadClient::new(streamed)
                .unwrap()
                .open_pull_requests(1, all())
                .await,
        );
        assert_eq!(
            (error.kind, error.status()),
            (GitHubErrorKind::InvalidResponse, Some(200))
        );
        assert!(cancelled.get());
        assert!(pulled.get() <= 4096 + 2 * chunk.len());

        // A Content-Length that understates the body (as a compressed answer's does) is no bound either.
        let lying = answered_by(async |_: Request| {
            let body = json::stringify(&json!({ "id": 1, "login": "x".repeat(200), "type": "User" }));
            Ok(Response::new(200, [("content-length", "10")], body))
        });
        let lying = GitHubTransportOptions {
            max_response_bytes: Some(64),
            ..lying
        };
        let lying = GitHubReadClient::new(lying).unwrap();
        assert_eq!(
            kind(lying.authenticated_user(None).await),
            GitHubErrorKind::InvalidResponse
        );
        let latin1 = answered_by(async |_: Request| Ok(Response::new(200, Headers::new(), vec![0xff])));
        let latin1 = GitHubReadClient::new(latin1).unwrap();
        assert_eq!(
            kind(latin1.authenticated_user(None).await),
            GitHubErrorKind::InvalidResponse
        );
    });
}

#[test]
fn keeps_the_providers_words_out_of_its_errors_with_only_status_and_retry_guidance() {
    local(async {
        let s = setup();
        let (gh, c) = (&s.gh, s.client());
        gh.fail(Fault {
            message: Some("secret-ish provider text echoing ghp_abc"),
            ..user(403)
        });
        let result = c.authenticated_user(None).await.unwrap_err();
        assert!(!format!("{result:?}").contains("provider text"));
        let forbidden = failure::<()>(Err(result));
        assert_eq!(
            (forbidden.kind, forbidden.status()),
            (GitHubErrorKind::Forbidden, Some(403))
        );
        assert_eq!(forbidden.to_string(), "GitHub GET /user: HTTP 403");
        gh.fail(Fault {
            message: Some("Validation failed: field echoed back"),
            ..user(422)
        });
        assert_eq!(
            failure(c.authenticated_user(None).await).to_string(),
            "GitHub GET /user: HTTP 422"
        );
        gh.fail(user(403));
        let limited = failure(c.authenticated_user(None).await);
        assert_eq!(
            (limited.kind, limited.status()),
            (GitHubErrorKind::RateLimited, Some(403))
        );
        assert!(!limited.to_string().contains("secondary"));
        assert_eq!(limited.retry_at(), Some(gh.now() + 60_000));
    });
}

/// A server that answers everything with `status` and `headers`, and the URLs it was asked.
fn hostile(status: u16, header: (&'static str, &'static str)) -> (GitHubTransportOptions, Rc<RefCell<Vec<Url>>>) {
    let sent: Rc<RefCell<Vec<Url>>> = Rc::default();
    let log = sent.clone();
    let options = answered_by(async move |request: Request| {
        log.borrow_mut().push(request.url);
        Ok(Response::new(status, [header], if status == 200 { "[]" } else { "" }))
    });
    (options, sent)
}

#[test]
fn never_sends_the_token_off_the_endpoint_not_to_a_paging_link_not_through_a_redirect() {
    local(async {
        let next = "<https://evil.example/repositories/1/pulls?page=2>; rel=\"next\"";
        let (options, via_link) = hostile(200, ("link", next));
        let c = GitHubReadClient::new(options).unwrap();
        assert_eq!(kind(c.open_pull_requests(1, all()).await), GitHubErrorKind::Refused);
        let (options, via_redirect) = hostile(301, ("location", "https://evil.example/user"));
        let c = GitHubReadClient::new(options).unwrap();
        assert_eq!(kind(c.authenticated_user(None).await), GitHubErrorKind::Refused);
        for sent in [via_link, via_redirect] {
            let sent = sent.borrow();
            assert!(
                !sent.is_empty()
                    && sent
                        .iter()
                        .all(|url| url.as_str().starts_with("https://api.github.com/"))
            );
        }
    });
}

#[test]
fn reads_the_token_at_each_request_so_a_rotated_value_is_used_at_once() {
    local(async {
        let s = setup();
        s.gh.add_token("t-rotated", s.owner.id, TokenOptions::default());
        let token = Rc::new(Cell::new("t-source"));
        let current = token.clone();
        let mut options = s.options();
        options.token = Rc::new(move |_| Box::pin(std::future::ready(Ok(current.get().to_owned()))));
        let c = GitHubReadClient::new(options).unwrap();
        c.authenticated_user(None).await.unwrap();
        token.set("t-rotated");
        c.authenticated_user(None).await.unwrap();
        let used: Vec<_> = s.gh.requests().into_iter().map(|r| r.token.unwrap()).collect();
        assert_eq!(used, ["t-source", "t-rotated"]);
    });
}

/// `options`, logging what each read of the token was for.
fn logging_uses(options: GitHubTransportOptions) -> (GitHubTransportOptions, Rc<RefCell<Vec<GitHubTokenUse>>>) {
    let uses: Rc<RefCell<Vec<_>>> = Rc::default();
    let (log, token) = (uses.clone(), options.token.clone());
    let logged = GitHubTransportOptions {
        token: Rc::new(move |used: GitHubTokenUse| {
            log.borrow_mut().push(used.clone());
            token(used)
        }),
        ..options
    };
    (logged, uses)
}

#[test]
fn reads_the_token_for_each_request_it_is_about_to_send_paging_links_included() {
    local(async {
        let s = setup();
        let (repo, number) = (s.repo.id, s.pull());
        for _ in 0..4 {
            s.review(number, "COMMENTED");
        }
        let (options, uses) = logging_uses(s.options());
        paged(options, 2).reviews(repo, number, all()).await.unwrap();
        let uses = uses.borrow();
        assert_eq!(uses.iter().map(|u| u.endpoint.as_str()).collect::<Vec<_>>(), [URL, URL]);
        let page = |url: &str| {
            let url = Url::parse(url).unwrap();
            let page = url.query_pairs().find(|(key, _)| key == "page");
            page.map_or("1".to_owned(), |(_, page)| page.into_owned())
        };
        assert_eq!(uses.iter().map(|u| page(&u.url)).collect::<Vec<_>>(), ["1", "2"]);
        let prefix = format!("{URL}/repositories/{repo}/");
        assert!(uses.iter().all(|u| u.method == "GET" && u.url.starts_with(&prefix)));
    });
}

#[test]
fn keeps_a_scoped_transports_token_inside_its_repository_links_and_redirects_included() {
    local(async {
        let s = setup();
        let other = s.gh.add_repository("octo", "other");
        let to = |repository_id| Some(GitHubRequestScope { repository_id });
        let (options, uses) = logging_uses(GitHubTransportOptions {
            scope: to(s.repo.id),
            ..s.options()
        });
        let scoped = GitHubReadClient::new(options).unwrap();
        scoped.authenticated_user(None).await.unwrap();
        scoped.repository(s.repo.id, None).await.unwrap();
        assert_eq!(kind(scoped.repository(other.id, None).await), GitHubErrorKind::Refused);
        assert_eq!(kind(scoped.user("reviewer", None).await), GitHubErrorKind::Refused);
        let read: Vec<_> = uses.borrow().iter().map(|u| u.url.clone()).collect();
        assert_eq!(
            read,
            [format!("{URL}/user"), format!("{URL}/repositories/{}", s.repo.id)]
        );

        let next = "<https://api.github.com/repositories/2/pulls?page=2>; rel=\"next\"";
        let (options, via_link) = hostile(200, ("link", next));
        let c = GitHubReadClient::new(GitHubTransportOptions {
            scope: to(1),
            ..options
        })
        .unwrap();
        assert_eq!(kind(c.open_pull_requests(1, all()).await), GitHubErrorKind::Refused);
        let (options, via_redirect) = hostile(301, ("location", "https://api.github.com/repositories/2"));
        let c = GitHubReadClient::new(GitHubTransportOptions {
            scope: to(1),
            ..options
        })
        .unwrap();
        assert_eq!(kind(c.repository(1, None).await), GitHubErrorKind::Refused);
        let paths = |sent: &RefCell<Vec<Url>>| sent.borrow().iter().map(|u| u.path().to_owned()).collect::<Vec<_>>();
        assert_eq!(paths(&via_link), ["/repositories/1/pulls"]);
        assert_eq!(paths(&via_redirect), ["/repositories/1"]);
        let none = GitHubTransport::new(GitHubTransportOptions {
            scope: to(0),
            ..GitHubTransportOptions::new(fixed_token("t"))
        });
        assert!(none.is_err());
    });
}

#[test]
fn accepts_only_an_https_endpoint_or_http_on_loopback() {
    let at = |base_url: &str| {
        GitHubTransport::new(GitHubTransportOptions {
            base_url: Some(base_url.to_owned()),
            ..GitHubTransportOptions::new(fixed_token("t"))
        })
    };
    assert!(at("http://github.example").err().unwrap().to_string().contains("https"));
    let credentials = at("https://user:pw@github.example").err().unwrap();
    assert!(credentials.to_string().contains("credentials"));
    assert_eq!(
        at("https://ghe.example/api/v3/").unwrap().base_url,
        "https://ghe.example/api/v3"
    );
    let ghe = at("https://ghe.example/api/v3").unwrap();
    let on = |url: &str| ghe.on_endpoint(&Url::parse(url).unwrap());
    assert!(on("https://ghe.example/api/v3/user"));
    assert!(!on("https://ghe.example/api/v30/user"));
    assert!(!on("https://ghe.example/user"));
}

#[test]
fn sends_only_get() {
    local(async {
        let s = setup();
        let (repo, number, c) = (s.repo.id, s.pull(), s.client());
        s.gh.add_review_comment(
            repo,
            number,
            Inline {
                user_id: s.reviewer.id,
                body: "b",
                path: "p",
                line: 1,
                ..Default::default()
            },
        );
        c.authenticated_user(None).await.unwrap();
        c.repository(repo, None).await.unwrap();
        c.open_pull_requests(repo, all()).await.unwrap();
        c.reviews(repo, number, all()).await.unwrap();
        c.review_comments(repo, number, all()).await.unwrap();
        c.issue_comments(repo, number, all()).await.unwrap();
        assert!(s.gh.requests().iter().all(|r| r.method == "GET"));
    });
}
