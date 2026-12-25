/**
 * Hooks (the `hooks` flag) at the gates of an agent's tools, and one that is no longer trusted. By program they
 * count only where the end of all that a program started can be verified: elsewhere each program counts as failed.
 */
import {
  caseAnswers,
  casePrograms,
  caseWorkflows,
  cut,
  hangs,
  hookedEnv,
  runToItsEnd,
  says,
  trustHooks,
  withWeb,
  writeHooks,
} from "../hooked.mjs";

export const about = "what hooks may do as an agent uses a tool and asks for one";
export const env = hookedEnv;

const CASES = {
  "tool-continues": { event: "tool.pre", say: says({}), tool: "allowed" },
  "tool-asks": { event: "tool.pre", say: says({ decision: "ask", reason: "Look at it." }), tool: "allowed" },
  "tool-denies": { event: "tool.pre", say: says({ decision: "deny", reason: "No." }), tool: "allowed" },
  "tool-broken": { event: "tool.pre", say: says("", 500), tool: "allowed" },
  "tool-hangs": { event: "tool.pre", say: hangs, tool: "allowed" },
  "tool-allows": { event: "tool.pre", say: says({ decision: "allow" }), tool: "asked" },
  "tool-denies-an-ask": { event: "tool.pre", say: says({ decision: "deny" }), tool: "asked" },
  "tool-asks-an-ask": { event: "tool.pre", say: says({ decision: "ask" }), tool: "asked" },
  "tool-of-another-kind": {
    event: "tool.pre",
    say: says({ decision: "deny" }),
    match: { kind: "execute" },
    tool: "allowed",
  },
  "request-continues": { event: "permission.request", say: says({}), tool: "asked" },
  "request-notes": { event: "permission.request", say: says({ note: "Mind the <gap>." }), tool: "asked" },
  "request-notes-too-much": { event: "permission.request", say: says({ note: "n".repeat(501) }), tool: "asked" },
  "request-denies": { event: "permission.request", say: says({ decision: "deny", reason: "No." }), tool: "asked" },
  "request-broken": { event: "permission.request", say: cut, tool: "asked" },
  "p-tool-denies": { event: "tool.pre", run: "cat >/dev/null; echo 'Not that file.' >&2; exit 2", tool: "allowed" },
  "p-request-notes": { event: "permission.request", run: `cat >/dev/null; echo '{"note":"Hm."}'`, tool: "asked" },
};

export function prepare(workspace, home) {
  writeHooks(workspace, home, { workflows: caseWorkflows(home, CASES), programs: casePrograms(CASES) });
}

export function session(opened) {
  return withWeb(opened, caseWorkflows(opened.home, CASES), caseAnswers(CASES), async (web) => {
    const daemon = await opened.start();
    await trustHooks(daemon);
    for (const id of Object.keys(CASES)) await runToItsEnd(daemon, id, { log: false });
    web.tell("everything");
    await daemon.call("hooks.revoke", { hookRef: "workflow/tool-continues/tool-continues" });
    await runToItsEnd(daemon, "tool-continues", { log: false, key: "after" });
    web.tell("a hook that is no longer trusted");
    await daemon.stop();
  });
}
