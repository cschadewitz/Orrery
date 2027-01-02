// The shell packages/agents/src/claude-sdk/remote.ts sends to an SSH host (#1130), and the environment lines ahead of it.
import {
  claudeSdkRemoteEnvInput,
  claudeSdkRemoteScript,
  claudeSdkRemoteStopScript,
} from "../../../packages/agents/src/claude-sdk/remote.js";

const TOKEN = "0123456789abcdef0123456789abcdef";
const LAUNCH = { command: "claude", args: ["--version"], cwd: "/srv/ws", names: ["PATH_X", "TERM"], token: TOKEN };

export default {
  launch: {
    run: (o) => claudeSdkRemoteScript({ agentId: "claude", hostId: "box", ...o }),
    cases: [
      { name: "a probe", input: LAUNCH },
      { name: "no arguments and no names", input: { ...LAUNCH, args: [], names: [] } },
      {
        name: "quoted, withheld, its own heartbeat",
        input: {
          ...LAUNCH,
          command: "/opt/claude code/claude",
          args: ["--flag", "it's $HOME", "@TOKEN@", "#: a\n#: b", ""],
          cwd: "/srv/it's here @CWD@",
          withheld: ["SECRET_ONE", "SECRET_TWO"],
          heartbeat: { intervalMs: 100, timeoutS: 2, graceS: 0 },
        },
      },
      { name: "a name that is no name", input: { ...LAUNCH, names: ["A;B"] } },
      { name: "a withheld name that is no name", input: { ...LAUNCH, withheld: ["1A"] } },
      { name: "the marker's own name", input: { ...LAUNCH, names: ["ORRERY_CLAUDE_SDK_LAUNCH"] } },
      { name: "no token", input: { ...LAUNCH, token: "0123" } },
      { name: "no timeout", input: { ...LAUNCH, heartbeat: { intervalMs: 100, timeoutS: 0, graceS: 0 } } },
    ],
  },
  stop: {
    run: ({ token, everything }) => claudeSdkRemoteStopScript(token, { everything }),
    cases: [
      { name: "everything", input: { token: TOKEN, everything: true } },
      { name: "claude alone", input: { token: TOKEN, everything: false } },
      { name: "no token", input: { token: TOKEN.toUpperCase(), everything: true } },
    ],
  },
  environment: {
    run: claudeSdkRemoteEnvInput,
    cases: [{ input: {} }, { input: { A: "", B: "two words\nand a line", C: "é" } }],
  },
};
