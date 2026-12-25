/**
 * What a `run_one_off_workflow` card shows (#2445, incubating flag `one-off-workflows`): the whole
 * graph the approval would start, from `readOneOffCard`, the reading the CLI prints too.
 *
 * - **Two voices.** What Orrery read when the action was proposed (the agent, its host, what its
 *   shell may do, a template's text, who answers a gate, what a published workflow may do, the turn
 *   limit) stands in a block headed "Checked by Orrery". Everything else is the coordinator's words, and the card
 *   says so once, above it.
 * - **Drawn, then listed.** Each graph is a `GraphFigure`, then every step in full: prompts and
 *   templates are never cut short or folded away, because the approval covers all of them.
 * - `Enter` on a drawn step, or the button under the drawing, goes to that step in the list.
 */
import { useId, useRef, type JSX, type ReactNode } from "react";
import {
  ONE_OFF_HOOKS_WORDS,
  ONE_OFF_PUBLISHED_WORDS,
  ONE_OFF_SHELL_WORDS,
  ONE_OFF_SPENDING_WORDS,
  oneOffAgentWords,
  oneOffArrowWords,
  oneOffGraphTitle,
  oneOffLimitWords,
  oneOffRunWords,
  type OneOffCard,
  type OneOffCardAgent,
  type OneOffCardGraph,
  type OneOffCardQuestion,
  type OneOffCardStep,
  type OneOffCardWorkflow,
  type OneOffFact,
} from "@orrery/protocol";
import {
  Button,
  GraphFigure,
  Text,
  Well,
  WorkflowNode,
  asNodeType,
  counted,
  textClass,
  type DataTableRow,
} from "../ui/index.js";

const NAME = `orrery-oneoff__name ${textClass("caption")}`;
const MACHINE = `orrery-kv__value orrery-kv__value--line orrery-coord-action__value ${textClass("mono-body")}`;
const PROSE = `orrery-kv__value orrery-coord-action__value ${textClass("body")}`;

const COLUMNS = [
  { key: "step", label: "Step" },
  { key: "type", label: "Type" },
  { key: "name", label: "Name" },
  { key: "next", label: "Leads to" },
];

function Row({ label, prose, children }: { label: string; prose?: boolean; children: ReactNode }): JSX.Element {
  return (
    <div className="orrery-kv__item">
      <dt className={NAME}>{label}</dt>
      <dd className={prose ? PROSE : MACHINE}>{children}</dd>
    </div>
  );
}

function Facts({ facts, label }: { facts: readonly OneOffFact[]; label: string }): JSX.Element | null {
  if (facts.length === 0) return null;
  return (
    <dl className="orrery-kv" aria-label={label}>
      {facts.map((fact, index) => (
        <Row key={index} label={fact.label} prose={fact.prose === true}>
          {fact.value}
        </Row>
      ))}
    </dl>
  );
}

/** What Orrery read itself. The one ground on the card that is not the coordinator's words. */
function Checked({ children }: { children: ReactNode }): JSX.Element {
  return (
    <div className="orrery-oneoff__checked">
      <Text style="eyebrow">Checked by Orrery</Text>
      {children}
    </div>
  );
}

function Shell({ agent }: { agent: OneOffCardAgent }): JSX.Element {
  const loud = agent.shell === "any" || agent.shell === "unknown";
  return <span className={textClass(loud ? "body-strong" : "body")}>{ONE_OFF_SHELL_WORDS[agent.shell]}</span>;
}

/** Who answers a question. A gate that can answer itself is never drawn as a stop for a person. */
function Answer({ question: { automatic } }: { question: OneOffCardQuestion }): JSX.Element {
  if (!automatic) return <span className={textClass("body")}>Waits for a person to answer.</span>;
  const machine = (text: string) => <span className={textClass("mono-body")}>{text}</span>;
  return (
    <span className={textClass("body-strong")}>
      Answers itself with {machine(automatic.option)} when {machine(automatic.when)}. Then nobody is asked.
    </span>
  );
}

