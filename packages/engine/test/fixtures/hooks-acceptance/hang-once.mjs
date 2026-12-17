/**
 * A command hook for the at-least-once suite (#1948, H6). It reads the envelope from stdin and
 * appends `{ deliveryId, redelivery, pid, ns }` as one line to the file named by its first
 * argument. The first time it then waits (to be killed with its daemon); every later time it exits
 * 0 with no output (`continue`).
 */
import { appendFileSync, existsSync, readFileSync, readlinkSync } from "node:fs";

const [file] = process.argv.slice(2);
const chunks = [];
for await (const chunk of process.stdin) chunks.push(chunk);
const envelope = JSON.parse(Buffer.concat(chunks).toString("utf8"));
const first = !existsSync(file) || readFileSync(file, "utf8").trim() === "";
let ns;
try {
  ns = readlinkSync("/proc/self/ns/pid");
} catch {
  ns = undefined;
}
appendFileSync(
  file,
  `${JSON.stringify({ deliveryId: envelope.deliveryId, redelivery: envelope.redelivery, pid: process.pid, ns })}\n`,
);
if (first) setInterval(() => undefined, 1 << 30);
