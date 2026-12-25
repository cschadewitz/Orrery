// The operator tool registry as the TypeScript has it, without its schemas.
import * as protocol from "../../../packages/protocol/src/index.js";

const { OPERATOR_OPERATIONS, OPERATOR_TOOLS } = protocol;

/** What identifies a tool's input: the operation's own, or the names of the fields it takes. */
const inputOf = (tool, input) =>
  input === OPERATOR_OPERATIONS[tool.operation].input ? "operation" : Object.keys(input.shape);

export default {
  tools: {
    run: (flags) =>
      protocol
        .operatorToolsWith((flag) => flags.includes(flag))
        .map(({ input, output: _, incubatingInput: __, ...tool }) => ({ ...tool, input: inputOf(tool, input) })),
    cases: [
      { name: "every flag off", input: [] },
      { name: "coordinator", input: ["coordinator"] },
    ],
  },
  operations: {
    run: (operation) => ({
      method: OPERATOR_OPERATIONS[operation].method,
      untargeted: protocol.untargetedOperation(operation),
      bytes: protocol.operatorCommandBytes(operation),
    }),
    cases: Object.keys(OPERATOR_OPERATIONS).map((input) => ({ name: input, input })),
  },
  "relay-id": {
    run: protocol.relayIdFor,
    cases: ["4000AB00-0000-4000-8000-00000000000F", "", "a-b", "É0000000-0000"].map((input) => ({ input })),
  },
};
