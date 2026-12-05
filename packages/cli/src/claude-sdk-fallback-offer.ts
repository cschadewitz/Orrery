/**
 * The per-agent setting for Claude Code's offers to retry a flagged turn on another model, on
 * the Claude Agent SDK route (#1135; `refusal-fallback.ts` in `@orrery/agents`).
 *
 * The agent's `claudeCode.modelFallbackOffer` decides when it is set: `on` or `off`. Left out,
 * the setting is off, and the first eligible offer asks a person once whether to turn retry
 * offers on. Orrery remembers that answer here, in a small file in the store, where an agent
 * cannot write: the occurrence flag (`asked`) and what the person picked (`enabled`). A config
 * value always wins over the remembered answer, and deleting an agent's entry asks again.
 *
 * The file is read on every use, so a session started later, or another daemon over the same
 * store, sees an answer as soon as it is written. Writes take the file's lock and replace the
 * file whole.
 */
import { mkdir, readFile, rename, unlink, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { randomUUID } from "node:crypto";
import { withFileLock } from "@orrery/store";
import type { ClaudeSdkFallbackOfferSetting, ClaudeSdkFallbackOfferState } from "@orrery/agents";

/** The store file that remembers each agent's answer, under the store directory. */
export const FALLBACK_OFFER_FILE = "claude-sdk-model-fallback-offer.json";

interface Remembered {
  asked: true;
  enabled: boolean;
  at: string;
}
interface FileShape {
  version: 1;
  agents: Record<string, Remembered>;
}

async function readRemembered(file: string): Promise<FileShape> {
  let text: string;
  try {
    text = await readFile(file, "utf8");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return { version: 1, agents: {} };
    throw error;
  }
  const parsed = JSON.parse(text) as Partial<FileShape>;
  if (parsed.version !== 1 || typeof parsed.agents !== "object" || parsed.agents === null)
    throw new Error(`${file} is not a retry-offer settings file Orrery wrote`);
  const agents: Record<string, Remembered> = {};
  for (const [id, entry] of Object.entries(parsed.agents)) {
    if (entry?.asked === true && typeof entry.enabled === "boolean")
      agents[id] = { asked: true, enabled: entry.enabled, at: String(entry.at ?? "") };
  }
  return { version: 1, agents };
}

/**
 * The setting for one agent. `configured` is the agent's `claudeCode.modelFallbackOffer`;
 * `storeDir` the resolved store directory.
 */
export function claudeSdkFallbackOfferSetting(o: {
  agentId: string;
  configured: "off" | "on" | undefined;
  storeDir: string;
  now?: () => Date;
}): ClaudeSdkFallbackOfferSetting {
  const file = join(o.storeDir, FALLBACK_OFFER_FILE);
  const now = o.now ?? (() => new Date());
  return {
    async state(): Promise<ClaudeSdkFallbackOfferState> {
      if (o.configured) return o.configured;
      const entry = (await readRemembered(file)).agents[o.agentId];
      if (!entry) return "ask-first";
      return entry.enabled ? "on" : "off";
    },
    async answered(enabled: boolean): Promise<void> {
      await mkdir(dirname(file), { recursive: true });
      await withFileLock(`${file}.lock`, async (stillHeld) => {
        const current = await readRemembered(file);
        current.agents[o.agentId] = { asked: true, enabled, at: now().toISOString() };
        // Staged in a file this writer creates itself (`wx`), so its mode is the one given here,
        // then renamed over the old file; on failure only that staging file is removed.
        const tmp = `${file}.${randomUUID()}.tmp`;
        await writeFile(tmp, `${JSON.stringify(current, null, 2)}\n`, { encoding: "utf8", mode: 0o600, flag: "wx" });
        try {
          await stillHeld();
          await rename(tmp, file);
        } catch (error) {
          await unlink(tmp).catch(() => undefined);
          throw error;
        }
      });
    },
  };
}
