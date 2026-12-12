/**
 * What this session can see (#2009), from the session packet: who signed in, which runs and
 * workflows its scope reaches, and when the session and the credential end. It is the overview's
 * first card, so it shows as soon as sign-in does; each part of the overview then says for itself
 * whether this session can read it ("No access"), so the card does not repeat that.
 */
import type { JSX } from "react";
import type { SessionPacket } from "../read-packet.js";
import { Pairs, Time } from "../ui.js";

export function SessionCard({ session, principal }: { session: SessionPacket; principal: string }): JSX.Element {
  const { scope, credentialExpiresAt, sessionExpiresAt } = session.data;
  const { workflows } = scope;
  return (
    <section className="orrery-card orrery-dash-card" aria-labelledby="dash-reach">
      <h2 id="dash-reach" className="orrery-text-heading">
        This session
      </h2>
      <Pairs
        rows={[
          ["Signed in as", <span className="orrery-mono">{principal}</span>],
          ["Can see", `${scope.runs === "all" ? "Every run" : "Only its own runs"}, read only`],
          [
            "Workflows",
            workflows === "*" ? (
              "Every workflow"
            ) : (
              <>
                {workflows.map((id) => (
                  <span key={id} className="orrery-mono orrery-truncate orrery-dash-line" title={id}>
                    {id}
                  </span>
                ))}
                {scope.workflowsCompleteness === "truncated" && "and more: the list is partial"}
              </>
            ),
          ],
          ["Session ends", sessionExpiresAt ? <Time at={sessionExpiresAt} /> : "When the daemon ends it"],
          ["Credential expires", credentialExpiresAt ? <Time at={credentialExpiresAt} /> : "Never"],
        ]}
      />
    </section>
  );
}
