/**
 * The arithmetic behind Settings › Devices (#472): where the phone will reach the daemon, what
 * a device may see in words, its state as a glyph and a word, and the QR code's modules. Plain
 * functions, so `devices-model.test.ts` covers them without a screen.
 */
import qrcode from "qrcode-generator";
import { HOST_AGENT_STATE_PRESENTATION, STATE_VIEW_PRESENTATION, STATUS_PRESENTATION } from "@orrery/design";
import {
  PairingEndpointSchema,
  type DevicePolicy,
  type ProtocolError,
  type DeviceScope,
  type DeviceView,
  type PairingView,
} from "@orrery/protocol";
import type { DaemonTargetSnapshot } from "../../../src/daemon-connection.js";
import { counted } from "../ui/count.js";
import { formatRelative } from "../ui/format-time.js";

/**
 * The address to offer for the payload: the origin of the daemon this app is connected to, when
 * that is an `https://` URL of its own (a Linux host's tailnet ingress behind `tailscale serve`
 * is the case this is for). A profile's URL is the local end of an SSH tunnel and a loopback
 * URL is this computer: neither is where a phone can reach the daemon, so there is no guess.
 */
export function suggestedEndpoint(target: DaemonTargetSnapshot | undefined): string {
  if (!target || target.profile) return "";
  try {
    const url = new URL(target.url);
    return url.protocol === "https:" ? url.origin : "";
  } catch {
    return "";
  }
}

/**
 * Why an address cannot go into a pairing, or `undefined` when it can. Stricter than the
 * protocol, which also takes plain `http` on loopback: a phone never reaches this computer's
 * loopback, so from here only an `https` origin makes sense.
 */
export function endpointProblem(value: string): string | undefined {
  const text = value.trim();
  if (text === "") return "Enter the address the phone reaches this daemon at.";
  let url: URL;
  try {
    url = new URL(text);
  } catch {
    return "Enter a whole address, starting with https://.";
  }
  if (url.protocol !== "https:") return "The phone connects over HTTPS only. Enter an https:// address.";
  if (url.origin !== text) return "Enter the address alone, with no path, query or trailing slash.";
  if (!PairingEndpointSchema.safeParse(text).success) return "That address is too long.";
  return undefined;
}

/** What a device may be shown, as one sentence. */
export function scopeSummary(scope: DeviceScope, policy: DevicePolicy): string {
  const runs = scope.runs === "all" ? "every run" : "only the runs its person started";
  const workflows = scope.workflows === "*" ? "in every workflow" : `in ${counted(scope.workflows.length, "workflow")}`;
  const mode = policy.mode === "read-only" ? "Reads only" : "Reads and sends commands";
  return `${mode}: ${runs} ${workflows}.`;
}

/** What allowing commands means, said beside the control that allows them (#476). */
export const COMMANDS_CONSEQUENCE =
  "This phone can answer waiting decisions and cancel runs. Each command needs Face ID on the phone.";

/** Why a phone without a confirmation key cannot be allowed commands: it signs nothing it could confirm with. */
export const NO_CONFIRM_KEY = "Pair this phone again with the latest app to allow commands.";

/**
 * A device's mode and its confirmation key, in words: whether commands are allowed, and whether
 * the phone registered the Face ID key each command is confirmed with (protocol 2.124).
 */
export function commandsLine(device: Pick<DeviceView, "policy" | "confirmKeyFingerprint">): string {
  const key = device.confirmKeyFingerprint !== undefined;
  if (device.policy.mode === "commands")
    return key
      ? "Commands allowed, each confirmed with Face ID on the phone."
      : "Commands allowed, but the phone registered no confirmation key, so the daemon refuses its commands.";
  return key
    ? "Read-only. The phone registered a Face ID confirmation key."
    : "Read-only. The phone registered no confirmation key when it paired.";
}

