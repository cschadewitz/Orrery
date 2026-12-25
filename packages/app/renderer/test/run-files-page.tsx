/**
 * The page side of `run-files-browser.spec.ts`: a run's detail pane with its Files section (#2544) in
 * a real Chromium, over the few bridge members it reads. Vite serves this module from the dev server;
 * no build and no route contains it.
 */
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import type { ThemeId } from "@orrery/design";
import { FILES_LIST_METHOD, type FileEntry } from "@orrery/protocol";
import type { OrreryBridge } from "../../src/bridge.js";
import type { SaveAllResult } from "../../src/files-bridge.js";
import { AnnouncementsProvider } from "../src/a11y/announce-context.js";
import { createAnnouncements } from "../src/a11y/announce.js";
import { ArtifactPanelProvider } from "../src/artifacts/panel-context.js";
import { KeyboardProvider } from "../src/keyboard-context.js";
import { KeyboardMap } from "../src/keyboard-map.js";
import { LayerStackProvider } from "../src/layers-context.js";
import { LayerStack } from "../src/layers.js";
import { NotificationProvider } from "../src/notifications-context.js";
import { createNotificationStream } from "../src/notifications.js";
import { PeerPanelProvider } from "../src/peers/peer-panel-context.js";
import { StepDetail } from "../src/step/step-detail.js";
import "../src/runs/runs.css";
import { SERVES_FILES, fakeActions, fakeFiles, ready } from "./fake-files.js";
import { RUN_ART } from "./fixtures-artifacts.js";

export interface FilesScene {
  files: FileEntry[];
  /** Entries on a page, whatever is asked for. */
  page: number;
  incomplete?: string;
  withheld?: true;
  saved?: SaveAllResult;
  theme: ThemeId;
  step?: boolean;
}

export interface FilesPage {
  /** How many listings were asked for, and the paths whose address is out now. */
  asked: () => { listings: number; out: string[] };
  /** Keeps the answers of the next listings back until `letGo`. */
  hold: () => void;
  letGo: () => void;
}

export function mount({ files: entries, page, incomplete, withheld, saved, theme, step }: FilesScene): FilesPage {
  const files = fakeFiles((path, n) => `/run-files/${encodeURIComponent(path)}?${n}`);
  for (const { ref, name, mediaType, size } of entries)
    if (ref.kind === "workspace") files.answer(ref.path, ready(name, mediaType, size));
  files.lists(({ cursor }) => {
    const from = Number(cursor ?? 0);
    const more = from + page < entries.length;
    return {
      entries: entries.slice(from, from + page),
      ...(more ? { nextCursor: String(from + page) } : {}),
      ...(incomplete === undefined ? {} : { incomplete }),
      ...(withheld ? { withheld } : {}),
    };
  });
  const actions = fakeActions();
  if (saved) actions.answerAll(saved);
  const nothing = { ok: false, error: { code: "PROTOCOL_METHOD", message: "not here" } };
  const connection = { ...SERVES_FILES, methods: [...(SERVES_FILES.methods ?? []), FILES_LIST_METHOD] };
  const bridge = {
    platform: "linux",
    files: { ...files.bridge, actions: actions.bridge },
    connection: { read: () => connection, subscribe: () => () => {} },
    notifications: { subscribe: () => () => {} },
    runs: { get: () => Promise.resolve({ ok: true, result: RUN_ART }), events: () => Promise.resolve(nothing) },
    artifacts: { list: () => Promise.resolve(nothing) },
  } as unknown as OrreryBridge;
  Object.defineProperty(window, "orrery", { configurable: true, value: bridge });

  const keyboard = new KeyboardMap("linux");
  keyboard.listen(window);
  document.documentElement.setAttribute("data-theme", theme);
  document.getElementById("root")?.remove();
  document.getElementById("files-page")?.remove();
  const root = document.createElement("div");
  root.id = "files-page";
  document.body.append(root);
  const stepRunId = step ? RUN_ART.steps[0]!.id : undefined;
  createRoot(root).render(
    <StrictMode>
      <KeyboardProvider value={keyboard}>
        <LayerStackProvider value={new LayerStack()}>
          <NotificationProvider value={createNotificationStream(window.orrery.notifications)}>
            <AnnouncementsProvider value={createAnnouncements()}>
              <ArtifactPanelProvider>
                <PeerPanelProvider>
                  <div className="orrery-surface" data-surface="runs">
                    <div className="orrery-runs__detail">
                      <StepDetail detail={RUN_ART} stepRunId={stepRunId} connection="live" />
                    </div>
                  </div>
                </PeerPanelProvider>
              </ArtifactPanelProvider>
            </AnnouncementsProvider>
          </NotificationProvider>
        </LayerStackProvider>
      </KeyboardProvider>
    </StrictMode>,
  );
  let letGo = (): void => {};
  return {
    asked: () => ({ listings: files.listed.length, out: [...files.out] }),
    hold: () => void (letGo = files.holdLists()),
    letGo: () => letGo(),
  };
}
