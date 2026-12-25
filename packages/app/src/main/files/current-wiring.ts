/**
 * The bridge calls that keep a file on screen current (#2545): `window.orrery.files.newer` and
 * `text`. Not through `index.ts`'s `handle`: that holds the app's writer barrier until the answer,
 * and these take as long as the file does. What they write takes a slot of its own (`cache.ts`).
 */
import type { IpcMain } from "electron";
import { z, ZodError } from "zod";
import type { BridgeResult } from "../../bridge.js";
import { DaemonClientError } from "../../client/daemon-client.js";
import type { RemoteFiles } from "./remote-files.js";
import { callingWindow } from "./window-wiring.js";

const AddressSchema = z.strictObject({ url: z.string().max(200) });
const TextSchema = AddressSchema.extend({ part: z.literal("beginning").optional() });

/** `admit` throws for a call that belongs to an earlier connection. */
export function wireCurrentFiles(
  ipcMain: Pick<IpcMain, "handle">,
  files: Pick<RemoteFiles, "newer" | "text">,
  admit: (channel: string, epoch: number) => void,
): void {
  const answer = <P, R>(channel: string, schema: z.ZodType<P>, run: (window: number, params: P) => Promise<R>) =>
    ipcMain.handle(channel, async (event, params: unknown, epoch: number): Promise<BridgeResult<R>> => {
      try {
        const window = callingWindow(event);
        admit(channel, epoch);
        return { ok: true, result: await run(window, schema.parse(params)) };
      } catch (error) {
        // What the daemon refused keeps its code: a file that is gone is told from a call that failed.
        if (error instanceof DaemonClientError) return { ok: false, error: error.error };
        const message =
          error instanceof ZodError || !(error instanceof Error) ? "Not a request for a file" : error.message;
        return { ok: false, error: { code: "AGENT_TRANSPORT", message } };
      }
    });
  answer("orrery:files.newer", AddressSchema, (window, { url }) => files.newer(window, url));
  answer("orrery:files.text", TextSchema, (window, { url, part }) => files.text(window, url, part));
}
