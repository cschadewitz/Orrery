/**
 * What `orrery serve` reports about how it was installed, in `hello.deployment`.
 *
 * - The managed server updater (#879). `orrery-release.py` (Debian, docs/UPDATING.md) launches
 *   the managed daemon with the paths of itself and of its deployment manifest, and the ring
 *   the deployment follows when it names one. The daemon passes them on so the app can run that
 *   updater over the person's own SSH connection.
 * - A container (#1866, incubating flag `docker-images`). Orrery's server image sets
 *   `ORRERY_DEPLOYMENT_KIND=container`, and its compose file passes the image reference the
 *   operator pinned as `ORRERY_DEPLOYMENT_IMAGE`. The daemon reports that reference, and its
 *   digest when it is pinned `name@sha256:...`, so the app can say which image runs and that a
 *   container is updated by pulling a newer image, never in place.
 *
 * Nothing here runs or reads the updater or the image: these are strings from the launching
 * process, checked against the same schema the app checks them with, and a daemon launched any
 * other way, or with a malformed value, reports nothing.
 */
import { featureEnabled } from "@orrery/core";
import {
  ContainerDeploymentSchema,
  ManagedDeploymentSchema,
  type ContainerDeployment,
  type Deployment,
  type ManagedDeployment,
} from "@orrery/protocol";
import { DOCKER_IMAGES_FLAG } from "@orrery/protocol/tailnet";

export const DEPLOYMENT_ADAPTER_ENV = "ORRERY_DEPLOYMENT_ADAPTER";
export const DEPLOYMENT_MANIFEST_ENV = "ORRERY_DEPLOYMENT_MANIFEST";
export const DEPLOYMENT_RING_ENV = "ORRERY_DEPLOYMENT_RING";
export const DEPLOYMENT_KIND_ENV = "ORRERY_DEPLOYMENT_KIND";
export const DEPLOYMENT_IMAGE_ENV = "ORRERY_DEPLOYMENT_IMAGE";

/** The managed deployment from the launch environment, or `undefined` when there is none or it is malformed. */
export function managedDeployment(env: NodeJS.ProcessEnv): ManagedDeployment | undefined {
  const adapter = env[DEPLOYMENT_ADAPTER_ENV];
  const manifest = env[DEPLOYMENT_MANIFEST_ENV];
  if (!adapter || !manifest) return undefined;
  const ring = env[DEPLOYMENT_RING_ENV];
  const parsed = ManagedDeploymentSchema.safeParse({ kind: "managed", adapter, manifest, ...(ring ? { ring } : {}) });
  return parsed.success ? parsed.data : undefined;
}

/**
 * The container deployment from the launch environment: only with the incubating
 * `docker-images` flag on and `ORRERY_DEPLOYMENT_KIND=container`, and only for a well-formed
 * image reference. A reference pinned by digest gives the digest too.
 */
export function containerDeployment(env: NodeJS.ProcessEnv): ContainerDeployment | undefined {
  if (env[DEPLOYMENT_KIND_ENV] !== "container") return undefined;
  if (!featureEnabled(DOCKER_IMAGES_FLAG, { env })) return undefined;
  const image = env[DEPLOYMENT_IMAGE_ENV];
  if (!image) return undefined;
  const at = image.lastIndexOf("@");
  const digest = at === -1 ? undefined : image.slice(at + 1);
  const parsed = ContainerDeploymentSchema.safeParse({ kind: "container", image, ...(digest ? { digest } : {}) });
  return parsed.success ? parsed.data : undefined;
}

/** What `hello.deployment` reports for this launch: the container kind, else the managed one, else nothing. */
export function launchDeployment(env: NodeJS.ProcessEnv): Deployment | undefined {
  return env[DEPLOYMENT_KIND_ENV] === "container" ? containerDeployment(env) : managedDeployment(env);
}
