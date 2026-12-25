/**
 * The parts of a suite as the editor draws them (#2476): what is tested, the versions, the cases,
 * the graders, the answers and the limits. Each takes the whole draft and says what the draft is
 * after a change, by the path it changed; `suite-model.ts` has the rules of both.
 */
import { useState, type JSX } from "react";
import type {
  EvalProblemView,
  EvalSuiteDocument,
  EvalWorkflowOffer,
  EvalsSuitesChoicesResult,
  WorkflowInputDeclarationView,
} from "@orrery/protocol";
import { inputSensitive } from "../guided-launch/input-model.js";
import { Button, MachineText, Menu, textClass, type MenuItem } from "../ui/index.js";
import { AddByName, ChoiceField, Entries, Leftover, TypedField, type Option } from "./suite-fields.js";
import {
  declaredInputs,
  entryOf,
  formatDeclared,
  formatFree,
  formatLines,
  formatMinutes,
  formatNumber,
  formatTexts,
  freeId,
  getAt,
  isEntry,
  listOf,
  offerFor,
  parseDeclared,
  parseFree,
  parseLines,
  parseMinutes,
  parseNames,
  parseNumber,
  parseTexts,
  problemsOf,
  questionsOf,
  setIn,
  testsPrompt,
  textOf,
  variantsOf,
  type Doc,
  type Entry,
  type Path,
} from "./suite-model.js";

export interface PartProps {
  doc: Doc;
  edit: (change: (doc: Doc) => Doc) => void;
  problems: readonly EvalProblemView[];
  choices: EvalsSuitesChoicesResult;
  /** What the workflows the draft names take, ask and make. */
  offers: readonly EvalWorkflowOffer[];
}

const setter =
  (edit: PartProps["edit"]) =>
  (path: Path) =>
  (value: unknown): void =>
    edit((doc) => setIn(doc, path, value));

const trigger = `orrery-btn orrery-btn--sm ${textClass("caption")}`;
const named = (ids: readonly string[]): readonly Option[] => ids.map((id) => ({ value: id, label: id }));
const workflowOptions = (choices: EvalsSuitesChoicesResult): readonly Option[] =>
  choices.workflows.map(({ id, name }) => ({ value: id, label: name === id ? id : `${name} (${id})` }));

const ID_HELP = "Lower-case letters, digits and hyphens. Results are kept under it.";

// ----------------------------------------------------------------- an agent

/** The value of an agent choice: an agent by its id, or whichever agent has a role. */
const agentValue = (selector: unknown): string => {
  if (typeof selector === "string") return selector === "" ? "" : `agent:${selector}`;
  const { id, role } = entryOf(selector);
  return typeof id === "string" ? `agent:${id}` : typeof role === "string" ? `role:${role}` : "";
};
const agentOf = (value: string): unknown =>
  value.startsWith("role:") ? { role: value.slice("role:".length) } : value.slice("agent:".length);
const agentOptions = ({ agents, roles }: EvalsSuitesChoicesResult): readonly Option[] => [
  ...agents.map(({ id }) => ({ value: `agent:${id}`, label: id })),
  ...roles.map((role) => ({ value: `role:${role}`, label: `Whichever agent is the ${role}` })),
];

// --------------------------------------------------------------- the target

export function TargetPart({ doc, edit, problems, choices, offers }: PartProps): JSX.Element {
  const at = problemsOf(problems, "target");
  const set = setter(edit);
  const target = entryOf(doc["target"]);
  const prompt = testsPrompt(doc);
  const offer = offerFor(offers, textOf(target["workflow"]), textOf(target["version"]) || undefined);
  return (
    <>
      <ChoiceField
        label="Test a"
        path={["target"]}
        error={at.take([])}
        value={prompt ? "prompt" : "workflow"}
        options={[
          { value: "workflow", label: "Workflow" },
          { value: "prompt", label: "Prompt" },
        ]}
        help={
          prompt
            ? "Each trial gives the prompt to one agent, once."
            : "Each trial is a run of the workflow, from its start to its end."
        }
        onChange={(kind) =>
          edit((before) => ({
            ...before,
            target: kind === "prompt" ? { template: "", agent: choices.agents[0]?.id ?? "" } : { workflow: "" },
          }))
        }
      />
      {prompt ? (
        <>
          <ChoiceField
            label="Prompt"
            path={["target", "template"]}
            error={at.take(["template"])}
            value={textOf(target["template"])}
            options={named(choices.templates)}
            onChange={set(["target", "template"])}
          />
          <ChoiceField
            label="Agent"
            path={["target", "agent"]}
            error={at.take(["agent"], true)}
            value={agentValue(target["agent"])}
            options={agentOptions(choices)}
            onChange={(value) => set(["target", "agent"])(agentOf(value))}
          />
        </>
      ) : (
        <>
          <ChoiceField
            label="Workflow"
            path={["target", "workflow"]}
            error={at.take(["workflow"])}
            value={textOf(target["workflow"])}
            options={workflowOptions(choices)}
            onChange={(id) => edit((before) => ({ ...before, target: { workflow: id } }))}
          />
          <VersionField
            path={["target", "version"]}
            error={at.take(["version"])}
            value={target["version"]}
            offer={offer}
            onChange={set(["target", "version"])}
          />
        </>
      )}
      <Leftover problems={at.rest()} />
    </>
  );
}

