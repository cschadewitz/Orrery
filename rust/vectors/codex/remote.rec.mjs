// The Codex app-server on an SSH host (#1166): the scripts Orrery sends, and what it makes of a host's report.
import {
  codexSshEnvInput,
  codexSshRemoteScript,
  codexSshReportLine,
  codexSshStopScript,
  codexSshVerdict,
} from "../../../packages/agents/src/codex-app-server-remote.js";

const token = "0123456789abcdef0123456789abcdef";
const script = {
  agentId: "a",
  hostId: "h",
  command: "codex",
  args: ["app-server"],
  cwd: "/work",
  names: [],
  token,
  packagePaths: ["codex-package.json", "codex-resources/bwrap"],
};
const b64 = (s) => Buffer.from(s).toString("base64");
const A = "a".repeat(64);
const B = "b".repeat(64);
const PINS = {
  images: { "0.180.0": { "linux-x64": A }, "0.181.0": { "linux-arm64": B } },
  packageFiles: { "0.180.0": { "linux-x64": { "codex-package.json": B } } },
};
const good = [
  "target Linux x86_64",
  `entry ${b64("/opt/codex/bin/codex")} ${A} 64769 1162`,
  `file 0 ok ${B}`,
  "bwrap ok",
  "tmpdir -",
  `cwd ${b64("/work")}`,
  `host 0f0e-boot ${b64("mnt:[4026531841]")}`,
];
const but = (start, ...lines) => [...good.filter((l) => !l.startsWith(start)), ...lines];

export default {
  script: {
    run: codexSshRemoteScript,
    cases: [
      { name: "plain", input: script },
      {
        name: "quoted, with names and a heartbeat",
        input: {
          ...script,
          command: "/opt/co dex/bin/@TOKEN@",
          args: ["-c", 'approval_policy="on-request"', "it's", "", "app-server"],
          cwd: "/work/o'brien @CHECKS@",
          names: ["FOO", "_BAR1"],
          withheld: ["TOKEN", "OTHER"],
          heartbeat: { intervalMs: 500, timeoutS: 2, graceS: 0 },
          packagePaths: [],
        },
      },
      { name: "no arguments", input: { ...script, args: [] } },
      { name: "a name bash cannot export", input: { ...script, names: ["BAD NAME"] } },
      { name: "the marker's own name", input: { ...script, withheld: ["ORRERY_CODEX_APP_SERVER_LAUNCH"] } },
      { name: "a bad token", input: { ...script, token: token.toUpperCase() } },
    ],
  },
  stop: {
    run: ({ token }) => codexSshStopScript(token),
    cases: [
      { name: "plain", input: { token } },
      { name: "a bad token", input: { token: "../x" } },
    ],
  },
  env: {
    run: codexSshEnvInput,
    cases: [
      { name: "none", input: {} },
      { name: "values", input: { FOO: "it's $HOME\n", EMPTY: "", É: "é🐋" } },
    ],
  },
  report: {
    run: ({ lines }) => {
      const report = { files: new Map() };
      const read = lines.map((l) => codexSshReportLine(`Orrery-CODEX-SSH ${l}`, report));
      const verdict = codexSshVerdict("h", report, PINS, ["codex-package.json"]);
      return { read, verdict };
    },
    cases: [
      { name: "good", input: { lines: [...good, "end"] } },
      { name: "nothing", input: { lines: [] } },
      { name: "a mac", input: { lines: but("target", "target Darwin arm64") } },
      { name: "another processor", input: { lines: but("target", "target Linux riscv64") } },
      { name: "a machine with a pin but not this build", input: { lines: but("target", "target Linux aarch64") } },
      {
        name: "a build without pinned package files",
        input: {
          lines: but("target", "target Linux aarch64").map((l) => (l.startsWith("entry") ? l.replace(A, B) : l)),
        },
      },
      { name: "twice", input: { lines: [...good, ...good, "end end", "what", "", "end"] } },
      { name: "entry unreadable", input: { lines: but("entry", "entry unreadable") } },
      { name: "another build", input: { lines: but("entry", `entry ${b64("/o/bin/codex")} ${"c".repeat(64)} 1 2`) } },
      { name: "not in bin", input: { lines: but("entry", `entry ${b64("/opt/codex/codex")} ${A} 1 2`) } },
      { name: "file missing", input: { lines: but("file") } },
      { name: "file unreadable", input: { lines: but("file", "file 0 unreadable") } },
      { name: "file through a link", input: { lines: but("file", "file 0 notplain") } },
      { name: "file changed", input: { lines: but("file", `file 0 ok ${A}`) } },
      { name: "bwrap missing", input: { lines: but("bwrap") } },
      { name: "bwrap entry", input: { lines: but("bwrap", `bwrap entry ${b64("")}`) } },
      { name: "bwrap entry quoted", input: { lines: but("bwrap", `bwrap entry ${b64('a"b')}`) } },
      { name: "bwrap unsafe", input: { lines: but("bwrap", `bwrap unsafe ${b64("/h/bwrap")}`) } },
      { name: "bwrap unchecked", input: { lines: but("bwrap", `bwrap unchecked ${b64("/h/bwrap")}`) } },
      { name: "tmpdir", input: { lines: but("tmpdir", `tmpdir ${b64("/t")}`) } },
      { name: "tmpdir empty", input: { lines: but("tmpdir", `tmpdir ${b64("")}`) } },
      {
        name: "malformed",
        input: {
          lines: [
            "target Linux",
            `entry ${b64("/x")} ${A} 1`,
            `entry ${b64("/x")} ${A.toUpperCase()} 1 2`,
            `entry ${b64("/x")} ${A} -1 2`,
            `entry ${b64("")} ${A} 1 2`,
            `file x ok ${B}`,
            "file 0 ok",
            "file 0 other",
            "file 0 unreadable x",
            "bwrap ok ok",
            "bwrap other x",
            "bwrap unsafe not*base64",
            "tmpdir",
            "tmpdir YQ",
            `cwd ${b64("relative")}`,
            "cwd not*base64",
            "cwd",
            "host  bW50",
            "host boot",
            "host boot YR==",
          ],
        },
      },
    ],
  },
};
