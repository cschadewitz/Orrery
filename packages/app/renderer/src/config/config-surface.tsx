/**
 * The Config surface: `orca.config.yaml` as the settings form and Edit YAML, with reviewed
 * Save and separate guarded Apply (`configuration-studio-surface.tsx`), and the sections
 * beside it. Every bridge the app ships with has a daemon target, so this is the only path:
 * the older flat form and its surface were removed with #1367.
 */
import type { JSX, ReactNode } from "react";
import type { ConnectionState } from "@orca/design";
import type { ConfigDocument } from "@orca/protocol";
import { ConfigurationStudioSurface } from "./configuration-studio-surface.js";
import { useAgentEntryLanding } from "./agent-entry-landing.js";

export interface ConfigSurfaceProps {
  /** Whether the daemon is answering. A screen nobody is updating says so rather than lying. */
  connection: ConnectionState;
  /**
   * Which document a deep link named (`orca://config/permissions`). The document it names
   * is focused rather than scrolled to: focus is where the keyboard already is, a browser
   * brings a focused element into view by itself, and a `scrollIntoView` cannot reach an
   * element that is not in the document yet.
   */
  open?: ConfigDocument;
  /**
   * The navigation that named `open`: a new object for every delivered link, including a
   * repeat of the same one, so landing on a document happens again after the person left it.
   */
  openRequest?: object;
  /** The link named the settings form (`orca://config/settings`, #1365) rather than the YAML. */
  openForm?: boolean;
  /** Open an `orca://` URL: an agent's permissions, which are edited on Agents (#1365). */
  onOpen?: (url: string) => void;
  launch?: ReactNode;
  onLaunch?: () => void;
  onCloseLaunch?: () => void;
  /** "Connect an agent" (#1371), beside the agents list's add action in the form. */
  onConnectAgent?: () => void;
  /** `orca://config/agents/<id>` (#1369): the form, landed on that agent's entry. */
  agentEntry?: { agentId: string } | undefined;
}

export function ConfigSurface({
  connection,
  open,
  openRequest,
  openForm,
  onOpen,
  launch,
  onLaunch,
  onCloseLaunch,
  onConnectAgent,
  agentEntry,
}: ConfigSurfaceProps): JSX.Element {
  useAgentEntryLanding(agentEntry);
  return (
    <ConfigurationStudioSurface
      connection={connection}
      {...(launch ? { launch } : {})}
      {...(onLaunch ? { onLaunch } : {})}
      {...(onCloseLaunch ? { onCloseLaunch } : {})}
      {...(onConnectAgent ? { onConnectAgent } : {})}
      {...(open ? { open } : {})}
      {...(openRequest ? { openRequest } : {})}
      {...(openForm ? { openForm } : {})}
      {...(onOpen ? { onOpen } : {})}
      {...(agentEntry ? { showForm: agentEntry } : {})}
    />
  );
}
