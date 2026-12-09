/**
 * Native NTFS acceptance for the user-memory home on Windows (#1394, ADR 0012), run by
 * `.github/workflows/windows-user-memory-home.yml` (bundled by
 * `packages/app/scripts/build-user-memory-home-probe.js`) on a Windows runner AS A STANDARD USER,
 * beside the packaged first-run boundary, as the desktop app's daemon is.
 *
 * It opens the home exactly as `orrery serve` does (`daemonMemoryHome`), in this user's real
 * `%LOCALAPPDATA%`, writes, forgets and purges an entry, backs the home up and restores it into
 * a second place, then reads every entry's security descriptor back with PowerShell:
 *
 * - owner is this user, and every ACE is an Allow ACE for this user or SYSTEM only (so not
 *   Administrators, which the profile's own inherited ACL admits);
 * - the directories the boundary created (home, identity, and the restored home's three) carry a
 *   protected DACL; every other file and folder carries only ACEs inherited at creation.
 *
 * Refusals, each touching nothing: a home folder made by plain mkdir (inheriting the profile's
 * ACL); a good home whose owner file, then whose folder, was given an ACE for another account.
 *
 * Last, it lists the live home's files in `targets.json` in the shared folder the workflow names
 * (ORRERY_PROBE_SHARED), with a control file this user explicitly made readable by Everyone; the
 * second standard account (user-memory-home-other-account.ts) must read the control and nothing
 * of the home. Prints one JSON result; exits non-zero on failure.
 */
import { execFileSync } from "node:child_process";
import { lstatSync, mkdirSync, readdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import type { MemoryEntryInput, MemoryEventInput } from "@orrery/core";
import { openUserMemoryHome, restoreUserMemoryHome, USER_MEMORY_HOME } from "@orrery/store";
import { windowsPrivateChild } from "@orrery/protocol/first-run-fence";
import { daemonMemoryHome } from "../src/memory-home.js";
import { windowsPrivateCopy } from "../src/store-privacy.js";

const SYSTEM = "S-1-5-18";
const ADMINISTRATORS = "S-1-5-32-544";
const OWNER = "probe-owner";
const failures: string[] = [];
const check = (ok: boolean, message: string) => {
  if (!ok) failures.push(message);
};
const me = execFileSync("whoami", ["/user", "/fo", "csv", "/nh"], { encoding: "utf8" })
  .trim()
  .split(",")[1]!
  .replace(/"/g, "");
/** This user's own profile from the registry: the process inherits the launcher's environment. */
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
const local = join(profile, "AppData", "Local");
mkdirSync(local, { recursive: true });
const shared = process.env.ORRERY_PROBE_SHARED;
if (!shared) throw new Error("ORRERY_PROBE_SHARED is not set");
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
/** Windows PowerShell, with `paths` listed in the file $env:PROBE_PATHS names. */
function powershell(script: string, paths: string[]): string {
  const list = join(profile, "orrery-probe-paths.txt");
  writeFileSync(list, paths.join("\r\n"));
  return execFileSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", script], {
    encoding: "utf8",
    // Windows PowerShell cannot load its own modules with PowerShell 7's PSModulePath.
    env: {
      ...Object.fromEntries(Object.entries(process.env).filter(([key]) => key.toLowerCase() !== "psmodulepath")),
      PROBE_PATHS: list,
    },
    maxBuffer: 16 * 1024 * 1024,
  });
}
function descriptors(paths: string[]): Descriptor[] {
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
  return JSON.parse(powershell(script, paths)) as Descriptor[];
}
const walk = (root: string): string[] =>
  readdirSync(root).flatMap((name) => {
    const path = join(root, name);
    return lstatSync(path).isDirectory() ? [path, ...walk(path)] : [path];
  });
const grant = (path: string, sid: string) =>
  execFileSync("icacls", [path, "/grant", `*${sid}:(R)`], { stdio: "ignore" });
const refusal = (promise: Promise<unknown>) =>
  promise.then(
    () => "opened",
    (error: unknown) => (error as { code?: string }).code ?? (error instanceof Error ? error.message : "refused"),
  );

const added = (id: string, text: string): MemoryEventInput => ({
  type: "memory.added",
  origin: { kind: "person", actor: OWNER },
  payload: {
    entry: {
      id,
      kind: "preference",
      owner: { kind: "user", principal: OWNER },
      place: { kind: "everywhere" },
      text,
      sources: [{ kind: "statement", ref: OWNER }],
      trust: "stated",
      level: "L1",
      status: "active",
      visibility: "private",
      validFrom: "2026-12-07T00:00:00Z",
      supersedes: [],
      copies: [],
      origin: { kind: "person", actor: OWNER },
      createdAt: "2026-12-07T00:00:00Z",
      updatedAt: "2026-12-07T00:00:00Z",
    } satisfies MemoryEntryInput,
  },
});

// The daemon's own opener, in this user's real %LOCALAPPDATA%.
const opener = daemonMemoryHome(OWNER, { platform: "win32", env: { LOCALAPPDATA: local } });
if (!opener) throw new Error("no user-memory home for this account");
const homeDir = join(local, USER_MEMORY_HOME);
const home = await opener();
check(home.dir === homeDir, `home opened at ${home.dir}, expected ${homeDir}`);
await home.append(added("mem_keep", "probe kept entry"));
await home.append(added("mem_gone", "probe forgotten entry"));
await home.append({
  type: "memory.forgotten",
  origin: { kind: "person", actor: OWNER },
  payload: { entryId: "mem_gone" },
});
await home.purge("mem_gone");
const reopened = await opener();
check(reopened.id === home.id, "reopening gave another identity");
const state = await reopened.state();
check(state.entries.mem_keep?.text === "probe kept entry", "reopened home lost mem_keep");

