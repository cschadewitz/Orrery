/** Text still in a field when its window closes (#2684). */
import { expect, it, vi } from "vitest";
import { TypedText } from "../src/main/typed-text.js";

it("asks only the windows that hold text, and waits until each has answered", async () => {
  const text = new TypedText();
  const [one, two, idle] = [1, 2, 3].map((id) => ({ id, ask: vi.fn() }));
  text.hold(1, true);
  text.hold(2, true);
  const done = vi.fn();
  const handed = text.handOver([one!, two!, idle!]).then(done);
  expect(one!.ask).toHaveBeenCalledOnce();
  expect(idle!.ask).not.toHaveBeenCalled();
  text.hold(1, false);
  text.handedOver(1);
  await Promise.resolve();
  expect(done).not.toHaveBeenCalled();
  text.forget(2);
  await handed;
});

it("stays open for a second close or quit while the first hand-over has no answer", async () => {
  const text = new TypedText();
  const window = { id: 1, ask: vi.fn() };
  const [close, closeAgain, quit, quitAgain] = [vi.fn(), vi.fn(), vi.fn(), vi.fn()];
  expect(text.deferClose(window, close)).toBe(false);
  expect(text.deferQuit([window], quit)).toBe(false);
  text.hold(1, true);
  expect(text.deferClose(window, close)).toBe(true);
  expect(text.deferClose(window, closeAgain)).toBe(true);
  expect(text.deferQuit([window], quit)).toBe(true);
  expect(text.deferQuit([window], quitAgain)).toBe(true);
  expect(window.ask).toHaveBeenCalledOnce();
  await new Promise((resolve) => setImmediate(resolve));
  expect(close).not.toHaveBeenCalled();
  expect(quit).not.toHaveBeenCalled();
  // The daemon has answered: each goes on once.
  text.hold(1, false);
  await vi.waitFor(() => expect(quit).toHaveBeenCalledOnce());
  expect(close).toHaveBeenCalledOnce();
  expect(closeAgain).not.toHaveBeenCalled();
  expect(quitAgain).not.toHaveBeenCalled();
  expect(text.deferClose(window, close)).toBe(false);
  expect(text.deferQuit([window], quit)).toBe(false);
});

it("lets the window go after the limit when nobody answers", async () => {
  const text = new TypedText(5);
  const window = { id: 1, ask: () => undefined };
  text.hold(1, true);
  const close = vi.fn(() => expect(text.deferClose(window, close)).toBe(false));
  expect(text.deferClose(window, close)).toBe(true);
  expect(text.deferClose(window, close)).toBe(true);
  await vi.waitFor(() => expect(close).toHaveBeenCalledOnce());
});

it("does not hold a close twice, or for longer than the limit", async () => {
  const text = new TypedText(5);
  text.hold(1, true);
  expect(text.waits(1)).toBe(true);
  await text.handOver([{ id: 1, ask: () => undefined }]);
  expect(text.waits(1)).toBe(false);
  // Handed over in the meantime, and typed in again: the next close waits again.
  text.hold(1, false);
  text.hold(1, true);
  expect(text.waits(1)).toBe(true);
  await text.handOver([
    {
      id: 1,
      ask: () => {
        throw new Error("gone");
      },
    },
  ]);
  expect(text.waits(1)).toBe(false);
});
