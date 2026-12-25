// @vitest-environment happy-dom
/**
 * The pictures on an approval (#2541): which ask shows which, that they stand over the options at
 * a height that is there from the first drawing, and that an app that cannot show files draws the
 * card it always drew.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import type { ArtifactView, ElicitationForm, OpenInputView } from "@orrery/protocol";
import { GateCard } from "../src/attention/gate-card.js";
import { PermissionCard } from "../src/attention/permission-card.js";
import { QuestionCard } from "../src/attention/question-card.js";
import { onOpenFile, type OpenFileTarget } from "../src/files/open-file.js";
import { SETTLED_MS } from "../src/files/use-settled-on-screen.js";
import type { LogEvent, UpdateMedia } from "../src/step/line-buffer.js";
import type { FakeBridge } from "./fake-bridge.js";
import { SERVES_FILES, fakeFiles, fileArtifact, ready, type FakeFiles } from "./fake-files.js";
import { FIVE_GATES, PERMISSION_ASK } from "./fixtures-inputs.js";
import { AS_OF } from "./fixtures.js";
import { harness, installBridge, stubMatchMedia, type Harness } from "./harness.js";
import { observed, stubOnScreen } from "./on-screen.js";

const FORM: ElicitationForm = { fields: [{ key: "why", kind: "text", required: false }] } as never;
const nothing = (): void => {};

let fake: FakeBridge;
let files: FakeFiles;
let h: Harness;
let opened: OpenFileTarget[];
let off: () => void;

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  stubOnScreen();
  stubMatchMedia(1440);
  fake = installBridge({ connection: SERVES_FILES });
  files = fakeFiles();
  fake.bridge.files = files.bridge;
  h = harness();
  opened = [];
  off = onOpenFile(({ seq: _seq, from: _from, ...target }) => opened.push(target));
});
afterEach(() => {
  cleanup();
  off();
  h.dispose();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

const media = (id: string, contentHash = id): UpdateMedia => ({
  id,
  name: `${id}.png`,
  mediaType: "image/png",
  size: 4096,
  contentHash,
});
const returned = (...pictures: UpdateMedia[]): LogEvent => ({
  id: `e${pictures[0]?.id}`,
  seq: 1,
  runId: PERMISSION_ASK.runId,
  at: AS_OF,
  type: "agent.update",
  payload: {
    stepRunId: PERMISSION_ASK.stepRunId,
    sessionId: "sess",
    update: { kind: "tool_call_update", toolCallId: "call-1", media: pictures },
  },
});
const theStepReturned = (...events: LogEvent[]): void =>
  fake.script({
    "runs.events": () => ({ ok: true, result: { events, hasMore: false, lastSeq: 1, asOf: AS_OF } }),
  });

const draw = (card: React.JSX.Element): void => {
  const { Providers } = h;
  render(<Providers>{card}</Providers>);
};
const permission = (): void => draw(<PermissionCard input={PERMISSION_ASK} placement="inbox" onAnswer={nothing} />);
const gate = (artifacts: ArtifactView[]): void => {
  const input: OpenInputView = { ...FIVE_GATES[0]!, artifacts };
  draw(<GateCard input={input} placement="inbox" onAnswer={nothing} />);
};
const strip = (): HTMLElement => screen.getByRole("group", { name: "Pictures and recordings" });
const reads = (): unknown[] => fake.calls.filter(({ method }) => method === "runs.events");
const comesOnScreen = async (element: Element): Promise<void> => {
  act(() => observed.get(element)!(true));
  await act(async () => vi.advanceTimersByTimeAsync(SETTLED_MS));
};

describe("an agent's own ask", () => {
  it("shows what the step returned, the newest first and each picture once", async () => {
    theStepReturned(
      returned(media("old"), media("page")),
      returned(media("page-again", "page")),
      returned(media("new")),
    );
    permission();
    expect(reads()).toEqual([]);
    await comesOnScreen(strip());

    expect(reads()).toHaveLength(1);
    const names = within(strip())
      .getAllByRole("button")
      .map((button) => button.getAttribute("aria-label"));
    expect(names).toEqual(["new", "page", "old"].map((name) => `Open ${name}.png, 4.1 KB · image/png`));
    fireEvent.click(within(strip()).getAllByRole("button")[0]!);
    expect(opened).toEqual([{ ref: { kind: "media", runId: "run-1", mediaId: "new" }, name: "new.png" }]);
  });

  it("has its place over the options before, with and without any, so they never move", async () => {
    theStepReturned();
    permission();
    const place = strip();
    const options = document.querySelector(".orrery-card__options")!;
    const height = place.style.getPropertyValue("--strip-rows");
    expect(Number(height)).toBeGreaterThan(0);
    expect(place.nextElementSibling).toBe(options);

    await comesOnScreen(place);
    expect(strip()).toBe(place);
    expect(place.textContent).toBe("This step's latest output has no pictures or recordings.");
    expect(place.style.getPropertyValue("--strip-rows")).toBe(height);
    expect(place.nextElementSibling).toBe(options);
  });

  it("says when they could not be read", async () => {
    fake.fail("runs.events", { code: "DAEMON_UNREACHABLE", message: "nothing answered" });
    permission();
    await comesOnScreen(strip());
    expect(strip().textContent).toBe("The pictures this step returned could not be read.");
  });

  it("says why the step's only picture is not there", async () => {
    const detail = "A picture of 40 MB was left out: the limit is 25 MB.";
    const event = returned();
    theStepReturned({
      ...event,
      payload: {
        ...event.payload,
        update: { kind: "tool_call_update", toolCallId: "call-1", mediaOmitted: [{ reason: "too_large", detail }] },
      },
    } as LogEvent);
    permission();
    await comesOnScreen(strip());
    expect(strip().textContent).toBe(detail);
  });

  it("is the same for a question", async () => {
    theStepReturned(returned(media("page")));
    draw(<QuestionCard input={PERMISSION_ASK} form={FORM} placement="inbox" onAnswer={nothing} />);
    await comesOnScreen(strip());
    expect(within(strip()).getAllByRole("button")).toHaveLength(1);
  });
});

describe("a gate", () => {
  it("shows the pictures among its artifacts at once, reading nothing but them", async () => {
    files.answer("shot-v2", ready("shot", "image/png"));
    gate([fileArtifact("spec", 1, "text/markdown"), fileArtifact("shot", 2, "image/png")]);
    const shown = within(strip()).getByRole("button");
    expect(shown.getAttribute("aria-label")).toBe("Open shot@v2, 4.1 KB · image/png");
    // Every artifact keeps its chip, which opens the version in the artifact panel.
    expect(screen.getByRole("button", { name: "spec@v1" })).toBeTruthy();
    expect(files.opened).toEqual([]);

    await comesOnScreen(shown);
    expect(files.opened).toEqual(["shot-v2"]);
    expect(reads()).toEqual([]);
    fireEvent.click(shown);
    expect(opened).toEqual([{ ref: { kind: "artifact", artifactId: "shot-v2" }, name: "shot@v2" }]);
  });

  it("has no strip when there is nothing to see", () => {
    gate([fileArtifact("spec", 1, "text/markdown")]);
    expect(screen.queryByRole("group", { name: "Pictures and recordings" })).toBeNull();
  });
});

it("is the card it always was when the daemon does not send files", () => {
  fake.connect({ ...SERVES_FILES, methods: [] });
  permission();
  gate([fileArtifact("shot", 2, "image/png")]);
  expect(screen.queryByRole("group", { name: "Pictures and recordings" })).toBeNull();
  expect(reads()).toEqual([]);
});
