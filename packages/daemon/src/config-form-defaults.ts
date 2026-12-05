/**
 * The audited literal defaults the settings form may show (#1363).
 *
 * The form walker never reads a Zod default: the getter runs a factory default, and a literal
 * one shares the same getter, so the walker cannot tell them apart without executing it. This
 * table is the pure value source instead. Each entry is copied by hand from `@orrery/core`'s
 * schema, keyed by the walker's path spelling (`[]` for an array item; a union's branches share
 * their parent's path), and holds only a JSON literal. `config-form-defaults.test.ts` proves
 * every entry still equals the schema's own default and names a non-secret field, so a changed
 * default or a reclassified field fails a test rather than showing a stale or private value.
 *
 * A field not listed here keeps `{ state: "withheld" }`. Only add a field whose value can never
 * carry a credential; anything `config-form-visibility.ts` withholds is refused by the walker
 * even if listed.
 */
export const AUDITED_CONFIG_DEFAULTS: Readonly<Record<string, string | number | boolean | readonly string[]>> =
  Object.freeze({
    storeDir: ".orrery",
    "admissionRetry.maxClaimsPerWorkspace": 100_000,
    "admissionRetry.maxClaimsPerPrincipal": 10_000,
    "hosts[].sshBinary": "ssh",
    "hosts[].connectTimeoutMs": 20_000,
    "agents[].hostId": "local",
    "agents[].sessionMode": "per-step",
    "agents[].turnTimeoutMs": 30 * 60_000,
    "agents[].cancelGraceMs": 10_000,
    workflows: Object.freeze(["workflows/**/*.yaml", "workflows/**/*.yml"]),
    templates: Object.freeze(["templates/**/*.md"]),
    "program.workflow": "program",
    "program.itemWorkflow": "ai-sdlc",
    "workspace.hostId": "local",
    "workspace.baseBranch": "main",
    "workspace.branchPrefix": "orrery/",
  });

/** The audited default for `path`, as a fresh copy; undefined when the field is not listed. */
export function auditedConfigDefault(path: string): { value: unknown } | undefined {
  if (!Object.hasOwn(AUDITED_CONFIG_DEFAULTS, path)) return undefined;
  const value = AUDITED_CONFIG_DEFAULTS[path]!;
  return { value: Array.isArray(value) ? [...(value as readonly string[])] : value };
}
