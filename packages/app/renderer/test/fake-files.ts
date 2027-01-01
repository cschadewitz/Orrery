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
import type { FileHandle, FilesBridge } from "../../src/files-bridge.js";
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

/** What a file is known by here: an artifact's id, a media id or a path in a workspace. */
const idOf = (ref: FileRef): string => {
  if (ref.kind === "artifact") return ref.artifactId;
  return ref.kind === "media" ? ref.mediaId : ref.path;
};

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
