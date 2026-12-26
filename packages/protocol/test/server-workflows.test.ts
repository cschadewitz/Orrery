/**
 * Copying workflows to a managed server (#1235). The workspace is a temporary directory here; the
 * "server" is a temporary home where every remote command runs as its words, as ssh would run them.
 */
import { assertRemoteCommand } from "../src/remote-access.js";
import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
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
  const dir = mkdtempSync(join(tmpdir(), "orrery-workflows-test-"));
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
  return { dir, config: join(dir, "orrery.config.yaml") };
}

function server(
  options: {
    setUp?: boolean;
    fail?: (command: readonly string[]) => boolean;
    /** Runs in place of the command when it answers: a server whose command does something else. */
    instead?: (command: readonly string[]) => { code: number; stdout: string } | undefined;
  } = {},
) {
  const home = tmp();
  if (options.setUp !== false) mkdirSync(join(home, ".local/share/orrery-server"), { recursive: true });
  const commands: string[][] = [];
  /** Every upload: the staged path it was given, and the bytes that crossed. */
  const uploads: { path: string; bytes: number }[] = [];
  const transport: CourierTransport = {
    exec: (command) => {
      // As the tunnel does: a word it refuses never reaches a server.
      assertRemoteCommand(command);
      commands.push([...command]);
      if (options.fail?.(command)) return Promise.resolve({ code: 1, stdout: "" });
      const replaced = options.instead?.(command);
      if (replaced) return Promise.resolve(replaced);
      const result = spawnSync(command[0]!, command.slice(1), { cwd: home, encoding: "utf8" });
      return Promise.resolve({ code: result.status ?? 255, stdout: result.stdout ?? "" });
    },
    upload: (path, remotePath) => {
      uploads.push({ path, bytes: statSync(path).size });
      copyFileSync(path, remotePath.startsWith("/") ? remotePath : join(home, remotePath));
      return Promise.resolve();
    },
  };
  return { home, transport, commands, uploads, root: join(home, ".local/share/orrery-server") };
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
    await expect(workflowCatalog(join(dir, "orrery.config.yaml"), { workflows: "x" })).rejects.toThrow(
      WorkflowCopyRefused,
    );
  });
});

