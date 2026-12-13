#!/usr/bin/env node
/**
 * Pick the one uninstall entry a Windows install left, for Release (accept Windows arm64).
 *
 *   node tools/deploy/windows-uninstall-entry.js predecessor|candidate < entries.json
 *
 * stdin is the JSON of every per-user uninstall entry (`DisplayName`, `DisplayVersion`,
 * `DisplayIcon`), as PowerShell's ConvertTo-Json writes it. Entries named for the app under
 * either name count: exactly one must remain, so a leftover entry beside the new one fails.
 * A release from before the rename registers its entry under the old name, which is accepted
 * only for the predecessor; the candidate's sole entry must carry the current name. Prints the
 * chosen entry as JSON, or exits 1 with the reason.
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const CURRENT = "Orrery";
const LEGACY = "ORCA"; // rename-keep: the uninstall entry a 0.8.x install registers

/** The entry for `role` ("predecessor" or "candidate") among `entries`, or throws why not. */
export function pickEntry(entries, role) {
  if (role !== "predecessor" && role !== "candidate") throw new Error(`unknown role ${role}`);
  const list = Array.isArray(entries) ? entries : entries ? [entries] : [];
  const named = (entry, prefix) => typeof entry?.DisplayName === "string" && entry.DisplayName.startsWith(prefix);
  const ours = list.filter((entry) => named(entry, CURRENT) || named(entry, LEGACY));
  if (ours.length !== 1) throw new Error(`expected one Orrery uninstall entry, found ${ours.length}`);
  const [entry] = ours;
  if (role === "candidate" && !named(entry, CURRENT))
    throw new Error(`the candidate's uninstall entry is "${entry.DisplayName}", not ${CURRENT}`);
  return entry;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  try {
    const entries = JSON.parse(readFileSync(0, "utf8") || "[]");
    process.stdout.write(JSON.stringify(pickEntry(entries, process.argv[2])) + "\n");
  } catch (error) {
    console.error(`::error::${error.message}`);
    process.exit(1);
  }
}
