/**
 * `mobile.pushRegister` and `mobile.pushUnregister` (#475, protocol 2.123): an enrolled device
 * stores or removes its own push address, and nothing else. The address is an APNs device token
 * or, from #1848, an FCM registration token; a token is where an alert goes, never who may read.
 *
 * The caller is the device the transport verified, re-read now through the read facade's
 * authority (a live credential holding `mobile.read`, an enrollment on record that names it),
 * before the parameters are read and again inside the address file's lock. The only enrollment
 * either method can touch is the caller's own: no parameter names one. Failures are the read
 * facade's fixed errors, so a refusal never repeats a token back.
 */
import { MobilePushRegisterParamsSchema, MobilePushUnregisterParamsSchema } from "@orrery/protocol";
import type { MobilePushRegisterResult, MobilePushUnregisterResult } from "@orrery/protocol";
import { mobileError, sanitizeMobileError, type MobileReadAuthority, type MobileViewer } from "../mobile-facade.js";
import type { PushAddressBook } from "./addresses.js";
import type { PushAddress } from "./provider.js";

export interface MobilePushRegistrationOptions {
  addresses: PushAddressBook;
  now?: (() => Date) | undefined;
}

export class MobilePushRegistration {
  private readonly now: () => Date;

  constructor(private readonly opts: MobilePushRegistrationOptions) {
    this.now = opts.now ?? (() => new Date());
  }

  async register(raw: unknown, authority: MobileReadAuthority): Promise<MobilePushRegisterResult> {
    try {
      const viewer = authority.current();
      const params = MobilePushRegisterParamsSchema.safeParse(raw ?? {});
      if (!params.success) throw mobileError("PROTOCOL_MESSAGE");
      // An APNs register may leave `provider` out; an FCM one names it (#1848). Either way the
      // address replaces whatever this enrollment had, and is all that is written.
      const p = params.data;
      const address: PushAddress =
        p.provider === "fcm"
          ? { provider: "fcm", token: p.token, topic: p.topic }
          : { provider: "apns", token: p.token, environment: p.environment, topic: p.topic };
      await this.opts.addresses.register(viewer.enrollmentId, address, this.now(), () => same(viewer, authority));
      return { registered: true };
    } catch (error) {
      throw sanitizeMobileError(error);
    }
  }

  async unregister(raw: unknown, authority: MobileReadAuthority): Promise<MobilePushUnregisterResult> {
    try {
      const viewer = authority.current();
      if (!MobilePushUnregisterParamsSchema.safeParse(raw ?? {}).success) throw mobileError("PROTOCOL_MESSAGE");
      const unregistered = await this.opts.addresses.unregister(viewer.enrollmentId, () => same(viewer, authority));
      return { unregistered };
    } catch (error) {
      throw sanitizeMobileError(error);
    }
  }
}

/** The caller is still the device it was when the call began, or the call is refused. */
function same(viewer: MobileViewer, authority: MobileReadAuthority): void {
  const latest = authority.current();
  if (
    latest.enrollmentId !== viewer.enrollmentId ||
    latest.principal.credentialId !== viewer.principal.credentialId ||
    latest.principal.id !== viewer.principal.id
  )
    throw mobileError("AUTH_FORBIDDEN");
}
