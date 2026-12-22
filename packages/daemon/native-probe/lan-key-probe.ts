/**
 * Native NTFS acceptance for the dashboard's local network key on Windows (#2330), run by
 * `.github/workflows/windows-dashboard-lan-key.yml` (bundled by `packages/app/scripts/build-judge-budget-probe.js`)
 * on a Windows runner AS A STANDARD USER, beside the packaged first-run boundary, as the daemon bundle is laid out.
 * It checks:
 *
 * 1. Kept: in a workspace made with plain directories under this user's profile (as `orrery serve` leaves one),
 *    the first start writes the pair into `auth\dashboard-lan`, and that directory and both files are owned by
 *    this user, with Allow ACEs for this user or SYSTEM only, and a protected DACL on the directory.
 * 2. Reused: a second start (a restart) reads the same pair: same fingerprint, nothing made.
 * 3. Replaced: a start for other names makes a new pair there, kept again.
 * 4. Refused: a key file that grants Everyone stops the start, and the files are left as they were.
 * 5. Not kept: a workspace under a folder Everyone may change keeps no key: the start makes a pair in memory only
 *    and creates nothing.
 *
 * Prints one JSON receipt; exits non-zero on failure.
 */
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { existsSync, lstatSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import {
  LAN_CERT_FILE,
  LAN_KEY_FILE,
  LAN_WINDOWS_DIRECTORY,
  lanCertificate,
} from "../src/dashboard/lan-certificate.js";

/** This user's own profile from the registry: the process inherits the launcher's USERPROFILE. */
function profileOf(sid: string): string {
  const text = execFileSync(
    "reg",
    ["query", `HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\ProfileList\\${sid}`, "/v", "ProfileImagePath"],
    { encoding: "utf8" },
  );
  const match = /ProfileImagePath\s+REG_(?:EXPAND_)?SZ\s+(.+)/.exec(text);
  if (!match) throw new Error(`no profile for ${sid}`);
  return match[1]!.trim().replace(/%SystemDrive%/i, process.env.SystemDrive ?? "C:");
}
const me = execFileSync("whoami", ["/user", "/fo", "csv", "/nh"], { encoding: "utf8" })
  .trim()
  .split(",")[1]!
  .replace(/"/g, "");
const profile = profileOf(me);

const failures: string[] = [];
const check = (ok: boolean, message: string) => {
  if (!ok) failures.push(message);
};
const SYSTEM = "S-1-5-18";
const elevated = (() => {
  try {
    execFileSync("net", ["session"], { stdio: "ignore" });
    return true;
  } catch {
    return false;
  }
})();

interface Descriptor {
  path: string;
  owner: string;
  protected: boolean;
  rules: { sid: string; inherited: boolean; type: string }[];
}
function descriptors(paths: string[]): Descriptor[] {
  const list = join(profile, "orrery-lan-key-probe-paths.txt");
  writeFileSync(list, paths.join("\r\n"));
  const script = `
$ErrorActionPreference = 'Stop'
$sid = [System.Security.Principal.SecurityIdentifier]
$out = foreach ($p in (Get-Content -LiteralPath $env:PROBE_PATHS)) {
  $acl = Get-Acl -LiteralPath $p
  [pscustomobject]@{
    path = [string]$p
    owner = $acl.GetOwner($sid).Value
    protected = $acl.AreAccessRulesProtected
    rules = @($acl.GetAccessRules($true, $true, $sid) | ForEach-Object {
      [pscustomobject]@{ sid = $_.IdentityReference.Value; inherited = $_.IsInherited; type = "$($_.AccessControlType)" } })
  }
}
ConvertTo-Json -InputObject @($out) -Depth 5 -Compress`;
  const text = execFileSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", script], {
    encoding: "utf8",
    env: {
      ...Object.fromEntries(Object.entries(process.env).filter(([key]) => key.toLowerCase() !== "psmodulepath")),
      PROBE_PATHS: list,
    },
    maxBuffer: 16 * 1024 * 1024,
  });
  return JSON.parse(text) as Descriptor[];
}
const grantEveryone = (path: string) => execFileSync("icacls", [path, "/grant", "*S-1-1-0:(R)"], { stdio: "ignore" });

