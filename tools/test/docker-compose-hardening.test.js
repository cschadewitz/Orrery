// The Orrery server image's compose files (#1862, #1863): the hardened defaults in
// docker/server/compose.yaml are all there, the sidecar overlays keep them and publish no port from
// the daemon, nothing is privileged, and the seccomp profile is Docker's default plus exactly the
// one rule tools/docker/seccomp-profile.mjs adds. A test that fails when a hardening setting is
// removed, as #1862 asks.
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { ADDED_RULE, DOCKER_DEFAULT, dockerDefault, orreryProfile } from "../docker/seccomp-profile.mjs";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const dir = resolve(import.meta.dirname, "../../docker/server");
const read = (name) => readFileSync(join(dir, name), "utf8");
const compose = (name) => parse(read(name));

const SOCKET = "/run/orrery-proxy/orrery.sock";
const OVERLAYS = [
  "compose.caddy.yaml",
  "compose.tailscale.yaml",
  "compose.egress.yaml",
  "compose.host-ssh.yaml",
  "compose.apparmor.yaml",
];
const SIDECAR_OVERLAYS = { "compose.caddy.yaml": "caddy", "compose.tailscale.yaml": "tailscale" };

describe("docker/server/compose.yaml", () => {
  const orrery = compose("compose.yaml").services.orrery;

  it("runs the daemon as the image's account with a read-only root and scratch in /tmp", () => {
    expect(orrery.user).toBe("10001:10001");
    expect(orrery.read_only).toBe(true);
    expect(orrery.tmpfs.some((entry) => entry.split(":")[0] === "/tmp")).toBe(true);
  });

  it("drops every capability, forbids new privileges and uses the hardened seccomp profile", () => {
    expect(orrery.cap_drop).toEqual(["ALL"]);
    expect(orrery.cap_add).toBeUndefined();
    expect(orrery.privileged).toBeUndefined();
    expect(orrery.security_opt).toContain("no-new-privileges:true");
    expect(orrery.security_opt).toContain("seccomp=./seccomp/orrery.json");
    expect(orrery.security_opt.some((opt) => /seccomp[=:]unconfined|apparmor[=:]unconfined/.test(opt))).toBe(false);
  });

  it("has an init, process, memory and CPU limits, and no published port", () => {
    expect(orrery.init).toBe(true);
    expect(orrery.pids_limit).toBeGreaterThan(0);
    expect(orrery.mem_limit).toBeTruthy();
    expect(Number(orrery.cpus)).toBeGreaterThan(0);
    expect(orrery.ports).toBeUndefined();
    expect(orrery.expose).toBeUndefined();
    expect(orrery.network_mode).toBeUndefined();
  });

  it("keeps state, workspaces and agent profiles in the image's named volumes", () => {
    expect(orrery.volumes).toEqual([
      "orrery-state:/var/lib/orrery",
      "orrery-workspaces:/workspaces",
      "orrery-home:/home/orrery",
    ]);
  });

  it("tells the daemon the image reference it runs, as the operator pinned it (#1866)", () => {
    expect(orrery.environment.ORRERY_DEPLOYMENT_IMAGE).toBe("${ORRERY_IMAGE}");
    // The image itself says it is a container; the compose file never claims another kind.
    expect(orrery.environment.ORRERY_DEPLOYMENT_KIND).toBeUndefined();
    expect(read("Dockerfile")).toMatch(/^\s+ORRERY_DEPLOYMENT_KIND=container$/m);
  });
});

