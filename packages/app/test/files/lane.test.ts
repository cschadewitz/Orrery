/** The lane every `files.*` call of a connection goes through (#2537): how many at once, and who is next. */
import { describe, expect, it } from "vitest";
import { Lane, type Priority } from "../../src/main/files/lane.js";

/** Jobs that end when told to, and the order in which they started. */
function jobs(lane: Lane) {
  const started: string[] = [];
  const finish = new Map<string, () => void>();
  return {
    started,
    end: async (name: string) => {
      finish.get(name)!();
      await new Promise((resolve) => setImmediate(resolve));
    },
    add: (name: string, priority: Priority, of?: object) => {
      const job = {
        priority,
        ...(of ? { of } : {}),
        start: () => {
          started.push(name);
          return new Promise<void>((resolve) => finish.set(name, resolve));
        },
      };
      lane.add(job);
      return job;
    },
  };
}

describe("the lane", () => {
  it("runs a few at once and starts the next when one ends, also when it failed", async () => {
    const lane = new Lane(2);
    const { add, started, end } = jobs(lane);
    lane.run("interactive", () => Promise.reject(new Error("no"))).catch(() => undefined);
    add("a", "interactive");
    add("b", "interactive");
    add("c", "interactive");
    await new Promise((resolve) => setImmediate(resolve));
    expect(started).toEqual(["a", "b"]);
    await end("a");
    expect(started).toEqual(["a", "b", "c"]);
  });

  it("starts what the screen waits for before what is fetched ahead, each in its own order", async () => {
    const { add, started, end } = jobs(new Lane(1));
    add("running", "background");
    add("ahead 1", "background");
    add("ahead 2", "background");
    add("needed 1", "interactive");
    add("needed 2", "interactive");
    for (const name of ["running", "needed 1", "needed 2", "ahead 1"]) await end(name);
    expect(started).toEqual(["running", "needed 1", "needed 2", "ahead 1", "ahead 2"]);
  });

  it("lets a waiting job become urgent, and forgets a removed one", async () => {
    const lane = new Lane(1);
    const { add, started, end } = jobs(lane);
    add("running", "interactive");
    const removed = add("removed", "interactive");
    add("ahead", "background");
    const seeked = add("seeked", "background");
    lane.remove(removed);
    seeked.priority = "interactive";
    await end("running");
    await end("seeked");
    expect(started).toEqual(["running", "seeked", "ahead"]);
  });

  /** #2781: three calls of one file fill the lane. */
  it("lets a file's next part wait for a question and another file that are as urgent", async () => {
    const lane = new Lane();
    const { add, started, end } = jobs(lane);
    const large = {};
    const parts = ["1", "2", "3", "4", "5"].map((name) => add(name, "interactive", large));
    add("picture", "interactive", {});
    add("question", "interactive");
    add("ahead", "background");
    const next = async (piece: number) => {
      const ended = end(String(piece));
      lane.again(parts[piece - 1]!);
      await ended;
    };
    expect(started).toEqual(["1", "2", "3"]);
    await next(1);
    expect(started.slice(3)).toEqual(["picture"]);
    await next(2);
    expect(started.slice(4)).toEqual(["question"]);
    // Then the large file goes on with the pieces it had begun, and nothing else ran out of order.
    await end("picture");
    await end("question");
    expect(started.slice(5)).toEqual(["2", "1"]);
  });

  it("gives each of several files its turn", async () => {
    const lane = new Lane();
    const { add, started, end } = jobs(lane);
    const files = ["a", "b", "c", "d"].map((name) => ({ name }));
    for (const of of files) for (const n of [1, 2]) add(`${of.name}${n}`, "interactive", of);
    // Places that are free are taken at once.
    expect(started).toEqual(["a1", "a2", "b1"]);
    await end("a1");
    await end("a2");
    await end("b1");
    expect(started.slice(3)).toEqual(["c1", "d1", "b2"]);
  });

  /** #2546: "fetching ahead never delays ... a file the person opened". */
  it("runs what nobody asked for one at a time, only while nothing else runs or waits", async () => {
    const { add, started, end } = jobs(new Lane(3));
    add("idle 1", "idle");
    add("idle 2", "idle");
    expect(started).toEqual(["idle 1"]);
    // The other places are free for whatever is opened meanwhile, at once.
    add("opened 1", "interactive");
    add("opened 2", "background");
    expect(started).toEqual(["idle 1", "opened 1", "opened 2"]);
    await end("idle 1");
    await end("opened 1");
    expect(started).toHaveLength(3);
    await end("opened 2");
    expect(started.at(-1)).toBe("idle 2");
  });

  it("starts what nobody had asked for as soon as somebody does", () => {
    const lane = new Lane(3);
    const { add, started } = jobs(lane);
    add("idle 1", "idle");
    const wanted = add("idle 2", "idle");
    lane.prioritize(wanted, "interactive");
    expect(started).toEqual(["idle 1", "idle 2"]);
  });
});
