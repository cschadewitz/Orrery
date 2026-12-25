/** A video for the specs of remote files (#2537), encoded by the window the spec drives. */
import type { Page } from "@playwright/test";
import { webm } from "../files/media.js";

/**
 * Red for the first half and blue for the second, so a screenshot tells where in it one is.
 * About 600 KB for each second, so what is read ahead while playing stays far from the end.
 */
export async function encodeVideo(page: Page, seconds: number): Promise<Buffer> {
  const size = { width: 320, height: 180 };
  const frames = await page.evaluate(
    async ({ width, height, seconds }) => {
      const canvas = new OffscreenCanvas(width, height);
      const draw = canvas.getContext("2d")!;
      const encoded: { at: number; key: boolean; data: string }[] = [];
      const encoder = new VideoEncoder({
        output: (chunk) => {
          const bytes = new Uint8Array(chunk.byteLength);
          chunk.copyTo(bytes);
          encoded.push({
            at: chunk.timestamp / 1000,
            key: chunk.type === "key",
            data: btoa(String.fromCharCode(...bytes)),
          });
        },
        error: (error) => {
          throw error;
        },
      });
      encoder.configure({ codec: "vp8", width, height, bitrate: 300_000, framerate: 10 });
      for (let i = 0; i < seconds * 10; i += 1) {
        draw.fillStyle = i < seconds * 5 ? "rgb(200,0,0)" : "rgb(0,0,200)";
        draw.fillRect(0, 0, width, height);
        const frame = new VideoFrame(canvas, { timestamp: i * 100_000 });
        encoder.encode(frame, { keyFrame: i % 10 === 0 });
        frame.close();
      }
      await encoder.flush();
      return encoded;
    },
    { ...size, seconds },
  );
  return webm(
    frames.map((frame) => ({ ...frame, data: Buffer.from(frame.data, "base64") })),
    { ...size, padding: 600_000 },
  );
}
