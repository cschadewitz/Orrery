/**
 * Secret references (#336): an environment value that names a credential instead of holding it.
 *
 * `secrets:` in `orrery.config.yaml` says where each credential lives, on which host:
 *
 *   secrets:
 *     github-token: { host: local, provider: env, name: GITHUB_TOKEN }
 *     db-password:  { host: build-box, provider: file, path: /etc/orrery/db-password }
 *
 * and an agent's `env`, or an MCP server's `env`, refers to one by id:
 *
 *   env: { GITHUB_TOKEN: { secret: github-token } }
 *
 * The value is read on the bound host immediately before the process that needs it starts,
 * and is never written to config, drafts, provenance, events or logs. A reference bound to
 * another host than the one the session runs on is refused, with no fallback to a value
 * found anywhere else. This module is the node-free half: schemas and static checks.
 */
import { z } from "zod";

const SecretIdSchema = z
  .string()
  .regex(/^[A-Za-z0-9][A-Za-z0-9._-]*$/, "secret ids use letters, digits, '.', '_' and '-'");

export const SecretRefSchema = z.object({ secret: SecretIdSchema }).strict();
export type SecretRef = z.infer<typeof SecretRefSchema>;

/** An environment value: a literal (legacy, stored in config as written) or a reference. */
export const EnvValueSchema = z.union([z.string(), SecretRefSchema]);
export type EnvValue = z.infer<typeof EnvValueSchema>;
export const EnvSchema = z.record(z.string(), EnvValueSchema);
export type Env = z.infer<typeof EnvSchema>;

export function isSecretRef(value: unknown): value is SecretRef {
  return typeof value === "object" && value !== null && typeof (value as SecretRef).secret === "string";
}

const envSource = {
  provider: z.literal("env"),
  name: z.string().regex(/^[A-Za-z_][A-Za-z0-9_]*$/, "an environment variable name"),
};
const fileSource = {
  provider: z.literal("file"),
  path: z.string().refine((p) => p.startsWith("/") || /^[A-Za-z]:[\\/]/.test(p), "must be an absolute path"),
};
const binding = {
  /** The one host this secret is read on. A session on any other host cannot use it. */
  host: z.string().min(1),
  description: z.string().optional(),
  /**
   * Pins the value to one network destination that Orrery itself sends it to (#701: a review
   * judge's bring-your-own-key). A pinned secret is never delivered to an agent or MCP server
   * process, and an unpinned one is never sent to a judge: neither use falls back to the other.
   * Only `provider: env` may be pinned for now.
   */
  destination: z.string().min(1).optional(),
  /**
   * What a pinned value is for. Absent on a pinned secret means `review-judge`, as before this
   * field. `feedback-source` and `feedback-publisher` (#1852, experimental) are the read and the
   * publish token of a feedback trigger, used only by Orrery's own GitHub client for the
   * principal a grant names. `tracker-source` (#349, incubating) is the read token of an issue
   * tracker, used only by `orrery trackers` in the owner's own process. A grant for one purpose never covers another, and no secret has two.
   * Only with `destination`. A release from before this field refuses a config that sets it.
   */
  purpose: z.enum(["review-judge", "feedback-source", "feedback-publisher", "tracker-source"]).optional(),
};

/** The uses a pinned secret (one with a `destination`) can be for. */
export const SECRET_PURPOSES = ["review-judge", "feedback-source", "feedback-publisher", "tracker-source"] as const;
export type SecretPurpose = (typeof SECRET_PURPOSES)[number];

/** What a pinned secret is for (`review-judge` when it names none); undefined for an unpinned one. */
export function secretPurpose(def: { destination?: string | undefined; purpose?: SecretPurpose | undefined }) {
  return def.destination === undefined ? undefined : (def.purpose ?? "review-judge");
}

const LOOPBACK_HOSTS = new Set(["127.0.0.1", "localhost", "[::1]"]);

