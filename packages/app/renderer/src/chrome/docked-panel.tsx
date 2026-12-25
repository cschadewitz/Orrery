/**
 * The 420px artifact panel: a grid column above the panel breakpoint, an absolute overlay
 * below it (both driven by `.orrery-body`'s data attributes in components.css).
 *
 * What it shows is not its own state. The artifact is an address held in a context above
 * every surface (`artifacts/panel-context.tsx`), because opening one is something a step's
 * chip, a gate card and an `orrery://artifact/spec.md@v3` deep link all have to be able to
 * do, and none of them is inside this subtree. The panel reads that address and renders
 * `ArtifactPanel` over it; with nothing open it is an empty state, and `⌘\` still closes it.
 *
 * It owns the `panel` keyboard scope: `[` and `]` step artifact versions, and they must
 * only do that while focus is inside here (docs/design/50-accessibility-and-keyboard.md).
 * The registrations themselves are `ArtifactPanel`'s — they are about an artifact, and
 * there is nothing to step when none is open.
 *
 * On Runs, with a daemon serving the peer reads (#377, experimental), it has a second tab:
 * Messages, the peer messages of the run on screen (`peers/messages-panel.tsx`). The tab and
 * the run it is about are held above every surface (`peers/peer-panel-context.tsx`) so a
 * step's "Open messages" can pick them; with no run on screen, or no such reads, the dock is
 * the artifact panel alone and draws no switch.
 *
 * A file opened from its name (#2541, incubating) lies over all of that. Its head says which file
 * and has the way back; what it covers stays mounted, out of sight, so an unsent message and the
 * link the file was opened from are still there. Focus is `use-dock.ts`'s.
 */
import type { JSX, ReactNode } from "react";
import { ArtifactPanel } from "../artifacts/artifact-panel.js";
import { useArtifactPanel } from "../artifacts/panel-context.js";
import { MessagesPanel } from "../peers/messages-panel.js";
import { useOptionalPeerPanel, type PeerPanelTab } from "../peers/peer-panel-context.js";
import { peersServed } from "../peers/peers-model.js";
import { useConnection } from "./use-connection.js";
import { scopeProps, shortcutLabel } from "../keyboard-map.js";
import { TOGGLE_PANEL_KEY } from "./use-chrome-shortcuts.js";
import { FileMenu } from "../files/file-menu.js";
import { FilePanel } from "../files/file-panel.js";
import { fileTargetName, type OpenFileRequest } from "../files/open-file.js";
import { Button, StateView, Text, textClass } from "../ui/index.js";

export interface DockedPanelProps {
  onClose: () => void;
  /**
   * What the surface on screen has put in the dock, when it is not an artifact: the Plan
   * inspector (#170, and #171's relationship inspector after it). The dock is "a Plan
   * surface as well as a Runs surface" as of option B
   * (docs/design/80-dependency-graph-options.md), and a surface hands its panel up the
   * same way it hands up its crumbs — the panel is the chrome's, on every screen.
   *
   * It wins over the artifact when both exist: it is about what is selected *now*, and an
   * artifact opened on Runs is not what a person switching to Plan is looking at.
   */
  content?: { label: string; body: ReactNode } | undefined;
  /** A file over whatever else is here (`use-dock.ts`). `over`: there is something to go back to. */
  file?: { request: OpenFileRequest; over: boolean; onClose: () => void };
}

export function DockedPanel({ onClose, content, file }: DockedPanelProps): JSX.Element {
  const { target } = useArtifactPanel();
  const peers = useOptionalPeerPanel();
  const connection = useConnection();
  const peerRun =
    content === undefined && peers !== null && peersServed(connection.methods, window.orrery.peers)
      ? peers.runId
      : undefined;
  const tab: PeerPanelTab = peerRun === undefined ? "artifact" : peers!.tab;

  const closeKey = shortcutLabel(TOGGLE_PANEL_KEY, window.orrery.platform);
  return (
    // The `panel` keys step what the dock shows, and under a file that is not on screen.
    <div className="orrery-panel" {...(file === undefined ? scopeProps("panel") : {})}>
      <div className={`orrery-pane__head ${textClass("label-strong")}`}>
        {file !== undefined ? (
          <>
            <span>File</span>
            <FilePlace request={file.request} />
            <FileMenu
              opened
              files={[{ text: fileTargetName(file.request), ref: file.request.ref, line: file.request.line }]}
            />
          </>
        ) : peerRun === undefined ? (
          <span>{content?.label ?? "Panel"}</span>
        ) : (
          <div className="orrery-seg" role="group" aria-label="Panel">
            {(["artifact", "messages"] as const).map((id) => (
              <button
                key={id}
                type="button"
                className={`orrery-seg__btn ${textClass("label")}`}
                aria-pressed={tab === id}
                onClick={() => peers!.show(id)}
              >
                {id === "artifact" ? "Artifact" : "Messages"}
              </button>
            ))}
          </div>
        )}
        {file === undefined && content === undefined && tab === "artifact" && target !== undefined && (
          <Text style="caption" className="orrery-faint">
            {`${target.name}@v${target.version}`}
          </Text>
        )}
        <span className="orrery-spacer" />
        {file !== undefined && (
          <Button size="sm" onClick={file.onClose}>
            {file.over ? "Back" : "Close file"}
          </Button>
        )}
        {/* The platform's own key names: ⌘\ on macOS, Ctrl+\ elsewhere (#1109). */}
        <Button tone="ghost" size="sm" onClick={onClose} aria-label={`Close panel (${closeKey})`}>
          <span className={`orrery-kbd ${textClass("mono-id")}`} aria-hidden="true">
            {closeKey}
          </span>
        </Button>
      </div>
      {/* The dock's scroll region, and the dock's rather than the content's (#275). A
          surface hands up a `body` without knowing how tall the column is or whether it is
          a grid column or an overlay, so the one thing it cannot decide is whether it needs
          a scroller — and a panel that clips what a person put there to read is the worst
          version of that. `.orrery-panel__body` is the region; the head above it stays put. */}
      {(file === undefined || file.over) && (
        <div className="orrery-panel__body" hidden={file !== undefined}>
          {content !== undefined ? (
            content.body
          ) : peerRun !== undefined && tab === "messages" ? (
            <MessagesPanel
              runId={peerRun}
              root={peers!.root}
              participantId={peers!.participantId}
              onFilter={peers!.filter}
            />
          ) : target === undefined ? (
            <StateView kind="empty" title="Nothing pinned" body="Artifacts open here — click one on a step." />
          ) : (
            <ArtifactPanel target={target} />
          )}
        </div>
      )}
      {file !== undefined && (
        <div className="orrery-panel__body">
          <FilePanel request={file.request} />
        </div>
      )}
    </div>
  );
}

/** Which file: the path it was asked for, whole in its `title`, and the line. */
function FilePlace({ request }: { request: OpenFileRequest }): JSX.Element {
  const path = request.ref.kind === "workspace" ? request.ref.path : fileTargetName(request);
  const place = request.line === undefined ? path : `${path}:${request.line}`;
  return (
    <span className={`orrery-faint orrery-truncate ${textClass("mono-id")}`} title={place}>
      {place}
    </span>
  );
}
