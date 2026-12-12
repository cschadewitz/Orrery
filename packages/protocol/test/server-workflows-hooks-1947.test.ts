/**
 * #1947: a workflow that declares hooks is never offered to a managed server nor copied there.
 * Hook definitions stay on the daemon whose owner wrote and trusted them; a server runs its own.
 * Checked with the hooks flag on (the file parses) and off (it is refused for declaring them).
 */
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, mkdirSync, mkdtempSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { CourierTransport } from "../src/server-courier.js";
import {
  copiedWorkflowPath,
  copyWorkflowFiles,
  workflowCatalog,
  workflowDeclaresHooks,
  WorkflowCopyRefused,
} from "../src/server-workflows.js";

const dirs: string[] = [];
afterEach(() => {
  vi.unstubAllEnvs();
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});
const tmp = () => {
  const dir = mkdtempSync(join(tmpdir(), "orrery-workflows-hooks-"));
  dirs.push(dir);
  return dir;
};
const sha = (text: string) => createHash("sha256").update(text).digest("hex");

const PLAIN = `id: plain
name: Plain
start: s
nodes:
  s: { type: start }
  e: { type: end }
edges: [{ from: s, to: e }]
`;
const WORKFLOW_HOOK = `id: hooked
name: Hooked
capabilities: { hooks: true }
hooks:
  - { id: h, event: run.finished, command: { program: /opt/hooks/notify.sh } }
start: s
nodes:
  s: { type: start }
  e: { type: end }
edges: [{ from: s, to: e }]
`;
const NODE_HOOK = `id: node-hooked
name: Node hooked
capabilities: { hooks: true }
start: s
nodes:
  s:
    type: start
    hooks:
      - { id: h, event: step.finished, command: { program: /opt/hooks/notify.sh } }
  e: { type: end }
edges: [{ from: s, to: e }]
`;

function server() {
  const home = tmp();
  mkdirSync(join(home, ".local/share/orrery-server"), { recursive: true });
  const uploads: string[] = [];
  const transport: CourierTransport = {
    exec: (command) => {
      const result = spawnSync(command[0]!, command.slice(1), { cwd: home, encoding: "utf8" });
      return Promise.resolve({ code: result.status ?? 255, stdout: result.stdout ?? "" });
    },
    upload: (path, remotePath) => {
      uploads.push(path);
      statSync(path);
      copyFileSync(path, remotePath.startsWith("/") ? remotePath : join(home, remotePath));
      return Promise.resolve();
    },
  };
  return { transport, uploads, root: join(home, ".local/share/orrery-server") };
}

describe.each(["hooks", ""])("workflows with hooks stay on this computer (flag %j)", (flag) => {
  it("tells a workflow that declares hooks from one that does not", () => {
    vi.stubEnv("ORRERY_INCUBATING", flag);
    expect(workflowDeclaresHooks(PLAIN)).toBe(false);
    expect(workflowDeclaresHooks(WORKFLOW_HOOK)).toBe(true);
    expect(workflowDeclaresHooks(NODE_HOOK)).toBe(true);
    expect(workflowDeclaresHooks("id: broken\nnodes: [")).toBe(false);
  });

  it("offers only workflows without hooks", async () => {
    vi.stubEnv("ORRERY_INCUBATING", flag);
    const dir = tmp();
    mkdirSync(join(dir, "workflows"));
    writeFileSync(join(dir, "workflows/plain.yaml"), PLAIN);
    writeFileSync(join(dir, "workflows/hooked.yaml"), WORKFLOW_HOOK);
    writeFileSync(join(dir, "workflows/node-hooked.yaml"), NODE_HOOK);
    const catalog = await workflowCatalog(join(dir, "orrery.config.yaml"), { templates: [] });
    expect(catalog.workflows.map((w) => w.id)).toEqual(["plain"]);
  });

  it("refuses to copy one that declares hooks, before anything is sent", async () => {
    vi.stubEnv("ORRERY_INCUBATING", flag);
    const dir = tmp();
    const host = server();
    for (const [id, text] of [
      ["hooked", WORKFLOW_HOOK],
      ["node-hooked", NODE_HOOK],
    ] as const) {
      const file = join(dir, `${id}.yaml`);
      writeFileSync(file, text);
      await expect(
        copyWorkflowFiles(host.transport, [
          { file, sha256: sha(text), dest: copiedWorkflowPath(host.root, id, sha(text)) },
        ]),
      ).rejects.toThrow(WorkflowCopyRefused);
    }
    expect(host.uploads).toEqual([]);
  });
});