/**
 * The whole policy to send for a new mode. `devices.setPolicy` replaces the policy, so what the
 * owner granted besides the mode (artifact bodies) is named again rather than withdrawn. The
 * launch catalog is reserved and never stored, so it is never sent.
 */
export function policyWithMode(policy: DevicePolicy, mode: DevicePolicy["mode"]): DevicePolicy {
  return { mode, artifactBodies: policy.artifactBodies ?? "none" };
}

/** A refused policy change, in plain words. The daemon's own message is the last resort. */
export function policyRefusal(error: ProtocolError): string {
  if (error.details?.reason === "no-confirm-key") return `This phone registered no confirmation key. ${NO_CONFIRM_KEY}`;
  switch (error.code) {
    case "NOT_SUPPORTED":
      return "This daemon does not take commands from phones, so the phone stays read-only.";
    case "DEVICE_NOT_FOUND":
      return "This phone is no longer paired with this daemon. Refresh the list.";
    case "AUTH_FORBIDDEN":
      return "This app's credential cannot change what a phone may do. That needs devices.manage, which only the owner credential holds.";
    default:
      return `The change was not made: ${error.message}`;
  }
}

/**
 * A device's state as a plain chip: a word and a glyph, never colour alone (rule 4). Not a run
 * status, so not a `StatusChip`; the glyphs are reused from the states that mean the same
 * (signed in, stale, cancelled), so nothing new goes into the symbol faces.
 */
export const DEVICE_STATE: Record<DeviceView["state"], { word: string; glyph: string }> = {
  active: { word: "active", glyph: HOST_AGENT_STATE_PRESENTATION["signed-in"].glyph },
  expired: { word: "expired", glyph: STATUS_PRESENTATION.stale.glyph },
  revoked: { word: "revoked", glyph: STATUS_PRESENTATION.cancelled.glyph },
};

/**
 * A pairing in progress, the same way. `claimed` is the one that waits on the person at this
 * screen, so it takes the waiting glyph.
 */
export const PAIRING_STATE: Record<PairingView["state"], { word: string; glyph: string }> = {
  open: { word: "waiting for the phone", glyph: STATE_VIEW_PRESENTATION.empty.glyph ?? "" },
  claimed: { word: "compare the code", glyph: STATUS_PRESENTATION.waiting.glyph },
  confirmed: { word: "confirmed", glyph: HOST_AGENT_STATE_PRESENTATION["signed-in"].glyph },
};

/** `123456` as `123 456`: two groups a person reads off one screen and finds on the other. */
export function groupedCode(code: string): string {
  return `${code.slice(0, 3)} ${code.slice(3)}`;
}

/** When the device last reached the daemon, or that it never has. */
export function lastSeenLine(device: DeviceView, now: Date): string {
  return device.lastSeenAt
    ? `Last seen ${formatRelative(new Date(device.lastSeenAt), now)}`
    : "Not seen since it was paired";
}

/** The device's platform and app version, as it reported them when it claimed. */
export function platformLine(device: { platform: string; appVersion: string }): string {
  return `${device.platform} ${device.appVersion}`;
}

/** Modules of quiet zone around the code, as the QR specification asks. */
export const QUIET_ZONE = 4;

/**
 * The QR code for a pairing payload: its edge in modules, quiet zone included, and one SVG path
 * that draws every dark module as a unit square. Error correction M, which a phone screen reads
 * comfortably, at the smallest version the payload fits. The text is the payload's JSON, so it
 * is ASCII and byte mode carries it as it is.
 */
export function qrModules(text: string): { size: number; path: string } {
  const code = qrcode(0, "M");
  code.addData(text, "Byte");
  code.make();
  const count = code.getModuleCount();
  const parts: string[] = [];
  for (let row = 0; row < count; row++)
    for (let col = 0; col < count; col++)
      if (code.isDark(row, col)) parts.push(`M${col + QUIET_ZONE} ${row + QUIET_ZONE}h1v1h-1z`);
  return { size: count + QUIET_ZONE * 2, path: parts.join("") };
}
