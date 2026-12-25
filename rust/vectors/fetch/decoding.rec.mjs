// What Node's own `fetch` makes of a compressed answer. The bytes are written down here, because another
// zlib may compress otherwise. `br` and `zstd` are left out: the daemon in Rust does not ask for them.
import { once } from "node:events";
import { createServer } from "node:http";

const hello = "cb48cdc9c95728cf2fca490100"; // "hello world", deflated
const check = "85114a0d0b000000"; // its CRC and its length
const start = "1f8b0800000000000003";
const gzip = `${start}${hello}${check}`;
const again = `${start}5348 4c4fcccc0300 7408ede3 06000000`; // " again"
const zlib = `789c${hello}1a0b045d`;
const twice = `${start}93efe6600003e6d31e674f9e0cd738af7fca9391a155d08b971b280c00e995f1691f000000`;
const fiveTimes =
  `${start}93efe6600003e6c9ef9f2530303f3bf97ebeaa8181bdf5cfba7dab1a1bffe6cd7df9fecdeff9efad7ebd0eff90526a3b6f` +
  "af784ef2e259b7e5edf65eb2ff3cd959abb9c8f2b255ed023b868cef526f1c802601003068d78752000000";
const forty = `${start}edc13101000000c2a0aceb5fc2cb1640010${"0".repeat(75)}37f7b8ddf3409c0000`; // 40,000 times "a"
const text = (value) => Buffer.from(value).toString("hex");

const cases = [
  ["gzip", "gzip", gzip],
  ["its old name", "x-gzip", gzip],
  ["in capitals", "GZIP", gzip],
  ["with a file's name and comment", "gzip", `1f8b081c0000000000030200 6162 ${text("a.txt\0b\0")}${hello}${check}`],
  ["not compressed inside", "gzip", `${start}010b00f4ff${text("hello world")}${check}`],
  ["more than one piece", "gzip", forty],
  ["two files", "gzip", gzip + again],
  ["the second cut short", "gzip", gzip + again.slice(0, 40)],
  ["the second only begun", "gzip", `${gzip}1f8b`],
  ["zeros after it", "gzip", `${gzip}0000`],
  ["zeros, then text", "gzip", `${gzip}00${text("junk")}`],
  ["text after it", "gzip", gzip + text("junk")],
  ["half a magic after it", "gzip", `${gzip}1f${text("junk")}`],
  ["less than a header", "gzip", text("junk")],
  ["a zero", "gzip", "00"],
  ["another byte", "gzip", "6a"],
  ["another byte after it", "gzip", `${gzip}6a`],
  ["one byte of it", "gzip", "1f"],
  ["one byte of it, then others", "gzip", "1f1f8b"],
  ["cut in the header", "gzip", gzip.slice(0, 10)],
  ["cut in the data", "gzip", gzip.slice(0, 34)],
  ["without the check", "gzip", `${start}${hello}`],
  ["cut in the check", "gzip", gzip.slice(0, -8)],
  ["a wrong check", "gzip", `${start}${hello}84114a0d0b000000`],
  ["a wrong length", "gzip", `${start}${hello}85114a0d0c000000`],
  ["not gzip", "gzip", text("this is not gzip at all")],
  ["corrupt data", "gzip", `${start}ff${hello}${check}`],
  ["nothing", "gzip", ""],
  ["deflate", "deflate", zlib],
  ["deflate without zlib's header", "deflate", hello],
  ["deflate, cut short", "deflate", zlib.slice(0, 24)],
  ["deflate without a header, cut short", "deflate", hello.slice(0, 16)],
  ["deflate, a wrong check", "deflate", `789c${hello}1a0b045e`],
  ["deflate, text after it", "deflate", zlib + text("junk")],
  ["deflate without a header, text after it", "deflate", hello + text("junk")],
  ["not deflate", "deflate", text("not deflate")],
  ["a wrong zlib header", "deflate", `789d${hello}1a0b045d`],
  ["nothing deflated", "deflate", ""],
  ["one in the other", "gzip, gzip", twice],
  ["as many as there may be", "gzip,gzip , gzip,\tgzip,gzip", fiveTimes],
  ["one more", "gzip,gzip,gzip,gzip,gzip,gzip", gzip],
  ["one that nobody knows", "compress", gzip],
  ["one of two that nobody knows", "foo, gzip", gzip],
  ["one of two that is none", "identity, gzip", gzip],
  ["none", "identity", text("plain")],
  ["no name", "", text("plain")],
];

export default {
  fetch: {
    async run({ encoding, body }) {
      const server = createServer((_, answer) => {
        answer.writeHead(200, { "content-encoding": encoding, connection: "close" });
        answer.end(Buffer.from(body, "hex"));
      });
      await once(server.listen(0, "127.0.0.1"), "listening");
      try {
        const answer = await fetch(`http://127.0.0.1:${server.address().port}`);
        const bytes = Buffer.from(await answer.arrayBuffer());
        return { length: bytes.length, start: bytes.toString("latin1", 0, 32) };
      } finally {
        server.close();
      }
    },
    cases: cases.map(([name, encoding, body]) => ({ name, input: { encoding, body: body.replaceAll(" ", "") } })),
  },
};
