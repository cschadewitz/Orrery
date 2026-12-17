/**
 * Where the daemon opens its owner's user-memory home (#1394, experimental flag `project-memory`;
 * ADR 0012), and with which protection: on Windows through the packaged first-run boundary
 * (`windowsPrivateCopy`), which creates the home with a protected owner-only DACL and checks it
 * on every open; on POSIX with owner-only modes. `undefined` when the account has no home.
 *
 * `.github/workflows/windows-user-memory-home.yml` runs this exact opener natively on Windows as
 * a standard user (packages/cli/native-probe/user-memory-home-probe.ts).
 */
import {
  openUserMemoryHome,
  userMemoryHomeDir,
  type UserMemoryHome,
  type UserMemoryHomeEnvironment,
} from "@orrery/store";
import { storePrivacy } from "./store-privacy.js";

export function daemonMemoryHome(
  owner: string,
  environment: UserMemoryHomeEnvironment = {},
): (() => Promise<UserMemoryHome>) | undefined {
  const dir = userMemoryHomeDir(environment);
  if (!dir) return undefined;
  const privacy = storePrivacy(environment.platform);
  return () => openUserMemoryHome(dir, owner, privacy ? { privacy } : {});
}