function VersionField({
  path,
  error,
  value,
  offer,
  onChange,
}: {
  path: Path;
  error: string | undefined;
  value: unknown;
  offer: EvalWorkflowOffer | undefined;
  onChange: (value: unknown) => void;
}): JSX.Element {
  return (
    <ChoiceField
      label="Workflow version"
      path={path}
      error={error}
      value={textOf(value)}
      options={[{ value: "", label: "The one in use when it starts" }, ...named(offer?.versions ?? [])]}
      onChange={(version) => onChange(version === "" ? undefined : version)}
    />
  );
}

// ------------------------------------------------------------- the versions

/** What a version changes, in a line. */
function variantWords(entry: Entry): string {
  const { model, roles, templatePack, itemWorkflow } = entryOf(entry["overrides"]);
  const workflow = entryOf(entry["workflow"]);
  const parts = [
    ...(textOf(workflow["id"]) === ""
      ? []
      : [`workflow ${textOf(workflow["id"])} ${textOf(workflow["version"])}`.trim()]),
    ...(typeof model === "string"
      ? [model]
      : Object.entries(entryOf(model)).map(([id, name]) => `${id} on ${formatDeclared(name)}`)),
    ...Object.entries(entryOf(roles)).map(([role, agent]) => `${formatDeclared(agent)} as ${role}`),
    ...(textOf(templatePack) === "" ? [] : [`prompts from ${textOf(templatePack)}`]),
    ...(textOf(itemWorkflow) === "" ? [] : [`items by ${textOf(itemWorkflow)}`]),
  ];
  return parts.length === 0 ? "as it stands" : parts.join(", ");
}

