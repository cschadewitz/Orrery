/**
 * #1947: a workflow that declares hooks is never offered to a managed server nor copied there.
 * Hook definitions stay on the daemon whose owner wrote and trusted them; a server runs its own.
 * Checked with the hooks flag on (the file parses) and off (it is refused for declaring them).
 *
 * The check fails closed: only bytes shown to be a valid workflow with no hooks anywhere are
 * offered or sent. Text that does not parse, is not a workflow, hides hooks in a node the schema
 * rejects or would drop, or whose validator throws, is refused with a fixed code before the
 * transport is called at all.
 */
import { assertRemoteCommand } from "../src/remote-access.js";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { CourierTransport } from "../src/server-courier.js";
import {
  classifyWorkflowForCopy,
  copiedWorkflowPath,
  copyWorkflowFiles,
  workflowCatalog,
  WORKFLOW_NOT_HOOK_FREE,
  WorkflowCopyRefused,
} from "../src/server-workflows.js";

/** When set, the workflow validator throws something that is not an OrreryError. */
const validator = vi.hoisted(() => ({ throws: false }));
vi.mock("@orrery/core", async (importOriginal) => {
  const core = await importOriginal<typeof import("@orrery/core")>();
  return {
    ...core,
    parseWorkflow: (...args: Parameters<typeof core.parseWorkflow>) => {
      if (validator.throws) throw new TypeError("validator broke");
      return core.parseWorkflow(...args);
    },
  };
});

const dirs: string[] = [];
afterEach(() => {
  vi.unstubAllEnvs();
  validator.throws = false;
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});
const tmp = () => {
  const dir = mkdtempSync(join(tmpdir(), "orrery-workflows-hooks-"));
  dirs.push(dir);
  return dir;
};
const sha = (text: string | Buffer) => createHash("sha256").update(text).digest("hex");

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

/** Hooks only in a node the schema rejects: a validator's issues need not name them. */
const MALFORMED_NODE_HOOK = `id: sneaky
name: Sneaky
start: s
nodes:
  s: { type: start }
  x:
    type: not-a-node-type
    hooks:
      - { id: h, event: step.finished, command: { program: /opt/hooks/notify.sh } }
  e: { type: end }
edges: [{ from: s, to: e }]
`;
/** Hooks under a key the schema drops from a node: the parsed workflow would show none. */
const DROPPED_HOOK = `id: dropped
name: Dropped
start: s
nodes:
  s:
    type: start
    extra:
      hooks:
        - { id: h, event: step.finished, command: { program: /opt/hooks/notify.sh } }
  e: { type: end }
edges: [{ from: s, to: e }]
`;
/** Each way a workflow's bytes can fail to be shown valid and hook-free, by id. */
const UNCLASSIFIABLE: readonly (readonly [string, string | Buffer])[] = [
  ["invalid-yaml", "id: invalid-yaml\nnodes: [\n  - {"],
  ["not-workflow", "id: not-workflow\nname: Not a workflow\nsteps: [one, two]\n"],
  ["sneaky", MALFORMED_NODE_HOOK],
  ["dropped", DROPPED_HOOK],
  ["not-utf8", Buffer.concat([Buffer.from(PLAIN.replace("id: plain", "id: not-utf8")), Buffer.from([0xff, 0xfe])])],
];

/** A transport that records every call and must never be reached. */
function spyTransport() {
  const transport = {
    exec: vi.fn<CourierTransport["exec"]>(() => Promise.resolve({ code: 0, stdout: "" })),
    upload: vi.fn<CourierTransport["upload"]>(() => Promise.resolve()),
  };
  return transport;
}

async function refusal(promise: Promise<unknown>): Promise<WorkflowCopyRefused> {
  const error = await promise.then(
    () => undefined,
    (thrown: unknown) => thrown,
  );
  expect(error).toBeInstanceOf(WorkflowCopyRefused);
  return error as WorkflowCopyRefused;
}

