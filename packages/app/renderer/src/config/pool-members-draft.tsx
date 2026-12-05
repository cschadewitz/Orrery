/**
 * Pools in the configuration draft (#1237, experimental flag `tailnet-hosts`), on Config › Remote
 * daemons: each pool's members, and **Drain**, **Stop draining** and **Remove from pool**, so a
 * host leaves a pool without YAML. Removing is offered only once the member is draining: the
 * pool sends it no new step meanwhile, and a step already bound to it finishes there (Machines
 * shows the sessions still on it). The `remotes[]` entry stays, so such a step can still be
 * recovered there.
 *
 * The edits are `withDraining` and `withoutPoolMember`, the planners the CLI and the daemon
 * share (`@orrery/core`, through `@orrery/protocol`). Like adding a remote, nothing is written
 * until the person reviews, saves and applies the draft.
 */
import { useEffect, useState, type JSX } from "react";
import { withDraining, withoutPoolMember, type RemoteConfigPlan } from "@orrery/protocol";
import { useAnnounce } from "../a11y/announce-context.js";
import { Button, Chip, Text, textClass } from "../ui/index.js";
import { useConfigurationStudio } from "./configuration-studio-context.js";

const isRecord = (value: unknown): value is Record<string, unknown> =>
  !!value && typeof value === "object" && !Array.isArray(value);

interface DraftPool {
  id: string;
  name?: string;
  members: { id: string; draining: boolean }[];
}

/** The draft's pools as written, skipping entries a form cannot name. */
export function draftPools(config: unknown): DraftPool[] {
  const pools = isRecord(config) ? config.pools : undefined;
  if (!Array.isArray(pools)) return [];
  return pools.flatMap((pool) => {
    if (!isRecord(pool) || typeof pool.id !== "string" || !Array.isArray(pool.remotes)) return [];
    const draining = Array.isArray(pool.draining) ? pool.draining : [];
    return [
      {
        id: pool.id,
        ...(typeof pool.name === "string" ? { name: pool.name } : {}),
        members: pool.remotes.flatMap((m) =>
          typeof m === "string" ? [{ id: m, draining: draining.includes(m) }] : [],
        ),
      },
    ];
  });
}

export function PoolMembersDraft(): JSX.Element | null {
  const studio = useConfigurationStudio();
  const announce = useAnnounce();
  const [error, setError] = useState<{ key: string; message: string }>();
  const [, setTick] = useState(0);
  useEffect(() => studio?.subscribe(() => setTick((n) => n + 1)), [studio]);
  if (!studio) return null;
  const pools = draftPools(studio.value);
  if (pools.length === 0) return null;

  /** Why the action cannot be taken now, from the plan as the draft stands. */
  const blocked = (plan: RemoteConfigPlan): string | undefined =>
    plan.kind === "conflict"
      ? plan.reason
      : plan.kind === "current"
        ? "The draft already says this."
        : studio.mode !== "form"
          ? "Switch the draft to Form to change a pool."
          : (() => {
              const access = studio.editAccess(plan.edits);
              return access.allowed ? undefined : access.reason;
            })();
  const act = (key: string, plan: () => RemoteConfigPlan, done: string) => {
    // Planned again at the click, on the draft as it is now.
    const now = plan();
    const reason = blocked(now);
    if (reason !== undefined || now.kind !== "edits") return setError({ key, message: reason ?? "Nothing to change." });
    setError(undefined);
    studio.edit(now.edits);
    announce(`${done} Review, save and apply the draft.`);
  };

  return (
    <div className="orrery-config__pools" aria-label="Pools in the draft" role="group">
      <Text style="label-strong" as="h3">
        Pools
      </Text>
      <Text style="caption">
        Drain a member before it leaves a pool: the pool sends it no new step, and the steps already on it finish there.
        Machines shows the sessions still on it. Then remove it from the pool. Its remote stays configured.
      </Text>
      <ul className="orrery-config__remotes" aria-label="Pools">
        {pools.map((pool) => (
          <li key={pool.id} className="orrery-config__remote" data-pool={pool.id}>
            <span className={pool.name === undefined ? textClass("mono-strong") : textClass("label-strong")}>
              {pool.name ?? pool.id}
            </span>
            <ul className="orrery-config__pool-members" aria-label={`Members of ${pool.name ?? pool.id}`}>
              {pool.members.map((member) => {
                const key = `${pool.id}/${member.id}`;
                const drain = () => withDraining(studio.value, pool.id, member.id, !member.draining);
                const remove = () => withoutPoolMember(studio.value, pool.id, member.id);
                const drainReason = blocked(drain());
                const removeReason = member.draining ? blocked(remove()) : undefined;
                return (
                  <li key={member.id} className="orrery-config__pool-member" data-member={member.id}>
                    <span className={textClass("mono-id")}>{member.id}</span>
                    {member.draining && <Chip>draining</Chip>}
                    <div className="orrery-config__remote-actions">
                      <Button
                        tone="ghost"
                        size="sm"
                        disabled={drainReason !== undefined}
                        {...(drainReason ? { disabledReason: drainReason } : {})}
                        onClick={() =>
                          act(
                            key,
                            drain,
                            member.draining
                              ? `${member.id} takes new steps from pool ${pool.id} again in the draft.`
                              : `${member.id} is draining from pool ${pool.id} in the draft.`,
                          )
                        }
                      >
                        {member.draining ? `Stop draining ${member.id}` : `Drain ${member.id}`}
                      </Button>
                      {member.draining && (
                        <Button
                          tone="ghost"
                          size="sm"
                          disabled={removeReason !== undefined}
                          {...(removeReason ? { disabledReason: removeReason } : {})}
                          onClick={() => act(key, remove, `${member.id} is removed from pool ${pool.id} in the draft.`)}
                        >
                          Remove {member.id} from pool
                        </Button>
                      )}
                    </div>
                    {error?.key === key && (
                      <Text style="caption" className="orrery-config__remote-error" data-remote-error="">
                        {error.message}
                      </Text>
                    )}
                  </li>
                );
              })}
            </ul>
          </li>
        ))}
      </ul>
    </div>
  );
}
