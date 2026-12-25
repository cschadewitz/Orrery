/** The wire shape of `files.list` (#2544, protocol 2.196). */
import { describe, expect, it } from "vitest";
import { FILE_METHODS, FILES_LIST_METHOD, FilesListParamsSchema, FilesListResultSchema } from "@orrery/protocol";

describe("files.list on the wire", () => {
  it("takes a run, and optionally a step, a cursor and at most 200 entries", () => {
    expect(FilesListParamsSchema.parse({ runId: "r" })).toEqual({ runId: "r" });
    const all = { runId: "r", stepRunId: "s", cursor: "c", limit: 200 };
    expect(FilesListParamsSchema.parse(all)).toEqual(all);
    for (const wrong of [{}, { runId: "" }, { ...all, limit: 0 }, { ...all, limit: 201 }, { ...all, cursor: "" }])
      expect(FilesListParamsSchema.safeParse(wrong).success).toBe(false);
    // A client that asks for more than this build knows is told, and is not answered something else.
    expect(FilesListParamsSchema.safeParse({ runId: "r", folder: "/etc" }).success).toBe(false);
  });

  it("answers entries with refs `files.stat` takes, and reads what a later minor adds", () => {
    const entry = {
      ref: { kind: "workspace", runId: "r", path: "a/b.txt" },
      name: "b.txt",
      dir: "a",
      mediaType: "text/plain",
      size: 1,
      source: "written",
      stepRunId: "s",
      at: "2026-01-01T00:00:00.000Z",
    };
    const answer = { entries: [entry], nextCursor: "c", incomplete: "Some are missing.", withheld: true };
    expect(FilesListResultSchema.parse({ ...answer, later: 1 })).toEqual(answer);
    expect(FilesListResultSchema.safeParse({ entries: [{ ...entry, source: "guessed" }] }).success).toBe(false);
  });

  it("is not one of the two reads, which a client asks for by themselves", () => {
    expect(FILE_METHODS).not.toContain(FILES_LIST_METHOD);
  });
});
