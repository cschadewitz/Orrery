/**
 * "Save as template…" (#1379): an agent step's inline prompt becomes a prompt template the step
 * then names. The steps are the template studio's own, in order, each checked before the next:
 *
 * 1. `templates.create` derives the new template's front matter (nothing written);
 * 2. its body becomes the step's prompt, byte for byte, and the daemon validates it;
 * 3. the reviewed Save creates the file, never overwriting one, and returns its receipt: the
 *    catalog it acknowledged;
 * 4. that exact catalog is reviewed and applied (#1465's receipt-bound path), because a workflow
 *    draft validates a step's template against the active catalog. If another catalog arrived
 *    after the save, nothing is applied and the result says saved but not applied.
 *
 * Only after all four does `switchStep` try to switch the step to the template (dropping the
 * prompt in the same operation). It answers `true` only when the draft accepted that edit, or
 * says why the step was not switched (the editor moved on, the step changed, the draft refused);
 * then the template stays saved and applied and the step keeps its prompt. A failure at any step
 * says which and leaves the step with its prompt; a template already saved by then stays saved
 * and is named, so nothing is lost or repeated.
 */
import type { TemplateStudio } from "./context.js";

export type SaveAsTemplateOutcome = { ok: true } | { ok: false; message: string };

const FRONT_MATTER = /^---\r?\n[\s\S]*?\r?\n---\r?\n/;

export async function saveAsTemplate(
  studio: TemplateStudio,
  id: string,
  name: string,
  prompt: string,
  /**
   * Switches the step to the template; called only after Apply succeeded, never before. Answers
   * `true` when the draft accepted the edit, otherwise why the step was not switched.
   */
  switchStep: () => Promise<true | string>,
): Promise<SaveAsTemplateOutcome> {
  const { controller, adapter } = studio;
  const made = await controller.createTemplate(id, name);
  if (!made.ok) return made;
  const front = FRONT_MATTER.exec(controller.exportSource(made.key) ?? "")?.[0];
  // The prompt is the body byte for byte, after the front matter's closing line.
  if (front === undefined || !controller.edit(made.key, front + prompt)) {
    controller.discard();
    return { ok: false, message: "The new template could not take the prompt. Nothing was saved." };
  }
  await controller.validate();
  const review = controller.getSnapshot().review;
  if (!review || review.errors.length > 0) {
    const reason = review?.errors[0]?.message ?? controller.getSnapshot().message ?? "Validation did not answer.";
    controller.discard();
    return { ok: false, message: `The prompt is not a valid template: ${reason} Nothing was saved.` };
  }
  // The save's own receipt: the catalog it acknowledged, with this source saved whole.
  const receipt = await controller.publish();
  if (receipt === undefined)
    return {
      ok: false,
      message: `${id} was not saved: ${controller.getSnapshot().blocked ?? "the save was not acknowledged."} The step keeps its prompt.`,
    };
  const unapplied = (why: string): SaveAsTemplateOutcome => ({
    ok: false,
    message: `${id} was saved, but not applied: ${why} The step keeps its prompt; apply the saved templates on the Prompts tab, then choose ${id} for this step.`,
  });
  try {
    // Refuses, sending nothing, unless the catalog held now is exactly the one the save acknowledged.
    await adapter.reviewPublication(receipt);
    const result = await adapter.applyPublication();
    if (result.outcome !== "applied" && result.outcome !== "unchanged")
      return unapplied(
        result.outcome === "restart-required"
          ? "it applies once the daemon restarts."
          : `the outcome was ${result.outcome}.`,
      );
  } catch (error) {
    return unapplied(error instanceof Error && error.message ? error.message : "Apply was refused.");
  } finally {
    await studio.refresh();
  }
  let switched: true | string;
  try {
    switched = await switchStep();
  } catch (error) {
    switched = error instanceof Error && error.message ? error.message : "the draft refused the change.";
  }
  if (switched !== true)
    return {
      ok: false,
      message: `${id} was saved and applied, but this step was not switched to it: ${switched} The step keeps its prompt; choose ${id} as its template to use it.`,
    };
  return { ok: true };
}