export function OneOffFacts({ card }: { card: OneOffCard }): JSX.Element {
  const steps = card.graphs.flatMap((graph) => graph.steps);
  // One line for each agent as it would run, however many steps it has.
  const agents = new Map<string, OneOffCardAgent>();
  for (const { checked } of steps)
    if (checked.agent)
      agents.set(JSON.stringify([oneOffAgentWords(checked.agent), checked.agent.shell]), checked.agent);

  return (
    <div className="orrery-oneoff">
      <p className={`orrery-oneoff__task ${textClass("body-strong")}`}>{card.task}</p>
      <Text style="caption" as="p">
        Approving starts this workflow once, as you. It is not saved. The task, steps, prompts and inputs are the
        coordinator&apos;s words, except where it says Orrery checked them.
      </Text>
      {card.revealed && (
        <Text style="body-strong" as="p">
          Some of this text holds hidden characters. Each is written out as its code, such as [U+202E].
        </Text>
      )}
      <Checked>
        <dl className="orrery-kv" aria-label="What Orrery checked">
          <Row label="Turn limit" prose>
            {`${oneOffLimitWords(card.checked.maxTurns)} ${ONE_OFF_SPENDING_WORDS}`}
          </Row>
          {[...agents].map(([key, agent]) => (
            <Row key={key} label="Agent" prose>
              <span className={textClass("mono-body")}>{oneOffAgentWords(agent)}</span>
              <br />
              <Shell agent={agent} />
            </Row>
          ))}
          <Row label="Hooks" prose>
            {ONE_OFF_HOOKS_WORDS}
          </Row>
          <Row label="Configuration">{card.checked.configGeneration}</Row>
        </dl>
      </Checked>
      {card.inputs.length > 0 && (
        <section aria-label="Inputs">
          <Text style="body-strong" as="h4" className="orrery-oneoff__heading">
            Inputs
          </Text>
          <Facts facts={card.inputs} label="Inputs" />
        </section>
      )}
      {card.settings.length > 0 && (
        <section aria-label="Workflow settings">
          <Text style="body-strong" as="h4" className="orrery-oneoff__heading">
            Workflow settings
          </Text>
          <Facts facts={card.settings} label="Workflow settings" />
        </section>
      )}
      {card.graphs.map((graph) => (
        <Graph key={graph.path} graph={graph} />
      ))}
      {card.workflows.length > 0 && (
        <section aria-label="Published workflows it can run">
          <Text style="body-strong" as="h4" className="orrery-oneoff__heading">
            Published workflows it can run
          </Text>
          {card.workflows.map((workflow) => (
            <Published key={workflow.id} workflow={workflow} />
          ))}
        </section>
      )}
    </div>
  );
}

/** A published workflow: Orrery's reading of what it may do, since its steps are not drawn here. */
function Published({ workflow }: { workflow: OneOffCardWorkflow }): JSX.Element {
  const place = (path: string) => <span className={`orrery-faint ${textClass("mono-id")}`}>{path}</span>;
  return (
    <Checked>
      <p className={`orrery-oneoff__line ${textClass("body-strong")}`}>{oneOffRunWords(workflow)}</p>
      <Text style="caption" as="p">
        {ONE_OFF_PUBLISHED_WORDS}
      </Text>
      <dl className="orrery-kv" aria-label={`What ${workflow.name} may do`}>
        {workflow.extras.map((extra, index) => (
          <Row key={`extra-${index}`} label="Beyond a one-off" prose>
            <span className={textClass("body-strong")}>{extra.words}</span>
            <br />
            {place(extra.path)}
          </Row>
        ))}
        {workflow.agents.map((agent, index) => (
          <Row key={`agent-${index}`} label="Agent" prose>
            <span className={textClass("mono-body")}>{oneOffAgentWords(agent)}</span>
            <br />
            <Shell agent={agent} />
            <br />
            {place(agent.path)}
          </Row>
        ))}
        {workflow.questions.map((question, index) => (
          <Row key={`question-${index}`} label="Question" prose>
            <Answer question={question} />
            <br />
            {place(question.path)}
          </Row>
        ))}
        {workflow.runs.length > 0 && <Row label="Also runs">{workflow.runs.join(", ")}</Row>}
      </dl>
    </Checked>
  );
}

