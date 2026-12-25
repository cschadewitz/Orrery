/** The native Linux specs' failure evidence goes to a public artifact, so no text of a process may reach it (#2159). */
import { describe, expect, it } from "vitest";
import { processRole, startEvent, StartEvidence } from "./native-linux/start-evidence.js";

const SECRETS = [
  "orca1.AbCdEfGhIjKl.ZzZzZzZzZzZzZzZzZzZzZzZzZzZzZzZzZzZzZzZzZzZ",
  "sk-ant-synthetic-canary",
  "AKIASYNTHETICCANARY",
  "918273645546372819",
  "/home/canary-person/private",
];

describe("native start evidence", () => {
  it("names what the daemon and app say about a start, with its exit, signal or timeout", () => {
    const line = "the bundled daemon";
    expect(startEvent("[daemon] orrery daemon 0.11.0 listening on http://127.0.0.1:1 (protocol 2.192)")).toEqual({
      code: "daemon-listening",
    });
    expect(startEvent("[daemon] authentication: token; local token file: /w/auth/local-client.token")).toEqual({
      code: "daemon-credentials-ready",
    });
    expect(startEvent("[daemon] error [WORKFLOW_INVALID]: workflow validation failed:")).toEqual({
      code: "daemon-error",
      error: "WORKFLOW_INVALID",
    });
    expect(startEvent(`${line} exited with code 1 before it answered hello`)).toEqual({
      code: "daemon-exited",
      exitCode: 1,
    });
    expect(startEvent(`${line} was killed by SIGKILL before it answered hello`)).toEqual({
      code: "daemon-killed",
      signal: "SIGKILL",
    });
    expect(startEvent(`${line} did not answer hello on http://127.0.0.1:1 within 30000ms`)).toEqual({
      code: "daemon-handshake-timeout",
      timeoutMs: 30_000,
    });
    expect(
      processRole("/opt/Orrery/orrery-desktop /opt/Orrery/resources/daemon/orrery-daemon.mjs --cwd /w serve"),
    ).toBe("daemon");
    expect(processRole("/opt/Orrery/orrery-desktop --type=renderer --lang=en")).toBe("renderer");
    expect(processRole("/opt/Orrery/orrery-desktop --user-data-dir=/p")).toBe("app");
  });

  it.each(SECRETS)("keeps %s out of the report wherever a line, signal or command line puts it", (secret) => {
    const evidence = new StartEvidence(() => 7);
    const lines = [
      secret,
      `[daemon] ${secret}`,
      `[daemon] error [${secret}]: ${secret}`,
      `[daemon] error [CONFIG_INVALID]: ${secret}`,
      `[daemon] orrery daemon ${secret} listening on ${secret}`,
      `[daemon] authentication: token; local token file: ${secret}`,
      `The first-run start of the local daemon returned no daemon${secret}`,
      `the bundled daemon exited with code ${secret} before it answered hello`,
      `the bundled daemon exited with code 1 before it answered hello ${secret}`,
      `the bundled daemon was killed by ${secret} before it answered hello`,
      `the bundled daemon exited on its own (code null, signal ${secret})`,
      `the bundled daemon did not answer hello on ${secret} within 30000ms`,
      `the bundled daemon did not answer hello on http://127.0.0.1:1 within ${secret}ms`,
    ];
    for (const line of lines) evidence.line(line);
    evidence.exited(null, secret);
    const report = evidence.report([
      { pid: 1, commandLine: `/opt/Orrery/orrery-desktop --type=${secret}` },
      { pid: 2, commandLine: `/opt/Orrery/orrery-desktop orrery-daemon.mjs --token ${secret}` },
      { pid: 3, commandLine: secret },
    ]);
    expect(JSON.stringify(report)).not.toContain(secret);
    expect(report.events.length + report.otherLines.count).toBe(lines.length);
    expect(report.otherLines.count).toBeGreaterThan(0);
  });
});
