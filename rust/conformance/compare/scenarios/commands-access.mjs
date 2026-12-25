/**
 * `orrery dashboard` and `orrery devices`: who is let in at a running daemon. The dashboard's commands find
 * the daemon by the file it leaves beside the credentials. `orrery devices` acts on that directory itself
 * but for `policy`, so the daemon is asked what it then says of the phone.
 */
import { generateKeyPairSync, sign } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { pairingDeliveryProofMessage, pairingProofMessage } from "../../../../packages/protocol/dist/devices.js";
import { ask, askWithout, blur, clientOf, each, FLAGS_OFF, inTurn, issue } from "../command-line.mjs";
import { everyFeature } from "../features.mjs";

export const about = "the commands dashboard and devices against a daemon";
export const env = everyFeature;

const PID = /\bpid \d+/g;

async function dashboard(session, daemon, reader) {
  const { http, url, token } = daemon;
  const command = clientOf(session, daemon)("dashboard");
  const lines = inTurn(command);
  const status = async (...args) => {
    await command(...args);
    blur(session, PID, "pid some");
  };
  const headers = { origin: url.origin, "x-orrery-dashboard": "1", "content-type": "application/json" };
  const page = async (step, path, body = {}, cookie = undefined) => {
    // The lists of the commands have the newest first, by the millisecond.
    await new Promise((resolve) => setTimeout(resolve, 5));
    const answer = await http(step, {
      path: `/dashboard/api${path}`,
      headers: { ...headers, "sec-fetch-site": "same-origin", ...(cookie && { cookie }) },
      body: JSON.stringify(body),
    });
    const set = answer.headers.find((line) => /^set-cookie: /i.test(line));
    return { body: answer.body, cookie: set?.slice("set-cookie: ".length).split(";")[0] };
  };

  await status("status");
  await status("status --json");
  await lines("sessions", "sessions --json", "pending", "pending --json");
  await page("a browser signs in", "/session", { credential: token });
  await status("status");
  await lines("sessions");
  const [{ id }] = JSON.parse(await command("sessions --json"));
  await lines(
    `sessions revoke ${id}`,
    `sessions revoke ${id}`,
    "sessions revoke ds_none",
    "sessions close",
    "sessions",
  );

  /** A browser that shows a code and waits for somebody to approve it. */
  const asks = async (name) => {
    const { body, cookie } = await page(`browser ${name} asks to sign in`, "/signin");
    const wait = async () => {
      await page(`browser ${name} waits`, "/signin/wait", {}, cookie);
      // As long as the credential, which was issued a few commands before.
      blur(session, /\bMax-Age=\d+/g, "Max-Age=the-rest");
    };
    return { code: body.code ?? body.result?.code ?? "none", wait };
  };
  // One address may ask three times a minute.
  const [first, second, third] = [await asks("a"), await asks("b"), await asks("c")];
  await lines("pending", "pending --json", "approve AAAA-AAAA", "approve", "approve x");
  // As a person may type it, which nothing could tell for a code.
  const typed = first.code.replace("-", "").toLowerCase();
  const [, issued = "none"] = /credential (\S+)/.exec(await command(`approve ${typed}`)) ?? [];
  blur(session, typed, "typed");
  // The id of a credential is too short to be known for one where it comes up for the first time.
  blur(session, issued, "the-new-one");
  await lines(`approve ${first.code}`, `approve ${second.code} --preset owner`);
  const tomorrow = new Date(Date.now() + 86_400_000).toISOString();
  await lines(`approve ${second.code} --expires-at soon`);
  await lines(`approve ${second.code} --preset viewer --expires-at ${tomorrow} --json`);
  await command(`deny ${third.code}`, { as: reader });
  await lines(`deny ${third.code}`, `deny ${third.code}`, `deny ${third.code} --json`);
  for (const { wait } of [first, second, third]) await wait();
  await lines("sessions", "pending");
  const [last] = JSON.parse(await command("sessions --json"));
  await lines(`sessions revoke ${last.id} --json`, "sessions", "nothing");

  // Somebody who may not know who is signed in.
  for (const line of ["sessions", "pending"]) await command(line, { as: reader });
  await status("status", { as: reader });

  const config = join(daemon.workspace, "orrery.config.yaml");
  const text = readFileSync(config, "utf8");
  const remotes = JSON.stringify([{ id: "build-box", destination: "ci@build-box.example" }]);
  const changed = text.replace(/^remotes: .*$/m, `remotes: ${remotes}\ndashboard: { members: [build-box] }`);
  writeFileSync(config, changed);
  await status("status");
  await status("status --json");
  writeFileSync(config, text);
}

