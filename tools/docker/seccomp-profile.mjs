#!/usr/bin/env node
/**
 * The hardened seccomp profile of the Orrery server image (#1862): Docker's default profile with
 * one rule added, so that an unprivileged process can create a user namespace and set up the
 * mounts inside it that bubblewrap needs for agents' own sandboxes. No capability is added, and
 * nothing else changes.
 *
 *   node tools/docker/seccomp-profile.mjs           write docker/server/seccomp/orrery.json
 *   node tools/docker/seccomp-profile.mjs --check   exit 1 if it is not what this script writes
 *
 * `docker/server/seccomp/docker-default.json` is Docker's default profile, byte for byte, from
 * moby/profiles at the version Docker Engine vendors (`DOCKER_DEFAULT` below; Apache-2.0). When
 * Docker moves to a newer one, replace that file, update `DOCKER_DEFAULT` and run this script.
 *
 * Why these system calls, and why the kernel keeps them to the container: the default profile
 * allows each of them only to a container that holds CAP_SYS_ADMIN (and never `pivot_root`).
 * Without that capability, as the hardened compose file runs (cap_drop: ALL), the kernel still
 * refuses every namespace but a user namespace, and refuses a mount, an unmount or a root change
 * in any mount namespace that a user namespace of this process does not own. So what this adds
 * is user-namespace creation and what a process may do inside a namespace of its own; it gives
 * nothing over the container's own mounts, other namespaces, or the host.
 */
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const dir = join(dirname(fileURLToPath(import.meta.url)), "../../docker/server/seccomp");

/** The upstream profile this one is built on. */
export const DOCKER_DEFAULT = {
  source: "github.com/moby/profiles seccomp/v0.2.4 (245180c51918481c0525424b3ee025d2b435d46c), Docker Engine 29.9",
  sha256: "785b2429264afba4d594320337cb17f144f3c7d51585f9805eef72e28f4f9334",
};

/** The one rule added: what bubblewrap and `unshare` call to make and enter their namespaces. */
export const ADDED_RULE = {
  names: [
    "clone",
    "unshare",
    "mount",
    "umount2",
    "pivot_root",
    "fsopen",
    "fsconfig",
    "fsmount",
    "fspick",
    "move_mount",
    "open_tree",
    "mount_setattr",
  ],
  action: "SCMP_ACT_ALLOW",
  comment:
    "Orrery (#1862): user namespaces for agents' own sandboxes (bubblewrap). Without CAP_SYS_ADMIN the kernel limits these calls to namespaces a user namespace of this process owns.",
};

/** The upstream profile's bytes, checked against `DOCKER_DEFAULT.sha256`. */
export function dockerDefault() {
  const bytes = readFileSync(join(dir, "docker-default.json"));
  const sha256 = createHash("sha256").update(bytes).digest("hex");
  if (sha256 !== DOCKER_DEFAULT.sha256)
    throw new Error(`docker-default.json is not ${DOCKER_DEFAULT.source} (sha256 ${sha256})`);
  return JSON.parse(bytes.toString("utf8"));
}

/** The hardened profile's text: the default with `ADDED_RULE` last, tab-indented as upstream. */
export function orreryProfile() {
  const profile = dockerDefault();
  profile.syscalls.push(ADDED_RULE);
  return `${JSON.stringify(profile, null, "\t")}\n`;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const target = join(dir, "orrery.json");
  const text = orreryProfile();
  if (process.argv.includes("--check")) {
    let current = "";
    try {
      current = readFileSync(target, "utf8");
    } catch {
      // Missing: stale, as below.
    }
    if (current !== text) {
      console.error("docker/server/seccomp/orrery.json is stale: run node tools/docker/seccomp-profile.mjs");
      process.exit(1);
    }
  } else {
    writeFileSync(target, text);
  }
}
