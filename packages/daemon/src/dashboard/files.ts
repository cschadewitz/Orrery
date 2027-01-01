/**
 * The files of one run as the dashboard lists them (#2547, protocol 2.197): what `dashboard.files`
 * of `facade.ts` is made of, and the opaque token that stands for a file in the address its bytes
 * come from (`file-route.ts`).
 *
 * Like every other part of the facade, this decides nothing about who may see what. The run is
 * found by the caller's own `runs.get`, its deliverables by the caller's `artifacts.list`, and each
 * row is described by the caller's `files.stat`: the one read path of a file, with its redaction,
 * its omissions and its check of the media type. The media ids in a run's log are the one thing
 * read beside the guarded table, after `runs.get` answered this caller for that run.
 *
 * `files.stat` reads a file whole, because its size and type are those of the bytes as they are
 * sent. So a listing describes the newest files up to {@link DESCRIBED_MAX_BYTES} together, and
 * lists the rest as the store recorded them. A row like that may name a file whose address then
 * says that it is not sent, and it offers no text to show: nothing would tell the page when a value
 * in that text becomes protected.
 */
import { z } from "zod";
import { isOrreryError, sha256 } from "@orrery/core";
import {
  ARTIFACTS_LIST_METHOD,
  ArtifactFileRefSchema,
  DASHBOARD_FILE_NAME_LENGTH,
  DASHBOARD_FILE_TOKEN,
  FILE_MAX_BYTES,
  FILES_STAT_METHOD,
  FilesStatResultSchema,
  isTextMediaType,
  MediaFileRefSchema,
  OPAQUE_MEDIA_TYPE,
  PROJECTION_MAX_PAGE_SIZE,
  PROJECTION_SUMMARY_LENGTH,
  type DashboardFile,
  type DashboardFileList,
  type DashboardFilePreview,
  type FileView,
} from "@orrery/protocol";
import type { RowBudget } from "../read-projections.js";
import type { ListedRunMedia } from "../run-media.js";

/**
 * The kinds of file a browser can be given: an explicit list, so that a kind added to `FileRef` is
 * refused here until someone decides otherwise. A file of the workspace is not one of them.
 */
const DashboardFileRefSchema = z.discriminatedUnion("kind", [ArtifactFileRefSchema, MediaFileRefSchema]);
export type DashboardFileRef = z.infer<typeof DashboardFileRefSchema>;

/** The token of `ref`, or `undefined` for ids too long for an address. It is no secret. */
export function fileToken(ref: DashboardFileRef): string | undefined {
  const token = Buffer.from(JSON.stringify(ref)).toString("base64url");
  return DASHBOARD_FILE_TOKEN.test(token) ? token : undefined;
}

/** The file a token stands for, or `undefined` for one {@link fileToken} does not make. */
export function fileOfToken(token: string): DashboardFileRef | undefined {
  if (!DASHBOARD_FILE_TOKEN.test(token)) return undefined;
  try {
    const ref = DashboardFileRefSchema.safeParse(JSON.parse(Buffer.from(token, "base64url").toString("utf8")));
    return ref.success && fileToken(ref.data) === token ? ref.data : undefined;
  } catch {
    return undefined;
  }
}

/**
 * The types sent as what they are, to be displayed: pictures, audio and video that browsers decode
 * and that run no script. `files.stat` answers one of these only when the file's first bytes match
 * it. Everything else, SVG and HTML included, is sent as a download.
 */
const DISPLAYED: ReadonlyMap<string, Exclude<DashboardFilePreview, "text">> = new Map([
  ["image/png", "image"],
  ["image/jpeg", "image"],
  ["image/gif", "image"],
  ["image/webp", "image"],
  ["image/avif", "image"],
  ["audio/mpeg", "audio"],
  ["audio/mp4", "audio"],
  ["audio/ogg", "audio"],
  ["audio/wav", "audio"],
  ["audio/webm", "audio"],
  ["video/mp4", "video"],
  ["video/webm", "video"],
  ["video/ogg", "video"],
]);

export const isDisplayed = (mediaType: string): boolean => DISPLAYED.has(mediaType);

/** The largest picture a page shows on its own; it asks for one as soon as it is in view. */
const PICTURE_PREVIEW_MAX_BYTES = 20 * 1024 * 1024;

function previewOf(mediaType: string, size: number): DashboardFilePreview | undefined {
  const displayed = DISPLAYED.get(mediaType);
  if (displayed === "image" && size > PICTURE_PREVIEW_MAX_BYTES) return undefined;
  return displayed ?? (isTextMediaType(mediaType) ? "text" : undefined);
}

/** The recorded sizes one listing describes with `files.stat`, together. */
export const DESCRIBED_MAX_BYTES = 64 * 1024 * 1024;

/** The most deliverables one listing looks among for the newest: `artifacts.list`'s largest page. */
const ARTIFACTS_READ = 500;

/** What is kept of `artifacts.list`: no path, and no hash. */
const ArtifactsListed = z.object({
  artifacts: z.array(
    z.object({
      id: z.string(),
      name: z.string(),
      version: z.number(),
      mediaType: z.string(),
      size: z.number(),
      createdAt: z.string(),
      producedByStepRunId: z.string().optional(),
    }),
  ),
  total: z.number(),
});

interface Recorded {
  readonly ref: DashboardFileRef;
  readonly name: string;
  readonly mediaType: string;
  readonly size: number;
  readonly version?: number;
  readonly stepRunId?: string | undefined;
  readonly createdAt: string;
}

