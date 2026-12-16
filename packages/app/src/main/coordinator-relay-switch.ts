/**
 * The app relay's per-remote switch (#1903, part 2; incubating flag `coordinator`, protocol 2.90): whether
 * the person let a remote daemon's coordinator reach this computer's bundled daemon through the app.
 * Off by default, and off for any remote it does not name.
 *
 * A switch is kept per remote by that remote's **verified** workspace id (the identity its `hello`
 * answered on the app's own authenticated connection), never by a URL or a name: a profile that now
 * reaches another daemon, or a URL another daemon now answers at, finds its switch off. The name is
 * kept only to say which remote it was.
 *
 * Persisted in one small file in the app's user data, written whole (a temporary file renamed over
 * it). A file that is missing, unreadable or not exactly this shape reads as every switch off: it
 * fails closed and is overwritten by the next change. Nothing secret is kept here.
 */
import { mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { z } from "zod";

const WORKSPACE_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

const SwitchFileSchema = z.strictObject({
  version: z.literal(1),
  /** The remotes whose switch is on, by verified workspace id. */
  on: z.record(z.string().regex(WORKSPACE_ID), z.strictObject({ name: z.string().max(200), since: z.iso.datetime() })),
});
type SwitchFile = z.infer<typeof SwitchFileSchema>;

export interface RelaySwitchesOptions {
  file: string;
  now?: () => Date;
  /** Seams for the test. */
  read?: (file: string) => string;
  write?: (file: string, text: string) => void;
}

function writeWhole(file: string, text: string): void {
  mkdirSync(dirname(file), { recursive: true });
  const temporary = `${file}.${process.pid}.tmp`;
  writeFileSync(temporary, text, { mode: 0o600 });
  renameSync(temporary, file);
}

export class RelaySwitches {
  private readonly listeners = new Set<() => void>();

  constructor(private readonly options: RelaySwitchesOptions) {}

  private load(): SwitchFile {
    try {
      const parsed = SwitchFileSchema.safeParse(
        JSON.parse((this.options.read ?? ((f) => readFileSync(f, "utf8")))(this.options.file)),
      );
      if (parsed.success) return parsed.data;
    } catch {
      // Missing or unreadable: every switch is off.
    }
    return { version: 1, on: {} };
  }

  /** Whether the switch for the remote whose verified workspace id is `workspaceId` is on. */
  isOn(workspaceId: string | undefined): boolean {
    if (!workspaceId) return false;
    return Object.hasOwn(this.load().on, workspaceId.toLowerCase());
  }

  /**
   * Turn the switch for one remote on or off, by its verified workspace id, and tell the listeners.
   * A workspace id that is not one is refused, and nothing is written.
   */
  set(workspaceId: string, on: boolean, name = ""): void {
    const id = workspaceId.toLowerCase();
    if (!WORKSPACE_ID.test(id)) throw new Error("A relay switch names a remote by its verified workspace id");
    const file = this.load();
    if (on) file.on[id] = { name: name.slice(0, 200), since: (this.options.now?.() ?? new Date()).toISOString() };
    else delete file.on[id];
    (this.options.write ?? writeWhole)(this.options.file, `${JSON.stringify(file, null, 2)}\n`);
    for (const listener of this.listeners) listener();
  }

  /** Called after every change. */
  onChange(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }
}
