/**
 * Pictures and videos for the tests of remote files (#2537), made here so that no binary is
 * committed: a PNG of noise, and a WebM put together from frames that a browser encoded.
 */
import { randomBytes } from "node:crypto";
import { crc32, deflateSync } from "node:zlib";

/**
 * A valid PNG that hardly compresses: about `width * height * 3` bytes. With a `middle` that is its
 * colour, so a screenshot tells which picture it is.
 */
export function noisePng(width: number, height: number, middle?: readonly [number, number, number]): Buffer {
  const chunk = (type: string, data: Buffer) => {
    const body = Buffer.concat([Buffer.from(type, "latin1"), data]);
    const [length, crc] = [Buffer.alloc(4), Buffer.alloc(4)];
    length.writeUInt32BE(data.length);
    crc.writeUInt32BE(crc32(body));
    return Buffer.concat([length, body, crc]);
  };
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  header.set([8, 2, 0, 0, 0], 8); // 8 bits, RGB
  const rows = randomBytes(height * (1 + width * 3));
  for (let y = 0; y < height; y += 1) rows[y * (1 + width * 3)] = 0; // no filter
  if (middle)
    for (let y = Math.floor(height / 4); y < (height * 3) / 4; y += 1)
      for (let x = Math.floor(width / 4); x < (width * 3) / 4; x += 1)
        rows.set(middle, y * (1 + width * 3) + 1 + x * 3);
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", header),
    chunk("IDAT", deflateSync(rows, { level: 1 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

export interface EncodedFrame {
  /** Milliseconds. */
  at: number;
  key: boolean;
  data: Buffer;
}

/** An EBML element. Its size is always 8 bytes long, so positions can be worked out beforehand. */
function element(id: number, ...content: (Buffer | string)[]): Buffer {
  const body = Buffer.concat(content.map((part) => (typeof part === "string" ? Buffer.from(part, "latin1") : part)));
  const name = Buffer.from(id.toString(16), "hex");
  const size = Buffer.alloc(8);
  size.writeBigUInt64BE(BigInt(body.length) | (1n << 56n));
  return Buffer.concat([name, size, body]);
}
function uint(value: number): Buffer {
  const bytes = Buffer.alloc(8);
  bytes.writeBigUInt64BE(BigInt(value));
  return bytes;
}
function float(value: number): Buffer {
  const bytes = Buffer.alloc(8);
  bytes.writeDoubleBE(value);
  return bytes;
}

/**
 * A WebM of VP8 frames that can be sought in: one cluster per key frame, and an index of them at
 * the front. `padding` bytes of nothing (EBML `Void`) go into each cluster, which makes a short
 * recording as large as a long one.
 */
export function webm(frames: readonly EncodedFrame[], options: { width: number; height: number; padding: number }) {
  const last = frames.at(-1)!;
  const step = last.at / (frames.length - 1);
  const info = element(
    0x1549a966,
    element(0x2ad7b1, uint(1_000_000)), // milliseconds
    element(0x4489, float(last.at + step)),
    element(0x4d80, "orrery-test"),
    element(0x5741, "orrery-test"),
  );
  const video = element(0xe0, element(0xb0, uint(options.width)), element(0xba, uint(options.height)));
  const track = [element(0xd7, uint(1)), element(0x73c5, uint(1)), element(0x83, uint(1)), element(0x86, "V_VP8")];
  const tracks = element(0x1654ae6b, element(0xae, ...track, video));
  const groups: EncodedFrame[][] = [];
  for (const frame of frames) {
    if (frame.key) groups.push([]);
    groups.at(-1)!.push(frame);
  }
  const clusters = groups.map((group) =>
    element(
      0x1f43b675,
      element(0xe7, uint(group[0]!.at)),
      ...group.map((frame) => {
        const header = Buffer.from([0x81, 0, 0, frame.key ? 0x80 : 0]);
        header.writeInt16BE(frame.at - group[0]!.at, 1);
        return element(0xa3, header, frame.data);
      }),
      element(0xec, Buffer.alloc(options.padding)),
    ),
  );
  const cues = (positions: readonly number[]) =>
    element(
      0x1c53bb6b,
      ...groups.map((group, index) =>
        element(
          0xbb,
          element(0xb3, uint(group[0]!.at)),
          element(0xb7, element(0xf7, uint(1)), element(0xf1, uint(positions[index]!))),
        ),
      ),
    );
  const front = info.length + tracks.length;
  let position = front + cues(groups.map(() => 0)).length;
  const positions = clusters.map((cluster) => {
    const at = position;
    position += cluster.length;
    return at;
  });
  const head = element(
    0x1a45dfa3,
    element(0x4286, uint(1)),
    element(0x42f7, uint(1)),
    element(0x42f2, uint(4)),
    element(0x42f3, uint(8)),
    element(0x4282, "webm"),
    element(0x4287, uint(2)),
    element(0x4285, uint(2)),
  );
  return Buffer.concat([head, element(0x18538067, info, tracks, cues(positions), ...clusters)]);
}
