/**
 * The page side of `files-browser.spec.ts`: the docked panel in a real Chromium, over the few
 * bridge members it reads (`fake-bridge.ts` needs Node). Vite serves this module from the dev
 * server; no build and no route contains it.
 */
import { StrictMode, useEffect } from "react";
import { createRoot } from "react-dom/client";
import type { ArtifactView } from "@orrery/protocol";
import type { ThemeId } from "@orrery/design";
import { AnnouncementsProvider } from "../src/a11y/announce-context.js";
import { createAnnouncements } from "../src/a11y/announce.js";
import { ArtifactPanelProvider, useArtifactPanel, type ArtifactTarget } from "../src/artifacts/panel-context.js";
import { DockedPanel } from "../src/chrome/docked-panel.js";
import { KeyboardProvider } from "../src/keyboard-context.js";
import { KeyboardMap } from "../src/keyboard-map.js";
import { LayerStackProvider } from "../src/layers-context.js";
import { LayerStack } from "../src/layers.js";
import { NotificationProvider } from "../src/notifications-context.js";
import { createNotificationStream } from "../src/notifications.js";
import { PeerPanelProvider } from "../src/peers/peer-panel-context.js";
import type { OrreryBridge } from "../../src/bridge.js";
import { SERVES_FILES, artifactReads, fakeFiles, type FileAnswer } from "./fake-files.js";
import { RUN_ART } from "./fixtures-artifacts.js";

export interface Scene {
  artifacts: ArtifactView[];
  texts?: Record<string, string>;
  /** By artifact id. An address is `/run-files/<artifact id>`, which the spec answers. */
  answers: Record<string, FileAnswer>;
  target: ArtifactTarget;
  theme: ThemeId;
}

function Opener({ target }: { target: ArtifactTarget }): null {
  const panel = useArtifactPanel();
  useEffect(() => panel.open(target), []);
  return null;
}

export function mount(scene: Scene): void {
  const files = fakeFiles((id, n) => `/run-files/${id}?${n}`);
  for (const [id, answer] of Object.entries(scene.answers)) files.answer(id, answer);
  const reads = artifactReads(scene.artifacts, scene.texts);
  const bridge = {
    platform: "linux",
    files: files.bridge,
    connection: { read: () => SERVES_FILES, subscribe: () => () => {} },
    notifications: { subscribe: () => () => {} },
    runs: { get: () => Promise.resolve({ ok: true, result: RUN_ART }) },
    artifacts: {
      list: (params: { name?: string }) => Promise.resolve(reads["artifacts.list"](params)),
      get: (params: { name?: string; version?: number }) => Promise.resolve(reads["artifacts.get"](params)),
    },
  } as unknown as OrreryBridge;
  Object.defineProperty(window, "orrery", { configurable: true, value: bridge });

  const keyboard = new KeyboardMap("linux");
  keyboard.listen(window);
  document.documentElement.setAttribute("data-theme", scene.theme);
  document.getElementById("root")?.remove();
  const root = document.createElement("div");
  root.id = "files-page";
  document.body.append(root);
  createRoot(root).render(
    <StrictMode>
      <KeyboardProvider value={keyboard}>
        <LayerStackProvider value={new LayerStack()}>
          <NotificationProvider value={createNotificationStream(window.orrery.notifications)}>
            <AnnouncementsProvider value={createAnnouncements()}>
              <ArtifactPanelProvider>
                <PeerPanelProvider>
                  <Opener target={scene.target} />
                  <DockedPanel onClose={() => {}} />
                </PeerPanelProvider>
              </ArtifactPanelProvider>
            </AnnouncementsProvider>
          </NotificationProvider>
        </LayerStackProvider>
      </KeyboardProvider>
    </StrictMode>,
  );
}
