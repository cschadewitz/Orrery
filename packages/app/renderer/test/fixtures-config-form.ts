/**
 * The configuration as today's daemon answers `config.get`: with the form schema and its
 * presentation, which is what the Config surface draws its form from (#1367).
 */
import { ConfigFormSchemaSchema, type ConfigGetResult } from "@orrery/protocol";
import { describeConfigFormSchema } from "../../../daemon/src/config-form-schema.js";
import { authoritativeDaemonTarget, type FakeBridge } from "./fake-bridge.js";
import { CONFIG_GET } from "./fixtures-config.js";

export const CONFIG_GET_WITH_FORM: ConfigGetResult = {
  ...CONFIG_GET,
  formSchema: ConfigFormSchemaSchema.parse(describeConfigFormSchema()),
};

/** A connected, identified daemon that answers with the form schema: the Config surface's editable case. */
export function editableConfig(fake: FakeBridge, memory?: Record<string, unknown>): void {
  fake.bridge.daemonConnection = authoritativeDaemonTarget();
  const result = structuredClone(CONFIG_GET_WITH_FORM);
  if (memory) result.config.parsed = { ...(result.config.parsed as Record<string, unknown>), memory };
  fake.script({ "config.get": () => ({ ok: true, result: structuredClone(result) }) });
}
