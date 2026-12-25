/**
 * The bytes of a run's file (#2547): their address, and the start of a text file.
 *
 * The address is a fixed path and the row's opaque reference, which `read-packet.ts` has checked to
 * be one plain part of a path. It holds no credential and no name. The daemon answers it only under
 * the session cookie, and decides there what a browser may display: a picture, audio and video of a
 * few types. HTML, SVG and the rest are downloads, so a link here never opens one as a page.
 *
 * Text is read as bytes and put on the page as one text node. Nothing of it is ever markup.
 */
import { FILES_PATH } from "./contract.js";

export const fileHref = (file: string): string => `${FILES_PATH}${file}`;

/** The most of a text file the page asks for. */
export const TEXT_BYTES = 64 * 1024;

/** The first {@link TEXT_BYTES} of a text file that is not empty, or `undefined` when they could not be had. */
export async function readFileText(
  file: string,
  fetcher: (input: string, init: RequestInit) => Promise<Response> = (input, init) => fetch(input, init),
): Promise<string | undefined> {
  try {
    const response = await fetcher(fileHref(file), {
      credentials: "same-origin",
      cache: "no-store",
      redirect: "error",
      referrerPolicy: "no-referrer",
      headers: { "x-orrery-dashboard": "1", range: `bytes=0-${TEXT_BYTES - 1}` },
    });
    // Only the part that was asked for: a whole file has no bound.
    if (response.status !== 206) return undefined;
    // `stream`: a character the end of the part cuts in two is left out, not shown as a fault.
    return new TextDecoder().decode(await response.arrayBuffer(), { stream: true });
  } catch {
    return undefined;
  }
}
