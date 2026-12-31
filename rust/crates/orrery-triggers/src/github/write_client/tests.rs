//! The GitHub write client and the feedback comment port (#1852), against the fake GitHub: it can
//! only create a comment; a refusal, a rate limit and a lost response are told apart; and the
//! comment publisher settles a lost response by its own account's tagged comment without posting
//! twice.

use super::*;
use crate::publish::comment_publisher::{
    CommentPublisher, CommentPublisherOptions, CommentScope, FeedbackCommentAuthority, FeedbackCommentEffect,
    FeedbackCommentItem, FeedbackCommentPublication, FeedbackCommentReport, FeedbackCommentReviewer,
    FeedbackCommentVerify, FeedbackItemStatus, PreparedComment, render_feedback_comment,
};
use crate::publish::effect_tag::{EffectTagScope, verified_effect};
use crate::testing::fake_github::{ClientOptions as _, FakeGitHub, FakeUser, Fault, Pull, TokenOptions};
use crate::testing::publishing::memory_outbox;
use orrery_model::{FeedbackEffectOutcome, FeedbackEventKind, FeedbackLaneKey, FeedbackReasonCode};
use orrery_store::EffectState;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

struct Setup {
    gh: Rc<FakeGitHub>,
    bot: FakeUser,
    target: CommentTarget,
}

fn setup() -> Setup {
    let gh = FakeGitHub::start();
    let bot = gh.add_user("orrery-bot", "User");
    let repository_id = gh.add_repository("octo", "widgets").id;
    let pull = Pull {
        head: "feature",
        sha: "a".repeat(40),
        ..Default::default()
    };
    let pr_number = gh.open_pull_request(repository_id, pull).number;
    gh.add_token("t-publish", bot.id, TokenOptions::default());
    let read_only = TokenOptions {
        write: false,
        ..Default::default()
    };
    gh.add_token("t-read-only", bot.id, read_only);
    Setup {
        gh,
        bot,
        target: CommentTarget {
            repository_id,
            pr_number,
        },
    }
}

impl Setup {
    fn port(&self, token: &str) -> Rc<dyn FeedbackCommentPort> {
        feedback_comment_port(
            GitHubReadClient::new(self.gh.options(token)).unwrap(),
            GitHubCommentWriter::new(self.gh.options(token)).unwrap(),
            None,
        )
    }
}

fn post(status: u16) -> Fault {
    Fault {
        method: Some("POST"),
        status: Some(status),
        ..Default::default()
    }
}

#[test]
fn creates_a_conversation_comment_by_repository_id() {
    local(async {
        let s = setup();
        let CommentTarget {
            repository_id: repo,
            pr_number: pr,
        } = s.target;
        let writer = GitHubCommentWriter::new(s.gh.options("t-publish")).unwrap();
        let created = writer.create_issue_comment(repo, pr, "hello", None).await.unwrap();
        let comments = s.gh.issue_comments(repo, pr);
        let [comment] = comments.as_slice() else {
            panic!("{comments:?}")
        };
        assert_eq!(
            (comment.id, comment.body.as_str(), comment.user_id),
            (created.id, "hello", s.bot.id)
        );
        assert_eq!(s.gh.last_request().method, "POST");
        assert_eq!(
            s.gh.last_request().path,
            format!("/repositories/{repo}/issues/{pr}/comments")
        );
        let empty = writer.create_issue_comment(repo, pr, "", None).await.unwrap_err();
        assert_eq!(empty.to_string(), "a comment body is 1 to 65536 characters");
        let zero = writer.create_issue_comment(0, pr, "x", None).await.unwrap_err();
        assert_eq!(zero.to_string(), "a GitHub id is a positive safe integer");
    });
}

