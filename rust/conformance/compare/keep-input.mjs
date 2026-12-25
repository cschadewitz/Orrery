/** For `node --import`: what the program that follows is given on its input is also added to the file `KEEP_INPUT`. */
import { appendFileSync } from "node:fs";
import { Transform } from "node:stream";

const transform = (chunk, _, done) => {
  appendFileSync(process.env.KEEP_INPUT, chunk);
  done(undefined, chunk);
};
Object.defineProperty(process, "stdin", { value: process.stdin.pipe(new Transform({ transform })) });
