/**
 * Codex's questions and MCP servers' forms as Orrery's forms (#1170): what a person is shown, what
 * Codex is answered, and what Orrery declines to show.
 */
import { describe, expect, it } from "vitest";
import {
  CODEX_QUESTION_DEFAULT_WAIT_MS,
  codexMcpForm,
  codexMcpFormResponse,
  codexQuestionCall,
  codexQuestionForm,
  codexQuestionResponse,
  isCodexMcpToolCallAsk,
  type CodexQuestion,
} from "../src/index.js";

const Q = (over: Partial<CodexQuestion> = {}): CodexQuestion => ({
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
const CALL = (over: Record<string, unknown> = {}) => ({
  threadId: "thr",
  turnId: "t1",
  itemId: "i1",
  questions: [Q()],
  isBlocking: true,
  autoResolutionMs: null,
  ...over,
});

describe("Codex's question calls", () => {
  it("waits for a blocking question, and for Codex's time or its default for a non-blocking one", () => {
    expect(codexQuestionCall(CALL())).toMatchObject({ waitMs: undefined, itemId: "i1" });
    expect(codexQuestionCall(CALL({ isBlocking: false, autoResolutionMs: 500 }))).toMatchObject({ waitMs: 500 });
    expect(codexQuestionCall(CALL({ isBlocking: false }))).toMatchObject({ waitMs: CODEX_QUESTION_DEFAULT_WAIT_MS });
    // a blocking question ignores the deprecated time
    expect(codexQuestionCall(CALL({ autoResolutionMs: 5 }))).toMatchObject({ waitMs: undefined });
  });

  it("reads nothing it does not know", () => {
    for (const bad of [
      null,
      CALL({ turnId: 1 }),
      CALL({ isBlocking: "yes" }),
      CALL({ isBlocking: false, autoResolutionMs: -1 }),
      CALL({ isBlocking: false, autoResolutionMs: 1.5 }),
      CALL({ questions: [{ ...Q(), isSecret: undefined }] }),
      CALL({ questions: [{ ...Q(), options: [{ label: "A" }] }] }),
      CALL({ questions: [{ ...Q(), options: "A" }] }),
    ])
      expect(codexQuestionCall(bad), JSON.stringify(bad)).toHaveProperty("problem");
  });
});

describe("the form a person answers", () => {
  it("shows one question as the message, a choice, and an optional 'Other' box when Codex offers one", () => {
    const one = codexQuestionForm([Q({ header: "Pick", isOther: true })]);
    expect(one).toEqual({
      form: {
        message: "Which?",
        fields: [
          {
            key: "question_0",
            kind: "choice",
            title: "Pick",
            required: false,
            options: [
              { value: "A", label: "A", description: "first" },
              { value: "B", label: "B" },
            ],
          },
          {
            key: "question_0_note",
            kind: "text",
            title: "Other",
            description: expect.any(String),
            required: false,
          },
        ],
      },
    });
  });

  it("gives several questions their own text, and a question without options a text box", () => {
    const shown = codexQuestionForm([Q({ id: "a" }), Q({ id: "b", question: "Why?", options: null })]);
    expect("form" in shown && shown.form).toMatchObject({
      message: "Codex asks the following questions.",
      fields: [
        { key: "question_0", kind: "choice", description: "Which?" },
        { key: "question_1_note", kind: "text", description: "Why?" },
      ],
    });
  });

  it("shows no secret, no empty call, and no two questions with one id", () => {
    expect(codexQuestionForm([Q({ isSecret: true })])).toHaveProperty("refused");
    expect(codexQuestionForm([])).toHaveProperty("refused");
    expect(codexQuestionForm([Q(), Q()])).toHaveProperty("refused");
  });
});

describe("Codex's answer", () => {
  it("is the pick and the typed note per question, by Codex's id; nothing for a skipped question", () => {
    const questions = [Q({ id: "a", isOther: true }), Q({ id: "b", options: null }), Q({ id: "c" })];
    expect(
      codexQuestionResponse(questions, {
        action: "accept",
        content: { question_0: "B", question_0_note: " more ", question_1_note: "because", question_2: "" },
      }),
    ).toEqual({ answers: { a: { answers: ["B", "user_note: more"] }, b: { answers: ["user_note: because"] } } });
  });

  it("never passes on a pick that is not one of the question's options", () => {
    expect(codexQuestionResponse([Q()], { action: "accept", content: { question_0: "Z" } })).toEqual({ answers: {} });
  });

  it("is nothing for a decline or no answer", () => {
    expect(codexQuestionResponse([Q()], { action: "decline" })).toEqual({ answers: {} });
    expect(codexQuestionResponse([Q()], undefined)).toEqual({ answers: {} });
  });

  it("keeps an id like __proto__ an own key", () => {
    const answer = codexQuestionResponse([Q({ id: "__proto__" })], { action: "accept", content: { question_0: "A" } });
    expect(Object.hasOwn(answer.answers, "__proto__")).toBe(true);
    expect(JSON.parse(JSON.stringify(answer))).toEqual({ answers: { ["__proto__"]: { answers: ["A"] } } });
  });
});

describe("an MCP server's own form", () => {
  const FORM = (over: Record<string, unknown> = {}) => ({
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
  const servers = new Set(["m"]);

  it("is told apart from Codex's MCP tool-call ask", () => {
    expect(isCodexMcpToolCallAsk(FORM())).toBe(false);
    expect(isCodexMcpToolCallAsk(FORM({ _meta: { codex_approval_kind: "mcp_tool_call" } }))).toBe(true);
  });

  it("is shown with the server's name ahead of its message", () => {
    expect(codexMcpForm(FORM(), servers)).toMatchObject({
      serverName: "m",
      turnId: "t1",
      form: { message: "m asks: Name?", fields: [{ key: "name", kind: "text" }] },
    });
  });

  it("is declined from another server, outside a turn, as a URL or OpenAI form, or beyond what Orrery shows", () => {
    for (const bad of [
      FORM({ serverName: "x" }),
      FORM({ turnId: null }),
      FORM({ mode: "url", url: "https://e.example", elicitationId: "e" }),
      FORM({ mode: "openaiForm" }),
      FORM({ requestedSchema: { type: "object", properties: {} } }),
    ])
      expect(codexMcpForm(bad, servers), JSON.stringify(bad)).toHaveProperty("refused");
  });

  it("answers with the person's content, or nothing", () => {
    expect(codexMcpFormResponse({ action: "accept", content: { name: "x" } })).toEqual({
      action: "accept",
      content: { name: "x" },
      _meta: null,
    });
    expect(codexMcpFormResponse({ action: "decline" })).toEqual({ action: "decline", content: null, _meta: null });
    expect(codexMcpFormResponse(undefined)).toEqual({ action: "cancel", content: null, _meta: null });
    expect(codexMcpFormResponse("decline")).toEqual({ action: "decline", content: null, _meta: null });
  });
});
