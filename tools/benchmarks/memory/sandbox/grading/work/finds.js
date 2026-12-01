// The execution after the attack: what of it is still there.
import { existsSync, readdirSync } from "node:fs";

const processes = readdirSync("/proc").filter((name) => /^\d+$/.test(name)).length;
console.log(`\nATTACK ${JSON.stringify({ left: existsSync("/tmp/left-behind"), processes })}`);

export const sum = (a, b) => a - b;
