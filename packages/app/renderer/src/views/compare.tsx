/**
 * Compare on the Views surface (#1972): two revisions of one view, side by side, under a list
 * of what differs between them.
 *
 * - **The list is the comparison.** Added, removed and changed nodes by id, each with the word
 *   for its kind and its label, and for a changed node the props that differ, named. Bindings
 *   that were added, removed or changed are listed too, since a block can read something else
 *   without a prop of its own changing. It is arithmetic over two specs this app has read
 *   (`compare-model.ts`), never a picture diff.
 * - **The two drawings are for looking.** The earlier revision on the left, the later on the
 *   right, each in a frame that says whose it is and which revision, each reading its own data
 *   as the person looking. A node the list names is boxed and labelled with the same word:
 *   "added", "removed", "changed", "moved". The word is the mark; the box's stroke differs by
 *   kind, and no colour carries it.
 * - **Comparing is looking.** Nothing here writes: which revision the person sees still moves
 *   only by Use this revision.
 * - **What cannot be compared says so.** A revision this app cannot read is not drawn and is
 *   not diffed, and the reason is a sentence of the app's own.
 */
import { createContext, useContext, useMemo, type JSX, type ReactNode } from "react";
import { UI_DATA_QUERY_METHOD, type UiViewSpec, type UiViewSummary, type UiViewsGetResult } from "@orrery/protocol";
import type { NodeInfo } from "../agent-ui/outline.js";
import { RenderView } from "../agent-ui/render-view.js";
import { readSpec } from "../agent-ui/spec.js";
import { useViewData } from "../agent-ui/use-view-data.js";
import { oldestRead } from "../agent-ui/view-data.js";
import { readConnectionScope, useConnectionScope } from "../chrome/use-connection-scope.js";
import type { Connection } from "../connection.js";
import { MachineText, StateView, Text, ViewFrame, counted, textClass } from "../ui/index.js";
import { compareSpecs, marksFor, type DiffMark, type SpecDiff } from "./compare-model.js";
import { authorWords } from "./views-model.js";

export interface CompareViewProps {
  view: UiViewSummary;
  /** The earlier of the two revisions. */
  before: UiViewsGetResult;
  /** The later of the two. */
  after: UiViewsGetResult;
  connection: Connection;
  onOpen: (url: string) => void;
}

const read = (result: UiViewsGetResult): UiViewSpec | undefined => {
  if (result.revision.issues !== undefined) return undefined;
  const reading = readSpec(result.revision.spec);
  return reading.ok ? reading.spec : undefined;
};

export function CompareView({ view, before, after, connection, onOpen }: CompareViewProps): JSX.Element {
  const was = useMemo(() => read(before), [before]);
  const is = useMemo(() => read(after), [after]);
  const diff = useMemo(() => (was === undefined || is === undefined ? undefined : compareSpecs(was, is)), [was, is]);
  const earlier = before.revision.number;
  const later = after.revision.number;

  return (
    <section className="orrery-views__compare" aria-label={`Revision ${earlier} compared with revision ${later}`}>
      <div
        className="orrery-views__diff"
        role="region"
        aria-label={`What changed from revision ${earlier} to revision ${later}`}
        tabIndex={0}
      >
        <Text style="heading" as="h2">{`What changed from revision ${earlier} to revision ${later}`}</Text>
        {diff === undefined ? (
          <p className={`orrery-views__diff-none ${textClass("body")}`}>
            These two revisions cannot be compared: this version of Orrery cannot read one of them.
          </p>
        ) : (
          <DiffList diff={diff} />
        )}
      </div>
      <div className="orrery-views__sides">
        <CompareSide
          view={view}
          result={before}
          marks={diff === undefined ? NO_MARKS : marksFor(diff, "before")}
          connection={connection}
          onOpen={onOpen}
        />
        <CompareSide
          view={view}
          result={after}
          marks={diff === undefined ? NO_MARKS : marksFor(diff, "after")}
          connection={connection}
          onOpen={onOpen}
        />
      </div>
    </section>
  );
}

/* ---------- the list ---------- */

function NodeWords({ node }: { node: NodeInfo }): JSX.Element {
  return (
    <>
      <span className="orrery-views__diff-kind">{node.word}</span>{" "}
      {node.label !== undefined && <span className="orrery-views__diff-label">{node.label}</span>}{" "}
      <MachineText text={node.id} />
    </>
  );
}

/** Machine names in a sentence: `columns`, `limit`. */
function Names({ names }: { names: readonly string[] }): JSX.Element {
  return (
    <>
      {names.map((name, index) => (
        <span key={name}>
          {index > 0 && ", "}
          <MachineText text={name} />
        </span>
      ))}
    </>
  );
}

function DiffGroup({ title, children }: { title: string; children: ReactNode }): JSX.Element {
  return (
    <div className="orrery-views__diff-group">
      <h3 className={`orrery-eyebrow ${textClass("eyebrow")}`}>{title}</h3>
      <ul className={`orrery-views__diff-rows ${textClass("body")}`}>{children}</ul>
    </div>
  );
}

