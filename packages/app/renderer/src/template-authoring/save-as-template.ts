/**
 * "Save as template…" (#1379): an agent step's inline prompt becomes a prompt template the step
 * then names. The steps are the template studio's own, in order, each checked before the next:
 *
 * 1. `templates.create` derives the new template's front matter (nothing written);
 * 2. its body becomes the step's prompt, byte for byte, and the daemon validates it;
 * 3. the reviewed Save creates the file, never overwriting one;
 * 4. the saved catalog is reviewed and applied, because a workflow draft validates a step's
 *    template against the active catalog, so the step stays valid and the draft publishable.
 *
 * Only after all four does the caller switch the step to the template (dropping the prompt in
 * the same operation). A failure at any step says which, and leaves the step as it was; a
 * template already saved by then stays saved and is named, so nothing is lost or repeated.
 */
import type { TemplateStudio } from "./context.js";

export type SaveAsTemplateOutcome = { ok: true } | { ok: false; message: string };

const FRONT_MATTER = /^---\r?\n[\s\S]*?\r?\n---\r?\n/;

export async function saveAsTemplate(
  studio: TemplateStudio,
  id: string,
  name: string,
  prompt: string,
): Promise<SaveAsTemplateOutcome> {
  const { controller, adapter } = studio;
  const made = await controller.createTemplate(id, name);
  if (!made.ok) return made;
  const front = FRONT_MATTER.exec(controller.exportSource(made.key) ?? "")?.[0];
  if (front === undefined || !controller.edit(made.key, front + prompt.replace(/\s*$/, "\n"))) {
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
  await controller.publish();
  const saved = controller.getSnapshot();
  if (saved.blocked !== undefined || saved.edits.length > 0)
    return { ok: false, message: `${id} was not saved: ${saved.blocked ?? "the save was not acknowledged."}` };
  try {
    await adapter.reviewPublication();
    const result = await adapter.applyPublication();
    if (result.outcome !== "applied" && result.outcome !== "unchanged")
      return {
        ok: false,
        message: `${id} was saved, but the prompt templates were not applied (${result.outcome}). Apply them on the Prompts tab, then choose ${id} for this step.`,
      };
  } catch {
    return {
      ok: false,
      message: `${id} was saved, but the prompt templates were not applied. Apply them on the Prompts tab, then choose ${id} for this step.`,
    };
  } finally {
    await studio.refresh();
  }
  return { ok: true };
}
