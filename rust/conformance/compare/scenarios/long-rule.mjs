/** Saved rules with very long title patterns: whoever loads them, and an agent that asks, is not held up by them. */
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { player, prepare, rule } from "./permissions.mjs";

export { prepare };
export const about = "saved rules with title patterns of 200,000 alternatives, groups, sets and halves of quantifiers";

const PATTERNS = ["a|", "Edit|", "(?:a|b)|", "a{0", "[Ee]", "\\k<", "(a)?|"].map((part) => part.repeat(200_000 / 4));

export async function session({ start, workspace }) {
  const rules = [
    ...PATTERNS.map((titlePattern) => rule({ kind: "edit", titlePattern }, "allow")),
    rule({ kind: "fetch", titlePattern: `^(?:${"a|".repeat(200_000)}Fetch .*)$` }, "allow"),
    rule({ kind: "think", titlePattern: `^(?:${"a|".repeat(200_000)}Think)$` }, "deny"),
  ];
  writeFileSync(
    join(workspace, "orrery.permissions.json"),
    JSON.stringify({ version: 1, agents: { unsaid: { rules } } }),
  );
  const daemon = await start();
  await player(daemon).play("unsaid", "few");
  await daemon.stop();
}
