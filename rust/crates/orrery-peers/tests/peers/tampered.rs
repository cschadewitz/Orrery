//! A peer service that a test can make fail, wait or answer otherwise.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{LocalBoxFuture, Result, Subscription};
use orrery_core::peers::*;
use orrery_model::{PeerCloseReason, PeerDeliveredVia, PeerParticipant};
use orrery_peers::JournalPeerService;

type Before = Rc<dyn Fn(&str) -> LocalBoxFuture<'static, Result<()>>>;

pub struct Tampered {
    inner: JournalPeerService,
    /// Called with a method's name before the service is: its error is the method's.
    before: RefCell<Option<Before>>,
    /// Claim this way whatever the caller asks for.
    pub claim_via: Option<PeerDeliveredVia>,
}

impl Tampered {
    pub fn new(inner: &JournalPeerService) -> Self {
        Tampered {
            inner: inner.clone(),
            before: RefCell::default(),
            claim_via: None,
        }
    }

    pub fn before(&self, before: impl Fn(&str) -> LocalBoxFuture<'static, Result<()>> + 'static) {
        *self.before.borrow_mut() = Some(Rc::new(before));
    }

    async fn reach(&self, method: &str) -> Result<()> {
        let before = self.before.borrow().clone();
        match before {
            Some(before) => before(method).await,
            None => Ok(()),
        }
    }
}

#[async_trait(?Send)]
impl PeerService for Tampered {
    async fn register(&self, input: PeerRegistration) -> Result<PeerParticipant> {
        self.reach("register").await?;
        self.inner.register(input).await
    }
    async fn advance_generation(&self, input: PeerAdvance) -> Result<PeerParticipant> {
        self.reach("advance_generation").await?;
        self.inner.advance_generation(input).await
    }
    async fn close(&self, scope_id: &str, participant_id: &str, reason: PeerCloseReason) -> Result<()> {
        self.reach("close").await?;
        self.inner.close(scope_id, participant_id, reason).await
    }
    async fn discover(&self, caller: &PeerCaller, page: PeerPageRequest) -> Result<PeerPage<PeerDirectoryEntry>> {
        self.reach("discover").await?;
        self.inner.discover(caller, page).await
    }
    async fn send(&self, caller: &PeerCaller, input: PeerSendInput) -> Result<PeerSendResult> {
        self.reach("send").await?;
        self.inner.send(caller, input).await
    }
    async fn claim(&self, caller: &PeerCaller, mut options: PeerClaimOptions) -> Result<PeerClaimBatch> {
        self.reach("claim").await?;
        options.via = self.claim_via.unwrap_or(options.via);
        self.inner.claim(caller, options).await
    }
    async fn confirm(&self, caller: &PeerCaller, claim_id: &str) -> Result<()> {
        self.reach("confirm").await?;
        self.inner.confirm(caller, claim_id).await
    }
    async fn release(&self, caller: &PeerCaller, claim_id: &str, options: PeerReleaseOptions) -> Result<()> {
        self.reach("release").await?;
        self.inner.release(caller, claim_id, options).await
    }
    async fn unacknowledged(&self, caller: &PeerCaller, bounds: PeerBatchBounds) -> Result<PeerUnacknowledged> {
        self.reach("unacknowledged").await?;
        self.inner.unacknowledged(caller, bounds).await
    }
    async fn acknowledge(&self, caller: &PeerCaller, message_ids: &[String]) -> Result<PeerAckResult> {
        self.reach("acknowledge").await?;
        self.inner.acknowledge(caller, message_ids).await
    }
    async fn wait(&self, caller: &PeerCaller, options: PeerWaitOptions) -> Result<PeerWaitOutcome> {
        self.reach("wait").await?;
        self.inner.wait(caller, options).await
    }
    async fn participants(&self, scope_id: &str) -> Result<Vec<PeerParticipantSnapshot>> {
        self.reach("participants").await?;
        self.inner.participants(scope_id).await
    }
    async fn messages(&self, scope_id: &str, filter: PeerMessageFilter) -> Result<PeerPage<PeerMessageRecord>> {
        self.reach("messages").await?;
        self.inner.messages(scope_id, filter).await
    }
    async fn message(&self, scope_id: &str, message_id: &str) -> Result<Option<PeerMessageRecord>> {
        self.reach("message").await?;
        self.inner.message(scope_id, message_id).await
    }
    async fn cancel(&self, scope_id: &str, message_id: &str, actor: PeerCancelActor) -> Result<()> {
        self.reach("cancel").await?;
        self.inner.cancel(scope_id, message_id, actor).await
    }
    fn on_change(&self, listener: Rc<dyn Fn(&PeerChange)>) -> Subscription {
        self.inner.on_change(listener)
    }
}
