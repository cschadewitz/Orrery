/**
 * A refused turn stays refused on the Claude Agent SDK route (#1135). When safeguards flag a
 * message, Claude Code by default re-runs it on another model (`switchModelsOnFlag`), or, set
 * to ask, offers that switch as a dialog (`refusal_fallback_prompt`). Neither is taken here:
 * ORCA turns the automatic switch off in the settings layer it passes, and declares no dialog
 * kinds, so Claude Code ends such a turn with the refusal. A person's consent is not a way past
 * a content refusal. Should Claude Code report a retry on another model anyway
 * (`model_refusal_fallback`), nobody approved it: the session fails the turn and stops rather
 * than show the session as running on that model.
 */

/** The settings ORCA passes so a flagged message is not re-run on another model. */
export const CLAUDE_REFUSAL_SETTINGS = { switchModelsOnFlag: false } as const;