/** One phone for both daemons, so that what is made of its keys is the same. */
const [device, confirm] = [1, 2].map(() => generateKeyPairSync("ec", { namedCurve: "prime256v1" }));
const publicKey = (key) => key.publicKey.export({ format: "der", type: "spki" }).toString("base64");
const signed = (message) => sign("sha256", Buffer.from(message, "utf8"), device.privateKey).toString("base64");

/** Pairs a phone that can confirm a command, or one that cannot. Answers with its enrollment and its token. */
async function pair({ must }, label, confirmKey) {
  const { payload } = await must("devices.pairBegin", { label, endpoint: "https://box.example.ts.net" });
  const { pairingId, workspaceId } = payload;
  const phone = { as: payload.pairingToken };
  const claim = { pairingId, workspaceId, deviceKey: publicKey(device), deviceName: label, platform: "ios" };
  const proof = signed(pairingProofMessage({ ...payload, confirmKey }));
  await must("devices.pairClaim", { ...claim, appVersion: "1.0.0", proof, ...(confirmKey && { confirmKey }) }, phone);
  const { pairings } = await must("devices.list", {});
  const { code } = pairings.find((pairing) => pairing.pairingId === pairingId).device;
  await must("devices.pairConfirm", { pairingId, code });
  const { enrollmentId, challenge } = await must("devices.pairStatus", { pairingId }, phone);
  const delivery = pairingDeliveryProofMessage({ pairingId, enrollmentId, workspaceId, nonce: challenge.nonce });
  const { credential } = await must("devices.pairStatus", { pairingId, proof: signed(delivery) }, phone);
  return { id: enrollmentId, token: credential.token };
}

async function devices(session, daemon, reader) {
  const { call, must } = daemon;
  const command = clientOf(session, daemon)("devices");
  const lines = inTurn(command);
  await lines("list", "list --json");
  const phone = await pair(daemon, "A phone", publicKey(confirm));
  const old = await pair(daemon, "An old phone");
  const endpoint = "https://box.example.ts.net";
  const { enrollmentId: unfinished } = await must("devices.pairBegin", { label: "Not yet", endpoint });
  await lines("list", "list --json");

  // What a phone may be sent of an artifact is not for this command to change.
  await must("devices.setPolicy", {
    enrollmentId: phone.id,
    policy: { mode: "read-only", artifactBodies: "allowlisted" },
  });
  await lines(`policy ${phone.id} commands`, `policy ${old.id} commands`);
  await call("mobile.session", {}, { as: phone.token });
  await lines("list");
  for (const mode of ["read-only", "commands"]) {
    await command(`policy ${phone.id} ${mode} --json`);
    // On one line, which would be compared as text, where nothing tells that the revision is one.
    const { value } = session.transcript.at(-1);
    if (value.code === 0) value.stdout = { line: JSON.parse(value.stdout.text) };
  }
  await command(`policy ${phone.id} read-only`, { as: reader });
  await lines(
    "policy enr_nobody1 read-only",
    `policy ${phone.id} everything`,
    `policy ${phone.id}`,
    "policy no commands",
  );

  await lines(`revoke ${old.id}`, `revoke ${old.id}`, `policy ${old.id} read-only`, `revoke ${unfinished}`);
  await lines("revoke enr_nobody1", "revoke", "nothing");
  await call("mobile.session", {}, { as: old.token });
  await call("devices.list", {});
  // Access is taken away also where the feature is off.
  const last = await pair(daemon, "A last phone");
  await command(`revoke ${last.id} --json`, FLAGS_OFF);
  await call("mobile.session", {}, { as: last.token });
  await lines("list --json");
  return phone;
}

export async function session(session) {
  await askWithout(session, [
    "dashboard status",
    "dashboard sessions",
    "devices list",
    "devices policy enr_nobody1 commands",
  ]);
  const daemon = await session.start({ args: ["--dashboard"] });
  const reader = await issue(session, "reader", "runs.read");
  let phone;
  try {
    await dashboard(session, daemon, reader);
    phone = await devices(session, daemon, reader);
  } finally {
    await daemon.stop();
  }
  const policy = ["commands", "read-only"].map((mode) => `devices policy ${phone.id} ${mode}`);
  // Nothing is changed here in place of a daemon that was named and does not answer.
  await each(session, daemon, ["dashboard status", "dashboard sessions", "devices list", ...policy]);
  await ask(session, { args: ["--read-only", "--dashboard"] }, ["dashboard sessions", "dashboard pending", ...policy]);
}
