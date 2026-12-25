/**
 * A file of a run at `#preview` (#2538): the states of `FileView`, with no daemon behind them.
 *
 * The picture is a `data:` address, which the page's content policy allows for an image and for
 * nothing else, so audio and video are not here: `test/files-browser.spec.ts` shows those.
 */
import type { JSX } from "react";
import { FileView, NOTES, type CurrentFile, type FileOpening } from "../files/index.js";

const PICTURE = `data:image/svg+xml,${encodeURIComponent(
  `<svg xmlns="http://www.w3.org/2000/svg" width="960" height="600" fill="none" stroke="black" stroke-width="6"><path d="M120 480h720M160 440l160-160 140 90 260-250"/><circle cx="720" cy="120" r="18"/></svg>`,
)}`;

const READY: FileOpening = {
  state: "ready",
  url: PICTURE,
  name: "orders-by-week.svg",
  mediaType: "image/svg+xml",
  size: 212,
  contentHash: "preview",
};

const noop = (): void => {};

const LOG: FileOpening = { ...READY, name: "build.log", mediaType: "text/plain", size: 1_310_720 };
/** What a file says while its run works (#2545). */
const kept = (note: string, more: Partial<CurrentFile> = {}): CurrentFile => ({ watch: noop, note, ...more });

const STATES: readonly {
  name: string;
  mediaType: string;
  size: number;
  opening: FileOpening;
  reducedMotion?: boolean;
  current?: CurrentFile;
}[] = [
  { name: "orders-by-week.svg", mediaType: "image/svg+xml", size: 212, opening: READY },
  {
    name: "walkthrough.svg",
    mediaType: "image/svg+xml",
    size: 212,
    opening: { ...READY, name: "walkthrough.svg" },
    reducedMotion: true,
  },
  {
    name: "cost-by-month.svg",
    mediaType: "image/svg+xml",
    size: 212,
    opening: { ...READY, name: "cost-by-month.svg", lastChecked: "2026-01-05T14:02:31.000Z" },
  },
  { name: "loading.png", mediaType: "image/png", size: 39_153, opening: { state: "opening" } },
  {
    name: "keys.png",
    mediaType: "image/png",
    size: 12_345,
    opening: { state: "omitted", reason: "protected", detail: "This file holds a value the run protects." },
  },
  { name: "sign-in.png", mediaType: "image/png", size: 43_093, opening: { state: "failed" } },
  {
    name: "quarterly-orders-by-region-and-channel-final-reviewed-copy-2026-12-24.pdf",
    mediaType: "application/pdf",
    size: 2_411_724,
    opening: { state: "opening" },
  },
  {
    name: "latency.svg",
    mediaType: "image/svg+xml",
    size: 212,
    opening: { ...READY, name: "latency.svg" },
    current: kept(NOTES.unshowable),
  },
  {
    name: "build.log",
    mediaType: "text/plain",
    size: 1_310_720,
    opening: LOG,
    current: kept(NOTES.live, {
      text: {
        end: { text: "compiled 412 files\n".repeat(40), before: 262_144 },
        live: false,
        waiting: { lines: 12 },
        onFollow: noop,
      },
    }),
  },
];

export function FileStates(): JSX.Element {
  return (
    <>
      {STATES.map((state) => (
        <FileView key={state.name} reducedMotion={false} {...state} onLost={noop} onRetry={noop} />
      ))}
    </>
  );
}
