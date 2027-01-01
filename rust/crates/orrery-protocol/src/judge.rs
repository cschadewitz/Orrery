//! `judge.status` (#701) as a client of an earlier protocol may be sent it. From
//! packages/protocol/src/judge.ts, whose types are generated.

pub use crate::generated::judge::*;
use crate::version::ProtocolVersion;

/// Whether a peer on `version` knows `platformUnsupported` and the `protocol` parameter.
pub fn judge_platform_known(version: Option<&ProtocolVersion>) -> bool {
    let since = (JUDGE_PLATFORM_SINCE.major, JUDGE_PLATFORM_SINCE.minor);
    version.is_some_and(|version| (version.major, version.minor) >= since)
}

/// `status` as a client reading in `reader` may be sent it: an older one gets the 2.169 shape.
pub fn judge_status_for_reader(mut status: JudgeStatusResult, reader: Option<&ProtocolVersion>) -> JudgeStatusResult {
    if let JudgeConfigStatus::Agent(agent) = &mut status.config
        && !judge_platform_known(reader)
    {
        agent.platform_unsupported = false;
    }
    status
}

#[cfg(test)]
mod tests {
    use orrery_base::json;
    use orrery_js::json::{from_value, to_value};

    use super::*;

    fn version(major: i64, minor: i64) -> ProtocolVersion {
        ProtocolVersion { major, minor }
    }

    fn status(config: serde_json::Value) -> JudgeStatusResult {
        let status = json!({
            "active": true,
            "enabled": true,
            "config": config,
            "auth": "loopback",
            "grants": [],
            "budget": { "state": "uninitialized" },
        });
        from_value(JUDGE_STATUS_RESULT_SCHEMA.safe_parse(&status).unwrap()).unwrap()
    }

    #[test]
    fn a_peer_knows_the_platform_field_from_2_170_on() {
        assert!(!judge_platform_known(None));
        for (major, minor, known) in [
            (1, 999, false),
            (2, 169, false),
            (2, 170, true),
            (2, 171, true),
            (3, 0, true),
        ] {
            assert_eq!(
                judge_platform_known(Some(&version(major, minor))),
                known,
                "{major}.{minor}"
            );
        }
    }

    #[test]
    fn a_client_that_reads_an_earlier_protocol_is_not_sent_the_platform_field() {
        let agent = json!({
            "state": "agent",
            "route": "acp",
            "agent": "judge",
            "routeOn": true,
            "platformUnsupported": true,
            "mayAllowReads": false,
        });
        let mut earlier = agent.clone();
        earlier.as_object_mut().unwrap().remove("platformUnsupported");
        let sent = |reader: Option<ProtocolVersion>| {
            to_value(&judge_status_for_reader(status(agent.clone()), reader.as_ref()).config)
        };
        assert_eq!(sent(Some(version(2, 170))), agent);
        assert_eq!(sent(Some(version(2, 169))), earlier);
        assert_eq!(sent(None), earlier);
        // Any other configuration is sent to every client as it is.
        let none = json!({ "state": "none" });
        assert_eq!(
            to_value(&judge_status_for_reader(status(none.clone()), None).config),
            none
        );
    }
}