export function VersionsPart({ doc, edit, problems, choices, offers }: PartProps): JSX.Element {
  const [open, setOpen] = useState<number | undefined>(undefined);
  const items = variantsOf(doc);
  /* The one version a file leaves unsaid is written down by the first change to it. */
  const editItems = (change: (items: readonly unknown[]) => readonly unknown[]): void =>
    edit((before) => ({ ...before, variants: [...change(variantsOf(before))] }));
  const set =
    (path: Path) =>
    (value: unknown): void =>
      edit((before) => setIn({ ...before, variants: [...variantsOf(before)] }, path, value));
  const prompt = testsPrompt(doc);

  return (
    <Entries
      label="Versions"
      noun="version"
      path={["variants"]}
      items={items}
      problems={problems}
      least={1}
      open={open}
      onOpen={setOpen}
      summary={(entry, at) => `${variantWords(entry)}${at === 0 ? " · the others are compared with this one" : ""}`}
      onRemove={(at) => editItems((held) => held.filter((_, index) => index !== at))}
      actions={(at) =>
        at === 0 ? null : (
          <Button
            size="sm"
            onClick={() => {
              editItems((held) => [held[at], ...held.filter((_, index) => index !== at)]);
              setOpen(0);
            }}
          >
            Compare the others with this one
          </Button>
        )
      }
      add={
        <Button
          size="sm"
          onClick={() => {
            editItems((held) => [...held, { id: freeId("version", held) }]);
            setOpen(items.length);
          }}
        >
          Add a version
        </Button>
      }
    >
      {(entry, index, own) => {
        const here: Path = ["variants", index];
        const at = problemsOf(own, here.join("."));
        const overrides = entryOf(entry["overrides"]);
        const workflow = entryOf(entry["workflow"]);
        const model = overrides["model"];
        const models = entryOf(model);
        const roles = entryOf(overrides["roles"]);
        const path = (...rest: Path): Path => [...here, ...rest];
        const moreModels: MenuItem[] = choices.agents
          .filter(({ id }) => !Object.hasOwn(models, id))
          .map(({ id }) => ({ id, label: id }));
        const moreRoles: MenuItem[] = choices.roles
          .filter((role) => !Object.hasOwn(roles, role))
          .map((role) => ({ id: role, label: role }));
        return (
          <>
            <IdField path={path("id")} error={at.take(["id"])} value={entry["id"]} onChange={set(path("id"))} />
            <TypedField
              label="Description"
              path={path("description")}
              error={at.take(["description"])}
              value={entry["description"]}
              onChange={set(path("description"))}
            />
            {(!prompt || entry["workflow"] !== undefined) && (
              <ChoiceField
                label="Workflow"
                path={path("workflow", "id")}
                error={[at.take(["workflow"]), at.take(["workflow", "id"])].filter(Boolean).join("; ") || undefined}
                value={textOf(workflow["id"])}
                options={[{ value: "", label: "The one that is tested" }, ...workflowOptions(choices)]}
                onChange={(id) => set(path("workflow"))(id === "" ? undefined : { id })}
              />
            )}
            {textOf(workflow["id"]) !== "" && (
              <VersionField
                path={path("workflow", "version")}
                error={at.take(["workflow", "version"])}
                value={workflow["version"]}
                offer={offerFor(offers, textOf(workflow["id"]), textOf(workflow["version"]) || undefined)}
                onChange={set(path("workflow", "version"))}
              />
            )}
            <ChoiceField
              label="Prompts from"
              path={path("overrides", "templatePack")}
              error={at.take(["overrides", "templatePack"])}
              value={textOf(overrides["templatePack"])}
              options={[{ value: "", label: "The ones in use" }, ...named(choices.packs)]}
              help="A template pack: its copy of a prompt is used where it has one."
              onChange={(pack) => set(path("overrides", "templatePack"))(pack === "" ? undefined : pack)}
            />
            {typeof model === "string" && (
              <TypedField
                label="Model"
                path={path("overrides", "model")}
                error={at.take(["overrides", "model"])}
                value={model}
                onChange={set(path("overrides", "model"))}
              />
            )}
            {Object.keys(models).map((agent) => (
              <TypedField
                key={`model:${agent}`}
                label={`Model for ${agent}`}
                path={path("overrides", "model", agent)}
                error={at.take(["overrides", "model", agent])}
                value={models[agent]}
                keep
                placeholder={choices.agents.find(({ id }) => id === agent)?.model}
                onChange={set(path("overrides", "model", agent))}
              />
            ))}
            {Object.keys(roles).map((role) => (
              <ChoiceField
                key={`role:${role}`}
                label={`Agent for ${role}`}
                path={path("overrides", "roles", role)}
                error={at.take(["overrides", "roles", role])}
                value={textOf(roles[role])}
                options={[
                  { value: "", label: "The one that has the role" },
                  ...choices.agents.map(({ id }) => ({ value: id, label: id })),
                ]}
                onChange={(agent) => set(path("overrides", "roles", role))(agent === "" ? undefined : agent)}
              />
            ))}
            {overrides["itemWorkflow"] !== undefined && (
              <ChoiceField
                label="Workflow for items"
                path={path("overrides", "itemWorkflow")}
                error={at.take(["overrides", "itemWorkflow"])}
                value={textOf(overrides["itemWorkflow"])}
                options={[{ value: "", label: "The one in use" }, ...workflowOptions(choices)]}
                onChange={(id) => set(path("overrides", "itemWorkflow"))(id === "" ? undefined : id)}
              />
            )}
            <Leftover problems={at.rest()} />
            <div className="orrery-evals__actions">
              {typeof model !== "string" && moreModels.length > 0 && (
                <Menu
                  label="Use another model for an agent"
                  items={moreModels}
                  triggerClassName={trigger}
                  onChoose={({ id }) =>
                    set(path("overrides", "model", id))(choices.agents.find((agent) => agent.id === id)?.model ?? "")
                  }
                >
                  Use another model…
                </Menu>
              )}
              {!prompt && moreRoles.length > 0 && choices.agents.length > 0 && (
                <Menu
                  label="Give a role to another agent"
                  items={moreRoles}
                  triggerClassName={trigger}
                  onChoose={({ id }) => set(path("overrides", "roles", id))(choices.agents[0]!.id)}
                >
                  Use another agent…
                </Menu>
              )}
            </div>
          </>
        );
      }}
    </Entries>
  );
}

