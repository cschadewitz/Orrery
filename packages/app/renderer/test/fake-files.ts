/**
 * A fake `window.orrery.files` (#2538) and the artifacts it is asked about.
 *
 * It answers `open` by the file's own id (`idOf`) and hands out a new address every time, as the main process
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
  type FilesListParams,
  type FilesListResult,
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
  SaveAllResult,
  FileText,
  NewerFile,
} from "../../src/files-bridge.js";
import { AS_OF, HELLO } from "./fixtures.js";

type Ready = Extract<FileHandle, { state: "ready" }>;
/** What a file answers: a ready one without its address, which the fake makes up. */
export type FileAnswer =
  Omit<Ready, "url"> | Exclude<FileHandle, Ready> | "unreachable" | "FILE_NOT_FOUND" | "AUTH_FORBIDDEN";

export interface FakeFiles {
  bridge: FilesBridge;
  /** What a file answers from now on, by artifact id, media id or path. A code is a refusal. */
  answer: (id: string, answer: FileAnswer) => void;
  /** What `text` answers for a file, by the same id. Absent: it cannot be read. */
  texts: Map<string, string>;
  /** Whether the credential may read workspaces, and how often that was asked. */
  workspaces: { allowed: boolean | "unreachable"; asked: number };
  /** Leave every `open` unanswered until the returned function is called. */
  hold: () => () => void;
  /** What `list` answers from now on (#2544). By default there are no files. */
  lists: (answer: (params: FilesListParams) => FilesListResult | "unreachable") => void;
  /** Leave every `list` unanswered until the returned function is called. */
  holdLists: () => () => void;
  /** What was listed, in order. */
  listed: FilesListParams[];
  /** The ids asked for, in order: an artifact's, or the path of a workspace file. */
  opened: string[];
  /** The refs asked for, in order. */
  refs: FileRef[];
  /** The addresses given out and not released yet. */
  out: Set<string>;
  /** Releases of an address that was not out: a second one, or one that was never given. */
  strayReleases: string[];
}

/** What a file is known by here: an artifact's id, a media id or a path in a workspace. */
const idOf = (ref: FileRef): string => {
  if (ref.kind === "artifact") return ref.artifactId;
  return ref.kind === "media" ? ref.mediaId : ref.path;
};

/** `address` turns an artifact id and a counter into what goes in a `src`. */
export function fakeFiles(address = (id: string, n: number): string => `orrery-file:${id}-${n}`): FakeFiles {
  const answers = new Map<string, FileAnswer>();
  const opened: string[] = [];
  const refs: FileRef[] = [];
  const out = new Set<string>();
  const strayReleases: string[] = [];
  const texts = new Map<string, string>();
  const workspaces: FakeFiles["workspaces"] = { allowed: true, asked: 0 };
  const given = new Map<string, string>();
  let gate: Promise<void> | undefined;
  const listed: FilesListParams[] = [];
  let lists: (params: FilesListParams) => FilesListResult | "unreachable" = () => ({ entries: [] });
  let listGate: Promise<void> | undefined;

  const bridge: FilesBridge = {
    async list(params): Promise<BridgeResult<FilesListResult>> {
      listed.push(params);
      await listGate;
      const answer = lists(params);
      return answer === "unreachable"
        ? { ok: false, error: { code: "DAEMON_UNREACHABLE", message: "nothing answered" } }
        : { ok: true, result: answer };
    },
    async open({ ref }): Promise<BridgeResult<FileHandle>> {
      const id = idOf(ref);
      const n = opened.push(id);
      refs.push(ref);
      await gate;
      const answer = answers.get(id) ?? "unreachable";
      if (answer === "unreachable")
        return { ok: false, error: { code: "DAEMON_UNREACHABLE", message: "nothing answered" } };
      if (typeof answer === "string") return { ok: false, error: { code: answer, message: "refused" } };
      if (answer.state !== "ready") return { ok: true, result: answer };
      const url = address(id, n);
      out.add(url);
      given.set(url, id);
      return { ok: true, result: { ...answer, url } };
    },
    release({ url }) {
      if (!out.delete(url)) strayReleases.push(url);
      return Promise.resolve({ ok: true, result: null });
    },
    text({ url }) {
      const text = out.has(url) ? texts.get(given.get(url)!) : undefined;
      return Promise.resolve(
        text === undefined
          ? { ok: false, error: { code: "AGENT_TRANSPORT", message: "no text" } }
          : { ok: true, result: { text, before: 0 } },
      );
    },
    workspaces() {
      workspaces.asked += 1;
      return Promise.resolve(
        workspaces.allowed === "unreachable"
          ? { ok: false, error: { code: "DAEMON_UNREACHABLE", message: "nothing answered" } }
          : { ok: true, result: workspaces.allowed },
      );
    },
  };

  return {
    bridge,
    answer: (id, answer) => void answers.set(id, answer),
    texts,
    workspaces,
    hold: () => {
      let release = (): void => {};
      gate = new Promise<void>((resolve) => (release = resolve));
      return () => {
        gate = undefined;
        release();
      };
    },
    lists: (answer) => void (lists = answer),
    holdLists: () => {
      let release = (): void => {};
      listGate = new Promise<void>((resolve) => (release = resolve));
      return () => {
        listGate = undefined;
        release();
      };
    },
    listed,
    opened,
    refs,
    out,
    strayReleases,
  };
}

/** What a file is known by here: an artifact's id, a media id, or a path in a workspace. */
const idOf = (ref: FileRef): string =>
  ref.kind === "artifact" ? ref.artifactId : ref.kind === "media" ? ref.mediaId : ref.path;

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
  /** What saving every file answers from now on (#2544). By default it was cancelled. */
  answerAll: (result: SaveAllResult | "unreachable") => void;
  /** Leave every action unanswered until the returned function is called. */
  hold: () => () => void;
  ran: { action: FileAction; file: FileTarget }[];
  savedAll: { runId: string; stepRunId?: string }[];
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
  let all: SaveAllResult | "unreachable" = { state: "cancelled" };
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
      async saveAll(params) {
        fake.savedAll.push(params);
        await gate;
        return all === "unreachable"
          ? { ok: false, error: { code: "AGENT_TRANSPORT", message: "no answer" } }
          : { ok: true, result: all };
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
    answerAll: (result) => void (all = result),
    hold: () => {
      let release = (): void => {};
      gate = new Promise<void>((resolve) => (release = resolve));
      return () => {
        gate = undefined;
        release();
      };
    },
    ran: [],
    savedAll: [],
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
