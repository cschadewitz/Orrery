/**
 * Windows' own identity of this start and this machine, read from the registry. Both are used
 * where Linux uses `/proc/sys/kernel/random/boot_id` and `/etc/machine-id`: the backup slots of
 * the store carryover (store-format-carryover.ts) and the owner tokens of file locks (#947).
 */
import { execFileSync } from "node:child_process";

const BOOT_ID_KEY = "HKLM\\SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Memory Management\\PrefetchParameters";
const MACHINE_GUID_KEY = "HKLM\\SOFTWARE\\Microsoft\\Cryptography";

function regQuery(key: string, value: string): string | undefined {
  try {
    return execFileSync("reg", ["query", key, "/v", value], { encoding: "utf8", windowsHide: true, timeout: 10_000 });
  } catch {
    return undefined;
  }
}

/** Windows' boot counter (`BootId`), which Windows increases on every start, or `undefined`. */
export function windowsBootId(): number | undefined {
  const match = /BootId\s+REG_DWORD\s+0x([0-9a-f]+)/i.exec(regQuery(BOOT_ID_KEY, "BootId") ?? "");
  return match ? Number.parseInt(match[1]!, 16) : undefined;
}

/** This installation's `MachineGuid` (set at setup, stable across starts), lower case, or `undefined`. */
export function windowsMachineGuid(): string | undefined {
  const match = /MachineGuid\s+REG_SZ\s+([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})/i.exec(
    regQuery(MACHINE_GUID_KEY, "MachineGuid") ?? "",
  );
  return match ? match[1]!.toLowerCase() : undefined;
}
