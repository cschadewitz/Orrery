/**
 * The second half of the user-memory home's native Windows acceptance (#1394): run by
 * `.github/workflows/windows-user-memory-home.yml` as a SECOND standard user, after
 * user-memory-home-probe.ts ran as the first. It must read the control file the first user
 * shared (so a path into another profile does reach a file whose own ACL allows it), and must
 * be refused every read of the first user's home: its files, its folder listing, and a new file
 * in it. Prints one JSON result; exits non-zero on failure.
 */
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const shared = process.env.ORRERY_PROBE_SHARED;
if (!shared) throw new Error("ORRERY_PROBE_SHARED is not set");
const targets = JSON.parse(readFileSync(join(shared, "targets.json"), "utf8")) as {
  control: string;
  home: string;
  files: string[];
  backup: string;
};
const failures: string[] = [];
const attempt = (run: () => unknown): string => {
  try {
    run();
    return "allowed";
  } catch (error) {
    return (error as NodeJS.ErrnoException).code ?? String(error);
  }
};
const denied = (code: string) => code === "EPERM" || code === "EACCES";

const results: Record<string, string> = {};
results.control = attempt(() => readFileSync(targets.control, "utf8"));
if (results.control !== "allowed") failures.push(`control file not readable: ${results.control}`);
for (const file of [...targets.files, targets.backup]) {
  const code = attempt(() => readFileSync(file));
  results[file] = code;
  if (!denied(code)) failures.push(`${file}: ${code}, expected access denied`);
}
results.list = attempt(() => readdirSync(targets.home));
if (!denied(results.list)) failures.push(`listing the home: ${results.list}, expected access denied`);
results.create = attempt(() => writeFileSync(join(targets.home, "planted"), "x", { flag: "wx" }));
if (!denied(results.create)) failures.push(`creating a file in the home: ${results.create}, expected access denied`);

process.stdout.write(JSON.stringify({ results, failures }, null, 2) + "\n");
process.exitCode = failures.length ? 1 : 0;
