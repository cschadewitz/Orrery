/**
 * The files of a run on the daemon dashboard (#2547, protocol 2.197, packet schema minor 5; both
 * the `daemon-dashboard` and the `remote-files` flag): the rows of `dashboard.files` and the
 * address their bytes come from. `dashboard.ts` holds the packet around them.
 *
 * A row names a deliverable of the run, or a picture or recording an agent returned in it. It
 * carries no bytes. They come from `GET` {@link DASHBOARD_FILES_PATH} and the row's `file`, on the
 * daemon's own origin and under the session cookie, where the caller is authorized again for each
 * piece. Files of the workspace are not among them.
 */
import { z } from "zod";
import {
  PROJECTION_MAX_PAGE_SIZE,
  PROJECTION_SUMMARY_LENGTH,
  ProjectionCompletenessSchema,
  ProjectionCountSchema,
  ProjectionIdSchema,
  ProjectionInstantSchema,
} from "./read-projections.js";

export const DASHBOARD_FILES_METHOD = "dashboard.files";
/** The bytes of a file are at this path and the row's `file` after it. */
export const DASHBOARD_FILES_PATH = "/dashboard/api/files/";
/** The longest file name a row carries. */
export const DASHBOARD_FILE_NAME_LENGTH = 255;

/**
 * How a page may show a file. The daemon says it, because it alone checked the type: `image`,
 * `audio` and `video` are the types it serves to be displayed, and `text` is anything that is text,
 * HTML and SVG included, to be shown as written and never rendered.
 */
export const DASHBOARD_FILE_PREVIEWS = ["image", "audio", "video", "text"] as const;
export type DashboardFilePreview = (typeof DASHBOARD_FILE_PREVIEWS)[number];

export const DASHBOARD_FILE_REVISION = /^[0-9a-f]{32}$/;

/** What a row's `file` may look like: opaque, and one part of a path as it is. */
export const DASHBOARD_FILE_TOKEN = /^[A-Za-z0-9_-]{1,512}$/;

export const DashboardFileSchema = z
  .object({
    /**
     * Opaque: what to put after {@link DASHBOARD_FILES_PATH} to get the bytes. It grants nothing.
     * Absent when they cannot be had here: the file is `omitted`, or it is on a hub's member.
     */
    file: z.string().regex(DASHBOARD_FILE_TOKEN).optional(),
    /** A file name without folders. Untrusted text. */
    name: z.string().min(1).max(DASHBOARD_FILE_NAME_LENGTH),
    mediaType: z.string().min(1).max(255),
    size: ProjectionCountSchema,
    /** Absent: the file is only downloaded. */
    preview: z.enum(DASHBOARD_FILE_PREVIEWS).optional(),
    /**
     * Opaque: changes when the bytes this caller would be sent change, as when a value in a text
     * becomes protected. Always beside `preview: "text"`, so a page knows when the text it shows is
     * not the file's any more. Absent when the daemon did not read the file for this list.
     */
    revision: z.string().regex(DASHBOARD_FILE_REVISION).optional(),
    /** The step attempt it came from, when the run's log lists it. */
    step: z.object({ stepRunId: ProjectionIdSchema, nodeId: ProjectionIdSchema }).optional(),
    /** Which version of a deliverable. Absent for what an agent returned. */
    version: ProjectionCountSchema.min(1).optional(),
    createdAt: ProjectionInstantSchema,
    /** The bytes are text with the run's protected values replaced by `[REDACTED]`. */
    redacted: z.literal(true).optional(),
    /** Why the file is not sent, as one sentence to show in its place. Never quotes a protected value. */
    omitted: z.string().min(1).max(PROJECTION_SUMMARY_LENGTH).optional(),
  })
  .refine((row) => row.omitted === undefined || (row.file === undefined && row.preview === undefined), {
    path: ["omitted"],
    message: "a file that is not sent has no address and no preview",
  })
  .refine((row) => row.preview !== "text" || row.revision !== undefined, {
    path: ["revision"],
    message: "a text to show says which version it is",
  });
export type DashboardFile = z.infer<typeof DashboardFileSchema>;

/** The newest files of a run first. `truncated`: there are more than fit, and no page of them. */
export const DashboardFileListSchema = z.object({
  items: z.array(DashboardFileSchema).max(PROJECTION_MAX_PAGE_SIZE),
  completeness: ProjectionCompletenessSchema.exclude(["omitted"]),
});
export type DashboardFileList = z.infer<typeof DashboardFileListSchema>;
