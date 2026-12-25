/**
 * What is wrong with a work item given as the launch var `workItem`, for a workflow that declares that
 * input and a run that belongs to no stored item. One rule for the run and for checks made before it.
 */
export function launchWorkItemProblem(value: unknown): string | undefined {
  const item = value as Record<string, unknown> | null | undefined;
  const text = (v: unknown): boolean => typeof v === "string" && v.trim() !== "";
  if (
    !item ||
    typeof item !== "object" ||
    typeof item["slug"] !== "string" ||
    !/^[a-zA-Z0-9][a-zA-Z0-9_-]*$/.test(item["slug"]) ||
    !text(item["title"]) ||
    !text(item["description"]) ||
    (item["acceptanceCriteria"] !== undefined &&
      (!Array.isArray(item["acceptanceCriteria"]) ||
        !item["acceptanceCriteria"].every((criterion) => typeof criterion === "string")))
  )
    return "requires a safe slug, title and description";
  return undefined;
}