/** An `orrery serve` workspace's auth directory: plain directories, as Node makes them. */
function authDirectory(root: string): string {
  const workspace = join(root, `orrery-lan-key-probe-${randomUUID()}`);
  const auth = join(workspace, "auth");
  mkdirSync(auth, { recursive: true });
  return auth;
}
const SUBJECT = { addresses: ["192.168.1.20"], names: ["orrery.lan"] };
const OTHER = { addresses: ["192.168.1.20"], names: ["orrery.lan", "desk.lan"] };
const steps: Record<string, unknown> = {};

// 1 to 3. Kept, reused, replaced.
const auth = authDirectory(join(profile, "AppData", "Local"));
const home = join(auth, LAN_WINDOWS_DIRECTORY);
const files = [join(home, LAN_KEY_FILE), join(home, LAN_CERT_FILE)];
{
  const first = lanCertificate(auth, SUBJECT);
  steps.first = { kept: first.kept, made: first.made, fingerprint: first.fingerprint };
  check(first.kept === "file" && first.made, `first start: ${first.kept}, made ${first.made}`);
  for (const file of files) check(existsSync(file), `first start: ${file} missing`);
  if (files.every((file) => existsSync(file))) {
    for (const entry of descriptors([home, ...files])) {
      check(entry.owner === me, `${entry.path}: owner ${entry.owner}`);
      for (const rule of entry.rules) {
        check([me, SYSTEM].includes(rule.sid), `${entry.path}: ACE for ${rule.sid}`);
        check(rule.type === "Allow", `${entry.path}: ${rule.type} ACE`);
      }
      if (lstatSync(entry.path).isDirectory()) check(entry.protected, `${entry.path}: DACL not protected`);
    }
    for (const file of files) check(statSync(file).nlink === 1, `${file}: hard-linked`);
  }

  const again = lanCertificate(auth, SUBJECT);
  steps.restart = { kept: again.kept, made: again.made, fingerprint: again.fingerprint };
  check(again.kept === "file" && !again.made, `restart: ${again.kept}, made ${again.made}`);
  check(again.fingerprint === first.fingerprint, "restart: the fingerprint changed");

  const renamed = lanCertificate(auth, OTHER);
  steps.renamed = { kept: renamed.kept, made: renamed.made, fingerprint: renamed.fingerprint };
  check(renamed.kept === "file" && renamed.made, `other names: ${renamed.kept}, made ${renamed.made}`);
  check(renamed.fingerprint !== first.fingerprint, "other names: the fingerprint did not change");
  const reread = lanCertificate(auth, OTHER);
  check(!reread.made && reread.fingerprint === renamed.fingerprint, "other names: not reused on the next start");
}

// 4. A key file open to Everyone stops the start and is left as it was.
{
  const before = files.map((file) => readFileSync(file, "utf8"));
  grantEveryone(files[0]!);
  let refused = "";
  try {
    lanCertificate(auth, OTHER);
  } catch (error) {
    refused = (error as Error).message;
  }
  steps.shared = { refused };
  check(/not private/.test(refused), `key open to Everyone: not refused (${refused || "started"})`);
  check(
    files.every((file, i) => readFileSync(file, "utf8") === before[i]),
    "key open to Everyone: the files were changed",
  );
}

// 5. Under a folder Everyone may change, nothing is kept.
{
  const open = join(profile, `orrery-lan-key-open-${randomUUID()}`);
  mkdirSync(open);
  execFileSync("icacls", [open, "/grant", "*S-1-1-0:(OI)(CI)(M)"], { stdio: "ignore" });
  const shared = authDirectory(open);
  const made = lanCertificate(shared, SUBJECT);
  steps.open = { kept: made.kept, made: made.made };
  check(made.kept === "memory", `under a folder Everyone may change: kept ${made.kept}`);
  check(
    !existsSync(join(shared, LAN_WINDOWS_DIRECTORY)),
    "under a folder Everyone may change: a key directory was created",
  );
  rmSync(open, { recursive: true, force: true });
}

if (elevated) failures.push("probe ran elevated; it must run as a standard user");
process.stdout.write(
  JSON.stringify(
    { schema: "orrery-dashboard-lan-key-windows-receipt/1", user: me, elevated, steps, failures },
    null,
    2,
  ) + "\n",
);
process.exitCode = failures.length ? 1 : 0;
