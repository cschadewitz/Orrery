// The configuration schema as the settings form gets it.
import { ConfigFormSchemaSchema, ConfigSchemaDescriptionSchema } from "@orrery/protocol";
import { describeConfigFormSchema } from "../../../packages/daemon/src/config-form-schema.js";
import { describeConfigSchema } from "../../../packages/daemon/src/config-schema.js";

export default {
  flat: { run: () => ConfigSchemaDescriptionSchema.parse(describeConfigSchema()), cases: [{ input: null }] },
  form: { run: () => ConfigFormSchemaSchema.parse(describeConfigFormSchema()), cases: [{ input: null }] },
};