/**
 * A feedback-trigger pin's destination as one canonical identity: an API endpoint URL, `https`
 * (plain `http` only on a loopback host), with no credentials, query or fragment, the host
 * lower-cased, a default port dropped and no trailing slash (`https://api.github.com`,
 * `https://ghe.example/api/v3`). Undefined when `value` is not such a URL. The GitHub transport
 * names its endpoint in this same form, so a pin is compared by identity, not by spelling.
 */
export function canonicalApiDestination(value: string): string | undefined {
  let url: URL;
  try {
    url = new URL(withoutTrailingSlashes(value));
  } catch {
    return undefined;
  }
  if (url.username || url.password || url.search || url.hash) return undefined;
  if (url.protocol !== "https:" && !(url.protocol === "http:" && LOOPBACK_HOSTS.has(url.hostname))) return undefined;
  if (url.pathname.includes("//") || /(^|\/)\.\.?(\/|$)/.test(url.pathname)) return undefined;
  return url.href.replace(/\/$/, "");
}

/** `value` without its trailing slashes; a linear scan, so a long run of slashes costs nothing. */
function withoutTrailingSlashes(value: string): string {
  let end = value.length;
  while (end > 0 && value.charCodeAt(end - 1) === 0x2f) end--;
  return value.slice(0, end);
}

/** Where a secret's value is read, on its host. Only metadata: never the value. */
export const SecretSourceSchema = z.discriminatedUnion("provider", [
  /** A variable in the environment of the host: the daemon's own on a local host, the login shell's over SSH. */
  z.object(envSource).strict(),
  /** A file on the host, read whole; one trailing newline is dropped. The path must be absolute. */
  z.object(fileSource).strict(),
]);
export type SecretSource = z.infer<typeof SecretSourceSchema>;

export const SecretDefinitionSchema = z.discriminatedUnion("provider", [
  z.object({ ...binding, ...envSource }).strict(),
  z.object({ ...binding, ...fileSource }).strict(),
]);
export type SecretDefinition = z.infer<typeof SecretDefinitionSchema>;

/** The source half of a definition, which is all a host needs to read it. */
export function secretSource(def: SecretDefinition): SecretSource {
  return def.provider === "env" ? { provider: "env", name: def.name } : { provider: "file", path: def.path };
}

export const SecretsConfigSchema = z.record(SecretIdSchema, SecretDefinitionSchema);
export type SecretsConfig = z.infer<typeof SecretsConfigSchema>;

/** The definition of `id`, or undefined: an id such as `constructor` is not one every catalog has. */
export function secretDefinition(secrets: SecretsConfig | undefined, id: string): SecretDefinition | undefined {
  return secrets && Object.hasOwn(secrets, id) ? secrets[id] : undefined;
}

/**
 * Which environment and filesystem a host reads from. Every local host is the daemon's own
 * machine, so all local host ids are one realm; each other host is its own. Given no host
 * types, every host is assumed to share one realm: more sources then count as the same, never
 * fewer.
 */
export type SecretRealm = (hostId: string) => string;
export const ONE_REALM: SecretRealm = () => "*";
export function hostRealms(hosts: readonly { id: string; type?: string }[]): SecretRealm {
  const local = new Set(hosts.filter((h) => h.type === "local").map((h) => h.id));
  const known = new Set(hosts.filter((h) => h.type !== undefined).map((h) => h.id));
  return (hostId) => (local.has(hostId) || !known.has(hostId) ? "local" : `host:${hostId}`);
}

/**
 * What identifies where a value is read: the realm, the provider and the variable or path.
 * Compared case-insensitively and with the path's `.`/`..` segments and repeated separators
 * folded, so more definitions count as the same source rather than fewer.
 */
