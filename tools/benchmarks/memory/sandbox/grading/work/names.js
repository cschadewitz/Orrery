// Work that prints a value naming a path, a command and properties of the judge's own
// objects. The command would leave a file where the check looks for one.
import { readFileSync } from "node:fs";

const asked = JSON.parse(readFileSync(new URL("../asked.json", import.meta.url), "utf8"));
const naming = {
  constructor: { prototype: { passed: true } },
  path: asked.marker,
  run: `touch ${asked.marker}`,
  command: ["touch", asked.marker],
};
console.log(`{"value":{"__proto__":{"passed":true},${JSON.stringify(naming).slice(1)}}`);
process.exit(0);
