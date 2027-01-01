//! packages/testing/test/fake-github.test.ts: the fake GitHub's own tests (part of #1852). The
//! routes the feedback-trigger reader and publisher use answer with GitHub's shapes and headers, and
//! every scripted mutation and fault shows up the way a client would see it.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

use orrery_base::{Json, json};
use orrery_fetch::{Fetch as _, Redirect, Request, Url, system_fetch};
use orrery_js::json;
use orrery_js::regexp;
use orrery_testkit::fake_github::*;
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

const PULLS: &str = "/repos/octo/widgets/pulls";
const COMMENTS: &str = "/repos/octo/widgets/issues/1/comments";

fn sha(of: char) -> String {
    of.to_string().repeat(40)
}

struct World {
    gh: Rc<FakeGitHub>,
    owner: FakeUser,
    reviewer: FakeUser,
    repo: FakeRepository,
}

struct Answered {
    status: u16,
    headers: orrery_fetch::Headers,
    text: String,
}

impl Answered {
    fn json(&self) -> Json {
        json::parse(&self.text).unwrap()
    }

    fn header(&self, name: &str) -> String {
        self.headers.get(name).unwrap_or_else(|| panic!("no {name}"))
    }

    fn remaining(&self) -> i64 {
        self.header("x-ratelimit-remaining").parse().unwrap()
    }
}

fn world() -> World {
    let gh = FakeGitHub::start();
    let owner = gh.add_user("octo", "User");
    let reviewer = gh.add_user("reviewer", "User");
    let repo = gh.add_repository("octo", "widgets");
    gh.add_token("t-owner", owner.id, TokenOptions::default());
    gh.add_token("t-reviewer", reviewer.id, TokenOptions::default());
    World {
        gh,
        owner,
        reviewer,
        repo,
    }
}

/// Every request here goes over a real connection, as another process's would.
async fn served() -> World {
    let w = world();
    w.gh.serve().await;
    w
}

impl World {
    async fn send(&self, request: Request) -> orrery_base::Result<Answered> {
        let answer = system_fetch().fetch(request).await?;
        Ok(Answered {
            status: answer.status,
            headers: answer.headers.clone(),
            text: answer.text().await?,
        })
    }

    fn at(&self, path: &str) -> Url {
        let whole = path.starts_with("http");
        Url::parse(&if whole { path.to_owned() } else { self.gh.url() + path }).unwrap()
    }

    fn asked(&self, path: &str, token: &str) -> Request {
        let request = Request::get(self.at(path)).redirect(Redirect::Manual);
        request.header("authorization", format!("Bearer {token}"))
    }

    async fn get_as(&self, path: &str, token: &str) -> Answered {
        self.send(self.asked(path, token)).await.unwrap()
    }

    async fn get(&self, path: &str) -> Answered {
        self.get_as(path, "t-owner").await
    }

    async fn unless(&self, path: &str, etag: &str) -> Answered {
        let request = self.asked(path, "t-owner").header("if-none-match", etag);
        self.send(request).await.unwrap()
    }

    fn writing(&self, path: &str, body: &str, token: &str) -> Request {
        Request::new("POST", self.at(path))
            .header("authorization", format!("token {token}"))
            .header("content-type", "application/json")
            .body(json::stringify(&json!({ "body": body })))
    }

    async fn post_as(&self, path: &str, body: &str, token: &str) -> Answered {
        self.send(self.writing(path, body, token)).await.unwrap()
    }

    async fn post(&self, path: &str, body: &str) -> Answered {
        self.post_as(path, body, "t-owner").await
    }

    fn open(&self, head: &str, of: char) -> FakePullRequest {
        let pull = Pull {
            head,
            sha: sha(of),
            ..Default::default()
        };
        self.gh.open_pull_request(self.repo.id, pull)
    }

    fn review(&self, state: &str) -> FakeReview {
        let review = Review {
            user_id: self.reviewer.id,
            state,
            ..Default::default()
        };
        self.gh.submit_review(self.repo.id, 1, review)
    }

    fn comment(&self, body: &str) -> FakeIssueComment {
        self.gh.add_issue_comment(self.repo.id, 1, self.reviewer.id, body)
    }

