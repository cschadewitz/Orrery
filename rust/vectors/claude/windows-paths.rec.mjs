// Which paths packages/agents/src/claude-sdk/windows-paths.ts takes as plainly spelled (#1803).
import { windowsPathCheckable, windowsSessionShares } from "../../../packages/agents/src/claude-sdk/windows-paths.js";

const SHARES = ["\\\\server\\work\\"];
const PATHS = [
  "C:\\repo\\x.ts",
  "c:/repo/x.ts",
  "C:/repo\\..\\x",
  "/c/repo/x",
  "\\repo\\x",
  "C:x",
  "C:",
  "C:\\",
  "repo\\x",
  "",
  "C:\\repo\\rules.json::$DATA",
  "C:\\repo\\rules.json.",
  "C:\\repo\\rules.json ",
  "C:\\repo.\\x",
  "C:\\~\\x",
  "C:\\a~1\\x",
  "C:\\repo\\.\\x",
  "C:\\repo\\...\\x",
  "C:\\a\0b",
  "C:\\a\\\\b\\",
  "1:\\x",
  "é:\\x",
  "\\\\?\\C:\\repo",
  "\\\\.\\C:\\repo",
  "\\\\localhost\\C$\\repo",
  "\\\\server\\work\\x",
  "\\\\SERVER\\Work\\x",
  "//server/work/x",
  "\\\\server\\work",
  "\\\\server\\other\\x",
  "\\\\server\\work\\x:y",
  "\\\\server\\work\\..\\x",
  "\\\\server\\work\\x.",
  "\\\\server",
];

export default {
  checkable: {
    run: ({ path, shares }) => windowsPathCheckable(path, new Set(shares)),
    *cases() {
      for (const path of PATHS) for (const shares of [[], SHARES]) yield { input: { path, shares } };
    },
  },
  shares: {
    run: (dirs) => [...windowsSessionShares(dirs)].sort(),
    cases: [
      { name: "none", input: ["C:\\repo", "/nowhere/at/all"] },
      { name: "two spellings of one", input: ["\\\\Server\\Work\\a", "//server/work/b", "\\\\server\\other"] },
    ],
  },
};
