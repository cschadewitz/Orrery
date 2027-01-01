/**
 * Native Windows check of the first-run ledger's record names (#1839), run by
 * `.github/workflows/windows-store-carryover.yml` (bundled by
 * `packages/app/scripts/build-first-run-ledger-probe.js`) AS A STANDARD USER, through the real
 * packaged first-run boundary.
 *
 * The boundary's native writer creates only allowlisted ledger names. A settled-attempt config
 * rebind (`config-rebind-settled-NNNNNN.json`) was missing from that list, so Bind failed on
 * installed Windows and wrote nothing, which no Linux test could see. This writes each accepted
 * name through `ownership.ts`'s own `write` (the call `bindSettledConfiguration` makes) and reads it
 * back, then checks that near-miss names are refused and leave no file. It also folds a full list of
 * bindings into one (#2605), over what an interrupted fold left, and refuses to over a damaged record.
 * Prints one JSON result; exits non-zero on failure.
 */
import { execFileSync } from "node:child_process";
import { existsSync, readdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import { windowsPrivateChild, windowsRead } from "@orrery/protocol/first-run-fence";
import {
  directory,
  FOLDED_REBIND,
  foldRebinds,
  hash,
  MAX_REBINDS,
  rebindName,
  STAGED_REBIND,
  write,
} from "../../src/main/first-run/ownership.js";

const failures: string[] = [];
const message = (error: unknown) => (error instanceof Error ? error.message : String(error));
const me = execFileSync("whoami", ["/user", "/fo", "csv", "/nh"], { encoding: "utf8" })
  .trim()
  .split(",")[1]!
  .replace(/"/g, "");
/** This user's own profile from the registry: the process inherits the launcher's USERPROFILE. */
const profile = (() => {
  const text = execFileSync(
    "reg",
    ["query", `HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\ProfileList\\${me}`, "/v", "ProfileImagePath"],
    { encoding: "utf8" },
  );
  const match = /ProfileImagePath\s+REG_(?:EXPAND_)?SZ\s+(.+)/.exec(text);
  if (!match) throw new Error(`no profile for ${me}`);
  return match[1]!.trim().replace(/%SystemDrive%/i, process.env.SystemDrive ?? "C:");
})();
const workspace = join(profile, "orrery-ledger-probe");
rmSync(workspace, { recursive: true, force: true });
windowsPrivateChild(workspace);
const attemptPath = join(workspace, "attempt");
windowsPrivateChild(attemptPath);
const attempt = directory(attemptPath);
const text = '{"probe":true}\n';

const accepted = [
  "config-rebind-000001.json",
  "config-rebind-999998.json",
  "config-rebind-999999.json",
  "config-rebind-settled-000001.json",
  "config-rebind-settled-000032.json",
];
for (const name of accepted) {
  const path = join(attemptPath, name);
  try {
    write(path, text, attempt);
    if (windowsRead(path, 65536) !== text) failures.push(`${name}: read back different bytes`);
  } catch (error) {
    failures.push(`${name}: refused: ${message(error)}`);
  }
}

const nearMisses = [
  "config-rebind-settled-00000x.json",
  "config-rebind-settled-0000001.json",
  "config-rebind-settled-00001.json",
  "config-rebind-settled-000001.jsonx",
  "config-rebind-settle-000001.json",
  "config-rebind-settled-000001.tmp",
];
for (const name of nearMisses) {
  const path = join(attemptPath, name);
  let written = false;
  try {
    write(path, text, attempt);
    written = true;
  } catch {
    // Refused, as it must be.
  }
  if (written) failures.push(`${name}: written`);
  if (existsSync(path)) failures.push(`${name}: left a file`);
}

// A fold renames twice, the second time over a file that is there: natively, as Windows does it.
const reservationId = "11111111-1111-4111-8111-111111111111";
const claim = JSON.stringify({
  version: 1,
  reservationId,
  workspace: directory(workspace),
  configHash: hash("0"),
  previous: null,
});
const record = (from: string, to: string) =>
  JSON.stringify({ reservationId, previousHash: hash(from), savedHash: hash(to), authority: "reviewed-config-read" }) +
  "\n";
const whole = record("0", String(MAX_REBINDS));
const folds = [
  { left: "nothing", files: {}, folds: true },
  { left: "an empty staged record", files: { [STAGED_REBIND]: "" }, folds: true },
  { left: "half a staged record", files: { [STAGED_REBIND]: whole.slice(0, 40) }, folds: true },
  { left: "the folded record", files: { [FOLDED_REBIND]: whole }, folds: true },
  { left: "an empty folded record", files: { [FOLDED_REBIND]: "" }, folds: false },
  { left: "half a folded record", files: { [FOLDED_REBIND]: whole.slice(0, 40) }, folds: false },
];
for (const [index, { left, files, folds: expected }] of folds.entries()) {
  const path = join(workspace, `fold-${index}`);
  windowsPrivateChild(path);
  const parent = directory(path);
  const texts: Record<string, string> = {};
  const put = (name: string, content: string) => {
    write(join(path, name), content, parent);
    if (name !== STAGED_REBIND) texts[name] = content;
  };
  try {
    put("claim.json", claim);
    for (let n = 1; n <= MAX_REBINDS; n++) put(rebindName(n), record(String(n - 1), String(n)));
    for (const [name, content] of Object.entries(files)) put(name, content);
  } catch (error) {
    failures.push(`fold over ${left}: not set up: ${message(error)}`);
    continue;
  }
  const before = readdirSync(path).sort().join();
  let refusal: string | undefined;
  try {
    foldRebinds(parent, texts);
  } catch (error) {
    refusal = message(error);
  }
  const after = readdirSync(path).sort().join();
  if (expected) {
    if (refusal !== undefined) failures.push(`fold over ${left}: refused: ${refusal}`);
    else if (after !== `claim.json,${rebindName(1)}`) failures.push(`fold over ${left}: left ${after}`);
    else if (windowsRead(join(path, rebindName(1)), 65536) !== whole) failures.push(`fold over ${left}: other bytes`);
  } else if (refusal === undefined || after !== before) failures.push(`fold over ${left}: not refused, or files gone`);
}

rmSync(workspace, { recursive: true, force: true });
process.stdout.write(JSON.stringify({ accepted, nearMisses, folds: folds.length, failures }) + "\n");
process.exitCode = failures.length ? 1 : 0;
