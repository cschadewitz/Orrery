// The storage layer's files, asked live only: a TypeScript process and a Rust one on the same files.
import { appendFile, readFile, writeFile } from "node:fs/promises";
import {
  readPrivateJson,
  readPrivateJsonBatch,
  writePrivateJson,
} from "../../../packages/store/src/protected-file.js";
import { withFileLock } from "../../../packages/store/src/file-lock.js";

export default {
  "read-private": { run: ({ dir, name }) => readPrivateJson(dir, name) },
  "read-private-batch": { run: ({ dir, names }) => readPrivateJsonBatch(dir, names, async (records) => records) },
  "write-private": { run: ({ dir, name, value }) => writePrivateJson(dir, name, value) },
  // Counts `file` up `times` times, one lock for each, and notes every number it wrote.
  count: {
    async run({ lock, file, log, times }) {
      for (let i = 0; i < times; i++)
        await withFileLock(lock, async () => {
          const next = Number(await readFile(file, "utf8")) + 1;
          await writeFile(file, `${next}`);
          await appendFile(log, `${next}\n`);
        });
    },
  },
  // What a waiter learns of a lock that somebody else holds.
  refused: { run: ({ lock, timeoutMs }) => withFileLock(lock, async () => "taken", { timeoutMs }) },
};
