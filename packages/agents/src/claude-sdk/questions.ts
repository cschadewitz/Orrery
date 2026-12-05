/**
 * Claude's `AskUserQuestion` on a Claude Agent SDK session (#1135): the questions become the
 * same form a person answers on the ACP route (#1133), and the person's answer becomes the
 * tool's `answers`, as Claude Code's own question UI fills them in.
 *
 * The form is the one Claude's ACP adapter sends Orrery for the same tool: per question, a choice
 * (`question_<n>`, a list for a multi-select question) and an optional free-text box beside it
 * (`question_<n>_custom`), nothing required, so a person can skip a question. It is checked by
 * `elicitationForm`, like every agent question, and declined if it is beyond what Orrery shows.
 * An option's `preview` is not shown: the form has no place for it.
 *
 * The answer is folded the way that adapter folds it. A single-select question is answered by
 * the pick, with the typed text as the pick's note (Claude's `annotations[question].notes`), or
 * by the typed text alone when nothing was picked. A multi-select question's picks and typed
 * text together are its answer, comma-joined in Claude Code's own quoting. A decline answers
 * nothing, which Claude tells the model as the person not answering.
 */
import { elicitationForm, type ElicitationAnswer, type ElicitationForm } from "@orrery/core";

/** The tool Claude asks the person with. */
export const CLAUDE_ASK_USER_QUESTION = "AskUserQuestion";

interface Question {
  question: string;
  header?: string;
  multiSelect?: boolean;
  options: { label: string; description?: string }[];
}

const isRecord = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

/** The tool input's questions, or undefined when it has none Orrery can show. */
function questionsOf(input: unknown): Question[] | undefined {
  if (!isRecord(input) || !Array.isArray(input.questions)) return undefined;
  const questions: Question[] = [];
  for (const q of input.questions) {
    // A malformed question refuses the whole form: an answer without it is not what was asked.
    if (!isRecord(q) || typeof q.question !== "string" || !Array.isArray(q.options) || q.options.length === 0)
      return undefined;
    const options: Question["options"] = [];
    for (const o of q.options) {
      if (!isRecord(o) || typeof o.label !== "string") return undefined;
      options.push({ label: o.label, ...(typeof o.description === "string" ? { description: o.description } : {}) });
    }
    questions.push({
      question: q.question,
      ...(typeof q.header === "string" && q.header ? { header: q.header } : {}),
      multiSelect: q.multiSelect === true,
      options,
    });
  }
  // The answer is keyed by question text: two questions with one text could not both be answered.
  if (new Set(questions.map((q) => q.question)).size !== questions.length) return undefined;
  return questions.length ? questions : undefined;
}

const pick = (i: number) => `question_${i}`;
const custom = (i: number) => `question_${i}_custom`;

/**
 * The form a person answers for one `AskUserQuestion` call, or why Orrery declines to show it.
 * `questions` is what the answer is folded against.
 */
export function askUserQuestionForm(
  input: unknown,
): { form: ElicitationForm; questions: readonly Question[] } | { refused: string } {
  const questions = questionsOf(input);
  if (!questions) return { refused: "the question has no options Orrery can show" };
  const single = questions.length === 1;
  const properties: Record<string, unknown> = {};
  questions.forEach((q, i) => {
    const options = q.options.map((o) => ({
      const: o.label,
      title: o.label,
      ...(o.description ? { description: o.description } : {}),
    }));
    // One question is the form's message; several each carry their own text.
    const about = {
      ...(q.header ? { title: q.header } : {}),
      ...(single ? {} : { description: q.question }),
    };
    properties[pick(i)] = q.multiSelect
      ? { type: "array", ...about, items: { anyOf: options } }
      : { type: "string", ...about, oneOf: options };
    properties[custom(i)] = {
      type: "string",
      title: "Other",
      description: q.multiSelect
        ? "Type your own answer to add to your selection above (optional)."
        : "Type your own answer, or add a note to the option you chose above (optional).",
    };
  });
  const checked = elicitationForm(single ? questions[0]!.question : "Please answer the following questions.", {
    type: "object",
    properties,
  });
  return "refused" in checked ? checked : { form: checked.form, questions };
}

/** A multi-select answer as Claude Code writes it: comma-joined, an item with ", " or `"` quoted. */
function joinMultiSelect(items: readonly string[]): string {
  return items.map((item) => (item.includes(", ") || item.includes('"') ? JSON.stringify(item) : item)).join(", ");
}

/**
 * The tool input with the person's answer in it. `answers` and `annotations` are always replaced
 * by what the person gave (nothing, for a decline): whatever the call itself carried in them is
 * dropped, so the model never reads an answer the person did not give.
 */
export function answeredAskUserQuestion(
  input: Record<string, unknown>,
  questions: readonly Question[],
  answer: ElicitationAnswer,
): Record<string, unknown> {
  const { answers: _claimed, annotations: _claimedNotes, ...asked } = input;
  // Built as entries: a question's text is only ever an own key (`__proto__` included).
  const answers: [string, string][] = [];
  const annotations: [string, { notes: string }][] = [];
  if (answer.action === "accept")
    questions.forEach((q, i) => {
      const typed = answer.content[custom(i)];
      const text = typeof typed === "string" ? typed.trim() : "";
      const value = answer.content[pick(i)];
      const picks = (Array.isArray(value) ? value : value === undefined ? [] : [value])
        .map(String)
        .filter((item) => item !== "");
      if (q.multiSelect) {
        const joined = joinMultiSelect(text ? [...picks, text] : picks);
        if (joined) answers.push([q.question, joined]);
        return;
      }
      const picked = picks.join(", ");
      if (!picked) {
        if (text) answers.push([q.question, text]);
        return;
      }
      answers.push([q.question, picked]);
      if (text) annotations.push([q.question, { notes: text }]);
    });
  return {
    ...asked,
    answers: Object.fromEntries(answers),
    ...(annotations.length ? { annotations: Object.fromEntries(annotations) } : {}),
  };
}