function IdField({
  path,
  error,
  value,
  onChange,
}: {
  path: Path;
  error: string | undefined;
  value: unknown;
  onChange: (value: unknown) => void;
}): JSX.Element {
  return <TypedField label="Id" path={path} error={error} value={value} keep help={ID_HELP} onChange={onChange} />;
}

// ---------------------------------------------------------------- the cases

/** What a case is about: its description, or the first thing it is given. */
function caseWords(entry: Entry): string {
  if (textOf(entry["description"]) !== "") return textOf(entry["description"]);
  const [first] = Object.entries(entryOf(entry["vars"]));
  return first === undefined ? "nothing given" : `${first[0]}: ${formatDeclared(first[1])}`;
}

export function CasesPart({
  open,
  onOpen,
  ...props
}: PartProps & { open: number | undefined; onOpen: (at: number | undefined) => void }): JSX.Element {
  const { doc, edit, problems } = props;
  const items = listOf(doc["cases"]);
  return (
    <Entries
      label="Cases"
      noun="case"
      path={["cases"]}
      items={items}
      problems={problems}
      open={open}
      onOpen={onOpen}
      summary={caseWords}
      onRemove={(at) => edit((before) => ({ ...before, cases: listOf(before["cases"]).filter((_, i) => i !== at) }))}
      add={
        <Button
          size="sm"
          onClick={() => {
            edit((before) => {
              const held = listOf(before["cases"]);
              return { ...before, cases: [...held, { id: freeId("case", held) }] };
            });
            onOpen(items.length);
          }}
        >
          Add a case
        </Button>
      }
    >
      {(entry, index, own) => <CaseFields {...props} entry={entry} index={index} problems={own} />}
    </Entries>
  );
}

function CaseFields({ entry, index, ...props }: PartProps & { entry: Entry; index: number }): JSX.Element {
  const { doc, edit, problems, offers } = props;
  const here: Path = ["cases", index];
  const at = problemsOf(problems, here.join("."));
  const set = setter(edit);
  const path = (...rest: Path): Path => [...here, ...rest];
  const graders = at.within(["graders"]);
  const answers = at.within(["answers"]);
  const [openGrader, setOpenGrader] = useState<number | undefined>(undefined);
  return (
    <>
      <IdField path={path("id")} error={at.take(["id"])} value={entry["id"]} onChange={set(path("id"))} />
      <TypedField
        label="Description"
        path={path("description")}
        error={at.take(["description"])}
        value={entry["description"]}
        onChange={set(path("description"))}
      />
      <InputFields {...props} problems={at.within(["vars"])} vars={entryOf(entry["vars"])} at={path("vars")} />
      <TypedField
        label="Expected"
        path={path("expected")}
        error={at.take(["expected"], true)}
        help="What a good result looks like, in words or as JSON. A judge and an expression can read it."
        value={entry["expected"]}
        parse={parseFree}
        format={formatFree}
        rows={3}
        onChange={set(path("expected"))}
      />
      {!testsPrompt(doc) && (
        <TypedField
          label="Start from"
          path={path("gitRef")}
          error={at.take(["gitRef"])}
          help="A branch or a tag, in full. Left empty, a trial starts from what the workspace has checked out."
          placeholder="refs/heads/main"
          value={entry["gitRef"]}
          onChange={set(path("gitRef"))}
        />
      )}
      <AnswerFields
        questions={questionsOf(offers)}
        answers={entryOf(entry["answers"])}
        path={path("answers")}
        problems={answers}
        none="As the suite answers it"
        edit={edit}
      />
      <h3 className={`orrery-eyebrow ${textClass("eyebrow")}`}>Graders for this case alone</h3>
      <GraderEntries
        {...props}
        items={listOf(entry["graders"])}
        path={path("graders")}
        problems={graders}
        open={openGrader}
        onOpen={setOpenGrader}
      />
      <Leftover problems={at.rest()} />
    </>
  );
}

