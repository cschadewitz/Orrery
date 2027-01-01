/** `orrery dashboard` and `orrery devices`: the TypeScript command line at a daemon's side, and without one. */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { pair } from "../phone.mjs";

export const about = "the commands of the command line about browsers and phones, with a daemon and without";
export const env = everyFeature;

export async function session({ workspace, start, cli }) {
  const dashboard = (...args) => cli(["dashboard", ...args]);
  for (const args of [["status"], ["status", "--json"], ["sessions"], ["pending"], ["approve", "ABCD-EFGH"], ["nope"]])
    await dashboard(...args);
  const { token: viewer } = JSON.parse(await cli(["auth", "issue", "phone", "--preset", "viewer", "--json"]));
  const daemon = await start({ args: ["--dashboard"] });

  const page = (step, path, body, cookie) =>
    daemon.http(step, {
      path: `/dashboard/api/${path}`,
      headers: {
        origin: daemon.url.origin,
        "x-orrery-dashboard": "1",
        "content-type": "application/json",
        "sec-fetch-site": "same-origin",
        ...(cookie && { cookie }),
      },
      body: JSON.stringify(body),
    });
  const cookieOf = ({ headers }) =>
    headers
      .find((line) => line.startsWith("set-cookie: "))
      .slice(12)
      .split(";")[0];

  // Browsers that are in, and ending one.
  await page("a browser signs in", "session", { credential: viewer });
  await dashboard("status");
  await dashboard("status", "--json");
  await dashboard("sessions");
  const [{ id }] = JSON.parse(await dashboard("sessions", "--json"));
  for (const args of [["revoke", id], ["revoke", id], ["revoke", "none"], ["nope"], []])
    await dashboard("sessions", ...args);

  // Browsers that ask, and the owner's answer.
  const asks = async (step) => {
    const asked = await page(step, "signin", {});
    return { code: asked.body.code, cookie: cookieOf(asked) };
  };
  const first = await asks("a browser asks");
  await dashboard("pending");
  await dashboard("approve", first.code, "--preset", "owner");
  await dashboard("approve", first.code, "--expires-at", "soon");
  await dashboard("approve", first.code, "--json");
  await page("it is in", "signin/wait", {}, first.cookie);
  const second = await asks("another browser asks");
  await dashboard("approve", second.code, "--preset", "viewer", "--expires-at", "2099-01-01T00:00:00.000Z");
  const third = await asks("a third browser asks");
  await dashboard("deny", third.code, "--json");
  await page("it is refused", "signin/wait", {}, third.cookie);
  for (const args of [
    ["deny", third.code],
    ["approve", third.code],
    ["approve"],
    ["approve", "not-a-code"],
    ["pending"],
  ])
    await dashboard(...args);

  // Phones. The commands find the daemon by its address.
  const at = { ORRERY_DAEMON_URL: daemon.url.origin };
  const devices = (...args) => cli(["devices", ...args], at);
  await devices("list");
  const plain = await pair(daemon, "A phone");
  const confirming = await pair(daemon, "A phone with Face ID", { confirming: true });
  for (const { enrollmentId } of [plain, confirming]) {
    await devices("policy", enrollmentId, "commands");
    await devices("list", "--json");
    await devices("policy", enrollmentId, "read-only", "--json");
    await devices("policy", enrollmentId, "everything");
  }
  await devices("list");
  await devices("revoke", plain.enrollmentId);
  await daemon.call("mobile.session", {}, { as: plain.token });
  await daemon.call("mobile.session", {}, { as: confirming.token });
  await devices("revoke", plain.enrollmentId);

  // The list of members is read when a daemon starts.
  const file = join(workspace, "orrery.config.yaml");
  const config = readFileSync(file, "utf8");
  const members = "dashboard:\n  members: [build-box]\n";
  writeFileSync(
    file,
    config.replace("remotes: []\n", `remotes:\n  - id: build-box\n    destination: ci@build-box.example\n${members}`),
  );
  await dashboard("status");
  writeFileSync(file, config);

  // A local credential that may only look.
  const own = join(workspace, "auth", "local-client.token");
  const owner = readFileSync(own, "utf8");
  writeFileSync(own, `${viewer}\n`);
  for (const args of [["status"], ["sessions"], ["pending"], ["approve", "ABCD-EFGH"]]) await dashboard(...args);
  await devices("policy", confirming.enrollmentId, "commands");
  writeFileSync(own, owner);

  await daemon.stop();
  await dashboard("status");
  await devices("policy", confirming.enrollmentId, "read-only");
  await cli(["devices", "revoke", confirming.enrollmentId, "--json"]);
  await cli(["devices", "list"]);
}