/** `text` in at most `max` characters, never cut inside one. */
const cut = (text: string, max: number): string =>
  text.length <= max ? text : `${text.slice(0, max - 1).replace(/[\uD800-\uDBFF]$/, "")}…`;

/**
 * Which version of its bytes a row speaks of, for the page to notice another one. It follows from the
 * hash alone, so it is no secret: whoever can guess the bytes can check the guess.
 */
const revisionOfBytes = (contentHash: string): string => sha256(`dashboard-file ${contentHash}`).slice(0, 32);

/** What stands in a row for a file `files.stat` refuses because its bytes are not the recorded ones. */
const NOT_AS_RECORDED = "the stored contents of this file do not match its record";

export interface RunFilesRequest {
  readonly runId: string;
  /** Which node each step attempt of the run is of, from the caller's `runs.get`. */
  readonly nodes: ReadonlyMap<string, string>;
  /** One of the caller's own reads. */
  readonly read: (method: typeof ARTIFACTS_LIST_METHOD | typeof FILES_STAT_METHOD, params: unknown) => Promise<unknown>;
  readonly media: (runId: string, limit: number) => Promise<{ media: readonly ListedRunMedia[]; more: boolean }>;
  readonly budget: RowBudget;
}

/** The newest files of a run the caller was already found to see. */
export async function runFiles({ runId, nodes, read, media, budget }: RunFilesRequest): Promise<DashboardFileList> {
  const listed = ArtifactsListed.parse(await read(ARTIFACTS_LIST_METHOD, { runId, limit: ARTIFACTS_READ }));
  const returned = await media(runId, PROJECTION_MAX_PAGE_SIZE);
  const recorded: Recorded[] = [
    ...listed.artifacts.map(({ id, producedByStepRunId, ...artifact }) => ({
      ...artifact,
      ref: { kind: "artifact" as const, artifactId: id },
      stepRunId: producedByStepRunId,
    })),
    ...returned.media.map(({ mediaId, at, ...item }) => ({
      ...item,
      ref: { kind: "media" as const, runId, mediaId },
      createdAt: at,
    })),
  ].sort((a, b) => Date.parse(b.createdAt) - Date.parse(a.createdAt));

  const items: DashboardFile[] = [];
  let left = DESCRIBED_MAX_BYTES;
  let truncated = listed.total > listed.artifacts.length || returned.more;
  for (const file of recorded) {
    if (items.length === PROJECTION_MAX_PAGE_SIZE) {
      truncated = true;
      break;
    }
    // A file past the daemon's own limit is not read to say so.
    const describe = file.size <= left || file.size > FILE_MAX_BYTES;
    if (file.size <= left) left -= file.size;
    const row = await rowOf(file, nodes, describe ? read : undefined);
    if (row === undefined) continue;
    if (!budget.take(row)) {
      truncated = true;
      break;
    }
    items.push(row);
  }
  return { items, completeness: truncated ? "truncated" : "complete" };
}

/** What `files.stat` says of `file` now; `undefined` when it went away since it was listed. */
async function describeFile(
  file: Recorded,
  read: RunFilesRequest["read"],
): Promise<{ file?: FileView | undefined; omitted?: string } | undefined> {
  try {
    const { file: view, omitted } = FilesStatResultSchema.parse(await read(FILES_STAT_METHOD, { ref: file.ref }));
    return omitted ? { omitted: omitted.detail } : { file: view };
  } catch (error) {
    // One file with a fault does not take the others off the page.
    if (isOrreryError(error) && error.code === "ARTIFACT_MISSING") return undefined;
    if (isOrreryError(error) && error.code === "ARTIFACT_INVALID") return { omitted: NOT_AS_RECORDED };
    throw error;
  }
}

/** One row. Without `read` it is the file as recorded, which `artifacts.list` already redacted. */
async function rowOf(
  file: Recorded,
  nodes: ReadonlyMap<string, string>,
  read: RunFilesRequest["read"] | undefined,
): Promise<DashboardFile | undefined> {
  const described = read ? await describeFile(file, read) : {};
  if (described === undefined) return undefined;
  const { mediaType, size } = described.file ?? file;
  const name = described.file?.name ?? file.name.split(/[/\\]/).at(-1)!;
  const { omitted } = described;
  const token = omitted === undefined ? fileToken(file.ref) : undefined;
  const revision = described.file && revisionOfBytes(described.file.contentHash);
  const shown = token === undefined ? undefined : previewOf(mediaType, size);
  const preview = shown === "text" && revision === undefined ? undefined : shown;
  const nodeId = file.stepRunId === undefined ? undefined : nodes.get(file.stepRunId);
  return {
    ...(token === undefined ? {} : { file: token }),
    name: cut(name, DASHBOARD_FILE_NAME_LENGTH) || "file",
    mediaType: mediaType !== "" && mediaType.length <= 255 ? mediaType : OPAQUE_MEDIA_TYPE,
    size,
    ...(preview === undefined ? {} : { preview }),
    ...(token === undefined || revision === undefined ? {} : { revision }),
    ...(file.stepRunId === undefined || nodeId === undefined ? {} : { step: { stepRunId: file.stepRunId, nodeId } }),
    ...(file.version === undefined ? {} : { version: file.version }),
    createdAt: new Date(file.createdAt).toISOString(),
    ...(described.file?.redacted ? { redacted: true as const } : {}),
    ...(omitted === undefined ? {} : { omitted: cut(omitted, PROJECTION_SUMMARY_LENGTH) }),
  };
}