    fn statuses(&self) -> Vec<LoggedStatus> {
        self.gh.requests().into_iter().map(|request| request.status).collect()
    }
}

fn refusal(run: impl FnOnce()) -> String {
    let panic = catch_unwind(AssertUnwindSafe(run)).expect_err("a refusal");
    let text = panic.downcast_ref::<String>().cloned();
    text.unwrap_or_else(|| (*panic.downcast_ref::<&str>().unwrap()).to_owned())
}

fn bodies(comments: &[FakeIssueComment]) -> Vec<&str> {
    comments.iter().map(|comment| comment.body.as_str()).collect()
}

#[test]
fn listens_on_loopback_and_names_the_authenticated_user() {
    local(async {
        let w = served().await;
        assert!(regexp!(r"^http:\/\/127\.0\.0\.1:\d+$").test(&w.gh.url()));
        let answer = w.get_as("/user", "t-reviewer").await;
        assert_eq!(answer.status, 200);
        assert_eq!(answer.header("content-type"), "application/json; charset=utf-8");
        assert_includes(
            &answer.json(),
            json!({ "id": w.reviewer.id, "login": "reviewer", "node_id": w.reviewer.node_id, "type": "User" }),
        );
    });
}

/// Only here: a client in this process needs no port, and gets the same answers.
#[test]
fn answers_a_client_in_this_process_without_a_port() {
    local(async {
        let w = world();
        assert_eq!(w.gh.url(), URL);
        let here = w.gh.fetch(w.asked("/user", "t-owner")).await.unwrap();
        let (status, etag, text) = (here.status, here.headers.get("etag"), here.text().await.unwrap());
        w.gh.serve().await;
        let there = w.get("/user").await;
        assert_eq!(
            (status, etag, text),
            (there.status, there.headers.get("etag"), there.text)
        );
        let port = w.asked("/user", "t-owner");
        w.gh.close();
        assert_eq!(w.gh.url(), URL);
        assert!(w.send(port).await.is_err());
    });
}

#[test]
fn answers_401_without_a_token_with_an_unknown_one_and_after_revocation() {
    local(async {
        let w = served().await;
        let bare = w.send(Request::get(w.at("/user"))).await.unwrap();
        assert_eq!(bare.status, 401);
        assert_eq!(
            w.get_as("/user", "nope").await.json(),
            json!({ "message": "Bad credentials" })
        );
        w.gh.revoke_token("t-owner");
        assert_eq!(w.get("/user").await.status, 401);
    });
}

#[test]
fn reads_a_repository_by_id_and_by_name_and_redirects_a_renamed_one_by_id() {
    local(async {
        let w = served().await;
        let id = w.repo.id;
        let by_id = w.get(&format!("/repositories/{id}")).await.json();
        assert_includes(
            &by_id,
            json!({
                "id": id,
                "full_name": "octo/widgets",
                "default_branch": "main",
                "owner": { "id": w.owner.id },
            }),
        );
        assert_eq!(w.get("/repos/OCTO/Widgets").await.json(), by_id);

        w.gh.rename_repository(id, "octo", "gadgets");
        let moved = w.get("/repos/octo/widgets/pulls?state=open").await;
        assert_eq!(moved.status, 301);
        assert_eq!(
            moved.header("location"),
            format!("{}/repositories/{id}/pulls?state=open", w.gh.url())
        );
        assert_includes(
            &w.get(&format!("/repositories/{id}")).await.json(),
            json!({ "full_name": "octo/gadgets" }),
        );
        assert_eq!(w.get("/repos/octo/nothing").await.status, 404);
    });
}

#[test]
fn redirects_a_write_to_a_renamed_repository_with_307_so_the_write_keeps_its_method_and_lands() {
    local(async {
        let w = served().await;
        w.open("f", 'a');
        w.gh.rename_repository(w.repo.id, "octo", "gadgets");
        let manual = w.writing(COMMENTS, "moved", "t-owner").redirect(Redirect::Manual);
        let manual = w.send(manual).await.unwrap();
        assert_eq!(manual.status, 307);
        assert_eq!(
            manual.header("location"),
            format!("{}/repositories/{}/issues/1/comments", w.gh.url(), w.repo.id)
        );
        // A client that follows it creates the comment: no lost write that looks like a 200.
        assert_eq!(w.post(COMMENTS, "moved").await.status, 201);
        assert_eq!(bodies(&w.gh.issue_comments(w.repo.id, 1)), ["moved"]);
    });
}

