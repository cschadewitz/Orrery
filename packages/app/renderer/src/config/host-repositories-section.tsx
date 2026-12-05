/**
 * Repositories pushed to this managed server, on its Config surface (#1235). Shown only while the
 * app is connected to a saved SSH profile whose server has a repository `orrery remote
 * push-repo` put there. **Use as workspace** puts the `workspace:` settings that make the daemon
 * work in that repository's checkout into the draft, as this computer built them from what it
 * checked on the server: a `git-worktree` workspace on the checkout, branching from the branch the
 * checkout has, fetching delegated refs from what was pushed (`origin`) and allowing its pushed
 * branches. For a workspace already on that checkout, fetching from `origin`, it only adds the
 * pushed branches it does not allow yet; any other workspace is left alone with the reason. Nothing is written until the person reviews, saves and applies the draft.
 *
 * The report is bound to the connection it was read on (see `useServerReport`).
 */
import type { JSX } from "react";
import type { HostRepositoryView } from "../../../src/daemon-connection.js";
import { workspacePlan } from "@orrery/protocol";
import { Button, Text } from "../ui/index.js";
import { useServerReport } from "./server-report.js";

// The plan is the protocol's, so the zero-touch setup (#1233) writes exactly what this offers.
export { workspacePlan, type WorkspacePlan } from "@orrery/protocol";

export function HostRepositoriesSection(): JSX.Element | null {
  const { studio, profile, report, stillCurrent } = useServerReport((profiles) => profiles.hostRepositories);
  if (!studio || !profile || !report?.length) return null;
  const use = (repository: HostRepositoryView) => {
    // Checked again at the click: the connection, the report and the draft's target are one.
    if (!stillCurrent()) return;
    const plan = workspacePlan(studio.value, repository);
    if (plan.kind === "use" || plan.kind === "allow") studio.edit(plan.edits);
  };
  return (
    <section className="orrery-connection-stack" aria-label={`Repositories on ${profile.name}`}>
      <Text style="caption" as="p">
        Repositories pushed to {profile.name}. Using one puts the workspace settings that work in its checkout into this
        configuration&apos;s draft; review, save and apply it as usual.
      </Text>
      {report.map((repository) => {
        const plan = workspacePlan(studio.value, repository);
        const access =
          plan.kind === "conflict"
            ? { allowed: false as const, reason: plan.reason }
            : plan.kind === "current"
              ? { allowed: false as const, reason: "This configuration already works there." }
              : studio.editAccess(plan.edits);
        const count = repository.branches.length;
        return (
          <div key={repository.name} className="orrery-dialog__actions">
            <Text style="caption" as="span">
              {repository.name} ({count} {count === 1 ? "branch" : "branches"})
            </Text>
            {plan.kind === "conflict" ? (
              <Text style="caption" as="span">
                {plan.reason}
              </Text>
            ) : null}
            <Button
              size="sm"
              disabled={!access.allowed}
              {...(access.allowed ? {} : { disabledReason: access.reason })}
              onClick={() => use(repository)}
            >
              {plan.kind === "current"
                ? "Workspace"
                : plan.kind === "allow"
                  ? "Allow pushed branches"
                  : "Use as workspace"}
            </Button>
          </div>
        );
      })}
    </section>
  );
}
