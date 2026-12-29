/** Closed advisory read; telemetry values and warning policy belong to the shared snapshot. */
import { z } from "zod";
import { DASHBOARD_OVERVIEW_METHOD } from "./dashboard.js";
import { OperatorTargetSchema } from "./operator-reads.js";
import { ProtocolVersionSchema } from "./version.js";
import { HostResourceSnapshotSchema, resourceWarnings } from "./host-resources.js";

export const OPERATOR_HOST_RESOURCES_METHOD = "operator.hostResources";
export const OperatorHostResourcesParamsSchema = z.strictObject({
  target: OperatorTargetSchema,
  /**
   * Protocol 2.200: the protocol this client reads the snapshot in. A client that does not say, or
   * says an earlier one, gets a Windows or macOS daemon's CPU and memory as unsupported
   * (`hostResourcesForReader`). A daemon without the parameter refuses it, so a client sends it only
   * to one that lists this method in `hostReadingMethods` (`takesHostReader`).
   */
  protocol: ProtocolVersionSchema.optional(),
});

/** The methods that take that parameter: what a daemon serving them lists in `hostReadingMethods`. */
const HOST_READING_METHODS: readonly string[] = [OPERATOR_HOST_RESOURCES_METHOD, DASHBOARD_OVERVIEW_METHOD];

/** What `hostReadingMethods` lists for a daemon, or a caller of it, with `methods` (#1819). */
export function hostReadingMethodsOf(methods: readonly string[]): string[] {
  return HOST_READING_METHODS.filter((name) => methods.includes(name));
}

/**
 * Whether the daemon that sent `facts` (its `hello` or `operator.discover`) takes the `protocol`
 * parameter on `method`. Only its own list says so: minors land out of order, so a daemon can report
 * a later one without the parameter, and would refuse the whole read, storage included.
 */
export function takesHostReader(
  facts: { hostReadingMethods?: readonly string[] | undefined },
  method: string,
): boolean {
  return facts.hostReadingMethods?.includes(method) ?? false;
}

export const OperatorHostResourcesResultSchema = HostResourceSnapshotSchema.refine(
  (s) =>
    (!("value" in s.workstreams) || s.workstreams.value.scope === "caller-visible") &&
    s.warnings.length === resourceWarnings(s).length &&
    s.warnings.every((warning, i) => {
      const expected = resourceWarnings(s)[i]!;
      return (
        warning.code === expected.code &&
        warning.metric === expected.metric &&
        warning.basis === expected.basis &&
        warning.threshold === expected.threshold &&
        warning.policy === expected.policy
      );
    }),
);
export type OperatorHostResourcesParams = z.infer<typeof OperatorHostResourcesParamsSchema>;