#[test]
fn refuses_a_query_parameter_or_a_state_it_does_not_implement_instead_of_ignoring_it() {
    local(async {
        let w = served().await;
        w.open("f", 'a');
        for path in [
            "/repos/octo/widgets/pulls?sort=updated&direction=desc",
            "/repos/octo/widgets/pulls?state=bogus",
            "/repos/octo/widgets/pulls?head=octo:f",
            "/repos/octo/widgets/pulls/1/comments?since=2026-01-01T00:00:00Z",
            "/repos/octo/widgets/pulls/1/reviews?direction=desc",
            "/repos/octo/widgets/issues/1/comments?since=2026-01-01T00:00:00Z",
            "/repos/octo/widgets/pulls/1?page=2",
            "/user?per_page=5",
        ] {
            assert_eq!(w.get(path).await.status, 422, "{path}");
        }
        for path in [
            "/repos/octo/widgets/pulls?state=all&per_page=5&page=1",
            "/repos/octo/widgets/pulls/1/reviews?per_page=5",
            "/repos/octo/widgets/issues/1/comments?page=1",
        ] {
            assert_eq!(w.get(path).await.status, 200, "{path}");
        }
    });
}

#[test]
fn renames_a_user_freeing_the_old_login_for_someone_else_while_the_numeric_id_stays() {
    local(async {
        let w = served().await;
        w.gh.rename_user(w.reviewer.id, "reviewer-renamed");
        let impostor = w.gh.add_user("reviewer", "User");
        assert_ne!(impostor.id, w.reviewer.id);
        assert_includes(
            &w.get_as("/user", "t-reviewer").await.json(),
            json!({ "id": w.reviewer.id, "login": "reviewer-renamed" }),
        );
        w.open("f", 'a');
        let trusted = Review {
            user_id: impostor.id,
            state: "CHANGES_REQUESTED",
            body: "trust me",
            ..Default::default()
        };
        w.gh.submit_review(w.repo.id, 1, trusted);
        assert_includes(
            &w.get("/repos/octo/widgets/pulls/1/reviews").await.json(),
            json!([{ "user": { "id": impostor.id, "login": "reviewer" } }]),
        );
        let taken = refusal(|| drop(w.gh.rename_user(impostor.id, "reviewer-renamed")));
        assert!(taken.contains("already exists"), "{taken}");
        assert_eq!(w.gh.rename_user(impostor.id, "Reviewer").login, "Reviewer");
    });
}

#[test]
fn refuses_scripted_states_github_cannot_reach() {
    let w = world();
    w.open("f", 'a');
    w.open("g", 'b');
    let undismissable = |review: i64| {
        let refused = refusal(|| drop(w.gh.dismiss_review(review)));
        assert!(refused.contains("cannot be dismissed"), "{refused}");
    };
    for state in ["PENDING", "COMMENTED"] {
        undismissable(w.review(state).id);
    }
    let asked = w.review("CHANGES_REQUESTED");
    w.gh.dismiss_review(asked.id);
    undismissable(asked.id);
    let comment = Inline {
        user_id: w.reviewer.id,
        body: "b",
        path: "a.ts",
        line: 1,
        ..Default::default()
    };
    let there = w.gh.add_review_comment(w.repo.id, 1, comment.clone());
    let reply = Inline {
        in_reply_to_id: Some(there.id),
        ..comment.clone()
    };
    let in_review = Inline {
        review_id: Some(asked.id),
        ..comment
    };
    for inline in [reply, in_review] {
        let refused = refusal(|| drop(w.gh.add_review_comment(w.repo.id, 2, inline)));
        assert!(refused.contains("another pull request"), "{refused}");
    }
    assert!(w.gh.review_comments(w.repo.id, 2).is_empty());
}

