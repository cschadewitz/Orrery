// TEMPORARY: each part of the packaged Mac app's protected startup, with the errors it swallows.
// ELECTRON_RUN_AS_NODE=1 /Applications/Orrery.app/Contents/MacOS/Orrery debug-startup.mjs
import { mkdtempSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { createRequire } from "node:module";
import { execFileSync } from "node:child_process";
const resources = "/Applications/Orrery.app/Contents/Resources";
if (!process.resourcesPath) process.resourcesPath = resources;
const main = `${resources}/app.asar/dist/main`;
const load = (path) => import(pathToFileURL(path).href);
const step = async (name, run) => {
  try {
    const value = await run();
    console.log("ok  ", name, typeof value === "object" ? JSON.stringify(value)?.slice(0, 600) : value);
    return value;
  } catch (error) {
    console.log("FAIL", name, error?.stack ?? error, error?.cause ?? "");
  }
};
console.log(process.arch, process.versions.electron, process.resourcesPath);
const root = mkdtempSync("/private/tmp/orrery-debug-");
const profile = `${root}/profile`;
execFileSync("/bin/mkdir", ["-m", "700", profile]);
const control = `${profile}-native-replacement`;
const addon = `${resources}/native/diagnostics/darwin-${process.arch}/diagnostics_storage.node`;
await step("dlopen", () => Object.keys(createRequire(import.meta.url)(addon)));
const namespace = await step("import namespace", () => load(`${main}/mac-update-namespace.js`));
const storage = await step("import storage", () => load(`${main}/mac-replacement-storage.js`));
const window = await step("import window", () => load(`${resources}/app.asar/node_modules/@orrery/protocol/dist/update-window.js`));
const fence = await load(`${resources}/app.asar/node_modules/@orrery/protocol/dist/first-run-fence.js`);
await step("df", () => execFileSync("/bin/df", ["-P", profile], { encoding: "utf8", env: {} }));
await step("diskutil", () => {
  const device = fence.fenceDevice(execFileSync("/bin/df", ["-P", profile], { encoding: "utf8", env: {} }));
  const started = Date.now();
  const text = execFileSync("/usr/sbin/diskutil", ["info", "-plist", device], { encoding: "utf8", env: {} });
  return `${Date.now() - started} ms ${text.match(/<key>(Internal|FilesystemType|MountPoint|VirtualOrPhysical|BusProtocol)<\/key>\s*<.*>/g)?.join(" ")}`;
});
await step("volume", () => fence.assertFenceVolume(profile) ?? "accepted");
await step("boot", () => Object.keys(fence.fenceBoot()));
await step("provision", () => namespace.provisionMacUpdateNamespace(control, [profile]));
await step("inspect", () => window.inspectUpdateWindowRoots(control));
const native = await step("load journal storage", () => storage.loadNativeMacReplacementStorage(`${control}/journal`));
await step("verifyRoot", () => native.native.verifyRoot(`${control}/journal`));
await step("acquire", () => native.native.acquire(`${control}/journal`));
await step("readdir", () => native.files.readdir(`${control}/journal`));
await step("enter writer", async () => (await window.enterUpdateWriter(profile))?.check());
await step("admission", () => window.updateAdmissionOpen(profile));
console.log(execFileSync("/bin/ls", ["-laeR@", root], { encoding: "utf8" }));
process.exit(0);
