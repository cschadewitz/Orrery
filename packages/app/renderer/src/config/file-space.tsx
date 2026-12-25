/**
 * "Space for files from other machines" (#2546): how much of this computer the kept pictures,
 * recordings and other files of runs may take, how much they take now, and **Clear**.
 *
 * It is one setting. **None** keeps nothing once a file is closed and fetches nothing ahead, so
 * there is no second switch for that. A smaller size applies at once: main deletes the files used
 * longest ago, never one that is being shown.
 *
 * **Clear asks nothing**: a file is fetched again when it is opened, so the act has a way back.
 *
 * Absent without `window.orrery.keptFiles`, which is there only with the `remote-files` flag.
 */
import { useCallback, useEffect, useRef, useState, type JSX } from "react";
import type { KeptFilesBridge } from "../../../src/files-bridge.js";
import { FILE_SPACE_DEFAULT_BYTES } from "../../../src/preferences/schema.js";
import { useAnnounce } from "../a11y/announce-context.js";
import { bytes } from "../resources/resource-model.js";
import { Button, ConfigField, Menu, Text } from "../ui/index.js";

const GIB = 1024 ** 3;
const SIZES: readonly number[] = [0, GIB / 4, GIB, 4 * GIB, 16 * GIB];

const leftWords = (left: number): string => `${bytes(left)} in use by files on screen, until they are closed`;
const sizeLabel = (size: number): string => (size === 0 ? "None" : bytes(size));

export interface FileSpaceProps {
  /** `files.cacheBytes`, or `undefined` while nobody has chosen. */
  cacheBytes: number | undefined;
  onChoose: (cacheBytes: number) => void;
}

export function FileSpace(props: FileSpaceProps): JSX.Element | null {
  const kept = window.orrery.keptFiles;
  return kept === undefined ? null : <FileSpaceField {...props} kept={kept} />;
}

function FileSpaceField({ cacheBytes, onChoose, kept }: FileSpaceProps & { kept: KeptFilesBridge }): JSX.Element {
  const chosen = cacheBytes ?? FILE_SPACE_DEFAULT_BYTES;
  const announce = useAnnounce();
  /* `null`: the folder could not be read. */
  const [used, setUsed] = useState<number | null>();
  /* What Clear left: files that are being shown. */
  const [left, setLeft] = useState(false);
  const [clearing, setClearing] = useState(false);
  /* Only the last question's answer is shown: a choice asks again while the first is out. */
  const asked = useRef(0);

  const read = useCallback(async () => {
    const question = ++asked.current;
    const answer = await kept.used();
    if (question !== asked.current) return;
    setUsed(answer.ok ? answer.result : null);
    setLeft(false);
  }, [kept]);
  /* After the choice was written, so what is counted is what is left. */
  useEffect(() => {
    void read();
    return () => void asked.current++;
  }, [read, chosen]);

  const clear = async (): Promise<void> => {
    setClearing(true);
    const answer = await kept.clear();
    setClearing(false);
    asked.current++;
    setUsed(answer.ok ? answer.result : null);
    setLeft(answer.ok && answer.result > 0);
    if (!answer.ok) announce(answer.error.message);
    else if (answer.result > 0) announce(leftWords(answer.result));
    else announce("The files from other machines are deleted from this computer.");
  };

  return (
    <ConfigField
      label="Space for files from other machines"
      path="files.cacheBytes"
      help="Files of runs on your other machines are kept on this computer, so they open at once, and also while that machine is away. When the space is full, the files used longest ago are deleted. None keeps nothing after a file is closed and fetches nothing ahead."
    >
      {(control) => (
        <span className="orrery-config__pane-size">
          <Menu
            label="Space for files from other machines"
            items={SIZES.map((size) => ({ id: String(size), label: sizeLabel(size) }))}
            onChoose={(item) => onChoose(Number(item.id))}
            triggerClassName="orrery-input"
            triggerProps={control}
          >
            {sizeLabel(chosen)}
          </Menu>
          <Text style="caption">
            {used === null
              ? "The space in use could not be read"
              : used === undefined
                ? "Reading the space in use"
                : left
                  ? leftWords(used)
                  : `${bytes(used)} in use`}
          </Text>
          <Button
            size="sm"
            aria-label="Clear the files from other machines"
            disabled={clearing || used === 0}
            disabledReason={clearing ? "The files are being deleted." : "No files are kept."}
            onClick={() => void clear()}
          >
            Clear
          </Button>
        </span>
      )}
    </ConfigField>
  );
}
