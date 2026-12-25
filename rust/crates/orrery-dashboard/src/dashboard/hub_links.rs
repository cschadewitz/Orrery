//! The hub's links to its members, over the link plumbing delegation and the coordinator share
//! (`orrery_delegation::links`): the member's `dashboard` enrollment on file, its pinned tunnel, and
//! `withLinkedDaemon` for each connection. The parts of packages/daemon/src/dashboard/hub.ts that a test of
//! the hub replaces.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::Result;
use orrery_delegation::links::{EnrolledLink, LinkCheckOptions, enrolled_link, link_tunnel, linked_daemon};
use orrery_delegation::purposes::EnrollmentPurpose;
use orrery_delegation::remote::remote_profile;
use orrery_js::json::stringify;
use orrery_model::RemoteDaemonSpec;
use orrery_protocol::remote_access::{Connection, RemoteTunnel, SshTunnel};

use super::hub::{AskOptions, Asked, HubTransport, MemberLink, MemberLinks, MemberParams, StreamConnect};

/// Members found by their `dashboard` enrollment on file.
pub struct EnrolledMembers {
    /// The directory the configuration was read from, where `auth/remotes/` is.
    pub config_dir: String,
}

impl MemberLinks for EnrolledMembers {
    fn link(&self, remote: &RemoteDaemonSpec, now: i64) -> Result<Rc<dyn MemberLink>> {
        let profile = remote_profile(remote)?;
        let purpose = EnrollmentPurpose::Dashboard;
        let link = enrolled_link(&self.config_dir, remote, profile, purpose, now)?;
        Ok(Rc::new(Enrolled(link)))
    }
}

struct Enrolled(EnrolledLink);

#[async_trait(?Send)]
impl MemberLink for Enrolled {
    fn workspace_id(&self) -> &str {
        &self.0.enrollment.workspace_id
    }

    fn binding(&self) -> String {
        let verified = &self.0.enrollment;
        stringify(&(&verified.workspace_id, &verified.principal_id, &verified.credential_id))
    }

    fn transport_key(&self) -> String {
        let verified = &self.0.enrollment;
        stringify(&(&self.0.profile, &verified.keys, &verified.credential_id))
    }

    /// The link's pinned tunnel, opened once and reused until it fails.
    async fn dial(&self) -> Result<Rc<dyn HubTransport>> {
        let tunnel = link_tunnel(&self.0);
        if let Err(error) = tunnel.open().await {
            tunnel.close().await;
            return Err(error);
        }
        Ok(Rc::new(Tunnel(tunnel)))
    }

    async fn ask(
        &self,
        connect: StreamConnect,
        method: &'static str,
        params: MemberParams<'_>,
        by: &AskOptions,
    ) -> Result<Asked> {
        let options = LinkCheckOptions {
            client: Some(by.client.clone()),
            workflows: None,
            timeout_ms: u64::try_from(by.timeout_ms).ok(),
        };
        let member = linked_daemon(&self.0, connect, options).await?;
        let serves = |methods: &Vec<String>| methods.iter().any(|served| served == method);
        let answer = if member.hello.methods.as_ref().is_some_and(serves) {
            let params = params(member.hello.host_reading_methods.as_deref());
            Some(member.call(method, params).await?)
        } else {
            None
        };
        Ok(Asked {
            release: member.hello.orrery_version.clone(),
            answer,
        })
    }
}

struct Tunnel(SshTunnel);

#[async_trait(?Send)]
impl HubTransport for Tunnel {
    fn connect(&self) -> Result<Box<dyn Connection>> {
        self.0.connect()
    }

    async fn close(&self) {
        self.0.close().await;
    }
}
