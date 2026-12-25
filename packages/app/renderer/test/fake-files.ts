/**
 * A fake `window.orrery.files` (#2538) and the artifacts it is asked about.
 *
 * It answers `open` by artifact id and hands out a new address every time, as the main process
 * does, so a test can ask the one question that matters about them: `out` is every address that
 * was given and not released.
 */
import {
  FILES_READ_METHOD,
  FILES_STAT_METHOD,
  type ArtifactsGetParams,
  type ArtifactsGetResult,
  type ArtifactsListParams,
  type ArtifactsListResult,
  type ArtifactView,
  type FileRef,
} from "@orrery/protocol";
import type { BridgeResult, ConnectionSnapshot } from "../../src/bridge.js";
import type {
  FileAction,
  FileActionResult,
  FileActionsBridge,
  FileHandle,
  FileProgress,
  FilesBridge,
  FileTarget,
  FileText,
  NewerFile,
} from "../../src/files-bridge.js";
import { AS_OF, HELLO } from "./fixtures.js";

type Ready = Extract<FileHandle, { state: "ready" }>;
/** What a file answers: a ready one without its address, which the fake makes up. */
export type FileAnswer = Omit<Ready, "url"> | Exclude<FileHandle, Ready> | "unreachable";

export interface FakeFiles {
  bridge: FilesBridge;
  /** What an artifact's file answers from now on. */
  answer: (artifactId: string, answer: FileAnswer) => void;
  /** Leave every `open` unanswered until the returned function is called. */
  hold: () => () => void;
  /** The artifact ids asked for, in order. */
  opened: string[];
  /** The addresses given out and not released yet. */
  out: Set<string>;
  /** Releases of an address that was not out: a second one, or one that was never given. */
  strayReleases: string[];
}

/** `address` turns an artifact id and a counter into what goes in a `src`. */
export function fakeFiles(address = (id: string, n: number): string => `orrery-file:${id}-${n}`): FakeFiles {
  const answers = new Map<string, FileAnswer>();
  const opened: string[] = [];
  const out = new Set<string>();
  const strayReleases: string[] = [];
  let gate: Promise<void> | undefined;

  const bridge: FilesBridge = {
    async open({ ref }): Promise<BridgeResult<FileHandle>> {
      const id = idOf(ref);
      const n = opened.push(id);
      await gate;
      const answer = answers.get(id) ?? "unreachable";
      if (answer === "unreachable")
        return { ok: false, error: { code: "DAEMON_UNREACHABLE", message: "nothing answered" } };
      if (answer.state !== "ready") return { ok: true, result: answer };
      const url = address(id, n);
      out.add(url);
      return { ok: true, result: { ...answer, url } };
    },
    release({ url }) {
      if (!out.delete(url)) strayReleases.push(url);
      return Promise.resolve({ ok: true, result: null });
    },
  };

  return {
    bridge,
    answer: (id, answer) => void answers.set(id, answer),
    hold: () => {
      let release = (): void => {};
      gate = new Promise<void>((resolve) => (release = resolve));
      return () => {
        gate = undefined;
        release();
      };
    },
    opened,
    out,
    strayReleases,
  };
}

/** An artifact by its id, and a file of a workspace by its path. */
const idOf = (ref: FileRef): string =>
  ref.kind === "artifact" ? ref.artifactId : ref.kind === "workspace" ? ref.path : "";

type Newer = Extract<NewerFile, { state: "newer" }>;
/** What is found when a file is asked about again: a newer one without its address, or an error by its code. */
export type NewerAnswer = (Omit<Newer, "file"> & { file: Omit<Ready, "url"> }) | Exclude<NewerFile, Newer> | string;

export interface FakeNewer {
  /** Answers to the next questions, in order. With none left, a file is still what it was. */
  next: NewerAnswer[];
  /** The address each question was about, in order. */
  asked: string[];
  /** By content hash. One without a text here cannot be read. */
  texts: Map<string, FileText>;
  /** Leave every question unanswered until the returned function is called. */
  hold: () => () => void;
}

/** Adds `newer` and `text` (#2545) to a fake bridge, whose `out` then has these addresses too. */
export function fakeNewer(files: FakeFiles): FakeNewer {
  const hashes = new Map<string, string>();
  let gate: Promise<void> | undefined;
  let given = 0;
  const fake: FakeNewer = {
    next: [],
    asked: [],
    texts: new Map(),
    hold: () => {
      let release = (): void => {};
      gate = new Promise<void>((resolve) => (release = resolve));
      return () => {
        gate = undefined;
        release();
      };
    },
  };
  const open = files.bridge.open.bind(files.bridge);
  files.bridge.open = async (params) => {
    const answer = await open(params);
    if (answer.ok && answer.result.state === "ready") hashes.set(answer.result.url, answer.result.contentHash);
    return answer;
  };
  files.bridge.newer = async ({ url }) => {
    fake.asked.push(url);
    await gate;
    if (!files.out.has(url)) return { ok: false, error: { code: "AGENT_TRANSPORT", message: "no such address" } };
    const answer = fake.next.shift() ?? { state: "same" };
    if (typeof answer === "string") return { ok: false, error: { code: answer, message: answer } };
    if (answer.state !== "newer") return { ok: true, result: answer };
    const file = { ...answer.file, url: `orrery-file:newer-${++given}` };
    files.out.add(file.url);
    hashes.set(file.url, file.contentHash);
    return { ok: true, result: { ...answer, file } };
  };
  files.bridge.text = ({ url }) => {
    const text = files.out.has(url) ? fake.texts.get(hashes.get(url) ?? "") : undefined;
    return Promise.resolve(
      text ? { ok: true, result: text } : { ok: false, error: { code: "AGENT_TRANSPORT", message: "no text" } },
    );
  };
  return fake;
}

