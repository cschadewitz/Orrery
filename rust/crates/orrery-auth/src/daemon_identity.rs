//! One opaque daemon boot identity, shared by every transport.

use orrery_protocol::HelloResultIdentity;

/// Construct once per `start_daemon`, then share across HTTP and WebSocket hello.
pub fn create_daemon_identity(workspace_id: &str) -> HelloResultIdentity {
    HelloResultIdentity {
        workspace_id: workspace_id.to_owned(),
        instance_id: orrery_sys::crypto::random_uuid(),
    }
}
