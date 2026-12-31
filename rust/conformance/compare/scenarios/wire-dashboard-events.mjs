/** What the dashboard tells an open page: which collections moved, for whom, how many streams, and how each ends. */
import { request } from "node:http";
import { everyFeature } from "../features.mjs";
import { auditOf, credentialsOf, editCredential, withWorkflows } from "./wire-auth.mjs";
import { pageOf } from "./wire-dashboard-browser.mjs";

export const about = "the dashboard's event streams and watches: what each caller hears, limits, and ends";
export const env = everyFeature;
export const args = ["--dashboard"];

export const prepare = (workspace) => withWorkflows(workspace);

/** An event stream as a page keeps it: its parts in order, and when it ended. */
export function streamOf(page, cookie, headers = {}) {
  const { "content-type": _, ...own } = page.own;
  return new Promise((resolve) => {
    const options = {
      ...page.connect,
      agent: false,
      path: "/dashboard/api/events",
      headers: { ...own, cookie, ...headers },
    };
    const sent = request(options, (answer) => {
      const stream = { status: answer.statusCode, type: answer.headers["content-type"], text: "", ended: false };
      answer.setEncoding("utf8").on("data", (chunk) => (stream.text += chunk));
      const end = () => (stream.ended = true);
      answer.once("end", end).once("error", end);
      resolve({
        stream,
        /** The parts so far, but the ones that only keep the connection open, and forgets them. */
        take: () => {
          const parts = stream.text.split("\n\n").slice(0, -1);
          stream.text = "";
          return parts.filter((part) => part !== ": hb");
        },
        drop: () => sent.destroy(),
      });
    });
    sent.once("error", (error) => resolve({ stream: { failed: error.code } }));
    sent.end();
  });
}

export const settle = async (holds, ms = 20_000) => {
  const end = Date.now() + ms;
  while (!holds() && Date.now() < end) await new Promise((next) => setTimeout(next, 20));
};
const told = (part) => JSON.parse(/^data: (.*)$/m.exec(part)?.[1] ?? "{}");

