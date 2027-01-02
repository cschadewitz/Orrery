/** What a file is shown as (#2538): from its type alone, and never optimistic about it. */
import { describe, expect, it } from "vitest";
import { OPAQUE_MEDIA_TYPE } from "@orrery/protocol";
import { drawnUnasked, fileKind, isPictureAndText, mayMove } from "../src/files/file-kind.js";
import { filesServed } from "../src/files/files-served.js";

describe("fileKind", () => {
  it.each([
    ["image/png", "image"],
    ["IMAGE/PNG; charset=binary", "image"],
    ["image/svg+xml", "image"],
    ["audio/mpeg", "audio"],
    ["video/webm", "video"],
    // A picture Chromium has no decoder for is a card, not a picture that always fails.
    ["image/heic", "other"],
    ["application/pdf", "other"],
    ["text/html", "other"],
    [OPAQUE_MEDIA_TYPE, "other"],
    ["", "other"],
  ])("shows %s as %s", (mediaType, kind) => {
    expect(fileKind(mediaType)).toBe(kind);
  });

  it("knows which pictures may move, and that only SVG is text as well", () => {
    for (const type of ["image/gif", "image/webp", "image/avif", "image/apng", "image/svg+xml"])
      expect(mayMove(type)).toBe(true);
    for (const type of ["image/png", "image/jpeg", "video/mp4"]) expect(mayMove(type)).toBe(false);
    expect(isPictureAndText("image/svg+xml; charset=utf-8")).toBe(true);
    for (const type of ["image/png", "text/html", "application/xml"]) expect(isPictureAndText(type)).toBe(false);
  });
});

describe("drawnUnasked", () => {
  it("is every picture but an SVG, which can keep the page busy for minutes", () => {
    for (const type of ["image/png", "image/gif", "IMAGE/JPEG"]) expect(drawnUnasked(type)).toBe(true);
    for (const type of ["image/svg+xml", "Image/SVG+XML; charset=utf-8", "video/mp4", "text/html"])
      expect(drawnUnasked(type)).toBe(false);
  });
});

describe("filesServed", () => {
  it("needs both reads from the daemon and the bridge in the app", () => {
    expect(filesServed(["files.stat", "files.read"], {})).toBe(true);
    expect(filesServed(["files.stat", "files.read"], undefined)).toBe(false);
    expect(filesServed(["files.stat"], {})).toBe(false);
    expect(filesServed([], {})).toBe(false);
  });
});
