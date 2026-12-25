use async_trait::async_trait;
use orrery_base::Result;

/// Where the provider is asked to post or list: always the intent's own pull request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommentTarget {
    pub repository_id: i64,
    pub pr_number: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommentCreateResult {
    /// The provider answered with the new comment.
    Created { comment_id: i64 },
    /// The provider answered and created nothing. `retry_at` when it asked to be tried again later
    /// (a rate limit), absent when it will refuse again (no access, gone, invalid).
    Refused { retry_at: Option<i64> },
    /// No usable answer; the comment may exist.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedComment {
    pub id: i64,
    pub body: String,
    /// The numeric id of the comment's author, absent when the provider gave none.
    pub author_id: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommentListResult {
    Listed {
        comments: Vec<ListedComment>,
        complete: bool,
    },
    Failed,
}

/// What the comment publisher may do at the provider: create one comment, and list comments.
#[async_trait(?Send)]
pub trait FeedbackCommentPort {
    async fn create(&self, target: CommentTarget, body: &str) -> Result<CommentCreateResult>;
    async fn list(&self, target: CommentTarget) -> Result<CommentListResult>;
}
