/** Which piece of the port a TypeScript file belongs to: `rust/port-map/owners.txt`, first match wins. */
import { readFileSync } from "node:fs";

const RULES = readFileSync(new URL("../port-map/owners.txt", import.meta.url), "utf8")
  .split("\n")
  .map((line) => line.replace(/#.*/, "").trim())
  .filter(Boolean)
  .map((line) => {
    const [glob, piece] = line.split(/\s+/);
    const source = glob
      .replace(/[.+?^${}()|[\]\\]/g, "\\$&")
      .replace(/\*\*|\*/g, (star) => (star === "**" ? ".*" : "[^/]*"));
    return { matches: new RegExp(`^${source}$`), piece };
  });

export const ownerOf = (file) => RULES.find((rule) => rule.matches.test(file))?.piece ?? "HARNESS";