export interface FakeActions {
  bridge: FileActionsBridge;
  /** What an action answers from now on. By default it was cancelled. */
  answer: (action: FileAction, result: FileActionResult | "unreachable") => void;
  /** Leave every action unanswered until the returned function is called. */
  hold: () => () => void;
  ran: { action: FileAction; file: FileTarget }[];
  /** The ids given to `cancel`, `show` and `drag`. */
  cancelled: string[];
  shown: string[];
  dragged: string[];
  /** Whether a saved file is still where it was. */
  there: boolean;
  /** What the main process says is under way. */
  tell: (running: readonly FileProgress[]) => void;
}

/** A fake `window.orrery.files.actions` (#2542). */
export function fakeActions(): FakeActions {
  const answers = new Map<FileAction, FileActionResult | "unreachable">();
  const listeners = new Set<(running: readonly FileProgress[]) => void>();
  let gate: Promise<void> | undefined;
  const fake: FakeActions = {
    bridge: {
      async run(params) {
        fake.ran.push(params);
        await gate;
        const result = answers.get(params.action) ?? { state: "cancelled" };
        if (result === "unreachable") return { ok: false, error: { code: "AGENT_TRANSPORT", message: "no answer" } };
        return { ok: true, result };
      },
      cancel: ({ id }) => {
        fake.cancelled.push(id);
        return Promise.resolve({ ok: true, result: null });
      },
      show: ({ saved }) => {
        fake.shown.push(saved);
        return Promise.resolve({ ok: true, result: fake.there });
      },
      drag: ({ drag }) => void fake.dragged.push(drag),
      onProgress: (listener) => {
        listeners.add(listener);
        return () => void listeners.delete(listener);
      },
    },
    answer: (action, result) => void answers.set(action, result),
    hold: () => {
      let release = (): void => {};
      gate = new Promise<void>((resolve) => (release = resolve));
      return () => {
        gate = undefined;
        release();
      };
    },
    ran: [],
    cancelled: [],
    shown: [],
    dragged: [],
    there: true,
    tell: (running) => listeners.forEach((listener) => listener(running)),
  };
  return fake;
}

/** A ready answer. The hash is made up from the name and is never checked here. */
export function ready(name: string, mediaType: string, size = 4096): Omit<Ready, "url"> {
  return { state: "ready", name, mediaType, size, contentHash: `hash-of-${name}` };
}

/** A live daemon that lists the two reads. */
export const SERVES_FILES: ConnectionSnapshot = {
  state: "live",
  since: AS_OF,
  capabilities: HELLO.capabilities,
  methods: [...(HELLO.methods ?? []), FILES_STAT_METHOD, FILES_READ_METHOD],
};

/** An artifact of `run-art` whose body is a file. */
export function fileArtifact(name: string, version: number, mediaType: string, size = 4096): ArtifactView {
  return { id: `${name}-v${version}`, kind: "generic", name, version, mediaType, size, createdAt: AS_OF };
}

/** The two artifact reads over a list. One without a text answers the reason, as a real one does. */
export function artifactReads(artifacts: readonly ArtifactView[], texts: Readonly<Record<string, string>> = {}) {
  return {
    "artifacts.list": ({ name }: Pick<ArtifactsListParams, "name">): BridgeResult<ArtifactsListResult> => {
      const matches = artifacts.filter((a) => a.name === name);
      return { ok: true, result: { artifacts: matches, total: matches.length, asOf: AS_OF } };
    },
    "artifacts.get": ({
      name,
      version,
    }: Pick<ArtifactsGetParams, "name" | "version">): BridgeResult<ArtifactsGetResult> => {
      const artifact = artifacts.find((a) => a.name === name && a.version === version);
      if (artifact === undefined)
        return { ok: false, error: { code: "ARTIFACT_NOT_FOUND", message: "no such artifact" } };
      const text = texts[artifact.id];
      const omitted = {
        reason: "binary" as const,
        detail: `${artifact.mediaType} is not text; ${artifact.size} bytes on disk`,
      };
      return { ok: true, result: { artifact, ...(text === undefined ? { omitted } : { text }), asOf: AS_OF } };
    },
  };
}
