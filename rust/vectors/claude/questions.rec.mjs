// Claude's AskUserQuestion as a form, and its answer, from packages/agents/src/claude-sdk/questions.ts.
import { answeredAskUserQuestion, askUserQuestionForm } from "../../../packages/agents/src/claude-sdk/questions.js";

const database = {
  question: "Which database should the service use?",
  header: "Database",
  multiSelect: false,
  options: [
    { label: "Postgres", description: "Relational", preview: "not shown" },
    { label: "SQLite", description: "Embedded" },
  ],
};
const features = {
  question: "Which features do you want?",
  header: "Features",
  multiSelect: true,
  options: [{ label: "Search", description: "Full text" }, { label: "Export", description: "" }, { label: "Log" }],
};
const odd = { ...database, question: "__proto__" };
const plain = { question: "Go on?", header: "", options: [{ label: "Yes" }] };
const accept = (content) => ({ action: "accept", content });

export default {
  form: {
    run: (input) => {
      const shown = askUserQuestionForm(input);
      return "refused" in shown ? shown : { form: shown.form, asked: shown.questions.map((q) => q.question) };
    },
    cases: [
      {},
      [],
      { questions: "none" },
      { questions: [] },
      { questions: [database] },
      { questions: [features] },
      { questions: [database, features] },
      { questions: [plain] },
      { questions: [odd] },
      { questions: [null] },
      { questions: [{ question: "Pick one?", options: [] }] },
      { questions: [{ question: 1, options: [{ label: "a" }] }] },
      { questions: [{ ...database, multiSelect: "yes", header: 3 }] },
      { questions: [database, { question: "x", options: [{ nolabel: 1 }] }] },
      { questions: [{ ...database, options: [{ label: "x".repeat(5000), description: "" }] }] },
      { questions: [database, { ...features, question: database.question }] },
      { questions: [{ ...database, options: [{ label: "a" }, { label: "a" }] }] },
    ].map((input) => ({ input })),
  },
  answer: {
    run: ({ input, answer }) => {
      const shown = askUserQuestionForm(input);
      return answeredAskUserQuestion(input, shown.questions, answer);
    },
    cases: [
      {
        input: { questions: [database] },
        answer: accept({ question_0: "Postgres", question_0_custom: " with pgvector " }),
      },
      { input: { questions: [database] }, answer: accept({ question_0: "Postgres" }) },
      { input: { questions: [database] }, answer: accept({ question_0_custom: "  " }) },
      { input: { questions: [database] }, answer: accept({}) },
      { input: { questions: [database] }, answer: accept({ question_0: "", question_0_custom: "MySQL" }) },
      { input: { questions: [database] }, answer: { action: "decline" } },
      {
        input: { questions: [database, features] },
        answer: accept({
          question_0_custom: "MySQL",
          question_1: ["Search", "Export"],
          question_1_custom: "Audit, later",
        }),
      },
      { input: { questions: [features] }, answer: accept({ question_0: ["Search"], question_0_custom: 'a "b"\n' }) },
      { input: { questions: [features] }, answer: accept({ question_0: [] }) },
      { input: { questions: [odd] }, answer: accept({ question_0: "Postgres", question_0_custom: "note" }) },
      {
        input: {
          answers: { [database.question]: "SQLite" },
          first: 1,
          annotations: { [database.question]: { notes: "forged" } },
          questions: [database],
          last: { kept: true },
        },
        answer: { action: "decline" },
      },
      {
        input: { questions: [database], answers: { forged: "x" }, annotations: { forged: {} } },
        answer: accept({ question_0: "SQLite" }),
      },
    ].map((input) => ({ input })),
  },
};
