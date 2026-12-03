/**
 * This computer's workflows, offered to the managed server the app is connected to, on its
 * Config surface (#1235). Shown only while the app is connected to a saved SSH profile and its
 * own workspace's daemon is running here. **Copy to configuration** puts the workflow's file, and
 * the prompt templates it needs that the server lacks, under `copied/` in the server root
 * (`copyHostWorkflow`), then adds those files to the draft's `workflows:` and `templates:`.
 * They do nothing there until the person reviews, saves and applies the draft.
 *
 * Refused, with the reason and before anything is sent: a workflow id the server already has
 * (ORCA cannot tell whether it holds the same thing, and never copies over it), a template the
 * server has with other bytes, one neither side has, another copy of the same id already in the
 * draft, and a workflow it runs that the server does not have yet.
 *
 * The report is bound to the connection it was read on (see `useServerReport`), and checked
 * again before the copy and again before the draft is changed.
 */
import { useEffect, useRef, useState, type JSX } from "react";
import type { HostWorkflowOfferView, HostWorkflowsView } from "../../../src/daemon-connection.js";
import { Button, Text } from "../ui/index.js";
import { useServerReport } from "./server-report.js";
import type { EditIntent } from "./structured-form/contracts.js";

/** What copying `offer` does: the files it puts on the server, and the draft edits that list them. */
export type WorkflowCopyPlan =
  { kind: "copy"; paths: string[]; edits: EditIntent[] } | { kind: "current" } | { kind: "conflict"; reason: string };

const isRecord = (value: unknown): value is Record<string, unknown> =>
  !!value && typeof value === "object" && !Array.isArray(value);
/** As `copiedTemplatePath` names a template's copy (`@orca/protocol/server-workflows`). */
const fileWord = (id: string) => id.replace(/[^A-Za-z0-9_-]/g, "_").slice(0, 96);

const TEMPLATE_PROBLEMS: Partial<Record<HostWorkflowOfferView["templates"][number]["state"], string>> = {
  different: "but the server has a different template with that id",
  missing: "which neither this computer's workspace nor the server has",
  unreadable: "and the server did not show its own templates to compare",
  unnamed: "whose file here has no id: of its own, so a copy would get another id",
};

/**
 * The plan for copying `offer` into the draft's configuration. A workflow already listed from
 * this copy is current. Anything the server or the draft already has under the same id, other
 * than this copy, is left alone with the reason.
 */
export function workflowCopyPlan(
  draft: unknown,
  view: HostWorkflowsView,
  offer: HostWorkflowOfferView,
): WorkflowCopyPlan {
  const conflict = (reason: string): WorkflowCopyPlan => ({ kind: "conflict", reason });
  const config = isRecord(draft) ? draft : {};
  const workflows = config.workflows;
  const templates = config.templates;
  if (workflows !== undefined && !Array.isArray(workflows))
    return conflict("This configuration's workflows: is not a list.");
  if (templates !== undefined && !Array.isArray(templates))
    return conflict("This configuration's templates: is not a list.");
  const listed = (list: unknown[] | undefined, path: string) => !!list?.includes(path);
  const other = (list: unknown[] | undefined, prefix: string, path: string) =>
    list?.find((entry) => typeof entry === "string" && entry.startsWith(prefix) && entry !== path) as
      string | undefined;

  const workflowListed = listed(workflows, offer.path);
  // The server has this id from somewhere other than this copy: never copied over.
  if (offer.onServer && !workflowListed)
    return conflict(
      `The server already has a workflow called ${offer.id}. ORCA does not copy over it, whatever it holds.`,
    );
  const otherCopy = other(workflows, `${view.root}/copied/workflows/${offer.id}.`, offer.path);
  if (otherCopy)
    return conflict(
      `This configuration already lists another copy of ${offer.id} (${otherCopy}). Remove it to copy this one.`,
    );
  for (const template of offer.templates) {
    const problem = TEMPLATE_PROBLEMS[template.state];
    if (problem) return conflict(`${offer.id} uses the template ${template.id}, ${problem}.`);
    if (template.state !== "copy" || !template.path) continue;
    const otherTemplate = other(templates, `${view.root}/copied/templates/${fileWord(template.id)}.`, template.path);
    if (otherTemplate)
      return conflict(
        `This configuration already lists another copy of the template ${template.id} (${otherTemplate}). Remove it to copy this one.`,
      );
  }
  for (const used of offer.workflows)
    if (!used.onServer && !(used.path && listed(workflows, used.path)))
      return conflict(
        used.path
          ? `${offer.id} runs ${used.id}, which the server does not have. Copy ${used.id} first.`
          : `${offer.id} runs ${used.id}, which neither this computer's workspace nor the server has.`,
      );

  const edits: EditIntent[] = [];
  if (!workflowListed) {
    if (!workflows)
      return conflict(
        "This configuration does not list its workflows: yet, so adding one would change which others it loads. List them in the form first.",
      );
    edits.push({ kind: "insert", path: ["workflows"], index: workflows.length, value: offer.path });
  }
  const newTemplates = offer.templates.flatMap((template) =>
    template.state === "copy" && template.path && !listed(templates, template.path) ? [template.path] : [],
  );
  if (newTemplates.length) {
    if (!templates)
      return conflict(
        "This configuration does not list its templates: yet, so adding one would change which others it loads. List them in the form first.",
      );
    newTemplates.forEach((path, i) =>
      edits.push({ kind: "insert", path: ["templates"], index: templates.length + i, value: path }),
    );
  }
  if (!edits.length) return { kind: "current" };
  return {
    kind: "copy",
    paths: [
      offer.path,
      ...offer.templates.flatMap((template) => (template.state === "copy" && template.path ? [template.path] : [])),
    ],
    edits,
  };
}