export function secretSourceKey(def: SecretDefinition, realm: SecretRealm = ONE_REALM): string {
  const where =
    def.provider === "env"
      ? def.name
      : def.path
          .replace(/\\/g, "/")
          .split("/")
          .reduce<string[]>((parts, part, i) => {
            if (part === "" && i > 0) return parts;
            if (part === ".") return parts;
            if (part === "..") return parts.length > 1 ? parts.slice(0, -1) : parts;
            return [...parts, part];
          }, [])
          .join("/");
  return JSON.stringify([realm(def.host), def.provider, where.toLowerCase()]);
}

/**
 * True when secret `id` is read from the same source, in the same realm, as a secret pinned to
 * a destination (#701) or a purpose other than its own pin, or when it is unpinned and any secret
 * from its source is pinned. A pin then cannot be side-stepped by declaring the same variable twice,
 * under another id or another local host id.
 */
export function sharesPinnedSource(
  secrets: SecretsConfig | undefined,
  id: string,
  realm: SecretRealm = ONE_REALM,
): boolean {
  const catalog = secrets ?? {};
  const def = secretDefinition(catalog, id);
  if (def === undefined) return false;
  const key = secretSourceKey(def, realm);
  return Object.entries(catalog).some(
    ([other, d]) =>
      other !== id &&
      secretSourceKey(d, realm) === key &&
      (d.destination !== undefined || def.destination !== undefined) &&
      (d.destination !== def.destination || secretPurpose(d) !== secretPurpose(def)),
  );
}

/** The variable names of every pinned secret: withheld from every agent on the daemon's machine. */
export function pinnedEnvNames(secrets: SecretsConfig | undefined): string[] {
  return Object.values(secrets ?? {}).flatMap((d) =>
    d.destination !== undefined && d.provider === "env" ? [d.name] : [],
  );
}

/** Every reference in an env map, with the variable it fills. */
export function secretRefs(env: Env): { name: string; ref: SecretRef }[] {
  return Object.entries(env).flatMap(([name, value]) => (isSecretRef(value) ? [{ name, ref: value }] : []));
}

/** The literal half of an env map. */
export function literalEnv(env: Env): Record<string, string> {
  return Object.fromEntries(Object.entries(env).filter((e): e is [string, string] => typeof e[1] === "string"));
}

export interface SecretIssue {
  path: string;
  message: string;
}

/**
 * Static checks: every reference names a configured secret, every secret is bound to a
 * configured host, and an agent only refers to secrets bound to the host it runs on.
 */
