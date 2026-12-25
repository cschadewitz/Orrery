/** Which artifact bodies are text, and the type a binary file's name gives it (#2535). */
import { describe, expect, it } from "vitest";
import { binaryMediaTypeOfPath, isBinaryMediaType, isTextMediaType } from "@orrery/core";

describe("isBinaryMediaType", () => {
  it("is every media type that is not text", () => {
    for (const t of ["image/png", "application/pdf", "Audio/MPEG", "application/octet-stream", "video/mp4; codecs=av1"])
      expect([t, isBinaryMediaType(t)]).toEqual([t, true]);
    for (const t of [
      "text/markdown",
      "application/jsonl",
      "application/x-tex",
      "application/json",
      "image/svg+xml",
      "application/yaml; charset=utf-8",
    ])
      expect([t, isBinaryMediaType(t)]).toEqual([t, false]);
  });

  it("is not a value that is no media type, which has always been read as text", () => {
    for (const t of ["", "markdown", "json", "png"]) expect([t, isBinaryMediaType(t)]).toEqual([t, false]);
  });
});

describe("binaryMediaTypeOfPath", () => {
  it.each([
    ["/w/out/chart.png", "image/png"],
    ["C:\\w\\Photo.JPEG", "image/jpeg"],
    ["report.pdf", "application/pdf"],
    ["voice.mp3", "audio/mpeg"],
    ["screen.webm", "video/webm"],
    ["bundle.tar.gz", "application/gzip"],
  ])("%s is %s", (path, type) => {
    expect(binaryMediaTypeOfPath(path)).toBe(type);
    expect(isTextMediaType(type)).toBe(false);
  });

  it.each(["report.md", "data.json", "drawing.svg", "module.ts", "README", "/w/.png", "/w/a.png/notes", "png", ""])(
    "says nothing about '%s'",
    (path) => expect(binaryMediaTypeOfPath(path)).toBeUndefined(),
  );
});