export async function run(daemon) {
  const { must, until, record, workspace } = daemon;
  const { issue, revoke } = credentialsOf(daemon, env);
  const people = {};
  for (const [name, options] of [
    ["viewer", { preset: "viewer" }],
    ["alice", { preset: "client" }],
    ["bob", { preset: "client" }],
    ["agents only", { permissions: ["agents.read"], scope: { workflows: "*", runs: "all" } }],
    ["to be revoked", { preset: "viewer" }],
    ["to be narrowed", { preset: "viewer" }],
  ])
    people[name] = await issue(name.replaceAll(" ", "-"), options);
  const audit = auditOf(daemon);
  const page = pageOf(daemon);
  const pages = {};
  for (const [name, { token }] of Object.entries(people)) {
    const cookie = await page.signIn(`${name} signs in`, token);
    pages[name] = { cookie, events: await streamOf(page, cookie) };
    await settle(() => pages[name].events.stream.text.includes("\n\n"));
    record(`what ${name}'s stream opens with`, {
      ...pages[name].events.stream,
      parts: pages[name].events.take(),
      text: 0,
    });
  }
  // The same over a socket, for whoever holds a credential rather than a session.
  const watches = {};
  for (const name of ["viewer", "alice", "bob"]) {
    const headers = { authorization: `Bearer ${people[name].token}` };
    const socket = await daemon.socket(`${name} opens a socket`, { headers });
    for (const params of [{}, {}, { extra: 1 }]) await socket.request("watch", "dashboard.watch", params);
    socket.drain(`${name} watches`);
    watches[name] = socket;
  }
  await daemon.call("dashboard.watch", {});

  const same = (one) => (other) => ["collection", "runId", "seq"].every((name) => one[name] === other[name]);
  /** Who heard of what: changes close together are told as one, so all of what was told by the end counts. */
  const heard = async (step, expected) => {
    const all = Object.fromEntries(
      [...Object.keys(pages), ...Object.keys(watches).map((name) => `${name}'s socket`)].map((name) => [name, []]),
    );
    const gather = () => {
      for (const [name, { events }] of Object.entries(pages))
        if (events.take) all[name].push(...events.take().map(told));
      for (const [name, socket] of Object.entries(watches))
        all[`${name}'s socket`].push(...socket.messages.splice(0).flatMap(({ params }) => params ?? []));
    };
    await settle(() => {
      gather();
      return Object.entries(expected).every(([name, collection]) =>
        all[name].some((one) => one?.collection === collection),
      );
    });
    // The rest of the same change comes within the time that changes are gathered for.
    await new Promise((quiet) => setTimeout(quiet, 2500));
    gather();
    for (const [name, list] of Object.entries(all)) {
      record(`${name} heard of ${step}`, {
        collections: [...new Set(list.map(({ collection }) => collection))].sort(),
        runs: [...new Set(list.flatMap(({ runId }) => runId ?? []))],
        last: Math.max(...list.map(({ seq }) => seq ?? -1)),
        reasons: [...new Set(list.map(({ reason }) => reason))],
        // A socket that asked to watch twice is still told once.
        repeated: list.some((one, at) => one.runId && one.seq !== undefined && list.findIndex(same(one)) !== at),
      });
      if (list[0]) record(`the names of what ${name} heard`, [...new Set(list.flatMap(Object.keys))].sort());
    }
  };
  const begin = async (name) => {
    const { runId } = await must("runs.start", { workflowId: "wire-gate" }, { as: people[name].token });
    const { result } = await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
    return { runId, requestId: result.inputs[0].id };
  };
  const alices = await begin("alice");
  await heard("alice's run", { viewer: "attention", alice: "attention", "alice's socket": "attention" });
  const bobs = await begin("bob");
  await heard("bob's run", { viewer: "attention", bob: "attention", "bob's socket": "attention" });
  await must("inputs.answer", { requestId: alices.requestId, optionId: "ship" }, { as: people.alice.token });
  await until("runs.get", { runId: alices.runId }, ({ run }) => run.status === "succeeded");
  await heard("its end", { viewer: "runs", alice: "runs", "alice's socket": "runs" });

  // One that opens now is told nothing of what was before.
  const late = await streamOf(page, pages.alice.cookie);
  await new Promise((quiet) => setTimeout(quiet, 1500));
  record("a stream that came later", late.take());
  // Four to a session, and room again once one is gone.
  const more = [late];
  for (let i = 0; i < 2; i++) more.push(await streamOf(page, pages.alice.cookie));
  await page.ask("a fifth stream", "GET", "/events", { cookie: pages.alice.cookie });
  await daemon.call("dashboard.sessions.list", {});
  more[0].drop();
  await until("dashboard.sessions.list", {}, ({ sessions }) => sessions.some(({ streams }) => streams === 3));
  const next = await streamOf(page, pages.alice.cookie);
  record("another once one is gone", next.stream.status);

  // Sixteen sockets to a credential, and room again once one is gone: alice has one already.
  const crowd = [];
  const joins = async (name, step) => {
    const headers = { authorization: `Bearer ${people[name].token}` };
    const socket = await daemon.socket(step, { headers });
    crowd.push(socket);
    return socket.request("watch", "dashboard.watch", {});
  };
  for (let i = 2; i <= 17; i++) {
    const answer = await joins("alice", `alice's socket ${i}`);
    if (i > 15) record(`alice's socket ${i} watches`, answer);
  }
  record("bob's socket beside them watches", await joins("bob", "bob's socket beside them"));
  crowd[0].close();
  let again;
  for (let ask = 1, end = Date.now() + 20_000; !again?.ok && Date.now() < end; ask++) {
    again = await crowd[15].request(ask, "dashboard.watch", {});
    if (!again.ok) await new Promise((next) => setTimeout(next, 50));
  }
  record("the last of them, once one is gone", { ok: again.ok });
  for (const socket of crowd) socket.close();

  // How each ends: signed out, its session ended by the owner, its credential revoked, its rights fewer.
  await page.ask("alice signs out", "DELETE", "/session", { cookie: pages.alice.cookie });
  await settle(() => pages.alice.events.stream.ended && next.stream.ended);
  record("alice's streams", [pages.alice.events.stream.ended, next.stream.ended, pages.alice.events.take()]);
  const { result } = await daemon.call("dashboard.sessions.list", {}, { quiet: true });
  await daemon.call("dashboard.sessions.revoke", {
    id: result.sessions.find(({ principal }) => principal === "bob").id,
  });
  await settle(() => pages.bob.events.stream.ended);
  record("bob's stream", [pages.bob.events.stream.ended, pages.bob.events.take()]);
  await revoke(people["to be revoked"].id);
  editCredential(workspace, people["to be narrowed"].id, (one) => (one.permissions = ["agents.read"]));
  for (const name of ["to be revoked", "to be narrowed"]) {
    const { events } = pages[name];
    await settle(() => events.stream.ended);
    record(`the stream of who was ${name}`, [
      events.stream.ended,
      events
        .take()
        .map(told)
        .map(({ at: _, ...what }) => what),
    ]);
  }
  await revoke(people.viewer.id);
  await watches.viewer.wait((message) => message.closed !== undefined);
  watches.viewer.drain("the viewer's socket closes");
  // Its page ends by itself, before or after its socket.
  await settle(() => pages.viewer.events.stream.ended);
  record("the viewer's stream", pages.viewer.events.stream.ended);
  record("bob's run is still there", bobs.runId);
  await audit("streams", { counted: true });
  for (const { events } of Object.values(pages)) events.drop?.();
}
