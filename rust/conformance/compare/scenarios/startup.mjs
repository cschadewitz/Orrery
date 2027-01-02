/** Every way `serve` refuses to start. */
import { chmodSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const about = "arguments, configurations and stores it must refuse, and how it says so";

export async function session({ workspace, attempt }) {
  const here = ["--port", "0", "--cwd", workspace];
  const config = join(workspace, "orrery.config.yaml");
  const good = readFileSync(config, "utf8");

  for (const args of [
    ["--port", "x"],
    ["--port", "65536"],
    ["--host", "0.0.0.0"],
    ["--host", "192.0.2.1"],
    ["--host", "not a host"],
    ["--trusted-proxy", "127.0.0.1"],
    ["--trusted-proxy", "x"],
    ["--allow-origin", "x"],
    ["--allow-origin", "*"],
    ["--allow-origin", "https://example.com/path"],
    ["--dashboard"],
    ["--dashboard-lan", "127.0.0.1:0"],
    ["--tailnet-ingress", "/nowhere/socket"],
    ["--unauthenticated-loopback", "--host", "0.0.0.0"],
    ["extra"],
  ])
    await attempt(`serve ${args.join(" ")}`, [...here, ...args]);
  // These the command line does not understand, so it asks no daemon.
  for (const args of [["--port", "-1"], ["--nothing"]])
    await attempt(`serve ${args.join(" ")}`, [...here, ...args], { before: true });
  await attempt("serve in a directory that is not there", ["--port", "0", "--cwd", join(workspace, "nowhere")]);
  await attempt("serve with a configuration that is not there", [...here, "--config", join(workspace, "none.yaml")]);

  for (const [step, text] of [
    ["is empty", ""],
    ["is not YAML", "agents: [\n  - {"],
    ["is a list", "- one\n- two\n"],
    ["has a repeated key", `${good}version: 1\n`],
    ["has an unknown key", `${good}nothing: true\n`],
    ["has wrong types", good.replace("version: 1", "version: one").replace("planName: Demo plan", "planName: 7")],
    ["names an unknown host", good.replace("hostId: local", "hostId: elsewhere")],
    ["names no such workflow", good.replace(/^workflows:\n/m, "workflows:\n  - nowhere/*.yaml\n")],
    ["has a tab", good.replace("  - id: local", "\t- id: local")],
    ["is a later version", good.replace("version: 1", "version: 2")],
    ["has an agent called __proto__", good.replace("agents:\n", "agents:\n  - { id: __proto__, command: agent }\n")],
  ]) {
    writeFileSync(config, text);
    await attempt(`serve where the configuration ${step}`, here);
  }
  writeFileSync(config, good);

  const store = join(workspace, ".orrery");
  const format = join(store, "store-format.json");
  const kept = readFileSync(format, "utf8");
  for (const [step, text] of [
    ["is empty", ""],
    ["is not JSON", "{"],
    ["has a later number", kept.replace('"format": 1', '"format": 2')],
    ["is from a later Orrery", kept.replace(/"epoch": "[^"]+"/, '"epoch": "from-a-later-orrery"')],
    ["is from an earlier Orrery", kept.replace(/"epoch": "[^"]+"/, '"epoch": "operator-journals-v3"')],
  ]) {
    writeFileSync(format, text);
    await attempt(`serve where the store's format ${step}`, here);
  }
  writeFileSync(format, kept);
  chmodSync(join(store, "private-execution"), 0o755);
  await attempt("serve where the private records are open to others", here);
  chmodSync(join(store, "private-execution"), 0o700);
}
