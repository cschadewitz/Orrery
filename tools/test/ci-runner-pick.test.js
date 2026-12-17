/**
 * The `pick runner` step of ci.yml, run as bash against a stub `curl` and synthetic URLs (never the real hub):
 * the OIDC token goes only to an https URL, a reservation answer is taken as it is, and only an endpoint that
 * does not take POST (405/501) is read with a credential-free GET.
 */
import { spawnSync } from "node:child_process";
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, describe, expect, it } from "vitest";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const workflow = parse(readFileSync(new URL("../../.github/workflows/ci.yml", import.meta.url), "utf8"));
const pick = workflow.jobs.runner.steps.find(({ id }) => id === "pick");

const root = mkdtempSync(join(tmpdir(), "ci-pick-"));
afterAll(() => rmSync(root, { recursive: true, force: true }));

// Answers like the three endpoints the step talks to, and records what it was asked.
const STUB = `#!/bin/bash
echo "curl $*" >> "$CALLS"
out=""; fmt=""; method=GET
args=("$@")
for ((i = 0; i < \${#args[@]}; i++)); do
  case "\${args[i]}" in -o) out="\${args[i+1]}" ;; -w) fmt="\${args[i+1]}" ;; -X) method="\${args[i+1]}" ;; esac
done
url="\${args[\${#args[@]}-1]}"
case "$url" in
  *audience=runner-hub*) [[ "$TOKEN_FAIL" == 1 ]] && exit 22; echo '{"value":"JWT.TOKEN.SIG"}'; exit 0 ;;
esac
if [[ "$method" == POST ]]; then
  [[ -n "$POST_EXIT" ]] && exit "$POST_EXIT"
  [[ -n "$out" ]] && printf '%s' "$POST_BODY" > "$out"
  [[ -n "$fmt" ]] && printf '%s' "$POST_STATUS"
  exit 0
fi
[[ -n "$GET_EXIT" ]] && exit "$GET_EXIT"
printf '%s' "$GET_BODY"
`;
const bin = join(root, "bin");
mkdirSync(bin);
writeFileSync(join(bin, "curl"), STUB);
chmodSync(join(bin, "curl"), 0o755);

let n = 0;
function run(env = {}) {
  const dir = join(root, `run${(n += 1)}`);
  mkdirSync(dir);
  const output = join(dir, "output");
  const calls = join(dir, "calls");
  writeFileSync(output, "");
  writeFileSync(calls, "");
  const result = spawnSync("bash", ["-eo", "pipefail", "-c", pick.run], {
    encoding: "utf8",
    env: {
      PATH: `${bin}:${process.env.PATH}`,
      GITHUB_OUTPUT: output,
      RUNNER_TEMP: dir,
      CALLS: calls,
      GITHUB_RUN_ID: "555",
      GITHUB_RUN_ATTEMPT: "2",
      HEAD_REPO: "o/r",
      THIS_REPO: "o/r",
      EVENT: "pull_request",
      HEALTH_URL: "https://hub.example/health",
      FORCE_HOSTED: "",
      ACTIONS_ID_TOKEN_REQUEST_URL: "https://token.example/?api-version=1",
      ACTIONS_ID_TOKEN_REQUEST_TOKEN: "REQUEST-TOKEN",
      POST_STATUS: "200",
      POST_BODY: '{"Orrery": 1}',
      ...env,
    },
  });
  expect(result.status, result.stderr).toBe(0);
  const labels = JSON.parse(/^labels=(.*)$/m.exec(readFileSync(output, "utf8"))[1]);
  const log = readFileSync(calls, "utf8").split("\n").filter(Boolean);
  return {
    runner: labels[0] === "self-hosted" ? "self-hosted" : "hosted",
    log,
    posts: log.filter((line) => line.includes("-X POST")),
    gets: log.filter((line) => !line.includes("-X POST") && !line.includes("audience=")),
    stdout: result.stdout,
  };
}

