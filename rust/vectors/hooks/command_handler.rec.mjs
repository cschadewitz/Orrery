// What `HookCommandHandlerSchema` says of a command handler: its refinements' messages, in order.
import { HookCommandHandlerSchema } from "../../../packages/core/src/hooks/definition.ts";

const program = (path, rest = {}) => ({ input: { program: path, ...rest } });
const SHELLS = [undefined, "sh", "bash", "pwsh", "powershell", "cmd"];

export default {
  issues: {
    run: (input) => {
      const parsed = HookCommandHandlerSchema.safeParse(input);
      return parsed.success ? [] : parsed.error.issues.map(({ path, message }) => ({ path, message }));
    },
    cases: [
      ...[
        "/a",
        "C:\\a.exe",
        "C:/a",
        "${ORRERY_HOOKS_DIR}/a.sh",
        "${ORRERY_CONFIG_DIR}",
        "a",
        "",
        "./a",
        "\\\\host\\a",
      ].map((path) => program(path)),
      ...[
        "${HOME}/a",
        "/a${ORRERY_HOOKS_DIR",
        "/${a}${b}",
        "/a$${ORRERY_HOOKS_DIR}{",
        "/a${x${ORRERY_HOOKS_DIR}",
        "${ORRERY_HOOKS_DIR}${",
      ].map((path) => program(path)),
      ...["python3", "/usr/bin/node", "bin/node", "bin\\node", "${ORRERY_HOOKS_DIR}/node", "", "C:\\node.exe"].map(
        (interpreter) => program("/a.py", { interpreter }),
      ),
      program(`/${"a".repeat(4095)}`),
      program(`/${"a".repeat(4096)}`),
      program(`/${"😀".repeat(4095)}`),
      program("/a", { args: [] }),
      program("/a", { args: ["", "x", "${y}", "${ORRERY_CONFIG_DIR}/x"] }),
      program("/a", { args: Array(64).fill("x") }),
      program("/a", { args: Array(65).fill("x") }),
      program("/a", { args: Array(65).fill("") }),
      program("/a.sh", { interpreter: "/bin/sh", shell: "sh" }),
      ...["/a.cmd", "/a.CMD", "/a.bat", "/a.ps1", "/a.Ps1", "/a.sh", "/a.cmd.sh", "/a.cmd ", "/a.cmd/b"].flatMap(
        (path) => SHELLS.map((shell) => program(path, shell ? { shell } : {})),
      ),
      program("b.cmd", { interpreter: "x/y", shell: "sh", args: ["${"] }),
    ],
  },
};
