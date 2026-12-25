// Codex's questions and an MCP server's forms, from packages/agents/src/codex-app-server-questions.ts.
import {
  codexMcpForm,
  codexMcpFormResponse,
  codexQuestionCall,
  codexQuestionForm,
  codexQuestionResponse,
  isCodexMcpToolCallAsk,
} from "../../../packages/agents/src/codex-app-server-questions.ts";

const Q = (over = {}) => ({
  id: "q",
  header: "",
  question: "Which?",
  isOther: false,
  isSecret: false,
  options: [
    { label: "A", description: "first" },
    { label: "B", description: "" },
  ],
  ...over,
});
const CALL = (over = {}) => ({
  threadId: "thr",
  turnId: "t1",
  itemId: "i1",
  questions: [Q()],
  isBlocking: true,
  autoResolutionMs: null,
  ...over,
});
const FORM = (over = {}) => ({
  threadId: "thr",
  turnId: "t1",
  serverName: "m",
  environmentId: null,
  mode: "form",
  message: "Name?",
  requestedSchema: { type: "object", properties: { name: { type: "string" } } },
  _meta: null,
  ...over,
});
const named = (cases) => Object.entries(cases).map(([name, input]) => ({ name, input }));

export default {
  call: {
    run: (params) => codexQuestionCall(params),
    cases: named({
      blocking: CALL(),
      "blocking with the deprecated time": CALL({ autoResolutionMs: 5 }),
      "non-blocking with Codex's time": CALL({ isBlocking: false, autoResolutionMs: 500 }),
      "non-blocking with no time to wait": CALL({ isBlocking: false, autoResolutionMs: 0 }),
      "non-blocking with no time named": CALL({ isBlocking: false, autoResolutionMs: undefined }),
      "without questions in it": CALL({ questions: [] }),
      "a question with no options": CALL({ questions: [Q({ options: undefined }), Q({ options: [] })] }),
      null: null,
      "a list": [],
      "a turn that is no string": CALL({ turnId: 1 }),
      "no item": CALL({ itemId: undefined }),
      "isBlocking in words": CALL({ isBlocking: "yes" }),
      "a negative time": CALL({ isBlocking: false, autoResolutionMs: -1 }),
      "a broken time": CALL({ isBlocking: false, autoResolutionMs: 1.5 }),
      "a time in words": CALL({ autoResolutionMs: "5" }),
      "no question list": CALL({ questions: {} }),
      "a question that does not say it is secret": CALL({ questions: [{ ...Q(), isSecret: undefined }] }),
      "a question that is no object": CALL({ questions: ["Which?"] }),
      "an option without its description": CALL({ questions: [Q({ options: [{ label: "A" }] })] }),
      "options that are no list": CALL({ questions: [Q({ options: "A" })] }),
    }),
  },
  form: {
    run: (questions) => codexQuestionForm(questions),
    cases: named({
      "one choice": [Q()],
      "one choice with a header and another answer": [Q({ header: "Pick", isOther: true })],
      "one text question": [Q({ options: null })],
      "one text question with a header": [Q({ options: [], header: "Why" })],
      "several questions": [
        Q({ id: "a", isOther: true }),
        Q({ id: "b", question: "Why?", options: null }),
        Q({ id: "c", header: "H", options: null }),
      ],
      secret: [Q({ isSecret: true })],
      none: [],
      "two with one id": [Q(), Q()],
      "a choice given twice": [
        Q({
          options: [
            { label: "A", description: "" },
            { label: "A", description: "" },
          ],
        }),
      ],
      "a question too long to show": [Q({ question: "x".repeat(9000) })],
    }),
  },
  answer: {
    run: ({ questions, answer }) => codexQuestionResponse(questions, answer ?? undefined),
    cases: named({
      "picks and notes": {
        questions: [Q({ id: "a", isOther: true }), Q({ id: "b", options: null }), Q({ id: "c" })],
        answer: {
          action: "accept",
          content: { question_0: "B", question_0_note: " more ", question_1_note: "because", question_2: "" },
        },
      },
      "a pick that is not an option": { questions: [Q()], answer: { action: "accept", content: { question_0: "Z" } } },
      "a pick for a question without options": {
        questions: [Q({ options: null })],
        answer: { action: "accept", content: { question_0: "A" } },
      },
      "values of other types": {
        questions: [Q()],
        answer: { action: "accept", content: { question_0: ["A"], question_0_note: 1 } },
      },
      declined: { questions: [Q()], answer: { action: "decline" } },
      "no answer": { questions: [Q()], answer: null },
      "an id like __proto__": {
        questions: [Q({ id: "__proto__" })],
        answer: { action: "accept", content: { question_0: "A" } },
      },
    }),
  },
  "mcp-form": {
    run: (params) => ({ toolCall: isCodexMcpToolCallAsk(params), form: codexMcpForm(params, new Set(["m"])) }),
    cases: named({
      form: FORM(),
      "a form without a message": FORM({ message: undefined }),
      "Codex's tool-call ask": FORM({ _meta: { codex_approval_kind: "mcp_tool_call" } }),
      "another server": FORM({ serverName: "x" }),
      "no server": FORM({ serverName: null }),
      "no thread": FORM({ threadId: "" }),
      "no turn": FORM({ turnId: null }),
      "an empty turn": FORM({ turnId: "" }),
      "a URL": FORM({ mode: "url", url: "https://e.example", elicitationId: "e" }),
      "an OpenAI form": FORM({ mode: "openaiForm" }),
      "a form with no fields": FORM({ requestedSchema: { type: "object", properties: {} } }),
      "a form with no schema": FORM({ requestedSchema: undefined }),
      "a message too long to show whole": FORM({ message: "x".repeat(8000) }),
      "params that are null": null,
      "params that are a list": [],
    }),
  },
  "mcp-answer": {
    run: (answer) => codexMcpFormResponse(answer ?? undefined),
    cases: named({
      accepted: { action: "accept", content: { name: "x", n: 1 } },
      declined: { action: "decline" },
      "no answer": null,
    }),
  },
};