describe("copyWorkflowFiles", () => {
  const review = (dir: string, root: string) => ({
    file: join(dir, "workflows/review.yaml"),
    sha256: sha(REVIEW),
    dest: copiedWorkflowPath(root, "review", sha(REVIEW)),
  });
  const decide = (dir: string, root: string) => {
    const text = readFileSync(join(dir, "templates/decide.md"), "utf8");
    return {
      file: join(dir, "templates/decide.md"),
      sha256: sha(text),
      dest: copiedTemplatePath(root, "review/decide", sha(text)),
    };
  };

  it("puts the files under copied/ by id and digest, and keeps one that is already there unchanged", async () => {
    const { dir } = workspace();
    const host = server();
    const root = await serverRoot(host.transport);
    expect(root).toBe(host.root);
    const files = [review(dir, root), decide(dir, root)];
    expect(files[0]!.dest).toBe(`${root}/copied/workflows/review.${sha(REVIEW).slice(0, 16)}.yaml`);
    expect(files[1]!.dest).toMatch(new RegExp(`^${root}/copied/templates/review_decide\\.[0-9a-f]{16}\\.md$`));
    await expect(copyWorkflowFiles(host.transport, files)).resolves.toEqual({
      installed: files.map((f) => f.dest),
      notInstalled: [],
    });
    expect(readFileSync(files[0]!.dest, "utf8")).toBe(REVIEW);
    // What crossed was a private staged copy, never the source path, and it is gone afterwards.
    expect(host.uploads.map((upload) => upload.path)).not.toContain(files[0]!.file);
    for (const upload of host.uploads) expect(existsSync(upload.path)).toBe(false);
    host.commands.length = 0;
    host.uploads.length = 0;
    await expect(copyWorkflowFiles(host.transport, files)).resolves.toEqual({
      installed: files.map((f) => f.dest),
      notInstalled: [],
    });
    // Nothing sent again: both were there with the same bytes.
    expect(host.uploads).toEqual([]);
  });

  it("sends exactly the bytes it checked, from a private stage", async () => {
    const { dir } = workspace();
    const host = server();
    let staged: { mode: number; dirMode: number; text: string } | undefined;
    const upload = host.transport.upload.bind(host.transport);
    host.transport.upload = async (path, remotePath, timeout) => {
      staged = {
        mode: statSync(path).mode & 0o777,
        dirMode: statSync(dirname(path)).mode & 0o777,
        text: readFileSync(path, "utf8"),
      };
      // The source changing now does not change what is sent: the stage is its own bytes.
      writeFileSync(join(dir, "workflows/review.yaml"), "changed after the check\n");
      return upload(path, remotePath, timeout);
    };
    const file = review(dir, host.root);
    await expect(copyWorkflowFiles(host.transport, [file])).resolves.toEqual({
      installed: [file.dest],
      notInstalled: [],
    });
    expect(staged).toEqual({ mode: 0o600, dirMode: 0o700, text: REVIEW });
    expect(readFileSync(file.dest, "utf8")).toBe(REVIEW);
  });

  it("sends zero bytes, and runs nothing on the server, when any source changed here", async () => {
    const { dir } = workspace();
    const host = server();
    const files = [decide(dir, host.root), review(dir, host.root)];
    // The second file changed since it was listed: the first, unchanged, is not sent either.
    writeFileSync(join(dir, "workflows/review.yaml"), `${REVIEW}# changed\n`);
    await expect(copyWorkflowFiles(host.transport, files)).rejects.toThrow(/changed on this computer/);
    expect(host.uploads.reduce((sum, upload) => sum + upload.bytes, 0)).toBe(0);
    expect(host.commands).toEqual([]);
    // A source that is not a regular file is refused the same way.
    const linked = join(dir, "workflows/linked.yaml");
    symlinkSync(join(dir, "templates/decide.md"), linked);
    await expect(copyWorkflowFiles(host.transport, [{ ...decide(dir, host.root), file: linked }])).rejects.toThrow(
      /changed on this computer/,
    );
    expect(host.uploads).toEqual([]);
    expect(host.commands).toEqual([]);
  });

  it("never overwrites, or accepts, anything at the destination that is not exactly this regular file", async () => {
    const { dir } = workspace();
    const file = review(dir, server().root);
    const fixtures: [string, (dest: string, home: string) => void][] = [
      ["different bytes", (dest) => writeFileSync(dest, "someone else's\n")],
      [
        "a link to the same bytes",
        (dest, home) => {
          writeFileSync(join(home, "same.yaml"), REVIEW);
          symlinkSync(join(home, "same.yaml"), dest);
        },
      ],
      ["a dangling link", (dest, home) => symlinkSync(join(home, "nowhere.yaml"), dest)],
      ["a directory", (dest) => mkdirSync(dest)],
      ["a fifo", (dest) => execFileSync("mkfifo", [dest])],
    ];
    for (const [, place] of fixtures) {
      const host = server();
      const dest = copiedWorkflowPath(host.root, "review", sha(REVIEW));
      mkdirSync(join(host.root, "copied/workflows"), { recursive: true });
      place(dest, host.home);
      await expect(copyWorkflowFiles(host.transport, [{ ...file, dest }])).rejects.toThrow(
        /is not exactly this file. Nothing was overwritten/,
      );
      expect(host.uploads).toEqual([]);
      expect(existsSync(join(host.home, "nowhere.yaml"))).toBe(false);
    }
  });

  it("says which files were installed and which were not when a later one cannot be", async () => {
    const { dir } = workspace();
    let made = 0;
    const host = server({ fail: (command) => command[0] === "mktemp" && ++made === 2 });
    const files = [review(dir, host.root), decide(dir, host.root)];
    await expect(copyWorkflowFiles(host.transport, files)).resolves.toEqual({
      installed: [files[0]!.dest],
      notInstalled: [{ dest: files[1]!.dest, reason: "the server could not make a temporary file beside it" }],
    });
    expect(existsSync(files[1]!.dest)).toBe(false);
  });

  it("never publishes a file whose transfer failed or fell short: its name stays absent, the others are reported", async () => {
    const { dir } = workspace();
    const incomingNames = (root: string) =>
      readdirSync(join(root, "copied/templates")).filter((name) => name.startsWith(".incoming."));
    // The second file's copy into its incoming name fails outright, or "succeeds" but writes half.
    const outcomes: [string, (command: readonly string[]) => { code: number; stdout: string } | undefined][] = [
      [
        "the server could not copy it into place",
        (command) =>
          command[0] === "cp" && command[3]!.includes("copied/templates") ? { code: 1, stdout: "" } : undefined,
      ],
      [
        "it did not arrive intact on the server",
        (command) => {
          if (command[0] !== "cp" || !command[3]!.includes("copied/templates")) return undefined;
          writeFileSync(command[3]!, readFileSync(join(dir, "templates/decide.md")).subarray(0, 5));
          return { code: 0, stdout: "" };
        },
      ],
    ];
    for (const [reason, instead] of outcomes) {
      let broken = true;
      const host = server({ instead: (command) => (broken ? instead(command) : undefined) });
      const files = [review(dir, host.root), decide(dir, host.root)];
      await expect(copyWorkflowFiles(host.transport, files)).resolves.toEqual({
        installed: [files[0]!.dest],
        notInstalled: [{ dest: files[1]!.dest, reason }],
      });
      expect(readFileSync(files[0]!.dest, "utf8")).toBe(REVIEW);
      // Nothing at the final name, nothing left under an incoming name, and no move was tried for it.
      expect(existsSync(files[1]!.dest)).toBe(false);
      expect(incomingNames(host.root)).toEqual([]);
      expect(host.commands.filter((command) => command[0] === "mv" && command[4] === files[1]!.dest)).toEqual([]);
      // A retry is not refused by a half-published file: once the transfer works, both are installed.
      broken = false;
      await expect(copyWorkflowFiles(host.transport, files)).resolves.toEqual({
        installed: files.map((file) => file.dest),
        notInstalled: [],
      });
      expect(readFileSync(files[1]!.dest)).toEqual(readFileSync(join(dir, "templates/decide.md")));
    }
  });

  it("refuses before sending anything: a place outside copied/, a linked directory, a machine not set up", async () => {
    const { dir } = workspace();
    const host = server();
    const file = review(dir, host.root);
    await expect(
      copyWorkflowFiles(host.transport, [{ ...file, dest: `${host.root}/workflows/review.yaml` }]),
    ).rejects.toThrow(/not a place Orrery copies workflows to/);
    const elsewhere = tmp();
    mkdirSync(join(host.root, "copied"));
    symlinkSync(elsewhere, join(host.root, "copied/workflows"));
    await expect(copyWorkflowFiles(host.transport, [file])).rejects.toThrow(
      /not a directory of the Orrery server's own/,
    );
    expect(host.uploads).toEqual([]);
    await expect(serverRoot(server({ setUp: false }).transport)).rejects.toThrow(/not an Orrery server yet/);
  });
});
