/**
 * `@orrery/agents/review-judge`: what the daemon and CLI need from the plain-rule review judge (#701), kept off the
 * general `@orrery/agents` barrel so that importing agents never pulls the inactive judge in. Nothing exported here
 * turns a judge on.
 */
export { askRouteRunsOn } from "../ask-agent/agent.js";
export {
  preparePlainRuleJudge,
  plainRuleDisclosureQuery,
  type PlainRuleConnectionRefusal,
  type PlainRuleJudgeConfig,
  type PreparedPlainRuleJudge,
  type PlainRuleDisclosureGrant,
  type PlainRuleDisclosureQuery,
  type PlainRuleDisclosureService,
} from "./plain-rule-connection.js";
export {
  plainRuleAgentMayAllow,
  plainRuleAgentOf,
  plainRuleAgentRouteOn,
  type PlainRuleAgentProviderConfig,
  type PlainRuleAgentService,
  type PlainRuleAgentSetup,
} from "./plain-rule-agent.js";
export { JUDGE_DISCLOSURE_PURPOSE } from "./connection.js";
export {
  PLAIN_RULE_ACTION_CLASSES,
  PLAIN_RULE_ADVICE_CLASSES,
  PLAIN_RULE_REQUEST_SCHEMA,
  PLAIN_RULE_REQUEST_SCHEMAS,
} from "./plain-rule.js";
export { judgeSecretRef, secretJudgeCredentials } from "./secret-credentials.js";
export type { JudgePermission, PlainRuleActionClass } from "./plain-rule.js";
export type { HttpsRequestFn } from "./https-sender.js";
