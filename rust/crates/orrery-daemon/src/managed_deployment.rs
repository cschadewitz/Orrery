//! What `orrery serve` reports about how it was installed, in `hello.deployment`.
//!
//! - The managed server updater (#879). `orrery-release.py` (Debian, docs/UPDATING.md) launches
//!   the managed daemon with the paths of itself and of its deployment manifest, and the ring
//!   the deployment follows when it names one. The daemon passes them on so the app can run that
//!   updater over the person's own SSH connection.
//! - A container (#1866, incubating flag `docker-images`). Orrery's server image sets
//!   `ORRERY_DEPLOYMENT_KIND=container`, and its compose file passes the image reference the
//!   operator pinned as `ORRERY_DEPLOYMENT_IMAGE`. The daemon reports that reference, and its
//!   digest when it is pinned `name@sha256:...`, so the app can say which image runs and that a
//!   container is updated by pulling a newer image, never in place.
//!
//! Nothing here runs or reads the updater or the image: these are strings from the launching
//! process, checked against the same schema the app checks them with, and a daemon launched any
//! other way, or with a malformed value, reports nothing.

use orrery_base::{Json, json};
use orrery_core::features::{FeatureContext, feature_enabled_in};
use orrery_protocol::{ContainerDeployment, DOCKER_IMAGES_FLAG, Deployment, ManagedDeployment};
use orrery_schema::Parse;

/// Reads one environment variable.
type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

/// What `hello.deployment` reports for this launch: the container kind, else the managed one, else nothing.
pub fn launch_deployment(env: Env) -> Option<Deployment> {
    if given(env, "ORRERY_DEPLOYMENT_KIND").as_deref() == Some("container") {
        container_deployment(env).map(Deployment::Container)
    } else {
        managed_deployment(env).map(Deployment::Managed)
    }
}

/// The managed deployment from the launch environment, or `None` when there is none or it is malformed.
fn managed_deployment(env: Env) -> Option<ManagedDeployment> {
    let mut deployment = json!({
        "kind": "managed",
        "adapter": given(env, "ORRERY_DEPLOYMENT_ADAPTER")?,
        "manifest": given(env, "ORRERY_DEPLOYMENT_MANIFEST")?,
    });
    if let Some(ring) = given(env, "ORRERY_DEPLOYMENT_RING") {
        deployment["ring"] = ring.into();
    }
    parsed(&deployment)
}

/// The container deployment from the launch environment: only with the incubating
/// `docker-images` flag on and `ORRERY_DEPLOYMENT_KIND=container`, and only for a well-formed
/// image reference. A reference pinned by digest gives the digest too.
fn container_deployment(env: Env) -> Option<ContainerDeployment> {
    let context = FeatureContext {
        env: Some(env),
        ..Default::default()
    };
    if !feature_enabled_in(DOCKER_IMAGES_FLAG, &context) {
        return None;
    }
    let image = given(env, "ORRERY_DEPLOYMENT_IMAGE")?;
    let mut deployment = json!({ "kind": "container", "image": image });
    if let Some((_, digest)) = image.rsplit_once('@').filter(|(_, digest)| !digest.is_empty()) {
        deployment["digest"] = digest.into();
    }
    parsed(&deployment)
}

fn given(env: Env, name: &str) -> Option<String> {
    env(name).filter(|value| !value.is_empty())
}

fn parsed<T: Parse>(deployment: &Json) -> Option<T> {
    T::parse(deployment).ok()
}

