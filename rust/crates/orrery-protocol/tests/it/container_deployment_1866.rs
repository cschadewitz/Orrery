//! #1866 (protocol 2.160): the `container` kind of `hello.deployment`.
//!
//! Who may be sent it is `tests/wire.rs`'s `withholds_a_container_deployment`.

use orrery_protocol::version::{ProtocolVersion, is_compatible};
use orrery_protocol::{
    CONTAINER_DEPLOYMENT_SCHEMA, CONTAINER_DEPLOYMENT_SINCE, DEPLOYMENT_SCHEMA, HELLO_RESULT_SCHEMA,
    MANAGED_DEPLOYMENT_SCHEMA, PROTOCOL_VERSION,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn digest() -> String {
    format!("sha256:{}", "ab".repeat(32))
}

fn container() -> Value {
    json!({ "kind": "container", "image": "ghcr.io/example/orrery-server:0.9.0", "digest": digest() })
}

fn managed() -> Value {
    json!({
        "kind": "managed",
        "adapter": "/opt/orrery/orrery-release.py",
        "manifest": "/etc/orrery/deployment.json",
    })
}

fn hello(deployment: &Value) -> Value {
    json!({
        "protocol": PROTOCOL_VERSION,
        "orreryVersion": "0.9.0",
        "capabilities": [],
        "deployment": deployment,
    })
}

#[test]
fn keeps_the_deployment_boundary_at_2_160() {
    let since = CONTAINER_DEPLOYMENT_SINCE;
    let version = ProtocolVersion {
        major: since.major,
        minor: since.minor,
    };
    assert!(is_compatible(&version, &PROTOCOL_VERSION));
    assert_eq!((since.major, since.minor), (2, 160));
}

#[test]
fn takes_image_references_as_docker_pull_does_with_or_without_a_tag_port_or_digest() {
    let digest = digest();
    for image in [
        "orrery",
        "library/orrery-server",
        "ghcr.io/example/orrery-server:0.9.0",
        "localhost:5000/orrery_server:latest",
        &format!("registry.example.com/a/b/orrery-server@{digest}"),
        &format!("ghcr.io/example/orrery-server:0.9.0-rc.1@{digest}"),
    ] {
        let deployment = json!({ "kind": "container", "image": image });
        assert!(CONTAINER_DEPLOYMENT_SCHEMA.accepts(&deployment), "{image}");
    }
}

#[test]
fn refuses_whitespace_shell_characters_upper_case_paths_bad_digests_and_anything_unbounded() {
    for image in [
        "",
        " orrery",
        "orrery server",
        "orrery\n",
        "orrery;reboot",
        "Orrery",
        "/orrery",
        "orrery/",
        "orrery:",
        "orrery@sha256:abc",
        &format!("orrery@sha512:{}", "ab".repeat(32)),
        &format!("ghcr.io/{}", "a".repeat(600)),
    ] {
        let deployment = json!({ "kind": "container", "image": image });
        assert!(!CONTAINER_DEPLOYMENT_SCHEMA.accepts(&deployment), "{image:?}");
    }
    for digest in [
        "sha256:abc",
        &format!("sha256:{}", "AB".repeat(32)),
        &format!("md5:{}", "ab".repeat(32)),
        &"ab".repeat(32),
    ] {
        let mut deployment = container();
        deployment["digest"] = json!(digest);
        assert!(!CONTAINER_DEPLOYMENT_SCHEMA.accepts(&deployment), "{digest}");
    }
}

#[test]
fn is_one_kind_of_hello_deployment_beside_the_managed_one() {
    for deployment in [container(), managed()] {
        assert_eq!(DEPLOYMENT_SCHEMA.safe_parse(&deployment).unwrap(), deployment);
        let read = HELLO_RESULT_SCHEMA.safe_parse(&hello(&deployment)).unwrap();
        assert_eq!(read["deployment"], deployment);
    }
    assert!(!HELLO_RESULT_SCHEMA.accepts(&hello(&json!({ "kind": "systemd" }))));
    // What a 2.159 client parses with: a container deployment would fail its whole hello.
    assert!(!MANAGED_DEPLOYMENT_SCHEMA.accepts(&container()));
}
