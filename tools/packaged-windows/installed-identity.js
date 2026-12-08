/**
 * The installed identity of a packaged Windows build (#995 stage 3): which files its NSIS
 * installer lays down, as the app recomputes it over its own install directory
 * (`installedIdentity` in @orrery/protocol/update-go-back, read from its built dist/).
 *
 * `record` computes it over electron-builder's unpacked output (after signing, so the bytes
 * are the shipped ones) and appends it to the architecture's channel file as two flat keys,
 * which the app records with the download's provenance. `verify` recomputes it over an
 * installed directory and requires it to equal what a channel file says: the check that the
 * unpacked output really is what the installer lays down.
 *
 *   node tools/packaged-windows/installed-identity.js record --release <dir> --arch <x64|arm64>
 *   node tools/packaged-windows/installed-identity.js verify --installed <dir> --channel <file>
 */
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

const { parse } = createRequire(new URL("../../packages/app/package.json", import.meta.url))("yaml");

const ARCHES = { x64: "win-unpacked", arm64: "win-arm64-unpacked" };
const SHA512 = /^[A-Za-z0-9+/]{86}==$/;

/** The built protocol module; tests pass the source module instead. */
const builtProtocol = () => import("../../packages/protocol/dist/update-go-back.js");

/** The channel file's text with the identity appended; refuses one that already carries any of it. */
export function withInstalledIdentity(text, identity, keys) {
  if (!SHA512.test(identity?.sha512 ?? "") || !Number.isSafeInteger(identity?.files) || identity.files < 1)
    throw new Error("Not an installed identity");
  const existing = parse(text);
  if (!existing || typeof existing !== "object" || typeof existing.version !== "string")
    throw new Error("Not a channel file");
  if (keys.sha512 in existing || keys.files in existing)
    throw new Error("The channel file already has an installed identity");
  const result = `${text.endsWith("\n") ? text : `${text}\n`}${keys.sha512}: ${identity.sha512}\n${keys.files}: ${identity.files}\n`;
  // Read back as the updater reads it: everything before is unchanged, the identity is exact.
  const read = parse(result);
  if (read[keys.sha512] !== identity.sha512 || read[keys.files] !== identity.files)
    throw new Error("The installed identity does not read back");
  for (const [key, value] of Object.entries(existing))
    if (JSON.stringify(read[key]) !== JSON.stringify(value)) throw new Error(`Appending changed ${key}`);
  return result;
}

/** The one channel file electron-builder wrote for `arch` (latest- or prerelease-). */
export function channelFile(release, arch) {
  const names = readdirSync(release).filter(
    (name) => name === `latest-${arch}.yml` || name === `prerelease-${arch}.yml`,
  );
  if (names.length !== 1) throw new Error(`Expected one channel file for ${arch} in ${release}, found ${names.length}`);
  return join(release, names[0]);
}

export async function record(release, arch, protocol = builtProtocol) {
  if (!Object.hasOwn(ARCHES, arch)) throw new Error(`Unknown architecture ${arch}`);
  const { installedIdentity, INSTALLED_IDENTITY_FEED_KEYS } = await protocol();
  const identity = await installedIdentity(join(release, ARCHES[arch]));
  if (!identity) throw new Error(`No installed identity for ${join(release, ARCHES[arch])}`);
  const file = channelFile(release, arch);
  writeFileSync(file, withInstalledIdentity(readFileSync(file, "utf8"), identity, INSTALLED_IDENTITY_FEED_KEYS));
  return { file, identity };
}

export async function verify(installed, channel, protocol = builtProtocol) {
  const { installedIdentity, INSTALLED_IDENTITY_FEED_KEYS, feedInstalledIdentity } = await protocol();
  const expected = feedInstalledIdentity(parse(readFileSync(channel, "utf8")) ?? {});
  if (!expected) throw new Error(`${channel} has no installed identity`);
  const actual = await installedIdentity(installed);
  if (!actual) throw new Error(`No installed identity for ${installed}`);
  if (actual.sha512 !== expected.sha512 || actual.files !== expected.files)
    throw new Error(
      `${installed} is not the build ${channel} describes: ${actual.files} files ${actual.sha512}, expected ` +
        `${expected.files} files ${expected.sha512} (${INSTALLED_IDENTITY_FEED_KEYS.sha512})`,
    );
  return actual;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [command, ...rest] = process.argv.slice(2);
  const { values } = parseArgs({
    args: rest,
    options: {
      release: { type: "string" },
      arch: { type: "string" },
      installed: { type: "string" },
      channel: { type: "string" },
    },
  });
  try {
    if (command === "record" && values.release && values.arch) {
      const { file, identity } = await record(values.release, values.arch);
      console.log(`${file}: ${identity.files} files, ${identity.sha512}`);
    } else if (command === "verify" && values.installed && values.channel) {
      const identity = await verify(values.installed, values.channel);
      console.log(`${values.installed} matches ${values.channel}: ${identity.files} files, ${identity.sha512}`);
    } else {
      console.error(
        "usage: installed-identity.js record --release DIR --arch x64|arm64 | verify --installed DIR --channel FILE",
      );
      process.exitCode = 2;
    }
  } catch (error) {
    console.error(`::error::${error instanceof Error ? error.message : String(error)}`);
    process.exitCode = 1;
  }
}
