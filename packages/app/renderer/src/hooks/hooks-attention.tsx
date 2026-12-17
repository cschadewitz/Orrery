/**
 * Hooks waiting for trust, on Attention (#1946, experimental flag `hooks`): an enabled hook in a
 * counted source that is not trusted does not run, and at a security gate it fails closed, so it
 * is something a person should act on. The same rule the daemon logs its attention item by
 * (`waitsForTrust`). It blocks no run of its own and is out of the waiting count, like memory's
 * notes. Drawn only when the daemon lists `hooks.list` and a hook waits; trusting happens in
 * Settings › Hooks, where the review is.
 */
import type { JSX } from "react";
import { Button, Text, counted } from "../ui/index.js";
import { useHooks } from "./use-hooks.js";
import { waitsForTrust } from "./hooks-model.js";

const quiet = (): void => undefined;

export function HooksAttention({ onOpenConfig }: { onOpenConfig?: (() => void) | undefined }): JSX.Element | null {
  const feed = useHooks(quiet);
  if (feed.state.phase !== "ready") return null;
  const waiting = feed.state.hooks.filter(waitsForTrust);
  if (waiting.length === 0) return null;
  return (
    <section className="orrery-attn__section" aria-label="Hooks waiting for trust" data-hooks-attention="">
      <Text style="eyebrow" as="h2">
        Hooks
      </Text>
      <Text style="caption">
        {`${counted(waiting.length, "hook")} not trusted. Until the owner trusts ${waiting.length === 1 ? "it, it does" : "them, they do"} not run, and at a security gate the calls ${waiting.length === 1 ? "it covers are" : "they cover are"} refused.`}
      </Text>
      {onOpenConfig && (
        <Button size="sm" onClick={onOpenConfig}>
          Review hooks in Settings
        </Button>
      )}
    </section>
  );
}