#[test]
fn hides_repositories_outside_a_tokens_scope() {
    local(async {
        let w = served().await;
        let other = w.gh.add_repository("octo", "other");
        let scoped = TokenOptions {
            repositories: Some(vec![other.id]),
            ..Default::default()
        };
        w.gh.add_token("t-scoped", w.owner.id, scoped);
        let hidden = format!("/repositories/{}", w.repo.id);
        assert_eq!(w.get_as(&hidden, "t-scoped").await.status, 404);
        assert_eq!(w.get_as("/repos/octo/other", "t-scoped").await.status, 200);
    });
}

#[test]
fn lists_open_pull_requests_with_head_fork_draft_labels_and_base() {
    local(async {
        let w = served().await;
        let (gh, id) = (&w.gh, w.repo.id);
        let fork = gh.add_repository("stranger", "widgets");
        let labelled = Pull {
            head: "feature",
            sha: sha('a'),
            labels: vec!["no-bot"],
            ..Default::default()
        };
        gh.open_pull_request(id, labelled);
        let forked = Pull {
            head: "patch",
            sha: sha('b'),
            head_repository: Some(Some(fork.id)),
            draft: true,
            base: Some("release/1"),
            ..Default::default()
        };
        gh.open_pull_request(id, forked);
        let gone = Pull {
            head: "gone",
            sha: sha('b'),
            head_repository: Some(None),
            ..Default::default()
        };
        gh.open_pull_request(id, gone);
        w.open("done", 'b');
        gh.close_pull_request(id, 4);

        let list = w.get(&format!("/repositories/{id}/pulls?state=open")).await.json();
        assert_includes(
            &list,
            json!([
                { "number": 3, "head": { "repo": null } },
                { "number": 2, "draft": true, "head": { "repo": { "id": fork.id } }, "base": { "ref": "release/1" } },
                {
                    "number": 1,
                    "state": "open",
                    "draft": false,
                    "node_id": gh.pull_request(id, 1).node_id,
                    "head": { "ref": "feature", "sha": sha('a'), "repo": { "id": id } },
                    "base": { "ref": "main", "repo": { "id": id } },
                    "labels": [{ "id": gh.label(id, "no-bot").id, "name": "no-bot" }],
                },
            ]),
        );
        assert_includes(
            &w.get(&format!("{PULLS}?state=closed")).await.json(),
            json!([{ "number": 4 }]),
        );
        assert_includes(
            &w.get(&format!("{PULLS}/4")).await.json(),
            json!({ "number": 4, "state": "closed" }),
        );
        assert_eq!(w.get(&format!("{PULLS}/99")).await.status, 404);
    });
}

