/**
 * `orrery://file/…`: a link to one file of a run (#2541), made by **Copy link** and followed like
 * any other `orrery://` URL. `App` asks this before the route table, because a file is shown in the
 * docked panel beside whichever surface is on screen.
 *
 *     orrery://file/artifact/<artifact id>
 *     orrery://file/media/<run id>/<media id>
 *     orrery://file/workspace/<run id>/<path, as one part>[?step=<step run id>][&line=<n>]
 *
 * Any of them may end with `connection=<id>`, the app's own id for the saved connection the file
 * was seen on. It is only a name in this app: a link carries no credential, no host and no address,
 * and it does not connect to anything. One made on a connection that is not a saved profile names
 * none, and is followed where the app is (`follow-file-link.ts`).
 *
 * A link can come from anywhere, so it says no more than which file is meant. Its path has to pass
 * what a path in an agent's output passes, and the daemon decides the rest.
 */
import { FileRefSchema, type FileRef } from "@orrery/protocol";
import { ORRERY_SCHEME } from "../route-table.js";
import type { OpenFileTarget } from "./open-file.js";
import { mayNameFile } from "./path-tokens.js";

export interface FileLink {
  target: Pick<OpenFileTarget, "ref" | "line">;
  /** The saved connection the file is on. */
  connection?: string;
}

/** As `ConnectionProfileSchema` has them. */
const CONNECTION = /^[a-z0-9][a-z0-9-]{0,62}$/;
const LINE = /^[1-9]\d{0,6}$/;
const MAX_LINK = 16_384;

export function fileUrl({ target: { ref, line }, connection }: FileLink): string {
  const parts =
    ref.kind === "artifact"
      ? [ref.artifactId]
      : ref.kind === "media"
        ? [ref.runId, ref.mediaId]
        : [ref.runId, ref.path];
  const query = new URLSearchParams();
  if (ref.kind === "workspace" && ref.stepRunId !== undefined) query.set("step", ref.stepRunId);
  if (line !== undefined) query.set("line", String(line));
  if (connection !== undefined) query.set("connection", connection);
  const asked = query.toString();
  return `orrery://file/${[ref.kind, ...parts].map(encodeURIComponent).join("/")}${asked === "" ? "" : `?${asked}`}`;
}

/** `undefined`: not a link to a file. `"malformed"`: it is one, and this app cannot read it. */
export function resolveFileLink(url: string): FileLink | "malformed" | undefined {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return undefined;
  }
  if (parsed.protocol !== ORRERY_SCHEME || parsed.host !== "file") return undefined;
  if (url.length > MAX_LINK || parsed.hash !== "" || parsed.username !== "" || parsed.password !== "")
    return "malformed";

  const ref = refOf(parsed);
  const line = parsed.searchParams.get("line");
  const connection = parsed.searchParams.get("connection");
  if (ref === undefined) return "malformed";
  if (line !== null && !LINE.test(line)) return "malformed";
  if (connection !== null && !CONNECTION.test(connection)) return "malformed";
  return {
    target: line === null ? { ref } : { ref, line: Number(line) },
    ...(connection === null ? {} : { connection }),
  };
}

function refOf(parsed: URL): FileRef | undefined {
  let parts: string[];
  try {
    parts = parsed.pathname.split("/").slice(1).map(decodeURIComponent);
  } catch {
    return undefined;
  }
  const [kind, first, second, ...rest] = parts;
  const step = parsed.searchParams.get("step");
  const named =
    kind === "artifact" && second === undefined
      ? { kind, artifactId: first }
      : kind === "media" && rest.length === 0
        ? { kind, runId: first, mediaId: second }
        : kind === "workspace" && rest.length === 0 && second !== undefined && mayNameFile(second)
          ? { kind, runId: first, ...(step === null ? {} : { stepRunId: step }), path: second }
          : undefined;
  const ref = FileRefSchema.safeParse(named);
  return ref.success ? ref.data : undefined;
}

/** What a link names, for a sentence about it. */
export const fileLinkName = ({ target: { ref } }: FileLink): string =>
  ref.kind === "workspace" ? ref.path : ref.kind === "media" ? ref.mediaId : ref.artifactId;

/** The app's own id of the connection on screen, if it is a saved profile's. */
export const connectionOnScreen = (): string | undefined => window.orrery.daemonConnection?.read().profile?.id;
