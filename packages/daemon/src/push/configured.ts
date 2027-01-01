/**
 * The push provider `orrery serve` sends through (#475), from the config's `mobile.push`
 * section. Secrets are read here, from the files the section names, never from config text: the
 * relay credential for `relay`, the `.p8` key for `apns`. A relative path is resolved against
 * the config file's directory.
 *
 * A relay credential file must hold one relay token and nothing else, so a config that points
 * the credential at some other file cannot send that file's contents to the relay URL.
 */
import { readFileSync } from "node:fs";
import { isAbsolute, resolve } from "node:path";
import type { MobilePushConfig } from "@orrery/core";
import { ApnsDirectProvider } from "./apns.js";
import type { PushProvider } from "./provider.js";
import { RELAY_CREDENTIAL, RelayPushProvider } from "./relay.js";

/** The configured provider, or undefined for none. Throws, naming the field, if it cannot be built. */
export function configuredPushProvider(
  config: MobilePushConfig | undefined,
  configDir: string,
): PushProvider | undefined {
  if (!config || config.provider === "none") return undefined;
  const at = (path: string) => (isAbsolute(path) ? path : resolve(configDir, path));
  const read = (field: string, path: string) => {
    try {
      return readFileSync(at(path), "utf8");
    } catch {
      throw new Error(`mobile.push.${field}: cannot read the file it names`);
    }
  };
  if (config.provider === "relay") {
    const credential = read("credentialFile", config.credentialFile).trim();
    if (!RELAY_CREDENTIAL.test(credential))
      throw new Error("mobile.push.credentialFile: the file must hold one relay token and nothing else");
    return new RelayPushProvider({ url: config.url, credential });
  }
  const key = read("keyFile", config.keyFile);
  try {
    return new ApnsDirectProvider({ key, keyId: config.keyId, teamId: config.teamId, topic: config.topic });
  } catch {
    throw new Error("mobile.push.keyFile: the file is not an APNs auth key (a P-256 PKCS#8 PEM)");
  }
}