function server() {
  const home = tmp();
  mkdirSync(join(home, ".local/share/orrery-server"), { recursive: true });
  const uploads: string[] = [];
  const transport: CourierTransport = {
    exec: (command) => {
      // As the tunnel does: a word it refuses never reaches a server.
      assertRemoteCommand(command);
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
  it("tells a hook-free workflow from one that declares hooks", () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", flag);
    expect(classifyWorkflowForCopy(Buffer.from(PLAIN)).kind).toBe("hook-free");
    for (const text of [WORKFLOW_HOOK, NODE_HOOK])
      expect(classifyWorkflowForCopy(Buffer.from(text))).toEqual({ kind: "refused", code: WORKFLOW_NOT_HOOK_FREE });
  });

  it("refuses whatever it cannot show to be a valid, hook-free workflow", () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", flag);
    for (const [, text] of UNCLASSIFIABLE)
      expect(classifyWorkflowForCopy(Buffer.from(text))).toEqual({ kind: "refused", code: WORKFLOW_NOT_HOOK_FREE });
    validator.throws = true;
    expect(classifyWorkflowForCopy(Buffer.from(PLAIN))).toEqual({ kind: "refused", code: WORKFLOW_NOT_HOOK_FREE });
  });

  it("offers only workflows without hooks", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", flag);
    const dir = tmp();
    mkdirSync(join(dir, "workflows"));
    writeFileSync(join(dir, "workflows/plain.yaml"), PLAIN);
    writeFileSync(join(dir, "workflows/hooked.yaml"), WORKFLOW_HOOK);
    writeFileSync(join(dir, "workflows/node-hooked.yaml"), NODE_HOOK);
    for (const [id, text] of UNCLASSIFIABLE) writeFileSync(join(dir, `workflows/${id}.yaml`), text);
    const catalog = await workflowCatalog(join(dir, "orrery.config.yaml"), { templates: [] });
    expect(catalog.workflows.map((w) => w.id)).toEqual(["plain"]);
  });

  it("refuses to copy one that declares hooks, before anything is sent", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", flag);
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

  it("never reaches the transport with a workflow it cannot classify", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", flag);
    const dir = tmp();
    const root = "/srv/orrery-server";
    const cases: [string, string | Buffer, boolean][] = [
      ...UNCLASSIFIABLE.map(([id, text]): [string, string | Buffer, boolean] => [id, text, false]),
      ["plain", PLAIN, true],
    ];
    for (const [id, text, throws] of cases) {
      const transport = spyTransport();
      const file = join(dir, `${id}.yaml`);
      writeFileSync(file, text);
      validator.throws = throws;
      const error = await refusal(
        copyWorkflowFiles(transport, [{ file, sha256: sha(text), dest: copiedWorkflowPath(root, id, sha(text)) }]),
      );
      validator.throws = false;
      expect(error.code, id).toBe(WORKFLOW_NOT_HOOK_FREE);
      expect(transport.exec, id).not.toHaveBeenCalled();
      expect(transport.upload, id).not.toHaveBeenCalled();
    }
  });

  it("sends nothing when one workflow of several cannot be classified", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", flag);
    const dir = tmp();
    const root = "/srv/orrery-server";
    const transport = spyTransport();
    const files = [
      ["plain", PLAIN],
      ["sneaky", MALFORMED_NODE_HOOK],
    ].map(([id, text]) => {
      const file = join(dir, `${id}.yaml`);
      writeFileSync(file, text!);
      return { file, sha256: sha(text!), dest: copiedWorkflowPath(root, id!, sha(text!)) };
    });
    expect((await refusal(copyWorkflowFiles(transport, files))).code).toBe(WORKFLOW_NOT_HOOK_FREE);
    expect(transport.exec).not.toHaveBeenCalled();
    expect(transport.upload).not.toHaveBeenCalled();
  });

  it("refuses a workflow sent anywhere but as a copied workflow, before the transport", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", flag);
    const dir = tmp();
    const transport = spyTransport();
    const file = join(dir, "hooked.yaml");
    writeFileSync(file, WORKFLOW_HOOK);
    const digest = sha(WORKFLOW_HOOK);
    for (const dest of [
      `/srv/orrery-server/copied/templates/hooked.${digest.slice(0, 16)}.yaml`,
      `/srv/orrery-server/elsewhere/hooked.${digest.slice(0, 16)}.yaml`,
    ])
      await refusal(copyWorkflowFiles(transport, [{ file, sha256: digest, dest }]));
    expect(transport.exec).not.toHaveBeenCalled();
    expect(transport.upload).not.toHaveBeenCalled();
  });

  it("sends a valid, hook-free workflow byte for byte", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", flag);
    const dir = tmp();
    const host = server();
    const file = join(dir, "plain.yaml");
    writeFileSync(file, PLAIN);
    const dest = copiedWorkflowPath(host.root, "plain", sha(PLAIN));
    const result = await copyWorkflowFiles(host.transport, [{ file, sha256: sha(PLAIN), dest }]);
    expect(result).toEqual({ installed: [dest], notInstalled: [] });
    expect(host.uploads.length).toBeGreaterThan(0);
    expect(readFileSync(dest).equals(Buffer.from(PLAIN))).toBe(true);
  });
});