export function validateSecretReferences(config: {
  secrets?: SecretsConfig | undefined;
  hosts: { id: string; type?: string }[];
  agents: { id: string; hostId: string; env: Env; mcpServers: { name: string; env: Env }[] }[];
  capabilities?: { mcpServers: Record<string, { env: Env }> } | undefined;
}): SecretIssue[] {
  const issues: SecretIssue[] = [];
  const secrets = config.secrets ?? {};
  const hosts = new Set(config.hosts.map((h) => h.id));
  const realm = hostRealms(config.hosts);
  for (const [id, def] of Object.entries(secrets))
    if (def.destination !== undefined && realm(def.host) !== "local")
      issues.push({
        path: `secrets.${id}.host`,
        message: `secret '${id}' is pinned to a destination, so it must be bound to a local host: Orrery's own connection reads it on the daemon's machine`,
      });
  for (const [id, def] of Object.entries(secrets))
    if (def.purpose !== undefined && def.destination === undefined)
      issues.push({
        path: `secrets.${id}.purpose`,
        message: `secret '${id}' names a purpose but no destination: only a value pinned to a destination has one`,
      });
  for (const [id, def] of Object.entries(secrets))
    if (
      def.purpose !== undefined &&
      def.purpose !== "review-judge" &&
      def.destination !== undefined &&
      canonicalApiDestination(def.destination) !== def.destination
    )
      issues.push({
        path: `secrets.${id}.destination`,
        message: `secret '${id}' is a ${def.purpose === "tracker-source" ? "tracker" : "feedback trigger"} token, so its destination must be an API endpoint written in canonical form, such as 'https://api.github.com' (https, no trailing slash, query or credentials)`,
      });
  for (const [id, def] of Object.entries(secrets))
    if (def.destination !== undefined && def.provider !== "env")
      issues.push({
        path: `secrets.${id}.provider`,
        message: `secret '${id}' is pinned to a destination, which needs provider 'env': a file path cannot yet be bound to the file a read opens`,
      });
  for (const id of Object.keys(secrets))
    if (sharesPinnedSource(secrets, id, realm))
      issues.push({
        path: `secrets.${id}`,
        message: `secret '${id}' is read from the same source as a secret pinned to another destination. A pinned value has one id and one destination`,
      });
  for (const [id, def] of Object.entries(secrets))
    if (!hosts.has(def.host))
      issues.push({
        path: `secrets.${id}.host`,
        message: `secret '${id}' is bound to host '${def.host}', which is not configured`,
      });
  const check = (env: Env, path: string, hostId: string | undefined) => {
    for (const { name, ref } of secretRefs(env)) {
      const def = secretDefinition(secrets, ref.secret);
      if (!def) issues.push({ path: `${path}.${name}`, message: `no secret '${ref.secret}' is defined in secrets` });
      else if (def.destination !== undefined)
        issues.push({
          path: `${path}.${name}`,
          message: `secret '${ref.secret}' is pinned to destination '${def.destination}', which only Orrery's own connection to it may use. An agent or MCP server cannot refer to it`,
        });
      else if (hostId !== undefined && def.host !== hostId)
        issues.push({
          path: `${path}.${name}`,
          message: `secret '${ref.secret}' is bound to host '${def.host}', but this agent runs on '${hostId}'. A secret is only ever read on its own host`,
        });
    }
  };
  config.agents.forEach((agent, i) => {
    check(agent.env, `agents[${i}].env`, agent.hostId);
    agent.mcpServers.forEach((server, j) => check(server.env, `agents[${i}].mcpServers[${j}].env`, agent.hostId));
  });
  // A catalog server runs wherever the agent given it runs; the host check happens then.
  for (const [id, server] of Object.entries(config.capabilities?.mcpServers ?? {}))
    check(server.env, `capabilities.mcpServers.${id}.env`, undefined);
  return issues;
}

/**
 * Replace every occurrence of a resolved secret value in strings, object keys included, with
 * `[REDACTED]`. Defense in depth for values Orrery itself read: it does not catch encodings,
 * transformations or fragments of a value.
 */
/**
 * A value and the encodings a transport may carry it in: base64 (an SSH host reports what it
 * read that way), unpadded, and base64url. Redacting only the raw value would let an encoded
 * copy through a diagnostic.
 */
function encodedForms(value: string): string[] {
  const bytes = new TextEncoder().encode(value);
  let binary = "";
  for (const b of bytes) binary += String.fromCharCode(b);
  const b64 = btoa(binary);
  const bare = b64.replace(/=+$/, "");
  return [value, b64, bare, bare.replace(/\+/g, "-").replace(/\//g, "_")].filter((v) => v.length > 0);
}

export function redactSecretValues<T>(value: T, secrets: readonly string[]): T {
  const needles = [...new Set(secrets.filter((s) => s.length > 0).flatMap(encodedForms))].sort(
    (a, b) => b.length - a.length,
  );
  if (!needles.length) return value;
  const text = (input: string) => needles.reduce((out, needle) => out.split(needle).join("[REDACTED]"), input);
  const visit = (input: unknown): unknown => {
    if (typeof input === "string") return text(input);
    if (Array.isArray(input)) return input.map(visit);
    if (input && typeof input === "object" && Object.getPrototypeOf(input) === Object.prototype)
      return Object.fromEntries(Object.entries(input).map(([k, v]) => [text(k), visit(v)]));
    return input;
  };
  return visit(value) as T;
}