const samePaths = (a: readonly string[], b: readonly string[]) =>
  a.length === b.length && a.every((path, i) => path === b[i]);

export function HostWorkflowsSection(): JSX.Element | null {
  const { studio, profile, report, stillCurrent } = useServerReport((profiles) => profiles.hostWorkflows);
  const [busy, setBusy] = useState<string>();
  const [message, setMessage] = useState<string>();
  const live = useRef(true);
  useEffect(
    () => () => {
      live.current = false;
    },
    [],
  );
  if (!studio || !profile || !report?.workflows.length) return null;
  const copy = async (offer: HostWorkflowOfferView) => {
    const copyHostWorkflow = window.orca.daemonConnection?.profiles?.copyHostWorkflow;
    // Checked before anything is sent: the connection, the report and the draft's target are one.
    if (busy || !copyHostWorkflow || !stillCurrent()) return;
    const plan = workflowCopyPlan(studio.value, report, offer);
    if (plan.kind !== "copy") return;
    setBusy(offer.id);
    setMessage(undefined);
    const result = await copyHostWorkflow(profile.id, { workflow: offer.id, sha256: offer.sha256, paths: plan.paths });
    if (!live.current) return;
    setBusy(undefined);
    if (!result.ok) return setMessage(result.message);
    const { installed, notInstalled } = result.value;
    // Only a complete copy is listed: some files installed and others not is said as it is.
    if (notInstalled.length)
      return setMessage(
        `${offer.id} was not fully copied to ${profile.name}. ${
          installed.length ? `Installed: ${installed.join(", ")}. ` : "Nothing was installed. "
        }Not installed: ${notInstalled.map((item) => `${item.dest} (${item.reason})`).join(", ")}. Nothing was added to this configuration.`,
      );
    // Checked again before the draft changes: the files went to this connection's server, as planned.
    if (!stillCurrent())
      return setMessage(
        `The connection changed while ${offer.id} was copied. Its files are on ${profile.name}, under copied/; nothing was added to this configuration.`,
      );
    if (!samePaths([...installed].sort(), [...plan.paths].sort()))
      return setMessage(
        `${offer.id} was not copied to the places this configuration would list. Its files are on ${profile.name}, under copied/; nothing was added to this configuration.`,
      );
    const next = workflowCopyPlan(studio.value, report, offer);
    if (next.kind === "conflict") return setMessage(next.reason);
    if (next.kind === "copy") studio.edit(next.edits);
    setMessage(`Copied ${offer.id} to ${profile.name}. Review, save and apply the draft to use it there.`);
  };
  return (
    <section className="orca-connection-stack" aria-label={`Workflows for ${profile.name}`}>
      <Text style="caption" as="p">
        Workflows on this computer. Copying one puts its file, and the templates it needs that {profile.name} lacks,
        under copied/ on {profile.name}, and adds them to this configuration&apos;s draft; they are used there once you
        review, save and apply it.
      </Text>
      {report.workflows.map((offer) => {
        const plan = workflowCopyPlan(studio.value, report, offer);
        const access =
          plan.kind === "conflict"
            ? { allowed: false as const, reason: plan.reason }
            : plan.kind === "current"
              ? { allowed: false as const, reason: "This configuration already lists this copy." }
              : busy
                ? { allowed: false as const, reason: `Copying ${busy}.` }
                : studio.editAccess(plan.edits);
        return (
          <div key={offer.id} className="orca-dialog__actions">
            <Text style="caption" as="span">
              {offer.name} ({offer.id}) {offer.version}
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
              onClick={() => void copy(offer)}
            >
              {plan.kind === "current" ? "In configuration" : busy === offer.id ? "Copying…" : "Copy to configuration"}
            </Button>
          </div>
        );
      })}
      {message ? (
        <Text style="caption" as="p" role="status">
          {message}
        </Text>
      ) : null}
    </section>
  );
}
