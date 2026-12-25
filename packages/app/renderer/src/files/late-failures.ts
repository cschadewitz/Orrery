/**
 * Failures of actions whose file is not on screen any more (#2542): somebody started to save a
 * large file, went on to something else, and has to be told that it did not work. The status bar
 * shows them one at a time until each is dismissed (`file-progress.tsx`). A failure whose file is
 * still shown is told there instead, and never here.
 */
let sentences: readonly string[] = [];
const listeners = new Set<() => void>();

function set(next: readonly string[]): void {
  sentences = next;
  for (const listener of [...listeners]) listener();
}

export const lateFailures = {
  add: (sentence: string): void => set([...sentences, sentence]),
  dismiss: (): void => set(sentences.slice(1)),
  read: (): readonly string[] => sentences,
  subscribe: (listener: () => void): (() => void) => {
    listeners.add(listener);
    return () => void listeners.delete(listener);
  },
};
