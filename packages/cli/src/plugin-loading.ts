/**
 * Load `config.plugins` and decide what they mean for the generations this process admits: whether
 * those live only as long as it does, and what of them a later process can restore. The daemon
 * (`bootstrap`) and the process that runs plugins for the Rust daemon (`plugin-host.ts`) share it.
 */
import { createHash, randomUUID } from "node:crypto";
import { readFile } from "node:fs/promises";
import { isAbsolute, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { OrreryError, type Logger, type OrreryConfig } from "@orrery/core";
import {
  pluginRestorationRefusal,
  type LifecycleRegistry,
  type NodeExecutorRegistry,
  type OrreryPlugin,
  type PluginApi,
  type PluginRestorationIdentityVerifier,
  type PluginRestorationRecord,
} from "@orrery/engine";
import {
  loadInstalledPluginRelease,
  type InstalledPluginRelease,
  type VerifiedPluginRelease,
} from "./plugin-release.js";
import {
  capturePluginRestoration,
  captureRuntimeObjects,
  restorePluginExecutors,
  type LoadedRestorationPlugin,
} from "./plugin-runtime.js";

export interface PluginLoadingOptions {
  config: OrreryConfig;
  configDir: string;
  /** What plugins register on, with everything the configuration registers already there. */
  api: PluginApi;
  /** The registry behind `api.lifecycle`, sealed once the plugins are loaded. */
  lifecycle: LifecycleRegistry | undefined;
  logger: Logger;
  /** As in `BootstrapOptions`: at most one of the two. */
  installedPluginRelease?: InstalledPluginRelease | undefined;
  verifyPluginRestorationIdentity?: PluginRestorationIdentityVerifier | undefined;
}

export interface PluginRuntime {
  /** A generation admitted with these plugins lives only as long as this process. */
  bootstrapBound: boolean;
  /** Something is registered that no plugin can restore, whatever it declares. */
  unsupportedRestoration: boolean;
  /** What a later process restores the plugins' executors from. */
  restoration: PluginRestorationRecord[] | undefined;
  /** Identifies this composition of plugins. Absent when one of them has no local file. */
  fingerprint: string | undefined;
  /** The executors that a generation recorded with `records` ran on. */
  restoreExecutors(records: unknown): Promise<NodeExecutorRegistry>;
}

export async function loadPluginRuntime(options: PluginLoadingOptions): Promise<PluginRuntime> {
  const { config, configDir, lifecycle, logger } = options;
  const { agents, executors, plan } = options.api;
  let pluginWorkspaceProvider = false;
  let pluginHumanInput = false;
  const api: PluginApi = {
    ...options.api,
    setHumanInput: (port) => {
      pluginHumanInput = true;
      options.api.setHumanInput(port);
    },
    setWorkspaceProvider: (provider) => {
      pluginWorkspaceProvider = true;
      options.api.setWorkspaceProvider(provider);
    },
  };
  const configuredHosts = new Map(agents.listHosts().map((host) => [host.id, host]));
  const configuredExecutors = new Map(executors.types().map((type) => [type, executors.get(type)]));
  let pluginPlanCallbacks = false;
  const addSignalExtractor = plan.addSignalExtractor.bind(plan);
  plan.addSignalExtractor = (extractor) => {
    pluginPlanCallbacks = true;
    addSignalExtractor(extractor);
  };
  // Include the planning service's behavior graph after installing our own tracking wrapper.
  // Direct method/prototype/nested replacements are unsupported even without extractor registration.
  const runtimeMutated = captureRuntimeObjects([...agents.listHosts(), ...configuredExecutors.values(), plan]);
  const pluginEntries = await pluginEntryDigests(config, configDir);
  if (options.installedPluginRelease && options.verifyPluginRestorationIdentity)
    throw pluginRestorationRefusal("identity_unverified");
  const installedRelease = options.installedPluginRelease
    ? await loadInstalledPluginRelease(options.installedPluginRelease, pluginEntries ?? [])
    : undefined;
  const verifyPluginIdentity = installedRelease?.verify ?? options.verifyPluginRestorationIdentity;
  const loadedPlugins = await loadPlugins(config, configDir, api, logger, installedRelease, pluginEntries);
  lifecycle?.seal();
  // A plugin's gate decides whether steps run, like any other executable callback: it ties
  // admitted work to this boot and is not restorable (restoration v1 restores executors only).
  const pluginLifecycleGates = lifecycle?.gating ?? false;
  for (const loaded of loadedPlugins) {
    const entry = pluginEntries?.find((entry) => entry.spec === loaded.spec);
    if (entry) loaded.entry = entry;
  }
  // Declarative agents/roles are restored from the encrypted snapshot. Arbitrary executable
  // hosts/providers may close over configuration or unrecorded ambient state, so they are
  // bootstrap-bound until plugins offer a restoration contract. No-op/declarative plugins
  // retain verified-entry restart compatibility. This digest stays private, with no raw secrets.
  const pluginHosts = agents
    .listHosts()
    .filter((host) => configuredHosts.get(host.id) !== host)
    .map((host) => host.id)
    .sort();
  const pluginExecutors = executors.types().filter((type) => configuredExecutors.get(type) !== executors.get(type));
  const bootstrapBound =
    pluginWorkspaceProvider ||
    pluginHumanInput ||
    pluginHosts.length > 0 ||
    pluginExecutors.length > 0 ||
    pluginPlanCallbacks ||
    pluginLifecycleGates ||
    runtimeMutated();
  const unsupportedRestoration =
    pluginLifecycleGates ||
    pluginWorkspaceProvider ||
    pluginHosts.length > 0 ||
    pluginPlanCallbacks ||
    runtimeMutated() ||
    pluginHumanInput ||
    pluginExecutors.some((type) => !type.startsWith("custom:"));
  const restoration = await capturePluginRestoration(loadedPlugins, unsupportedRestoration, verifyPluginIdentity);
  const fingerprint = pluginEntries
    ? createHash("sha256")
        .update(
          JSON.stringify({
            plugins: pluginEntries,
            workspaceProvider: pluginWorkspaceProvider,
            pluginHosts,
            ...(bootstrapBound ? { runtimeLifetime: randomUUID() } : {}),
          }),
        )
        .digest("hex")
    : undefined;
  return {
    bootstrapBound,
    unsupportedRestoration,
    restoration,
    fingerprint,
    restoreExecutors: (records) => {
      if (unsupportedRestoration) throw pluginRestorationRefusal("unsupported_registration");
      return restorePluginExecutors(records, loadedPlugins, verifyPluginIdentity);
    },
  };
}

/**
 * Import and register `config.plugins`, in order. A relative or absolute spec is a file next
 * to the config; anything else is a package specifier. Shared by `loadPluginRuntime`
 * and `orrery validate`, which loads them so a plugin's node validators are registered (#308).
 */
export async function loadPlugins(
  config: OrreryConfig,
  configDir: string,
  api: PluginApi,
  logger: Logger,
  installedRelease?: VerifiedPluginRelease,
  entries?: readonly { spec: string; url: string; digest: string }[],
): Promise<LoadedRestorationPlugin[]> {
  const loaded: LoadedRestorationPlugin[] = [];
  for (const spec of config.plugins) {
    const identity = installedRelease?.identityFor(spec);
    const entry = entries?.find((candidate) => candidate.spec === spec);
    if (installedRelease && (!identity || !entry)) throw pluginRestorationRefusal("identity_unverified");
    // A digest-qualified URL cannot adopt an earlier module-cache entry after bytes change at the same path.
    const importUrl =
      installedRelease && entry
        ? `${entry.url}?orrery-plugin-release=${entry.digest}`
        : pluginSpecifier(spec, configDir);
    const mod = (await import(importUrl)) as { default?: OrreryPlugin };
    if (!mod.default?.register)
      throw new OrreryError("CONFIG_INVALID", `plugin ${spec} has no default OrreryPlugin export`);
    const before = new Map(api.executors.types().map((type) => [type, api.executors.get(type)]));
    const pluginApi = installedRelease ? { ...api } : api;
    if (identity) Object.defineProperty(pluginApi, "restorationIdentity", { value: identity, enumerable: true });
    await mod.default.register(pluginApi);
    loaded.push({
      spec,
      plugin: mod.default,
      executors: api.executors.types().filter((type) => before.get(type) !== api.executors.get(type)),
    });
    logger.debug("plugin loaded", { plugin: mod.default.name });
  }
  return loaded;
}

function pluginSpecifier(spec: string, configDir: string): string {
  return spec.startsWith(".") || isAbsolute(spec) ? pathToFileURL(resolve(configDir, spec)).href : spec;
}

/**
 * The resolved entry module and its SHA-256 for each plugin, read before import. Plugin code
 * is not snapshotted; this only lets a later bootstrap prove it loads the same entry bytes.
 * A plugin that does not resolve to a local file yields none, so its generations stay
 * bound to the bootstrap that admitted them.
 */
async function pluginEntryDigests(
  config: OrreryConfig,
  configDir: string,
): Promise<{ spec: string; url: string; digest: string }[] | undefined> {
  const entries: { spec: string; url: string; digest: string }[] = [];
  for (const spec of config.plugins) {
    let url: URL;
    try {
      url = new URL(import.meta.resolve(pluginSpecifier(spec, configDir)));
    } catch {
      return undefined;
    }
    if (url.protocol !== "file:") return undefined;
    const bytes = await readFile(url).catch(() => undefined);
    if (!bytes) return undefined;
    entries.push({ spec, url: url.href, digest: createHash("sha256").update(bytes).digest("hex") });
  }
  return entries;
}
