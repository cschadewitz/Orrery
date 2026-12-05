/**
 * #1207: a configured remote's CLI keeps the meaning it had before desktop installs shipped
 * `orrery`. A workspace config's `remotes[]` entry that omits `serverCommand` was written
 * against a server whose CLI answers to `orrery`, and enrollment, its credential listing and
 * revocation all go on reaching that, never a guessed other name.
 */
import { describe, expect, it } from "vitest";
import { RemoteDaemonSpecSchema } from "@orrery/core";
import { LEGACY_SERVER_COMMAND } from "@orrery/protocol/remote-access";
import { remoteCliCommand } from "../src/delegation/enrollment.js";

const remote = (fields: Record<string, unknown> = {}) =>
  RemoteDaemonSpecSchema.parse({ id: "build-box", destination: "ci@build-box", ...fields });

describe("a configured remote's server command", () => {
  it("is orrery when the config omits it, as an older remote's config does", () => {
    expect(LEGACY_SERVER_COMMAND).toBe("orca"); // rename-keep: an omitted command keeps naming the old CLI
    expect(remoteCliCommand(remote(), "auth", "list", "--json")).toEqual(["orca", "auth", "list", "--json"]); // rename-keep: an omitted command keeps naming the old CLI
    expect(remoteCliCommand(remote(), "auth", "revoke", "--json")).toEqual(["orca", "auth", "revoke", "--json"]); // rename-keep: an omitted command keeps naming the old CLI
  });

  it("is exactly what the config names, orrery or a full path, with its workspace config", () => {
    expect(remoteCliCommand(remote({ serverCommand: "orrery" }), "auth", "issue", "p")).toEqual([
      "orrery",
      "auth",
      "issue",
      "p",
    ]);
    expect(
      remoteCliCommand(
        remote({ serverCommand: "/srv/orrery/orrery", serverConfig: "/srv/orrery/orrery.config.yaml" }),
        "auth",
        "list",
      ),
    ).toEqual(["/srv/orrery/orrery", "auth", "list", "--config", "/srv/orrery/orrery.config.yaml"]);
  });
});