#[test]
fn reports_what_a_failure_means_for_whether_the_comment_exists() {
    local(async {
        let s = setup();
        let refused = |retry_at| CommentCreateResult::Refused { retry_at };
        let create = async |token: &str| s.port(token).create(s.target, "x").await.unwrap();
        assert_eq!(create("t-read-only").await, refused(None));
        assert_eq!(create("t-unknown").await, refused(None));
        s.gh.fail(Fault {
            retry_after: Some(30),
            ..post(429)
        });
        assert_eq!(create("t-publish").await, refused(Some(s.gh.now() + 30_000)));
        s.gh.fail(post(502));
        assert_eq!(create("t-publish").await, CommentCreateResult::Unknown);
        s.gh.fail(Fault {
            reset: true,
            ..post(500)
        });
        assert_eq!(create("t-publish").await, CommentCreateResult::Unknown);
        s.gh.fail(Fault {
            after_effect: true,
            ..post(502)
        });
        assert_eq!(create("t-publish").await, CommentCreateResult::Unknown);
        // That last one was created all the same: only a read can tell.
        let made = s.gh.issue_comments(s.target.repository_id, s.target.pr_number);
        assert_eq!(made.len(), 1);
        let listed = CommentListResult::Listed {
            comments: vec![ListedComment {
                id: made[0].id,
                body: "x".to_owned(),
                author_id: Some(s.bot.id),
            }],
            complete: true,
        };
        assert_eq!(s.port("t-publish").list(s.target).await.unwrap(), listed);
        s.gh.fail(Fault {
            method: Some("GET"),
            ..post(500)
        });
        assert_eq!(
            s.port("t-publish").list(s.target).await.unwrap(),
            CommentListResult::Failed
        );
    });
}

#[test]
fn settles_a_lost_response_by_the_comments_tag_and_posts_exactly_one_comment() {
    local(async {
        const KEY: [u8; 32] = [3; 32];
        let setup = setup();
        let port = setup.port("t-publish");
        let Setup { gh, bot, target } = setup;
        let CommentTarget {
            repository_id,
            pr_number,
        } = target;
        let publisher = CommentPublisher::new(CommentPublisherOptions {
            outbox: memory_outbox(),
            outbox_id: format!("github-{repository_id}"),
            port,
            effect_key: KEY.into(),
            write_options: None,
            clock: orrery_base::system_clock(),
        });
        let batch_id = format!("sha256:{}", "b".repeat(64));
        let text = render_feedback_comment(&FeedbackCommentReport {
            reviewers: vec![FeedbackCommentReviewer {
                id: 7,
                login: "cal".to_owned(),
            }],
            publication: FeedbackCommentPublication::NotPushed {
                reason: FeedbackReasonCode::VerifyFailed,
            },
            verify: vec![FeedbackCommentVerify {
                label: "test".to_owned(),
                passed: false,
            }],
            items: vec![FeedbackCommentItem {
                kind: FeedbackEventKind::Review,
                native_id: 5,
                status: FeedbackItemStatus::Unaddressed,
                note: Some("tests fail".to_owned()),
            }],
            batch_id: batch_id.clone(),
            run_id: "run-1".to_owned(),
        });
        let effect = FeedbackCommentEffect {
            effect_id: "comment-1".to_owned(),
            batch_id,
            run_id: "run-1".to_owned(),
            lane: FeedbackLaneKey {
                workspace_id: "ws".to_owned(),
                repository_id,
                pr_number,
            },
        };
        let PreparedComment { intent, body } = publisher.prepare(effect, &text.unwrap()).unwrap();
        let authority = FeedbackCommentAuthority {
            repository_id,
            pr_number,
            binding_revision: 1,
            publisher_account_id: bot.id,
            refusal: None,
        };
        let scope = CommentScope {
            binding_revision: 1,
            authority: Rc::new(move |_| {
                let now = authority.clone();
                Box::pin(async move { Ok(Some(now)) })
            }),
        };
        gh.fail(Fault {
            after_effect: true,
            ..post(502)
        });
        let lost = publisher.publish(&intent, &body, &scope).await.unwrap();
        assert_eq!(lost.state, EffectState::Uncertain);
        let settled = publisher.reconcile(&intent, &body, &scope).await.unwrap();
        assert_eq!(settled.state, EffectState::Success);
        let comments = gh.issue_comments(repository_id, pr_number);
        assert_eq!(comments.len(), 1);
        let Some(FeedbackEffectOutcome::Comment(outcome)) = &settled.outcome else {
            panic!("not a comment's outcome: {settled:?}");
        };
        assert_eq!(outcome.comment_id, Some(comments[0].id));
        let tag = EffectTagScope {
            repository_id,
            pr_number,
        };
        let tagged = verified_effect(&KEY, tag, &comments[0].body).unwrap();
        assert_eq!(tagged.as_deref(), Some("comment-1"));
        assert_eq!(publisher.publish(&intent, &body, &scope).await.unwrap(), settled);
        assert_eq!(gh.issue_comments(repository_id, pr_number).len(), 1);
    });
}
