//! The `fake` push provider (#475): records every alert it is asked to send, with the payload a
//! real adapter would put on the wire, and answers from a script. Tests use it to see exactly
//! what would have left the daemon; nothing here opens a connection.

use std::cell::RefCell;
use std::collections::VecDeque;

use async_trait::async_trait;
use orrery_base::Result;

use super::provider::{PushAddress, PushProvider, PushSend, PushSendResult, render_fcm_data, render_push_payload};
use crate::wire::mobile_push::{MobilePushFcmData, MobilePushPayload};

#[derive(Clone, Debug, PartialEq)]
pub struct FakePushSend {
    pub request: PushSend,
    /// The fixed payload, as APNs would carry it.
    pub payload: MobilePushPayload,
    /// For an FCM address (#1848): the data map an FCM message would carry.
    pub fcm_data: Option<MobilePushFcmData>,
}

#[derive(Default)]
pub struct FakePushProvider {
    sent: RefCell<Vec<FakePushSend>>,
    script: RefCell<VecDeque<Result<PushSendResult>>>,
}

impl FakePushProvider {
    pub fn new() -> Self {
        Self::default()
    }

    /// Answer the next sends with these, in order; once they run out, every send is accepted.
    pub fn answer(&self, results: impl IntoIterator<Item = Result<PushSendResult>>) -> &Self {
        self.script.borrow_mut().extend(results);
        self
    }

    pub fn sent(&self) -> Vec<FakePushSend> {
        self.sent.borrow().clone()
    }
}

#[async_trait(?Send)]
impl PushProvider for FakePushProvider {
    fn name(&self) -> &'static str {
        "fake"
    }

    async fn send(&self, request: &PushSend) -> Result<PushSendResult> {
        let sent = FakePushSend {
            request: request.clone(),
            payload: render_push_payload(request)?,
            fcm_data: match request.address {
                PushAddress::Fcm { .. } => Some(render_fcm_data(request)?),
                PushAddress::Apns { .. } => None,
            },
        };
        self.sent.borrow_mut().push(sent);
        let next = self.script.borrow_mut().pop_front();
        next.unwrap_or(Ok(PushSendResult::Accepted))
    }
}
