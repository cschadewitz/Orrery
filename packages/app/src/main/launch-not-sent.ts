/** A guided launch refused before anything was sent, and what holds it when an earlier start does (#2595). */
import { LAUNCH_NOT_SENT_CODE, type HeldLaunch } from "../bridge.js";
import { DaemonClientError } from "../client/daemon-client.js";

/**
 * Certain, unlike a failed send: no launch and no retained intent exists for the refused review, so the
 * screen may let the draft be changed and launched again.
 */
export class LaunchNotSent extends Error {
  override readonly name = "LaunchNotSent";
  constructor(
    message: string,
    readonly held?: HeldLaunch,
    options?: ErrorOptions,
  ) {
    super(message, options);
  }
}
/** The refusal for any error thrown before the review was retained. */
export function notSent(error: unknown): LaunchNotSent {
  if (error instanceof LaunchNotSent) return error;
  // The daemon's own text can quote inputs, so it is not repeated here.
  if (error instanceof DaemonClientError)
    return new LaunchNotSent(
      error.error.code === "AUTH_FORBIDDEN"
        ? "Current authorization refused the launch, so nothing was sent."
        : "The daemon could not check this launch, so nothing was sent. Check the connection, then review and launch again.",
      undefined,
      { cause: error },
    );
  return new LaunchNotSent(`${error instanceof Error ? error.message : String(error)} Nothing was sent.`, undefined, {
    cause: error,
  });
}
/** The bridge shape of the refusal; anything else is left to the other mappings. */
export function launchNotSentBridgeError(
  error: unknown,
): { code: typeof LAUNCH_NOT_SENT_CODE; message: string; details: { held?: HeldLaunch } } | undefined {
  if (!(error instanceof LaunchNotSent)) return undefined;
  return {
    code: LAUNCH_NOT_SENT_CODE,
    message: error.message,
    details: error.held === undefined ? {} : { held: error.held },
  };
}
