/**
 * Copying workflows to a managed server (#1235). The workspace is a temporary directory here; the
 * "server" is a temporary home where every remote command runs as its words, as ssh would run them.
 */
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import type { CourierTransport } from "../src/server-courier.js";
import {
  copiedTemplatePath,
  copiedWorkflowPath,
  copyWorkflowFiles,
  serverRoot,
  workflowCatalog,
  WorkflowCopyRefused,
} from "../src/server-workflows.js";

const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});
const tmp = () => {
  const dir = mkdtempSync(join(tmpdir(), "orca-workflows-test-"));
  dirs.push(dir);
  return dir;
};
const sha = (text: string) => createHash("sha256").update(text).digest("hex");

const REVIEW = `id: review
name: Review
start: ask
nodes:
  ask:
    type: agent
    agent: { role: reviewer }
    template: review/ask
  check:
    type: decision
    source:
      kind: agent
      agent: { role: reviewer }
      template: review/decide
    options: [yes, no]
  child:
    type: subworkflow
    workflow: helper
  loop:
    type: loop
    mode: while
    condition: "true"
    body: { workflow: other }
  done:
    type: end
    outcome: success
vars:
  note: { type: agent, template: not-a-step }
edges:
  - { from: ask, to: done }
`;

function workspace() {
  const dir = tmp();
  mkdirSync(join(dir, "workflows"));
  mkdirSync(join(dir, "templates"));
  writeFileSync(join(dir, "workflows/review.yaml"), REVIEW);
  writeFileSync(join(dir, "workflows/broken.yaml"), "id: broken\nnodes: [");
  writeFileSync(join(dir, "templates/ask.md"), "---\nid: review/ask\n---\nAsk. {{> review/shared}}\n");
  writeFileSync(join(dir, "templates/decide.md"), "---\nid: review/decide\n---\nDecide.\n");
  writeFileSync(join(dir, "templates/shared.md"), "No id of its own.\n");
  return { dir, config: join(dir, "orca.config.yaml") };
}

function server(options: { setUp?: boolean } = {}) {
  const home = tmp();
  if (options.setUp !== false) mkdirSync(join(home, ".local/share/orca-server"), { recursive: true });
  const commands: string[][] = [];
  const transport: CourierTransport = {
    exec: (command) => {
      commands.push([...command]);
      const result = spawnSync(command[0]!, command.slice(1), { cwd: home, encoding: "utf8" });
      return Promise.resolve({ code: result.status ?? 255, stdout: result.stdout ?? "" });
    },
    upload: (path, remotePath) => {
      copyFileSync(path, remotePath.startsWith("/") ? remotePath : join(home, remotePath));
      return Promise.resolve();
    },
  };
  return { home, transport, commands, root: join(home, ".local/share/orca-server") };
}

describe("workflowCatalog", () => {
  it("reads what the workspace loads, with the templates and workflows each one uses", async () => {
    const { dir, config } = workspace();
    // The default patterns: `workflows/**/*.yaml` and `templates/**/*.md`. The broken file is left out.
    const catalog = await workflowCatalog(config, {});
    expect(catalog.workflows).toEqual([
      {
        id: "review",
        name: "Review",
        version: "1",
        file: join(dir, "workflows/review.yaml"),
        sha256: sha(REVIEW),
        // The step's template, then the partial it includes; the decision's. Not the var.
        templates: ["review/ask", "review/decide", "review/shared"],
        workflows: ["helper", "other"],
      },
    ]);
    // A template with no id: of its own is known here by its path, so `review/shared` is not found.
    expect(catalog.templates.map((t) => [t.id, t.idInFile])).toEqual([
      [join(dir, "templates/shared.md"), false],
      ["review/ask", true],
      ["review/decide", true],
    ]);
  });

  it("follows the config's own patterns", async () => {
    const { dir, config } = workspace();
    const catalog = await workflowCatalog(config, { workflows: ["nowhere/*.yaml"], templates: [] });
    expect(catalog).toEqual({ workflows: [], templates: [] });
    await expect(workflowCatalog(join(dir, "orca.config.yaml"), { workflows: "x" })).rejects.toThrow(
      WorkflowCopyRefused,
    );
  });
});

