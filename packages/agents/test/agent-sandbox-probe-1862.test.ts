/**
 * #1862: the agent sandbox self-check. It says `available` only when a user namespace was
 * actually made, and otherwise names why not: not Linux, no system bubblewrap or unshare, a host
 * setting, AppArmor's userns restriction, or a refusal such as Docker's default seccomp profile.
 */
import { describe, expect, it, vi } from "vitest";
import { agentSandboxLine, probeAgentSandbox, type ProbeRun } from "../src/agent-sandbox-probe.js";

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
    expect(agentSandboxLine(status)).toBe("agent sandboxes: available (bubblewrap)");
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
    expect(run).toHaveBeenCalledWith("/usr/bin/unshare", expect.arrayContaining(["--user"]));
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
    expect(agentSandboxLine(status)).toMatch(/^agent sandboxes: unavailable \(.*seccomp profile .*orrery\.json/);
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
    expect(agentSandboxLine(status)).toMatch(
      /^agent sandboxes: unavailable \(AppArmor profile docker-default \(enforce\) denies .*apparmor\/orrery-server/,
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
    expect(agentSandboxLine(status)).toMatch(/seccomp profile .*orrery\.json/);
  });

  it("does not run anything when a host setting forbids user namespaces or nothing is installed", async () => {
    const run = ran({ code: 0, stderr: "" });
    expect(
      await probeAgentSandbox({
        platform: "linux",
        bubblewrap: "/usr/bin/bwrap",
        unshare: null,
        readSysctl: sysctl({ "/proc/sys/user/max_user_namespaces": "0" }),
        run,
      }),
    ).toMatchObject({ available: false, reason: expect.stringMatching(/max_user_namespaces/) });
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
    expect(agentSandboxLine(status)).toMatch(/^agent sandboxes: (available|unavailable) /);
  });
});