/// `packages/cli/test/managed-deployment.test.ts`.
#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use orrery_js::json::to_value;
    use pretty_assertions::assert_eq;

    use super::*;

    type Values = HashMap<String, String>;

    fn with(base: &[(&str, &str)], changes: &[(&str, &str)]) -> Values {
        let mut env: Values = HashMap::new();
        for (name, value) in base.iter().chain(changes) {
            env.insert((*name).to_owned(), (*value).to_owned());
        }
        env
    }

    fn managed(changes: &[(&str, &str)]) -> Values {
        let base = [
            ("ORRERY_DEPLOYMENT_ADAPTER", "/opt/orrery/orrery-release.py"),
            ("ORRERY_DEPLOYMENT_MANIFEST", "/etc/orrery/deployment.json"),
        ];
        with(&base, changes)
    }

    fn container(changes: &[(&str, &str)]) -> Values {
        let base = [
            ("ORRERY_INCUBATING", "docker-images"),
            ("ORRERY_DEPLOYMENT_KIND", "container"),
            ("ORRERY_DEPLOYMENT_IMAGE", "ghcr.io/example/orrery-server:0.9.0"),
        ];
        with(&base, changes)
    }

    fn reported(env: &Values) -> Json {
        launch_deployment(&|name| env.get(name).cloned()).map_or(Json::Null, |deployment| to_value(&deployment))
    }

    #[test]
    fn reports_the_launching_updater_with_its_ring_when_it_names_one() {
        let mut expected = json!({
            "kind": "managed",
            "adapter": "/opt/orrery/orrery-release.py",
            "manifest": "/etc/orrery/deployment.json",
        });
        assert_eq!(reported(&managed(&[])), expected);
        assert_eq!(reported(&managed(&[("ORRERY_INCUBATING", "docker-images")])), expected);
        expected["ring"] = json!("stable");
        assert_eq!(reported(&managed(&[("ORRERY_DEPLOYMENT_RING", "stable")])), expected);
    }

    #[test]
    fn reports_nothing_for_a_daemon_launched_any_other_way_or_with_paths_it_would_not_run() {
        assert_eq!(reported(&Values::new()), Json::Null);
        assert_eq!(
            reported(&with(
                &[("ORRERY_DEPLOYMENT_ADAPTER", "/opt/orrery/orrery-release.py")],
                &[]
            )),
            Json::Null
        );
        for bad in [
            ("ORRERY_DEPLOYMENT_ADAPTER", "orrery-release.py"),
            ("ORRERY_DEPLOYMENT_ADAPTER", "/opt/orrery/../tmp/x.py"),
            ("ORRERY_DEPLOYMENT_MANIFEST", "/etc/orrery/deploy ment.json"),
            ("ORRERY_DEPLOYMENT_MANIFEST", "/etc/orrery/$(reboot)"),
            ("ORRERY_DEPLOYMENT_RING", "nightly"),
        ] {
            assert_eq!(reported(&managed(&[bad])), Json::Null, "{bad:?}");
        }
    }

    #[test]
    fn reports_the_image_the_operator_pinned_with_its_digest_when_pinned_by_digest() {
        let image = "ghcr.io/example/orrery-server:0.9.0";
        assert_eq!(
            reported(&container(&[])),
            json!({ "kind": "container", "image": image })
        );
        let digest = format!("sha256:{}", "a1".repeat(32));
        let pinned = format!("{image}@{digest}");
        assert_eq!(
            reported(&container(&[("ORRERY_DEPLOYMENT_IMAGE", &pinned)])),
            json!({ "kind": "container", "image": pinned, "digest": digest })
        );
        assert_eq!(
            reported(&container(&[("ORRERY_DEPLOYMENT_IMAGE", "localhost:5000/orrery")])),
            json!({ "kind": "container", "image": "localhost:5000/orrery" })
        );
    }

    #[test]
    fn reports_no_container_with_the_flag_off_another_kind_no_image_or_a_malformed_one() {
        for off in [
            ("ORRERY_INCUBATING", ""),
            ("ORRERY_INCUBATING", "hooks"),
            ("ORRERY_DEPLOYMENT_KIND", "managed"),
        ] {
            assert_eq!(reported(&container(&[off])), Json::Null, "{off:?}");
        }
        for bad in [
            "ghcr.io/example/orrery server:0.9.0",
            "ghcr.io/example/orrery-server:0.9.0\n",
            "Ghcr.io/Example/Orrery",
            "orrery@sha256:abc",
            &format!("orrery@sha256:{}", "A1".repeat(32)),
            &format!("orrery@md5:{}", "a1".repeat(32)),
            "orrery:$(reboot)",
            "/orrery",
            "orrery:",
            &"a".repeat(600),
            "",
        ] {
            assert_eq!(
                reported(&container(&[("ORRERY_DEPLOYMENT_IMAGE", bad)])),
                Json::Null,
                "{bad:?}"
            );
        }
    }
}