describe("the overlays", () => {
  for (const name of OVERLAYS) {
    const file = compose(name);
    it(`${name} neither publishes a port from the daemon nor weakens it`, () => {
      const orrery = file.services.orrery ?? {};
      expect(orrery.ports).toBeUndefined();
      expect(orrery.expose).toBeUndefined();
      for (const key of ["privileged", "cap_add", "cap_drop", "user", "read_only"])
        expect(orrery[key], `${name} sets orrery.${key}`).toBeUndefined();
      // Only the AppArmor overlay adds a security option, and only its own profile.
      expect(orrery.security_opt).toEqual(name === "compose.apparmor.yaml" ? ["apparmor=orrery-server"] : undefined);
    });
    it(`${name} runs no service privileged or with CAP_SYS_ADMIN`, () => {
      for (const [service, spec] of Object.entries(file.services)) {
        expect(spec.privileged, `${service}`).toBeUndefined();
        expect(spec.cap_add ?? [], `${service}`).not.toContain("SYS_ADMIN");
        expect(spec.cap_add ?? [], `${service}`).not.toContain("ALL");
      }
    });
  }

  for (const [name, sidecar] of Object.entries(SIDECAR_OVERLAYS)) {
    const file = compose(name);
    it(`${name}: the daemon listens on the proxy socket, shared with the sidecar only`, () => {
      expect(file.services.orrery.command).toEqual(["serve", "--proxy-socket", SOCKET]);
      expect(file.services.orrery.volumes).toEqual(["orrery-proxy:/run/orrery-proxy"]);
      const sharing = Object.entries(file.services)
        .filter(([, spec]) => (spec.volumes ?? []).some((v) => String(v).startsWith("orrery-proxy:")))
        .map(([service]) => service)
        .sort();
      expect(sharing).toEqual(["orrery", sidecar].sort());
      const volume = file.volumes["orrery-proxy"];
      expect(volume.driver_opts.type).toBe("tmpfs");
      expect(volume.driver_opts.o.split(",")).toEqual(expect.arrayContaining(["uid=10001", "gid=10001", "mode=0700"]));
    });
    it(`${name}: the sidecar runs as the daemon's account, unprivileged, from a pinned image`, () => {
      const spec = file.services[sidecar];
      expect(spec.user).toBe("10001:10001");
      expect(spec.read_only).toBe(true);
      expect(spec.cap_drop).toEqual(["ALL"]);
      expect(spec.cap_add).toBeUndefined();
      expect(spec.security_opt).toContain("no-new-privileges:true");
      expect(spec.image).toMatch(/@sha256:[0-9a-f]{64}\}?$/);
    });
  }

  it("Caddy proxies to the socket and terminates TLS with the given certificate", () => {
    const caddyfile = read("caddy/Caddyfile");
    expect(caddyfile).toContain(`reverse_proxy unix/${SOCKET}`);
    expect(caddyfile).toMatch(/tls \/certs\/cert\.pem \/certs\/key\.pem/);
    expect(caddyfile).toMatch(/admin off/);
    expect(compose("compose.caddy.yaml").services.caddy.ports).toEqual(["443:443"]);
  });

  it("Tailscale serves the socket, reads its auth key from a secret file, and has no Funnel", () => {
    const file = compose("compose.tailscale.yaml");
    const env = file.services.tailscale.environment;
    expect(env.TS_AUTHKEY).toBe("file:/run/secrets/tailscale-authkey");
    expect(env.TS_USERSPACE).toBe("true");
    expect(file.services.tailscale.ports).toBeUndefined();
    const serve = JSON.parse(read("tailscale/serve.json"));
    expect(serve.AllowFunnel).toBeUndefined();
    expect(Object.values(serve.Web)[0].Handlers["/"].Proxy).toBe(`unix:${SOCKET}`);
    // The one root step: making the state volume the daemon account's, with CHOWN alone and no network.
    const owner = file.services["tailscale-state-owner"];
    expect(owner.cap_drop).toEqual(["ALL"]);
    expect(owner.cap_add).toEqual(["CHOWN"]);
    expect(owner.network_mode).toBe("none");
  });

  it("the egress example puts the daemon on an internal network behind the proxy", () => {
    const file = compose("compose.egress.yaml");
    expect(file.services.orrery.networks).toEqual(["orrery-internal"]);
    expect(file.networks["orrery-internal"].internal).toBe(true);
    expect(file.services.egress.user).toBe("10001:10001");
    const conf = read("egress/squid.conf");
    expect(conf).toMatch(/^http_access deny all$/m);
    expect(conf).toMatch(/^http_access deny !CONNECT$/m);
  });
});

describe("docker/server/apparmor/orrery-server", () => {
  const profile = read("apparmor/orrery-server");
  it("is docker-default with the mount denial replaced by mount rules, and nothing else loosened", () => {
    expect(profile).toMatch(/^profile orrery-server flags=\(attach_disconnected,mediate_deleted\) \{$/m);
    expect(profile).not.toMatch(/^\s*deny mount,/m);
    expect(profile).toMatch(/^\s*mount,$/m);
    expect(profile).toMatch(/^\s*pivot_root,$/m);
    for (const kept of [
      "deny @{PROC}/sysrq-trigger rwklx,",
      "deny @{PROC}/kcore rwklx,",
      "deny /sys/firmware/** rwklx,",
      "deny /sys/kernel/security/** rwklx,",
      "deny network vsock,",
    ])
      expect(profile).toContain(kept);
    expect(profile).not.toMatch(/unconfined\)|flags=\(.*complain/);
  });
});

describe("docker/server/seccomp/orrery.json", () => {
  it("is Docker's default profile, unmodified, plus the one added rule", () => {
    expect(() => dockerDefault()).not.toThrow();
    expect(read("seccomp/orrery.json")).toBe(orreryProfile());
    const profile = JSON.parse(read("seccomp/orrery.json"));
    const upstream = dockerDefault();
    expect(profile.syscalls.slice(0, -1)).toEqual(upstream.syscalls);
    expect(profile.defaultAction).toBe(upstream.defaultAction);
    expect(profile.syscalls.at(-1)).toEqual(ADDED_RULE);
    expect(DOCKER_DEFAULT.sha256).toMatch(/^[0-9a-f]{64}$/);
  });

  it("adds no capability condition, argument filter or system call beyond namespaces and mounts", () => {
    expect(Object.keys(ADDED_RULE).sort()).toEqual(["action", "comment", "names"]);
    expect(ADDED_RULE.action).toBe("SCMP_ACT_ALLOW");
    for (const name of ADDED_RULE.names)
      expect(
        ["clone", "unshare", "pivot_root"].includes(name) || /mount|^fs(open|config|pick)$|^open_tree$/.test(name),
      ).toBe(true);
    for (const never of ["setns", "bpf", "ptrace", "kexec_load", "init_module", "keyctl", "clone3"])
      expect(ADDED_RULE.names).not.toContain(never);
  });
});
