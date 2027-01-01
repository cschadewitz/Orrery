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
