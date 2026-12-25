/**
 * A real daemon whose store holds the files of a finished run (#2533): the built CLI serves it, and
 * a scripted agent handed the files in as its deliverables, so every byte went the way an agent's
 * does. What a file is comes from its workflow's `mediaType`, or from its name.
 */
import { execFile } from "node:child_process";
import { mkdir, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { ArtifactsListResultSchema, RunsStartResultSchema, type ArtifactView } from "@orrery/protocol";
import { startAdmissionDaemon, type AdmissionDaemon } from "./admission-daemon.js";

const root = resolve(fileURLToPath(new URL("../../../../", import.meta.url)));
export const FILES_WORKFLOW = "remote-files-smoke";
const FLAGS = { ORRERY_INCUBATING: "remote-files" };

export interface MadeFile {
  /** The artifact's name, and the name of the file the agent writes. */
  name: string;
  /** What the workflow claims it is. */
  mediaType?: string;
  bytes: Buffer;
  /** What else the agent does as it writes it (`PlaybookEntrySchema`): says something, returns a picture, asks. */
  playbook?: (dir: string) => Record<string, unknown>;
}

export interface FilesDaemon extends AdmissionDaemon {
  /** Runs the workflow to its end. Answers the run and its artifacts by name. */
  make(files: readonly MadeFile[]): Promise<{ runId: string; artifacts: Map<string, ArtifactView> }>;
  /** A credential of its own for the app, written to `tokenFile`, that `revoke` ends while the daemon runs. */
  credential(tokenFile: string): Promise<{ revoke(): Promise<void> }>;
}

/** `names` are all the files the workflow's one step hands in; `make` gives each its bytes. */
export async function startFilesDaemon(
  declared: readonly Omit<MadeFile, "bytes">[],
  /** What becomes of a permission the agent asks for. */
  permission: "allow" | "ask" = "allow",
): Promise<FilesDaemon> {
  const kind = (index: number) => `made-${index}`;
  const daemon = await startAdmissionDaemon(() => {}, {
    env: FLAGS,
    workflow: {
      id: FILES_WORKFLOW,
      name: "Files of a run",
      version: "1",
      start: "start",
      nodes: {
        start: { type: "start" },
        make: {
          type: "agent",
          agent: "maker",
          prompt: "Hand in the files.",
          produces: declared.map(({ name, mediaType }, index) => ({
            kind: kind(index),
            name,
            path: `out/${name}`,
            ...(mediaType ? { mediaType } : {}),
          })),
        },
        done: { type: "end", outcome: "success" },
      },
      edges: [
        { from: "start", to: "make" },
        { from: "make", to: "done" },
      ],
    },
    agents: (dir) => [
      {
        id: "maker",
        command: process.execPath,
        args: [join(root, "packages/testing/dist/scripted-agent/main.js")],
        env: {
          ORRERY_PLAYBOOK_JSON: JSON.stringify({
            kinds: Object.fromEntries(
              declared.map(({ playbook }, index) => [
                kind(index),
                [{ file: join(dir, "made", kind(index)), ...playbook?.(dir) }],
              ]),
            ),
          }),
          ORRERY_CONFIG_OPTIONS_JSON: "[]",
        },
        hostId: "local",
        roles: [],
        permissions: { default: permission, rules: [] },
        turnTimeoutMs: 60_000,
        cancelGraceMs: 500,
      },
    ],
  });
  const auth = async (...args: string[]) => {
    const cli = [join(root, "packages/cli/dist/main.js"), "--config", join(daemon.dir, "orrery.config.json"), "auth"];
    // A credential is only given what the flags of the moment know: `files.read` is one of them.
    const env = { ...process.env, ...FLAGS };
    return (await promisify(execFile)(process.execPath, [...cli, ...args, "--json"], { cwd: daemon.dir, env })).stdout;
  };
  return {
    ...daemon,
    credential: async (tokenFile) => {
      const issued = JSON.parse(await auth("issue", "smoke", "--runs-scope", "all")) as {
        token: string;
        credential: { id: string };
      };
      await writeFile(tokenFile, `${issued.token}\n`, { mode: 0o600 });
      return { revoke: async () => void (await auth("revoke", issued.credential.id)) };
    },
    make: async (files) => {
      await mkdir(join(daemon.dir, "made"), { recursive: true });
      for (const [index, { name }] of declared.entries())
        await writeFile(join(daemon.dir, "made", kind(index)), files.find((file) => file.name === name)!.bytes);
      const { runId } = RunsStartResultSchema.pick({ runId: true }).parse(
        await daemon.rpc("runs.start", { workflowId: FILES_WORKFLOW, vars: {} }),
      );
      const { artifacts } = ArtifactsListResultSchema.parse(await daemon.rpc("artifacts.list", { runId }));
      return { runId, artifacts: new Map(artifacts.map((artifact) => [artifact.name, artifact])) };
    },
  };
}
