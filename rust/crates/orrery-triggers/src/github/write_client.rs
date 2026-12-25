//! The GitHub write client (#1852, experimental flag `feedback-triggers`): it creates one
//! conversation comment on a pull request, and nothing else. No edit, delete, review, merge, label
//! or ref call exists here, so the publisher cannot make one through it.
//!
//! It is built on `GitHubTransport` (one endpoint, token read per request, a write never follows a
//! redirect). `feedback_comment_port` adapts it, with the read client's comment list, to the comment
//! publisher's port (`FeedbackCommentPort`), deciding from the transport's failure kind whether a
//! comment may exist:
//!
//! - created (`201` with a comment): `Created`;
//! - the provider answered with a refusal (`401`, `403`, `404`, `422`, a redirect): `Refused`, final;
//! - a rate limit: `Refused` with the provider's retry time;
//! - a server error, a timeout, a lost connection or an answer that is not a comment: `Unknown`.

use super::read_client::{GitHubListOptions, GitHubReadClient, is_id};
use super::transport::{
    GitHubErrorKind, GitHubMethod, GitHubRequest, GitHubRequestError, GitHubRequestLabel, GitHubTransport,
    GitHubTransportOptions,
};
use super::wire::Wire;
use crate::publish::comment_publisher::{
    CommentCreateResult, CommentListResult, CommentTarget, FeedbackCommentPort, ListedComment,
};
use async_trait::async_trait;
use orrery_base::{AbortSignal, OrreryError, Result, json};
use orrery_js::string;
use std::rc::Rc;

/// GitHub's bound on a comment body, in characters.
pub const GITHUB_COMMENT_MAX_CHARS: usize = 65_536;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubCreatedComment {
    pub id: i64,
    pub node_id: String,
}

pub struct GitHubCommentWriter {
    pub transport: Rc<GitHubTransport>,
}

impl GitHubCommentWriter {
    pub fn new(options: GitHubTransportOptions) -> Result<Self> {
        Ok(Self::on(Rc::new(GitHubTransport::new(options)?)))
    }

    pub fn on(transport: Rc<GitHubTransport>) -> Self {
        GitHubCommentWriter { transport }
    }

    /// Create a conversation comment on pull request `number` of repository `repository_id`.
    pub async fn create_issue_comment(
        &self,
        repository_id: i64,
        number: i64,
        body: &str,
        signal: Option<&AbortSignal>,
    ) -> Result<GitHubCreatedComment> {
        if !is_id(repository_id) || !is_id(number) {
            return Err(OrreryError::plain("a GitHub id is a positive safe integer"));
        }
        if body.is_empty() || string::len(body) > GITHUB_COMMENT_MAX_CHARS {
            return Err(OrreryError::plain(format!(
                "a comment body is 1 to {GITHUB_COMMENT_MAX_CHARS} characters"
            )));
        }
        let path = format!("/repositories/{repository_id}/issues/{number}/comments");
        let response = self
            .transport
            .request(GitHubRequest {
                method: GitHubMethod::Post,
                path: path.clone(),
                body: Some(json!({ "body": body })),
                signal: signal.cloned(),
                ..Default::default()
            })
            .await?;
        let wire = Wire::body(response.data.as_ref());
        match (
            response.status,
            wire.field("id").id(),
            wire.field("node_id").text(1, 200),
        ) {
            (201, Ok(id), Ok(node_id)) => Ok(GitHubCreatedComment { id, node_id }),
            _ => {
                let label = GitHubRequestLabel {
                    method: "POST".to_owned(),
                    path,
                };
                Err(GitHubRequestError::new(
                    GitHubErrorKind::InvalidResponse,
                    "the answer is not a created comment",
                    &label,
                )
                .into())
            }
        }
    }
}

struct Port {
    read: GitHubReadClient,
    write: GitHubCommentWriter,
    list_limit: usize,
}

/// The comment publisher's port over GitHub: `create` through the write client, `list` through the
/// read client's conversation comments with their authors' ids (at most `list_limit`, 1,000 when
/// absent; a longer list is reported incomplete).
pub fn feedback_comment_port(
    read: GitHubReadClient,
    write: GitHubCommentWriter,
    list_limit: Option<usize>,
) -> Rc<dyn FeedbackCommentPort> {
    Rc::new(Port {
        read,
        write,
        list_limit: list_limit.unwrap_or(1_000),
    })
}

#[async_trait(?Send)]
impl FeedbackCommentPort for Port {
    async fn create(&self, target: CommentTarget, body: &str) -> Result<CommentCreateResult> {
        let created = self
            .write
            .create_issue_comment(target.repository_id, target.pr_number, body, None)
            .await;
        let error = match created {
            Ok(created) => return Ok(CommentCreateResult::Created { comment_id: created.id }),
            Err(error) => error,
        };
        let Some(error) = GitHubRequestError::of(&error) else {
            return Ok(CommentCreateResult::Unknown);
        };
        Ok(match error.kind {
            // A rate limit always comes with a time from the transport; a minute when it somehow does not.
            GitHubErrorKind::RateLimited => CommentCreateResult::Refused {
                retry_at: Some(error.retry_at().unwrap_or_else(|| orrery_js::date::now() + 60_000)),
            },
            GitHubErrorKind::Unauthorized
            | GitHubErrorKind::Forbidden
            | GitHubErrorKind::NotFound
            | GitHubErrorKind::Refused => CommentCreateResult::Refused { retry_at: None },
            // Everything else may have created the comment.
            GitHubErrorKind::Unavailable
            | GitHubErrorKind::Network
            | GitHubErrorKind::Timeout
            | GitHubErrorKind::InvalidResponse => CommentCreateResult::Unknown,
        })
    }

    async fn list(&self, target: CommentTarget) -> Result<CommentListResult> {
        let options = GitHubListOptions {
            limit: Some(self.list_limit),
            signal: None,
        };
        let listed = self
            .read
            .issue_comments(target.repository_id, target.pr_number, options)
            .await;
        Ok(match listed {
            Ok(listed) => CommentListResult::Listed {
                // The author's numeric id, so the publisher can require its own verified account.
                comments: listed
                    .items
                    .into_iter()
                    .map(|comment| ListedComment {
                        id: comment.id,
                        body: comment.body,
                        author_id: comment.author.map(|author| author.id),
                    })
                    .collect(),
                complete: listed.complete,
            },
            Err(_) => CommentListResult::Failed,
        })
    }
}

#[cfg(test)]
mod tests;