// Backup into a boundary-made private folder, restore into an empty place.
const backups = join(profile, "orrery-home-probe-backups");
windowsPrivateChild(backups);
const backup = join(backups, "home.backup");
await home.backup(backup);
const restoredDir = join(local, `${USER_MEMORY_HOME}-restored`);
const restored = await restoreUserMemoryHome(backup, restoredDir, OWNER, { privacy: windowsPrivateCopy });
check(JSON.stringify(await restored.read()) === JSON.stringify(await home.read()), "restored journal differs");

// Every entry of both homes, and the backup.
const boundaryMade = new Set([
  homeDir,
  join(homeDir, "identity"),
  restoredDir,
  join(restoredDir, "identity"),
  join(restoredDir, "memory"),
  backups,
]);
const entries = descriptors([homeDir, ...walk(homeDir), restoredDir, ...walk(restoredDir), backups, backup]);
for (const entry of entries) {
  const where = entry.path.slice(profile.length);
  check(entry.owner === me, `${where}: owner ${entry.owner}, expected ${me}`);
  for (const rule of entry.rules) {
    check([me, SYSTEM].includes(rule.sid), `${where}: ACE for ${rule.sid}`);
    check(rule.type === "Allow", `${where}: ${rule.type} ACE`);
  }
  check(
    entry.rules.some((rule) => rule.sid === me),
    `${where}: no ACE for this user`,
  );
  if (boundaryMade.has(entry.path)) check(entry.protected, `${where}: DACL not protected`);
  else
    check(
      entry.rules.every((rule) => rule.inherited),
      `${where}: explicit ACE (not assigned at creation)`,
    );
}
// Why the profile's inherited ACL alone would not do: recorded, not required.
const [localAcl] = descriptors([local]);
const profileAdmits = [...new Set(localAcl!.rules.map((rule) => rule.sid))];

// Refusals. A home folder made by plain mkdir keeps the profile's inherited ACL.
const inherited = join(local, "orrery-home-probe-inherited", USER_MEMORY_HOME);
mkdirSync(inherited, { recursive: true });
const plain = await refusal(openUserMemoryHome(inherited, OWNER, { privacy: windowsPrivateCopy }));
check(plain === "MEMORY_INVALID", `home folder with the profile's inherited ACL: ${plain}`);
check(readdirSync(inherited).length === 0, "home folder with the profile's inherited ACL: something was written");
// A good home whose owner file another account can read.
const leakyFile = join(local, "orrery-home-probe-file", USER_MEMORY_HOME);
mkdirSync(join(leakyFile, ".."), { recursive: true });
await openUserMemoryHome(leakyFile, OWNER, { privacy: windowsPrivateCopy });
grant(join(leakyFile, "identity", "owner"), "S-1-1-0");
const file = await refusal(openUserMemoryHome(leakyFile, OWNER, { privacy: windowsPrivateCopy }));
check(file === "MEMORY_INVALID", `home whose owner file Everyone can read: ${file}`);
// A good home whose folder another account can read.
const leakyDir = join(local, "orrery-home-probe-dir", USER_MEMORY_HOME);
mkdirSync(join(leakyDir, ".."), { recursive: true });
await openUserMemoryHome(leakyDir, OWNER, { privacy: windowsPrivateCopy });
grant(leakyDir, "S-1-5-11");
const folder = await refusal(openUserMemoryHome(leakyDir, OWNER, { privacy: windowsPrivateCopy }));
check(folder === "MEMORY_INVALID", `home folder Authenticated Users can read: ${folder}`);
// The refusals repaired nothing: the ACEs given above are still there.
const [stillFile, stillDir] = descriptors([join(leakyFile, "identity", "owner"), leakyDir]);
check(
  stillFile!.rules.some((rule) => rule.sid === "S-1-1-0"),
  "a refused owner file's ACL was changed",
);
check(
  stillDir!.rules.some((rule) => rule.sid === "S-1-5-11"),
  "a refused home folder's ACL was changed",
);

// For the second account: what it must not read, and a control it must.
const control = join(local, "orrery-home-probe-control.txt");
writeFileSync(control, "control\n");
grant(control, "S-1-1-0");
const journal = join(homeDir, "memory", `${home.id}.jsonl`);
writeFileSync(
  join(shared, "targets.json"),
  JSON.stringify({
    control,
    home: homeDir,
    files: [
      journal,
      join(homeDir, "identity", "owner"),
      join(homeDir, "identity", "id"),
      join(homeDir, ".initialized"),
    ],
    backup,
  }),
);

if (elevated) failures.push("probe ran elevated; it must run as a standard user");
process.stdout.write(
  JSON.stringify(
    {
      user: me,
      elevated,
      checked: entries.length,
      profileAdmits,
      profileAdmitsAdministrators: profileAdmits.includes(ADMINISTRATORS),
      refusals: { plain, file, folder },
      failures,
    },
    null,
    2,
  ) + "\n",
);
process.exitCode = failures.length ? 1 : 0;