describe("pick runner", () => {
  it("is granted only its own job-level id-token permission", () => {
    expect(workflow.jobs.runner.permissions).toEqual({ "id-token": "write" });
  });

  it("sends the run's key and token to an https hub and runs self-hosted when a slot is reserved", () => {
    const got = run();
    expect(got.runner).toBe("self-hosted");
    expect(got.posts).toHaveLength(1);
    expect(got.posts[0]).toContain("Authorization: Bearer JWT.TOKEN.SIG");
    expect(got.posts[0]).toContain('"reserve":"555-2"');
    expect(got.stdout).toContain("::add-mask::JWT.TOKEN.SIG");
  });

  it("holds every call to https, redirects included", () => {
    for (const line of run().log) {
      expect(line).toContain("--proto =https");
      expect(line).toContain("--proto-redir =https");
    }
  });

  it("takes a reservation of 0 as an answer: hosted, and no GET to second-guess it", () => {
    const got = run({ POST_BODY: '{"Orrery": 0}' });
    expect(got.runner).toBe("hosted");
    expect(got.gets).toEqual([]);
  });

  describe("a URL that is not https", () => {
    for (const url of [
      "http://hub.example/health",
      "HTTP://hub.example/health",
      "ftp://hub.example/health",
      "//hub.example/health",
      "hub.example/health",
      " https://hub.example/health",
    ]) {
      it(`${JSON.stringify(url)} is never asked, so no token is requested or sent: hosted`, () => {
        const got = run({ HEALTH_URL: url });
        expect(got.runner).toBe("hosted");
        expect(got.log).toEqual([]);
        expect(got.stdout).toContain("not https");
      });
    }
    it("is accepted in any case of the scheme when it is https", () => {
      expect(run({ HEALTH_URL: "HTTPS://hub.example/health" }).runner).toBe("self-hosted");
    });
  });

  describe("an endpoint that predates reservations", () => {
    for (const status of ["405", "501"]) {
      it(`${status} to the POST: the idle count is read with a GET that carries no credentials`, () => {
        const got = run({ POST_STATUS: status, POST_BODY: "", GET_BODY: '{"Orrery": 3}' });
        expect(got.runner).toBe("self-hosted");
        expect(got.gets).toHaveLength(1);
        expect(got.gets[0]).not.toContain("Authorization");
        expect(got.stdout).toContain(`(${status})`);
      });
    }
    it("reads 0 as 0", () => {
      expect(run({ POST_STATUS: "405", GET_BODY: '{"Orrery": 0}' }).runner).toBe("hosted");
    });
    it("goes hosted when the GET fails too", () => {
      expect(run({ POST_STATUS: "405", GET_EXIT: "22" }).runner).toBe("hosted");
      expect(run({ POST_STATUS: "405", GET_BODY: "<html>" }).runner).toBe("hosted");
    });
  });

  describe("anything else going wrong counts as zero idle runners, with no GET", () => {
    for (const status of ["400", "401", "403", "404", "429", "500", "502", "503", "000"]) {
      it(`status ${status}`, () => {
        const got = run({ POST_STATUS: status, GET_BODY: '{"Orrery": 9}' });
        expect(got.runner).toBe("hosted");
        expect(got.gets).toEqual([]);
      });
    }
    it("the request failing (curl exits non-zero)", () => {
      const got = run({ POST_EXIT: "7", GET_BODY: '{"Orrery": 9}' });
      expect(got.runner).toBe("hosted");
      expect(got.gets).toEqual([]);
    });
    it("a body that is not the count", () => {
      expect(run({ POST_BODY: "<html>" }).runner).toBe("hosted");
      expect(run({ POST_BODY: '{"Orrery": "many"}' }).runner).toBe("hosted");
    });
  });

  describe("without a token", () => {
    it("no id-token permission: the POST goes without credentials and the hub's idle count decides", () => {
      const got = run({ ACTIONS_ID_TOKEN_REQUEST_URL: "", POST_BODY: '{"Orrery": 2}' });
      expect(got.runner).toBe("self-hosted");
      expect(got.posts[0]).not.toContain("Authorization");
      expect(got.log.some((line) => line.includes("audience="))).toBe(false);
    });
    it("the token request failing does the same", () => {
      const got = run({ TOKEN_FAIL: "1" });
      expect(got.runner).toBe("self-hosted");
      expect(got.posts[0]).not.toContain("Authorization");
    });
  });

  describe("runs that never ask the hub", () => {
    const cases = {
      "a fork": { HEAD_REPO: "someone/r" },
      "a merge queue candidate": { EVENT: "merge_group" },
      CI_FORCE_HOSTED: { FORCE_HOSTED: "true" },
      "no health URL": { HEALTH_URL: "" },
    };
    for (const [name, env] of Object.entries(cases)) {
      it(`${name}: hosted, nothing requested`, () => {
        const got = run(env);
        expect(got.runner).toBe("hosted");
        expect(got.log).toEqual([]);
      });
    }
  });
});
