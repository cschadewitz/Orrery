/**
 * The page side of `test/smoke/current-files.spec.ts` (#2545): a `FilePreview` of a workspace file,
 * mounted in the window of the built app over its real bridge. Nothing in the app opens such a file by
 * itself yet (#2541); the spec bundles this module and evaluates it there, and no build and no route
 * contains it.
 */
import { StrictMode } from "react";
import { createRoot, type Root } from "react-dom/client";
import type { WorkspaceFileRef } from "@orrery/protocol";
import { AnnouncementsProvider } from "../src/a11y/announce-context.js";
import { createAnnouncements } from "../src/a11y/announce.js";
import { FilePreview } from "../src/files/index.js";
import { NotificationProvider } from "../src/notifications-context.js";
import { createNotificationStream } from "../src/notifications.js";

let root: Root | undefined;

/** Shows the file in an element of its own at the side of the window, in place of the one before. */
export function open(file: WorkspaceFileRef, mediaType: string): void {
  close();
  const panel = document.createElement("aside");
  panel.id = "current-file";
  Object.assign(panel.style, { position: "fixed", inset: "0 0 auto auto", width: "420px", zIndex: "9" });
  document.body.append(panel);
  root = createRoot(panel);
  root.render(
    <StrictMode>
      <NotificationProvider value={createNotificationStream(window.orrery.notifications)}>
        <AnnouncementsProvider value={createAnnouncements()}>
          <FilePreview file={file} name={file.path} mediaType={mediaType} onUnsupported={() => {}} />
        </AnnouncementsProvider>
      </NotificationProvider>
    </StrictMode>,
  );
}

export function close(): void {
  root?.unmount();
  root = undefined;
  document.getElementById("current-file")?.remove();
}