describe("copyWorkflowFiles", () => {
  it("puts the files under copied/ by id and digest, and keeps one that is already there unchanged", async () => {
    const { dir } = workspace();
    const host = server();
    const root = await serverRoot(host.transport);
    expect(root).toBe(host.root);
    const file = join(dir, "workflows/review.yaml");
    const template = join(dir, "templates/decide.md");
    const files = [
      { file, sha256: sha(REVIEW), dest: copiedWorkflowPath(root, "review", sha(REVIEW)) },
      {
        file: template,
        sha256: sha(readFileSync(template, "utf8")),
        dest: copiedTemplatePath(root, "review/decide", sha(readFileSync(template, "utf8"))),
      },
    ];
    expect(files[0]!.dest).toBe(`${root}/copied/workflows/review.${sha(REVIEW).slice(0, 16)}.yaml`);
    expect(files[1]!.dest).toMatch(new RegExp(`^${root}/copied/templates/review_decide\\.[0-9a-f]{16}\\.md$`));
    await expect(copyWorkflowFiles(host.transport, files)).resolves.toEqual(files.map((f) => f.dest));
    expect(readFileSync(files[0]!.dest, "utf8")).toBe(REVIEW);
    host.commands.length = 0;
    await expect(copyWorkflowFiles(host.transport, files)).resolves.toEqual(files.map((f) => f.dest));
    // Nothing sent again: both were there with the same bytes.
    expect(host.commands.some((command) => command[0] === "cp")).toBe(false);
  });

  it("never overwrites a different file at the same place", async () => {
    const { dir } = workspace();
    const host = server();
    const dest = copiedWorkflowPath(host.root, "review", sha(REVIEW));
    mkdirSync(join(host.root, "copied/workflows"), { recursive: true });
    writeFileSync(dest, "someone else's\n");
    await expect(
      copyWorkflowFiles(host.transport, [{ file: join(dir, "workflows/review.yaml"), sha256: sha(REVIEW), dest }]),
    ).rejects.toThrow(/holds something else. Nothing was overwritten/);
    expect(readFileSync(dest, "utf8")).toBe("someone else's\n");
  });

  it("refuses before sending anything: a file changed here, a place outside copied/, a linked directory", async () => {
    const { dir } = workspace();
    const file = join(dir, "workflows/review.yaml");
    const host = server();
    const dest = copiedWorkflowPath(host.root, "review", sha(REVIEW));
    writeFileSync(file, `${REVIEW}# changed\n`);
    await expect(copyWorkflowFiles(host.transport, [{ file, sha256: sha(REVIEW), dest }])).rejects.toThrow(
      /changed on this computer/,
    );
    writeFileSync(file, REVIEW);
    await expect(
      copyWorkflowFiles(host.transport, [{ file, sha256: sha(REVIEW), dest: `${host.root}/workflows/review.yaml` }]),
    ).rejects.toThrow(/not a place ORCA copies workflows to/);
    expect(host.commands.filter((command) => command[0] !== "realpath")).toEqual([]);

    const elsewhere = tmp();
    mkdirSync(join(host.root, "copied"));
    symlinkSync(elsewhere, join(host.root, "copied/workflows"));
    await expect(copyWorkflowFiles(host.transport, [{ file, sha256: sha(REVIEW), dest }])).rejects.toThrow(
      /not a directory of the ORCA server's own/,
    );
    expect(host.commands.some((command) => command[0] === "cp")).toBe(false);
  });

  it("refuses a machine that is not set up", async () => {
    await expect(serverRoot(server({ setUp: false }).transport)).rejects.toThrow(/not an ORCA server yet/);
  });
});