function Graph({ graph }: { graph: OneOffCardGraph }): JSX.Element {
  const listed = useRef(new Map<string, HTMLElement>());
  const go = (step: OneOffCardStep) => listed.current.get(step.id)?.focus();
  const title = oneOffGraphTitle(graph);
  const rows: DataTableRow[] = graph.steps.map((step) => ({
    key: step.id,
    cells: {
      step: { as: "machine", text: step.id },
      type: { as: "machine", text: step.type },
      name: step.name === undefined ? { as: "none" } : { as: "text", text: step.name },
      next:
        step.arrows.length === 0
          ? { as: "none" }
          : { as: "machine", text: step.arrows.map(oneOffArrowWords).join("; ") },
    },
  }));
  return (
    <section aria-label={title} data-graph={graph.path}>
      <Text style="body-strong" as="h4" className="orrery-oneoff__heading">
        {`${title}: ${counted(graph.steps.length, "step")}`}
      </Text>
      <GraphFigure
        label={title}
        nodes={graph.steps}
        edges={graph.steps.flatMap((step) =>
          step.arrows.map((arrow) => ({ from: step.id, to: arrow.to, label: arrow.label ?? arrow.when })),
        )}
        roots={[graph.start]}
        renderNode={(step, box) => (
          <WorkflowNode
            id={box.domId}
            type={asNodeType(step.type)}
            typeLabel={step.type}
            name={step.name ?? step.id}
            selected={box.selected}
            onOpen={box.select}
          />
        )}
        readout={(step) => (
          <Button size="sm" tone="ghost" onClick={() => go(step)}>
            Go to the step
          </Button>
        )}
        onOpen={go}
        table={{ columns: COLUMNS, rows }}
      />
      <ol className="orrery-oneoff__steps" aria-label={`Steps, ${title}`}>
        {graph.steps.map((step) => (
          <li
            key={step.id}
            ref={(element) => {
              if (element) listed.current.set(step.id, element);
              else listed.current.delete(step.id);
            }}
            tabIndex={-1}
            className="orrery-oneoff__step"
            data-step={step.path}
          >
            <Step step={step} />
          </li>
        ))}
      </ol>
    </section>
  );
}

function Step({ step }: { step: OneOffCardStep }): JSX.Element {
  const promptId = useId();
  const { agent, question, runs } = step.checked;
  return (
    <>
      <p className="orrery-oneoff__step-head">
        <span className={textClass("body-strong")}>{step.name ?? step.id}</span>
        <span className={`orrery-faint ${textClass("mono-id")}`}>{`${step.type} · ${step.id}`}</span>
      </p>
      {step.prompt !== undefined && (
        <figure className="orrery-oneoff__text" aria-labelledby={promptId}>
          <figcaption id={promptId} className={textClass("caption")}>
            Prompt
          </figcaption>
          <Well label={`Prompt of ${step.name ?? step.id}`}>{step.prompt}</Well>
        </figure>
      )}
      <Facts facts={step.facts} label={`${step.name ?? step.id}, details`} />
      {step.arrows.length > 0 && (
        <dl className="orrery-kv">
          {step.arrows.map((arrow, index) => (
            <Row key={index} label={index === 0 ? "Then" : "Or"}>
              {oneOffArrowWords(arrow)}
            </Row>
          ))}
        </dl>
      )}
      {(agent !== undefined || question !== undefined || runs.length > 0) && (
        <Checked>
          {agent !== undefined && (
            <p className="orrery-oneoff__line">
              <span className={textClass("mono-body")}>{oneOffAgentWords(agent)}</span>
              <br />
              <Shell agent={agent} />
            </p>
          )}
          {agent?.template !== undefined && (
            <figure className="orrery-oneoff__text">
              <figcaption className={textClass("caption")}>
                {"The template "}
                <span className={textClass("mono-id")}>{agent.template.id}</span>
                {", which is the prompt"}
              </figcaption>
              <Well label={`Template ${agent.template.id}`}>{agent.template.text}</Well>
            </figure>
          )}
          {question !== undefined && (
            <p className="orrery-oneoff__line">
              <Answer question={question} />
            </p>
          )}
          {runs.map((run, index) => (
            <p key={index} className={`orrery-oneoff__line ${textClass("body")}`}>
              {`Runs ${oneOffRunWords(run)}${run.slot !== undefined ? `, as ${run.slot}` : ""}. Its details are below the steps.`}
            </p>
          ))}
        </Checked>
      )}
    </>
  );
}
