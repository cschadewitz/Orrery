/**
 * The `fake` push provider (#475): records every alert it is asked to send, with the payload a
 * real adapter would put on the wire, and answers from a script. Tests use it to see exactly
 * what would have left the daemon; nothing here opens a connection.
 */
import type { MobilePushPayload } from "@orrery/protocol";
import { renderPushPayload, type PushProvider, type PushSend, type PushSendResult } from "./provider.js";

export interface FakePushSend {
  request: PushSend;
  payload: MobilePushPayload;
}

export class FakePushProvider implements PushProvider {
  readonly name = "fake";
  readonly sent: FakePushSend[] = [];
  private readonly script: (PushSendResult | Error)[] = [];

  /** Answer the next sends with these, in order; once they run out, every send is accepted. */
  answer(...results: (PushSendResult | Error)[]): this {
    this.script.push(...results);
    return this;
  }

  send(request: PushSend): Promise<PushSendResult> {
    this.sent.push({ request: structuredClone(request), payload: renderPushPayload(request) });
    const next = this.script.shift();
    if (next instanceof Error) return Promise.reject(next);
    return Promise.resolve(next ?? { outcome: "accepted" });
  }
}