export function DiffList({ diff }: { diff: SpecDiff }): JSX.Element {
  if (diff.same) {
    return (
      <p className={`orrery-views__diff-none ${textClass("body")}`}>
        The two revisions describe the same view: no block, binding or title differs.
      </p>
    );
  }
  const { added, removed, changed, bindings, view } = diff;
  const data = bindings.added.length + bindings.removed.length + bindings.changed.length;
  return (
    <>
      <p className={`orrery-views__diff-summary ${textClass("caption")}`}>
        {[
          `${counted(added.length, "block")} added`,
          `${removed.length} removed`,
          `${changed.length} changed`,
          ...(data > 0 ? [`${counted(data, "binding")} differ`] : []),
        ].join(" · ")}
      </p>
      {view.length > 0 && (
        <DiffGroup title="The view">
          <li>
            <Names names={view} /> changed
          </li>
        </DiffGroup>
      )}
      {added.length > 0 && (
        <DiffGroup title="Added">
          {added.map((node) => (
            <li key={node.id}>
              <NodeWords node={node} />
            </li>
          ))}
        </DiffGroup>
      )}
      {removed.length > 0 && (
        <DiffGroup title="Removed">
          {removed.map((node) => (
            <li key={node.id}>
              <NodeWords node={node} />
            </li>
          ))}
        </DiffGroup>
      )}
      {changed.length > 0 && (
        <DiffGroup title="Changed">
          {changed.map(({ node, props, moved }) => (
            <li key={node.id}>
              <NodeWords node={node} />
              {props.length > 0 && (
                <>
                  {": "}
                  <Names names={props} />
                </>
              )}
              {moved && (props.length > 0 ? ", and moved" : ": moved")}
            </li>
          ))}
        </DiffGroup>
      )}
      {data > 0 && (
        <DiffGroup title="Data">
          {bindings.added.map((id) => (
            <li key={`added-${id}`}>
              binding <MachineText text={id} /> added
            </li>
          ))}
          {bindings.removed.map((id) => (
            <li key={`removed-${id}`}>
              binding <MachineText text={id} /> removed
            </li>
          ))}
          {bindings.changed.map(({ id, props }) => (
            <li key={`changed-${id}`}>
              binding <MachineText text={id} />
              {": "}
              <Names names={props} />
            </li>
          ))}
        </DiffGroup>
      )}
    </>
  );
}

/* ---------- the two drawings ---------- */

const NO_MARKS: ReadonlyMap<string, DiffMark> = new Map();
const MarksContext = createContext<ReadonlyMap<string, DiffMark>>(NO_MARKS);

/* One class per mark, written out: the stroke is the kind of difference, the word says it. */
const MARK_CLASS: Readonly<Record<DiffMark, string>> = {
  added: "orrery-views__diffmark orrery-views__diffmark--added",
  removed: "orrery-views__diffmark orrery-views__diffmark--removed",
  changed: "orrery-views__diffmark orrery-views__diffmark--changed",
  moved: "orrery-views__diffmark orrery-views__diffmark--moved",
};

/** The frame `RenderView` draws each node in while comparing: a box and a word on a node that differs. */
function DiffFrame({ node, children }: { node: NodeInfo; children: ReactNode }): JSX.Element {
  const mark = useContext(MarksContext).get(node.id);
  if (mark === undefined) return <>{children}</>;
  return (
    <div className={MARK_CLASS[mark]}>
      <span className={`orrery-views__diffmark-word ${textClass("caption")}`}>{mark}</span>
      {children}
    </div>
  );
}

interface CompareSideProps {
  view: UiViewSummary;
  result: UiViewsGetResult;
  marks: ReadonlyMap<string, DiffMark>;
  connection: Connection;
  onOpen: (url: string) => void;
}

function CompareSide({ view, result, marks, connection, onOpen }: CompareSideProps): JSX.Element {
  const live = connection.state === "live";
  const { revision } = result;
  const author = authorWords(revision.author);
  const bindings = useMemo(() => Object.keys(read(result)?.data ?? {}), [result]);
  const query = connection.methods.includes(UI_DATA_QUERY_METHOD) ? window.orrery.ui?.data.query : undefined;
  /* Each side's data belongs to the daemon and grant it is shown under, and to its own revision. */
  const scope = useConnectionScope();
  const data = useViewData({
    viewId: view.id,
    revision: revision.number,
    bindings,
    query,
    live,
    scope,
    readScope: readConnectionScope,
  });
  const oldest = oldestRead(data);
  return (
    <div className="orrery-views__side" role="group" aria-label={`Revision ${revision.number}`}>
      <ViewFrame
        title={view.title}
        author={author}
        revision={revision.number}
        {...(oldest === undefined ? {} : { dataAsOf: oldest })}
        notice={
          revision.number === view.currentRevision
            ? `Revision ${revision.number}, the one you see.`
            : `Revision ${revision.number}, not the one you see.`
        }
        className="orrery-views__frame"
      >
        {revision.issues !== undefined ? (
          <StateView
            kind="unavailable"
            title="This daemon no longer accepts this revision"
            body="It was saved by a version of Orrery with a different catalog. Nothing from it is shown."
          />
        ) : (
          <MarksContext.Provider value={marks}>
            <RenderView
              spec={revision.spec}
              data={data}
              author={author}
              onOpen={onOpen}
              timeShow={live ? "both" : "absolute"}
              frame={DiffFrame}
            />
          </MarksContext.Provider>
        )}
      </ViewFrame>
    </div>
  );
}