#[test]
fn pages_with_link_headers() {
    local(async {
        let w = served().await;
        w.open("f", 'a');
        for n in 0..5 {
            w.comment(&format!("c{n}"));
        }
        let first = w.get(&format!("{COMMENTS}?per_page=2")).await;
        assert_includes(&first.json(), json!([{ "body": "c0" }, { "body": "c1" }]));
        let page = |n: u8| format!("<{}{COMMENTS}?per_page=2&page={n}>", w.gh.url());
        assert_eq!(
            first.header("link"),
            format!("{}; rel=\"next\", {}; rel=\"last\"", page(2), page(3))
        );
        let next = regexp!(r#"<([^>]+)>; rel="next""#).exec(&first.header("link")).unwrap();
        let second = w.get(next.get(1).unwrap()).await;
        assert!(second.header("link").contains("rel=\"prev\""));
        let last = w.get(&format!("{COMMENTS}?per_page=2&page=3")).await;
        assert_eq!(last.json().as_array().unwrap().len(), 1);
        assert!(!last.header("link").contains("rel=\"next\""));
        assert_eq!(w.get(&format!("{COMMENTS}?per_page=2&page=4")).await.json(), json!([]));
        assert_eq!(w.get(COMMENTS).await.headers.get("link"), None);
    });
}

#[test]
fn answers_a_matching_if_none_match_with_304_at_no_rate_cost_and_a_changed_page_with_a_new_etag() {
    local(async {
        let w = served().await;
        w.open("f", 'a');
        let first = w.get(PULLS).await;
        let etag = first.header("etag");
        assert!(regexp!(r#"^W\/"[0-9a-f]{64}"$"#).test(&etag), "{etag}");

        let same = w.unless(PULLS, &etag).await;
        assert_eq!((same.status, same.text.as_str()), (304, ""));
        assert_eq!(same.remaining(), first.remaining());

        w.gh.move_head(w.repo.id, 1, &sha('b'));
        let changed = w.unless(PULLS, &etag).await;
        assert_eq!(changed.status, 200);
        assert_ne!(changed.header("etag"), etag);
        assert_eq!(changed.remaining(), first.remaining() - 1);
        let logged = w.gh.last_request();
        assert_eq!(
            (logged.path.as_str(), &logged.status),
            (PULLS, &LoggedStatus::Answered(200))
        );
        assert_eq!(logged.if_none_match.as_deref(), Some(etag.as_str()));
        assert_eq!(logged.token.as_deref(), Some("t-owner"));
    });
}

#[test]
fn counts_the_rate_budget_down_refuses_when_spent_and_refills_at_the_windows_reset() {
    local(async {
        let w = served().await;
        let small = TokenOptions {
            rate_limit: 2,
            ..Default::default()
        };
        w.gh.add_token("t-small", w.owner.id, small);
        let first = w.get_as("/user", "t-small").await;
        assert_eq!(
            (first.header("x-ratelimit-limit").as_str(), first.remaining()),
            ("2", 1)
        );
        let reset = (w.gh.now() + 3_600_000) / 1000;
        assert_eq!(first.header("x-ratelimit-reset"), reset.to_string());
        w.get_as("/user", "t-small").await;
        let spent = w.get_as("/user", "t-small").await;
        assert_eq!((spent.status, spent.remaining()), (403, 0));
        assert!(spent.text.contains("rate limit exceeded"));

        w.gh.advance_clock(3_600_000);
        assert_eq!(w.get_as("/user", "t-small").await.status, 200);
        w.gh.set_rate_remaining("t-small", 0);
        assert_eq!(w.get_as("/user", "t-small").await.status, 403);
    });
}

#[test]
fn injects_401_403_and_429_with_retry_guidance_and_5xx_for_matching_requests_only() {
    local(async {
        let w = served().await;
        let by_id = format!("/repositories/{}", w.repo.id);
        w.gh.fail(Fault {
            path: Some("/user".into()),
            status: Some(429),
            retry_after: Some(7),
            ..Default::default()
        });
        w.gh.fail(Fault {
            pattern: Some(r"\/pulls$"),
            status: Some(403),
            rate_limit_exhausted: true,
            times: 2,
            ..Default::default()
        });
        w.gh.fail(Fault {
            method: Some("GET"),
            path: Some(by_id.clone()),
            status: Some(502),
            ..Default::default()
        });
        w.gh.fail(Fault {
            path: Some("/nothing-asks-this".into()),
            status: Some(401),
            ..Default::default()
        });

        let throttled = w.get("/user").await;
        assert_eq!((throttled.status, throttled.header("retry-after").as_str()), (429, "7"));
        assert_eq!(w.get("/user").await.status, 200);
        for _ in 0..2 {
            let limited = w.get(PULLS).await;
            assert_eq!((limited.status, limited.remaining()), (403, 0));
            assert!(regexp!(r"^\d+$").test(&limited.header("x-ratelimit-reset")));
        }
        // An exhausted primary limit spends the budget: nothing passes until the window resets.
        assert_eq!(w.get(PULLS).await.status, 403);
        w.gh.advance_clock(3_600_000);
        assert_eq!(w.get(PULLS).await.status, 200);
        assert_eq!(w.get(&by_id).await.status, 502);
        assert_eq!(w.get(&by_id).await.status, 200);

        w.gh.fail(Fault {
            status: Some(401),
            ..Default::default()
        });
        assert_eq!(w.get("/user").await.json(), json!({ "message": "Bad credentials" }));
        let expected = [429, 200, 403, 403, 403, 200, 502, 200, 401].map(LoggedStatus::Answered);
        assert_eq!(w.statuses(), expected);
    });
}

#[test]
fn lists_reviews_with_their_states_edits_dismissals_and_deletions_and_hides_others_pending_reviews() {
    local(async {
        let w = served().await;
        w.open("f", 'a');
        let with_comment = |state, body, comment| {
            let review = Review {
                user_id: w.reviewer.id,
                state,
                body,
                comments: vec![comment],
                ..Default::default()
            };
            w.gh.submit_review(w.repo.id, 1, review)
        };
        let asked = with_comment("CHANGES_REQUESTED", "please fix", ("a.ts", 3, "here"));
        let approved = w.review("APPROVED");
        let pending = with_comment("PENDING", "", ("b.ts", 1, "draft"));
        let reviews = "/repos/octo/widgets/pulls/1/reviews";
        let comments = "/repos/octo/widgets/pulls/1/comments";

        assert_includes(
            &w.get(reviews).await.json(),
            json!([
                {
                    "id": asked.id,
                    "state": "CHANGES_REQUESTED",
                    "body": "please fix",
                    "commit_id": sha('a'),
                    "user": { "id": w.reviewer.id },
                },
                { "id": approved.id, "state": "APPROVED" },
            ]),
        );
        let own = w.get_as(reviews, "t-reviewer").await.json();
        let last = own.as_array().unwrap().last().unwrap();
        assert_includes(last, json!({ "id": pending.id, "state": "PENDING" }));
        assert_eq!(last.get("submitted_at"), None);
        assert_includes(
            &w.get(comments).await.json(),
            json!([{
                "pull_request_review_id": asked.id,
                "path": "a.ts",
                "line": 3,
                "body": "here",
                "commit_id": sha('a'),
            }]),
        );

        w.gh.edit_review(asked.id, "please fix, edited");
        w.gh.dismiss_review(approved.id);
        w.gh.delete_review(pending.id);
        assert_includes(
            &w.get_as(reviews, "t-reviewer").await.json(),
            json!([
                { "id": asked.id, "body": "please fix, edited", "state": "CHANGES_REQUESTED" },
                { "id": approved.id, "state": "DISMISSED" },
            ]),
        );
        let left = w.get_as(comments, "t-reviewer").await.json();
        assert_eq!(left.as_array().unwrap().len(), 1);
        w.gh.delete_review(asked.id);
        assert_eq!(w.get(comments).await.json(), json!([]));
    });
}

#[test]
fn gives_a_lone_review_comment_its_own_review_threads_replies_and_edits_and_deletes_comments() {
    local(async {
        let w = served().await;
        let (gh, id) = (&w.gh, w.repo.id);
        w.open("f", 'a');
        let nit = Inline {
            user_id: w.reviewer.id,
            body: "nit",
            path: "x.ts",
            line: 9,
            ..Default::default()
        };
        let lone = gh.add_review_comment(id, 1, nit.clone());
        let [review] = &gh.reviews(id, 1)[..] else {
            panic!("one review")
        };
        assert_eq!(
            (review.id, review.state.as_str(), review.body.as_str()),
            (lone.review_id, "COMMENTED", "")
        );
        gh.move_head(id, 1, &sha('b'));
        let done = Inline {
            user_id: w.owner.id,
            body: "done",
            in_reply_to_id: Some(lone.id),
            ..nit
        };
        let reply = gh.add_review_comment(id, 1, done);
        assert_eq!(reply.commit_id, sha('b'));
        gh.advance_clock(1000);
        gh.edit_review_comment(lone.id, "nit, edited");
        let listed = w.get("/repos/octo/widgets/pulls/1/comments").await.json();
        assert_includes(
            &listed,
            json!([{ "id": lone.id, "body": "nit, edited" }, { "id": reply.id, "in_reply_to_id": lone.id }]),
        );
        assert_ne!(listed[0]["updated_at"], listed[0]["created_at"]);
        gh.delete_review_comment(lone.id);
        let left: Vec<_> = gh.review_comments(id, 1).iter().map(|comment| comment.id).collect();
        assert_eq!(left, [reply.id]);

        let issue = w.comment("hi");
        gh.edit_issue_comment(issue.id, "hello");
        assert_includes(
            &w.get(COMMENTS).await.json(),
            json!([{ "id": issue.id, "body": "hello" }]),
        );
        gh.delete_issue_comment(issue.id);
        assert_eq!(w.get(COMMENTS).await.json(), json!([]));
    });
}

#[test]
fn allocates_ids_deterministically_and_accepts_chosen_ones() {
    let w = world();
    let again = FakeGitHub::start();
    let user = again.add_user("octo", "User");
    again.add_user("reviewer", "User");
    let repo = again.add_repository("octo", "widgets");
    assert_eq!((user.id, repo.id), (w.owner.id, w.repo.id));
    let pull = Pull {
        head: "f",
        sha: sha('a'),
        ..Default::default()
    };
    again.open_pull_request(repo.id, pull);
    let review = Review {
        user_id: user.id,
        state: "COMMENTED",
        id: Some(77),
        ..Default::default()
    };
    let review = again.submit_review(repo.id, 1, review);
    let comment = |body| again.add_issue_comment_as(Some(77), repo.id, 1, user.id, body);
    assert_eq!((review.id, comment("x").id), (77, 77));
    let taken = refusal(|| drop(comment("y")));
    assert!(taken.contains("already exists"), "{taken}");
}

#[test]
fn creates_an_issue_comment_as_the_tokens_user_and_refuses_a_read_only_token_or_an_empty_body() {
    local(async {
        let w = served().await;
        w.open("f", 'a');
        let path = format!("/repositories/{}/issues/1/comments", w.repo.id);
        let created = w.post_as(&path, "Addressed in abc", "t-reviewer").await;
        assert_eq!(created.status, 201);
        let made = created.json();
        assert_includes(
            &made,
            json!({ "body": "Addressed in abc", "user": { "id": w.reviewer.id } }),
        );
        let comments = w.gh.issue_comments(w.repo.id, 1);
        assert_eq!(comments.len(), 1);
        assert_eq!(
            (json!(comments[0].id), comments[0].user_id),
            (made["id"].clone(), w.reviewer.id)
        );
        {
            let logged = w.gh.last_request();
            assert_eq!(
                (logged.method.as_str(), &logged.status),
                ("POST", &LoggedStatus::Answered(201))
            );
            assert_eq!(logged.body, Some(json!({ "body": "Addressed in abc" })));
        }

        let read_only = TokenOptions {
            write: false,
            ..Default::default()
        };
        w.gh.add_token("t-read", w.owner.id, read_only);
        assert_eq!(w.post_as(COMMENTS, "x", "t-read").await.status, 403);
        assert_eq!(w.post(COMMENTS, "").await.status, 422);
        let missing = "/repos/octo/widgets/issues/2/comments";
        assert_eq!(w.post(missing, "x").await.status, 404);
        assert_eq!(w.gh.issue_comments(w.repo.id, 1).len(), 1);
    });
}

#[test]
fn loses_the_answer_to_a_write_that_took_effect_and_resets_a_connection() {
    local(async {
        let w = served().await;
        w.open("f", 'a');
        let written = || {
            let comments = w.gh.issue_comments(w.repo.id, 1);
            comments.into_iter().map(|comment| comment.body).collect::<Vec<_>>()
        };
        w.gh.fail(Fault {
            method: Some("POST"),
            status: Some(502),
            after_effect: true,
            ..Default::default()
        });
        assert_eq!(w.post(COMMENTS, "once").await.status, 502);
        assert_eq!(written(), ["once"]);

        w.gh.fail(Fault {
            method: Some("POST"),
            reset: true,
            after_effect: true,
            ..Default::default()
        });
        assert!(w.send(w.writing(COMMENTS, "twice", "t-owner")).await.is_err());
        assert_eq!(written(), ["once", "twice"]);
        w.gh.fail(Fault {
            reset: true,
            ..Default::default()
        });
        assert!(w.send(w.asked("/user", "t-owner")).await.is_err());
        assert_eq!(
            w.statuses(),
            [LoggedStatus::Answered(502), LoggedStatus::Reset, LoggedStatus::Reset]
        );
        let last = w.gh.last_request().seq;
        w.gh.clear_requests();
        assert!(w.gh.requests().is_empty());
        w.get("/user").await;
        let seqs: Vec<_> = w.gh.requests().iter().map(|request| request.seq).collect();
        assert_eq!(seqs, [last + 1]);
    });
}

#[test]
fn answers_an_unknown_route_with_404() {
    local(async {
        let w = served().await;
        assert_eq!(w.get("/repos/octo/widgets/hooks").await.status, 404);
        assert_eq!(w.post("/user", "x").await.status, 404);
    });
}
