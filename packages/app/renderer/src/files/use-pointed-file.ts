/**
 * What the daemon says about a file somebody points at (#2541), after they have done so for a
 * moment: that is the first call made for a name. Running the pointer over a page of output asks
 * nothing.
 *
 * It opens the file as the panel would and lets the address go at once, so it learns the name, the
 * type and the size, and fetches none of it. The answer is about now and is not kept.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import type { FileRef } from "@orrery/protocol";
import { bytesInWords } from "../ui/index.js";
import { workspacesRefused } from "./workspace-access.js";

/** Long enough that passing over is not pointing. */
export const POINTED_AFTER_MS = 300;

export interface PointedFile {
  /** One line about the file, once it is known. */
  says?: string;
  /** The daemon does not have it. */
  missing: boolean;
  point: () => void;
  leave: () => void;
}

export function usePointedFile(ref: FileRef): PointedFile {
  const [known, setKnown] = useState<{ says?: string; missing: boolean }>({ missing: false });
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);
  const asked = useRef(0);
  const file = useRef(ref);
  file.current = ref;

  const leave = useCallback(() => {
    clearTimeout(timer.current);
    asked.current += 1;
  }, []);
  const point = useCallback(() => {
    leave();
    const mine = asked.current;
    timer.current = setTimeout(() => {
      const files = window.orrery.files;
      void files?.open({ ref: file.current }).then((answer) => {
        if (answer.ok && answer.result.state === "ready") void files.release({ url: answer.result.url });
        if (asked.current !== mine) return;
        if (!answer.ok) {
          if (answer.error.code === "AUTH_FORBIDDEN" && file.current.kind === "workspace") workspacesRefused();
          const missing = answer.error.code === "FILE_NOT_FOUND";
          setKnown(missing ? { missing, says: "There is no such file in this run's workspace" } : { missing });
        } else if (answer.result.state === "ready") {
          const { name, mediaType, size } = answer.result;
          setKnown({ missing: false, says: `${name} · ${bytesInWords(size)} · ${mediaType}` });
        } else if (answer.result.state === "omitted") setKnown({ missing: false, says: answer.result.detail });
      });
    }, POINTED_AFTER_MS);
  }, [leave]);
  useEffect(() => leave, [leave]);

  return { ...known, point, leave };
}
