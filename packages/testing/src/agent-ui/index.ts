/**
 * Hostile fixtures for agent-designed UI (#1975): text, specs and inputs that try to make a
 * view something other than a view, and the requests by which a caller that may only propose
 * would try to decide, read or pass as the person (`authority.ts`). Shared by the protocol's, the daemon's and the MCP
 * adapter's tests, and by any renderer's (import it by path; it depends on nothing).
 *
 * Not exported from the package root: `orrery demo` loads that, and none of this belongs in it.
 */
export { ABSENT_KINDS, BANNED_KEYS, HOSTILE_TEXTS, PROTOTYPE_KEYS, type HostileTextName } from "./texts.js";
export {
  fixtureJson,
  hostileFixtures,
  type HostileFixture,
  type HostileGroup,
  type HostileLimits,
  type Json,
} from "./specs.js";
export {
  bannedKeyInputs,
  baseSpec,
  changedAt,
  exoticInputs,
  extremeNumberInputs,
  hostileTextInputs,
  objectPaths,
  prototypeKeyInputs,
  stringPaths,
  type HostileInput,
} from "./inputs.js";
export { injectedProposals, type InjectedProposal } from "./injection.js";
export { ANSWER_VALUES, loadAnswer, type AnswerSources } from "./answers.js";
export { authorshipClaims, proposerAttempts, type ProposerAttempt, type WithheldGrant } from "./authority.js";