/** What a case gives the workflow or the prompt: each declared input, and any other by its name. */
function InputFields({ doc, edit, problems, offers, vars, at }: PartProps & { vars: Entry; at: Path }): JSX.Element {
  const set = setter(edit);
  const [extra, setExtra] = useState<readonly string[]>([]);
  const mine = problemsOf(problems, at.join("."));
  const declared = declaredInputs(offers);
  const offered = declared.filter(([name, field]) => !withheld(field) || Object.hasOwn(vars, name));
  const names = new Set(declared.map(([name]) => name));
  /* A prompt declares nothing, and says which words it lacks only when it is checked. */
  const prefix = `${at.join(".")}.`;
  const lacking = problems.flatMap(({ path }) =>
    path.startsWith(prefix) ? (/^[^.[]+/.exec(path.slice(prefix.length)) ?? []) : [],
  );
  const others = [...new Set([...Object.keys(vars), ...lacking, ...extra])].filter((name) => !names.has(name));
  const protectedNames = declared.filter(([, field]) => withheld(field)).map(([name]) => name);
  const closed = offers.length > 0 && offers.every((offer) => offer.inputSchema?.unknown === "reject");
  return (
    <>
      {offered.map(([name, field]) => (
        <DeclaredField
          key={name}
          name={name}
          field={field}
          path={[...at, name]}
          error={mine.take([name], true)}
          value={vars[name]}
          onChange={set([...at, name])}
        />
      ))}
      {others.map((name) => (
        <TypedField
          key={name}
          label={name}
          path={[...at, name]}
          error={mine.take([name], true)}
          help="Words, or JSON. Left empty, it is not given."
          value={vars[name]}
          parse={parseFree}
          format={formatFree}
          rows={isEntry(vars[name]) || Array.isArray(vars[name]) || testsPrompt(doc) ? 3 : 1}
          onChange={set([...at, name])}
        />
      ))}
      <Leftover problems={mine.rest()} />
      {protectedNames.length > 0 && (
        <p className={`orrery-evals__prose ${textClass("caption")}`}>
          {"Not offered here: "}
          {protectedNames.map((name, index) => (
            <span key={name}>
              {index > 0 && ", "}
              <MachineText text={name} />
            </span>
          ))}
          . A suite is a plain file, so it cannot hold a protected value.
        </p>
      )}
      {!closed && (
        <AddByName
          label="Name of another input"
          action="Add an input"
          taken={[...names, ...others]}
          onAdd={(name) => setExtra((held) => [...held, name])}
        />
      )}
    </>
  );
}

/** A suite may name a configured secret by its id, and hold no other protected value. */
const withheld = (field: WorkflowInputDeclarationView): boolean => field.type !== "secret" && inputSensitive(field);

const TYPE_WORDS: Readonly<Record<string, string>> = {
  string: "Text",
  secret: "The id of a configured secret, never its value",
  number: "A number",
  integer: "A whole number",
  boolean: "Yes or no",
  array: "A JSON list",
  object: "A JSON object",
};

function DeclaredField({
  name,
  field,
  path,
  error,
  value,
  onChange,
}: {
  name: string;
  field: WorkflowInputDeclarationView;
  path: Path;
  error: string | undefined;
  value: unknown;
  onChange: (value: unknown) => void;
}): JSX.Element {
  const help = [
    field.description ?? TYPE_WORDS[field.type] ?? field.type,
    ...(field.required === true ? ["It is required"] : []),
    ...(field.default === undefined
      ? []
      : [`Left empty, it is ${formatDeclared(field.default).slice(0, 80) || "empty"}`]),
  ]
    .map((sentence) => sentence.replace(/\.\s*$/, ""))
    .join(". ")
    .concat(".");
  const shared = { label: name, path, error, help };
  const options = field.enum ?? (field.type === "boolean" ? [true, false] : undefined);
  if (options !== undefined && (value === undefined || options.includes(value as string | number | boolean))) {
    return (
      <ChoiceField
        {...shared}
        value={value === undefined ? "" : JSON.stringify(value)}
        options={[
          { value: "", label: "Not given" },
          ...options.map((option) => ({ value: JSON.stringify(option), label: String(option) })),
        ]}
        onChange={(chosen) => onChange(chosen === "" ? undefined : (JSON.parse(chosen) as unknown))}
      />
    );
  }
  return (
    <TypedField
      {...shared}
      value={value}
      parse={(text) => parseDeclared(field, text)}
      format={formatDeclared}
      rows={field.type === "string" && (field.maxLength ?? Infinity) > 200 ? 3 : field.type === "object" ? 3 : 1}
      onChange={onChange}
    />
  );
}

// -------------------------------------------------------------- the graders

const GRADER_WORDS = {
  outcome: "How the run ended",
  field: "A field of an artifact",
  text: "The text of an artifact",
  expression: "An expression",
  usage: "What it used",
  judge: "A model reads it",
} as const;
type GraderType = keyof typeof GRADER_WORDS;
const isGraderType = (type: unknown): type is GraderType =>
  typeof type === "string" && Object.hasOwn(GRADER_WORDS, type);

const newGrader = (type: GraderType, items: readonly unknown[], choices: EvalsSuitesChoicesResult): Entry => ({
  id: freeId(type, items),
  type,
  ...(type === "field" ? { artifact: "", field: "" } : {}),
  ...(type === "text" ? { artifact: "" } : {}),
  ...(type === "expression" ? { when: "" } : {}),
  ...(type === "judge" ? { agent: choices.agents[0]?.id ?? "", rubric: "", artifacts: [] } : {}),
});

function graderWords(entry: Entry): string {
  const { type, artifact, artifacts, required } = entry;
  const about = [textOf(artifact), ...listOf(artifacts).filter((name) => typeof name === "string")].filter(Boolean);
  return [
    isGraderType(type) ? GRADER_WORDS[type] : formatDeclared(type),
    ...(about.length === 0 ? [] : [about.join(", ")]),
    ...(required === false ? ["does not decide"] : []),
  ].join(" · ");
}

export function GradersPart(props: PartProps): JSX.Element {
  const [open, setOpen] = useState<number | undefined>(undefined);
  return (
    <GraderEntries {...props} items={listOf(props.doc["graders"])} path={["graders"]} open={open} onOpen={setOpen} />
  );
}

function GraderEntries({
  edit,
  problems,
  choices,
  offers,
  items,
  path,
  open,
  onOpen,
}: PartProps & {
  items: readonly unknown[];
  path: Path;
  open: number | undefined;
  onOpen: (at: number | undefined) => void;
}): JSX.Element {
  const change = (next: (held: readonly unknown[]) => readonly unknown[]): void =>
    edit((doc) => {
      const after = next(listOf(getAt(doc, path)));
      /* A case's own list goes when it is empty; the suite's says that it has none. */
      return setIn(doc, path, after.length === 0 && path.length > 1 ? undefined : after);
    });
  return (
    <Entries
      label={path.length === 1 ? "Graders" : "Graders for this case"}
      noun="grader"
      path={path}
      items={items}
      problems={problems}
      open={open}
      onOpen={onOpen}
      summary={graderWords}
      onRemove={(at) => change((held) => held.filter((_, index) => index !== at))}
      add={
        <Menu
          label="Add a grader"
          items={Object.entries(GRADER_WORDS).map(([id, label]) => ({ id, label }))}
          triggerClassName={trigger}
          onChoose={({ id }) => {
            if (!isGraderType(id)) return;
            change((held) => [...held, newGrader(id, held, choices)]);
            onOpen(items.length);
          }}
        >
          Add a grader…
        </Menu>
      }
    >
      {(entry, index, own) => (
        <GraderFields
          entry={entry}
          path={[...path, index]}
          problems={own}
          edit={edit}
          choices={choices}
          artifacts={[...new Set(offers.flatMap((offer) => offer.artifacts))]}
        />
      )}
    </Entries>
  );
}

type FieldTest = "equals" | "oneOf" | "range";

function GraderFields({
  entry,
  path: here,
  problems,
  edit,
  choices,
  artifacts,
}: {
  entry: Entry;
  path: Path;
  problems: readonly EvalProblemView[];
  edit: PartProps["edit"];
  choices: EvalsSuitesChoicesResult;
  artifacts: readonly string[];
}): JSX.Element {
  const at = problemsOf(problems, here.join("."));
  const set = setter(edit);
  const path = (...rest: Path): Path => [...here, ...rest];
  const { type } = entry;
  const makes = artifacts.length === 0 ? undefined : `The workflow makes ${artifacts.join(", ")}.`;
  const held: FieldTest =
    entry["oneOf"] !== undefined
      ? "oneOf"
      : entry["min"] !== undefined || entry["max"] !== undefined
        ? "range"
        : "equals";
  /* Which test it is shows in the keys it has, so one that has none yet is held here. */
  const [chosen, setChosen] = useState<FieldTest>(held);
  const blank = ["equals", "oneOf", "min", "max"].every((key) => entry[key] === undefined);
  const test = blank ? chosen : held;
  /** A text, number or other field by its key, with its problem. */
  const field = (
    key: string,
    label: string,
    more: Partial<Parameters<typeof TypedField>[0]> = {},
    deep = false,
  ): JSX.Element => (
    <TypedField
      key={key}
      label={label}
      path={path(key)}
      error={at.take([key], deep)}
      value={entry[key]}
      onChange={set(path(key))}
      {...more}
    />
  );
  const number = { parse: parseNumber, format: formatNumber };
  const lines = { parse: parseTexts, format: formatTexts, rows: 3 };
  const artifact = (): JSX.Element =>
    field("artifact", "Artifact", { keep: true, ...(makes === undefined ? {} : { help: makes }) });

  return (
    <>
      <IdField path={path("id")} error={at.take(["id"])} value={entry["id"]} onChange={set(path("id"))} />
      {type === "outcome" && (
        <ChoiceField
          label="Passes when it"
          path={path("expect")}
          error={at.take(["expect"])}
          value={textOf(entry["expect"]) || "success"}
          options={[
            { value: "success", label: "Succeeds" },
            { value: "failure", label: "Fails" },
            { value: "cancelled", label: "Is cancelled" },
          ]}
          onChange={set(path("expect"))}
        />
      )}
      {type === "field" && (
        <>
          {artifact()}
          {field("field", "Field", { keep: true, help: "Its name, or a dotted path such as review.score." })}
          <ChoiceField
            label="Passes when it"
            path={path(test === "range" ? "min" : test)}
            value={test}
            options={[
              { value: "equals", label: "Is this value" },
              { value: "oneOf", label: "Is one of these values" },
              { value: "range", label: "Is a number in this range" },
            ]}
            onChange={(next) => {
              setChosen(next as FieldTest);
              edit((doc) =>
                ["equals", "oneOf", "min", "max"].reduce((to, key) => setIn(to, path(key), undefined), doc),
              );
            }}
          />
          {test === "equals" && field("equals", "Value", { parse: parseFree, format: formatFree }, true)}
          {test === "oneOf" &&
            field(
              "oneOf",
              "Values",
              { parse: parseLines, format: formatLines, rows: 3, help: "One on each line." },
              true,
            )}
          {test === "range" && field("min", "At least", number)}
          {test === "range" && field("max", "At most", number)}
        </>
      )}
      {type === "text" && (
        <>
          {artifact()}
          {field("contains", "Has all of", { ...lines, help: "One on each line." }, true)}
          {field("notContains", "Has none of", { ...lines, help: "One on each line." }, true)}
          {field("matches", "Matches", { help: "A regular expression, without slashes or flags." })}
          <ChoiceField
            label="Letter case"
            path={path("ignoreCase")}
            error={at.take(["ignoreCase"])}
            value={entry["ignoreCase"] === true ? "ignored" : "kept"}
            options={[
              { value: "kept", label: "Has to match" },
              { value: "ignored", label: "Does not matter" },
            ]}
            onChange={(value) => set(path("ignoreCase"))(value === "ignored" ? true : undefined)}
          />
        </>
      )}
      {type === "expression" &&
        field("when", "Passes when", {
          keep: true,
          rows: 3,
          help: "An Orrery expression that is true, over artifacts, steps, vars, run and case.",
        })}
      {type === "usage" && (
        <>
          {field("maxTurns", "Turns, at most", number)}
          {field("maxDurationMs", "Minutes, at most", { parse: parseMinutes, format: formatMinutes })}
          {field("maxCostUsd", "US dollars, at most", {
            ...number,
            help: "A trial whose agent reports no cost is ungraded.",
          })}
        </>
      )}
      {type === "judge" && (
        <>
          <ChoiceField
            label="Judge"
            path={path("agent")}
            error={at.take(["agent"], true)}
            value={agentValue(entry["agent"])}
            options={agentOptions(choices)}
            help="It is sent the rubric, the case and the artifacts below, and that spends too."
            onChange={(value) => set(path("agent"))(agentOf(value))}
          />
          {field("rubric", "Rubric", { keep: true, rows: 5, help: "What a pass is, in your words." })}
          {field(
            "artifacts",
            "Artifacts",
            {
              parse: (text) => parseNames(text) ?? [],
              format: formatTexts,
              rows: 2,
              help: ["One on each line.", ...(makes === undefined ? [] : [makes])].join(" "),
            },
            true,
          )}
          {field("passAt", "Passes at a score of", {
            ...number,
            help: "From 0 to 1. Left empty, the judge says pass or fail itself.",
          })}
        </>
      )}
      <ChoiceField
        label="Counts"
        path={path("required")}
        error={at.take(["required"])}
        value={entry["required"] === false ? "no" : "yes"}
        options={[
          { value: "yes", label: "A trial passes only if this does" },
          { value: "no", label: "It is recorded, and decides nothing" },
        ]}
        onChange={(value) => set(path("required"))(value === "no" ? false : undefined)}
      />
      {field("description", "Description")}
      <Leftover problems={at.rest()} />
    </>
  );
}

// -------------------------------------------------------------- the answers

export function AnswerFields({
  questions,
  answers,
  path,
  problems,
  none,
  edit,
}: {
  questions: readonly { nodeId: string; options: readonly string[] }[];
  answers: Entry;
  path: Path;
  problems: readonly EvalProblemView[];
  /** What no answer here means. */
  none: string;
  edit: (change: (doc: EvalSuiteDocument) => EvalSuiteDocument) => void;
}): JSX.Element | null {
  const at = problemsOf(problems, path.join("."));
  const asked = new Set(questions.map(({ nodeId }) => nodeId));
  const all = [
    ...questions,
    ...Object.keys(answers).flatMap((nodeId) => (asked.has(nodeId) ? [] : [{ nodeId, options: [] }])),
  ];
  const fields = all.map(({ nodeId, options }) => (
    <ChoiceField
      key={nodeId}
      label={`Answer ${nodeId}`}
      path={[...path, nodeId]}
      error={at.take([nodeId], true)}
      value={formatDeclared(answers[nodeId])}
      options={[{ value: "", label: none }, ...named(options)]}
      onChange={(option) => edit((doc) => setIn(doc, [...path, nodeId], option === "" ? undefined : option))}
    />
  ));
  const rest = at.rest();
  if (fields.length === 0 && rest.length === 0) return null;
  return (
    <>
      {fields}
      <Leftover problems={rest} />
    </>
  );
}

// --------------------------------------------------------------- how it runs

export function RunPart({ doc, edit, problems }: Pick<PartProps, "doc" | "edit" | "problems">): JSX.Element {
  const at = problemsOf(problems);
  const set = setter(edit);
  const limits = entryOf(doc["limits"]);
  const shared = doc["workspace"] === "shared";
  const limit = (key: string, label: string, more: Partial<Parameters<typeof TypedField>[0]>): JSX.Element => (
    <TypedField
      label={label}
      path={["limits", key]}
      error={at.take(["limits", key])}
      value={limits[key]}
      parse={parseNumber}
      format={formatNumber}
      onChange={set(["limits", key])}
      {...more}
    />
  );
  return (
    <>
      <TypedField
        label="Repeats"
        path={["repeats"]}
        error={at.take(["repeats"])}
        help="How many times each case runs with each version. Agents do not answer the same way twice."
        placeholder="3"
        value={doc["repeats"]}
        parse={parseNumber}
        format={formatNumber}
        onChange={set(["repeats"])}
      />
      <ChoiceField
        label="Workspace"
        path={["workspace"]}
        error={at.take(["workspace"])}
        value={textOf(doc["workspace"]) || "isolated"}
        options={[
          { value: "isolated", label: "Each trial has its own checkout" },
          { value: "shared", label: "All trials share this workspace" },
        ]}
        help={
          shared
            ? "Trials run one at a time, and one may see what an earlier one left. No version can be shown to be better."
            : "Needs a daemon on Linux. Anywhere else, the trials have to share the workspace."
        }
        onChange={(value) => set(["workspace"])(value === "isolated" ? undefined : value)}
      />
      {!shared && limit("concurrency", "Trials at once", { placeholder: "1" })}
      {limit("trialTimeoutMs", "Minutes for each trial", {
        placeholder: "30",
        parse: parseMinutes,
        format: formatMinutes,
        help: "One still running then is stopped, and fails.",
      })}
      {limit("maxCostUsd", "US dollars in all", {
        placeholder: "No limit",
        help: "No new trial starts once agents have reported this much. Trials already running go on.",
      })}
      {limit("maxTrials", "Trials, at most", {
        placeholder: "200",
        help: "A suite that comes to more does not start.",
      })}
      <Leftover problems={at.rest()} />
    </>
  );
}
