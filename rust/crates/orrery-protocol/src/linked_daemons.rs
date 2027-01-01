//! What a daemon says of itself in the outside MCP `list_daemons` tool. From
//! packages/protocol/src/linked-daemons.ts, whose schemas are in `generated`.

use crate::generated::linked_daemons::{
    LinkedDaemonView, LinkedDaemonViewLink, LinkedDaemonViewProtocol, LinkedDaemonsResult, THIS_DAEMON_ID,
};
use crate::generated::operator_reads::OperatorDiscovery;

/// This daemon alone, from its discovery: it answered, so it is reachable and was heard then.
pub fn linked_daemons_of(discovery: &OperatorDiscovery) -> LinkedDaemonsResult {
    LinkedDaemonsResult {
        daemons: vec![LinkedDaemonView {
            id: THIS_DAEMON_ID.to_owned(),
            link: LinkedDaemonViewLink::Here,
            target: discovery.target.clone(),
            reachable: true,
            last_heard_at: Some(discovery.as_of.clone()),
            protocol: LinkedDaemonViewProtocol {
                major: discovery.protocol.major,
                minor: discovery.protocol.minor,
            },
            orrery_version: discovery.orrery_version.clone(),
        }],
        as_of: discovery.as_of.clone(),
    }
}
