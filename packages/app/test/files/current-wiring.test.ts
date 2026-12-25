/** The bridge calls behind keeping a file current (#2545): who may make one, and what of a refusal is passed on. */
import { expect, it, vi } from "vitest";
import { DaemonClientError } from "../../src/client/daemon-client.js";
import { wireCurrentFiles } from "../../src/main/files/current-wiring.js";

vi.mock("electron", () => ({}));

it("asks for the window that asked, on its connection, and says which refusal it was", async () => {
  const handlers = new Map<string, (...args: unknown[]) => unknown>();
  const files = { newer: vi.fn(), text: vi.fn() };
  wireCurrentFiles(
    { handle: (channel: string, run: never) => void handlers.set(channel, run) },
    files,
    (_channel, epoch) => {
      if (epoch !== 3) throw new Error("The connection changed");
    },
  );
  const page = {};
  const event = (senderFrame: unknown = page) => ({ sender: { id: 7, mainFrame: page }, senderFrame });
  for (const name of ["newer", "text"] as const) {
    const call = handlers.get(`orrery:files.${name}`)!;
    files[name].mockResolvedValue({ state: "same" });
    await expect(call(event(), { url: "a" }, 3)).resolves.toEqual({ ok: true, result: { state: "same" } });
    expect(files[name]).toHaveBeenLastCalledWith(7, "a", ...(name === "text" ? [undefined] : []));
    files[name].mockRejectedValue(new DaemonClientError({ code: "FILE_NOT_FOUND", message: "no such file" }));
    await expect(call(event(), { url: "a" }, 3)).resolves.toEqual({
      ok: false,
      error: { code: "FILE_NOT_FOUND", message: "no such file" },
    });
    files[name].mockClear();
    for (const refused of [
      call(event(), { url: "a" }, 2),
      call(event({}), { url: "a" }, 3),
      call(event(), { url: "a".repeat(201) }, 3),
    ])
      await expect(refused).resolves.toMatchObject({ ok: false, error: { code: "AGENT_TRANSPORT" } });
    expect(files[name]).not.toHaveBeenCalled();
  }
});
