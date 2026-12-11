/**
 * #1862: the agent namespace preflight. It passes only when the namespaces were actually made,
 * always tries (a host setting only explains a failure), and otherwise names why not: not Linux,
 * no system bubblewrap or unshare, a namespace refusal (Docker's default seccomp profile, a host
 * setting, AppArmor's userns restriction), the namespace limit, a /proc mount refusal, or an
 * AppArmor profile that denies the mounts. Its line says "namespace preflight", advisory either
 * way, never that agents' sandboxes are available.
 */
import { describe, expect, it, vi } from "vitest";
import { namespacePreflightLine, probeAgentSandbox, type ProbeRun } from "../src/agent-sandbox-probe.js";

const sysctl =
  (values: Record<string, string>) =>
  (path: string): string | undefined =>
    values[path];
const ran = (result: ProbeRun) => vi.fn(async () => result);

describe("probeAgentSandbox", () => {
  it("is available only when bubblewrap made the namespaces", async () => {
    const run = ran({ code: 0, stderr: "" });
    const status = await probeAgentSandbox({
      platform: "linux",
      bubblewrap: "/usr/bin/bwrap",
      unshare: null,
      readSysctl: sysctl({}),
      run,
    });
    expect(status).toEqual({ available: true, via: "bubblewrap" });
    expect(run).toHaveBeenCalledWith("/usr/bin/bwrap", expect.arrayContaining(["--unshare-user", "--unshare-pid"]));
    expect(namespacePreflightLine(status)).toBe(
      "agent namespace preflight: passed via bubblewrap (advisory: a user, pid and mount namespace can be made here; each agent route still checks its own sandbox when a session starts)",
    );
  });

  it("falls back to unshare when there is no system bubblewrap", async () => {
    const run = ran({ code: 0, stderr: "" });
    const status = await probeAgentSandbox({
      platform: "linux",
      bubblewrap: null,
      unshare: "/usr/bin/unshare",
      readSysctl: sysctl({}),
      run,
    });
    expect(status).toEqual({ available: true, via: "unshare" });
    expect(run).toHaveBeenCalledWith(
      "/usr/bin/unshare",
      expect.arrayContaining(["--user", "--pid", "--mount", "--propagation", "private"]),
    );
    expect(namespacePreflightLine(status)).toMatch(/^agent namespace preflight: passed via unshare \(advisory: /);
  });

  it("reports Docker's default seccomp refusal and points at the profile", async () => {
    const status = await probeAgentSandbox({
      platform: "linux",
      bubblewrap: "/usr/bin/bwrap",
      unshare: null,
      readSysctl: sysctl({ "/proc/sys/kernel/apparmor_restrict_unprivileged_userns": "0" }),
      run: ran({ code: 1, stderr: "bwrap: No permissions to create new namespace: Operation not permitted" }),
    });
    expect(status.available).toBe(false);
    expect(namespacePreflightLine(status)).toMatch(
      /^agent namespace preflight: failed \(creating a user namespace was refused; in Docker, the container's seccomp profile must allow it/,
    );
    expect(namespacePreflightLine(status)).toMatch(/\(advisory: agent routes that need a sandbox still refuse/);
    expect(namespacePreflightLine(status)).not.toMatch(/agent sandboxes/);
  });

  it("names AppArmor's userns restriction when it is on", async () => {
    const status = await probeAgentSandbox({
      platform: "linux",
      bubblewrap: "/usr/bin/bwrap",
      unshare: null,
      readSysctl: sysctl({ "/proc/sys/kernel/apparmor_restrict_unprivileged_userns": "1" }),
      run: ran({ code: 1, stderr: "bwrap: setting up uid map: Permission denied" }),
    });
    expect(status).toMatchObject({
      available: false,
      reason: expect.stringMatching(/apparmor_restrict_unprivileged_userns/),
    });
  });

  it("names Docker's AppArmor profile when it denies the mounts, as on an Ubuntu Docker host", async () => {
    const status = await probeAgentSandbox({
      platform: "linux",
      bubblewrap: "/usr/bin/bwrap",
      unshare: null,
      readSysctl: sysctl({
        "/proc/sys/kernel/apparmor_restrict_unprivileged_userns": "1",
        "/proc/self/attr/current": "docker-default (enforce)\n",
      }),
      run: ran({ code: 1, stderr: "bwrap: Failed to make / slave: Permission denied" }),
    });
    expect(namespacePreflightLine(status)).toMatch(
      /^agent namespace preflight: failed \(AppArmor profile docker-default \(enforce\) denies the mounts .*AppArmor profile that allows these mounts/,
    );
  });

  it("reports the seccomp refusal on an AppArmor host too", async () => {
    const status = await probeAgentSandbox({
      platform: "linux",
      bubblewrap: "/usr/bin/bwrap",
      unshare: null,
      readSysctl: sysctl({
        "/proc/sys/kernel/apparmor_restrict_unprivileged_userns": "1",
        "/proc/self/attr/current": "docker-default (enforce)",
      }),
      run: ran({
        code: 1,
        stderr:
          "bwrap: No permissions to create a new namespace, likely because the kernel does not allow non-privileged user namespaces.",
      }),
    });
    expect(namespacePreflightLine(status)).toMatch(/seccomp profile must allow it/);
  });

  it("does not blame seccomp when fresh /proc cannot be mounted, or the namespace limit is reached", async () => {
    const proc = await probeAgentSandbox({
      platform: "linux",
      bubblewrap: "/usr/bin/bwrap",
      unshare: null,
      readSysctl: sysctl({ "/proc/self/attr/current": "unconfined" }),
      run: ran({ code: 1, stderr: "bwrap: Can't mount proc on /newroot/proc: Operation not permitted" }),
    });
    expect(namespacePreflightLine(proc)).toMatch(/failed \(a fresh \/proc could not be mounted .*masked \/proc paths/);
    expect(namespacePreflightLine(proc)).not.toMatch(/seccomp/);
    const limit = await probeAgentSandbox({
      platform: "linux",
      bubblewrap: "/usr/bin/bwrap",
      unshare: null,
      readSysctl: sysctl({}),
      run: ran({ code: 1, stderr: "bwrap: Creating new namespace failed: No space left on device" }),
    });
    expect(namespacePreflightLine(limit)).toMatch(/failed \(the user namespace limit was reached/);
    expect(namespacePreflightLine(limit)).not.toMatch(/seccomp/);
  });

  it("tries even when a host setting restricts unprivileged user namespaces, and uses it only to explain", async () => {
    const restricted = sysctl({ "/proc/sys/kernel/unprivileged_userns_clone": "0" });
    // A privileged daemon (root on a host) is not bound by the setting: the attempt decides.
    const passed = ran({ code: 0, stderr: "" });
    expect(
      await probeAgentSandbox({
        platform: "linux",
        bubblewrap: "/usr/bin/bwrap",
        unshare: null,
        readSysctl: restricted,
        run: passed,
      }),
    ).toEqual({ available: true, via: "bubblewrap" });
    expect(passed).toHaveBeenCalledTimes(1);
    expect(
      await probeAgentSandbox({
        platform: "linux",
        bubblewrap: "/usr/bin/bwrap",
        unshare: null,
        readSysctl: sysctl({ "/proc/sys/user/max_user_namespaces": "0" }),
        run: ran({ code: 1, stderr: "bwrap: Creating new namespace failed: Operation not permitted" }),
      }),
    ).toMatchObject({
      available: false,
      reason: expect.stringMatching(/^user\.max_user_namespaces is 0 on this host/),
    });
  });

  it("does not run anything when nothing is installed or the platform is not Linux", async () => {
    const run = ran({ code: 0, stderr: "" });
    expect(
      await probeAgentSandbox({ platform: "linux", bubblewrap: null, unshare: null, readSysctl: sysctl({}), run }),
    ).toMatchObject({ available: false, reason: expect.stringMatching(/no root-owned bwrap/) });
    expect(await probeAgentSandbox({ platform: "darwin", run })).toMatchObject({ available: false });
    expect(run).not.toHaveBeenCalled();
  });

  it("never claims a sandbox for a run that did not exit cleanly", async () => {
    for (const result of [
      { code: null, stderr: "timed out" },
      { code: 1, stderr: "" },
      { code: 127, stderr: "bwrap: execvp /bin/true: No such file or directory" },
    ])
      expect(
        (
          await probeAgentSandbox({
            platform: "linux",
            bubblewrap: "/usr/bin/bwrap",
            unshare: null,
            readSysctl: sysctl({}),
            run: ran(result),
          })
        ).available,
      ).toBe(false);
  });

  it("answers on this machine without throwing", async () => {
    const status = await probeAgentSandbox({ timeoutMs: 5_000 });
    expect(namespacePreflightLine(status)).toMatch(
      /^agent namespace preflight: (passed via \w+|failed \(.*\)) \(advisory: /,
    );
  });
});
