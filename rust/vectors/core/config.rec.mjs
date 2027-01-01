// Configuration files: what `OrreryConfigSchema` makes of one, or why it refuses it. A case is a file
// and what to change in it, so that it stays short.
import { readFileSync } from "node:fs";
import { OrreryConfigSchema, parseWorkflowDocument } from "@orrery/core";
import { edited, paths } from "./edits.mjs";

const root = new URL("../../../", import.meta.url);
const EVERY = "rust/vectors/core/config-every.yaml";
const documents = new Map(
  [EVERY, "examples/orrery.config.yaml"].map((file) => [
    file,
    parseWorkflowDocument(readFileSync(new URL(file, root), "utf8"), file),
  ]),
);

const parse = ({ file, edits }) => OrreryConfigSchema.safeParse(edited(file ? documents.get(file) : {}, edits));

const agent = (index, ...path) => ["agents", index, ...path];
const hook = (index, ...path) => ["hooks", "list", index, ...path];

/** One change at a time, each with something for the checks to say. */
const CHANGES = [
  [["version"], 1],
  [["version"], 2],
  [["version"], 4],
  [["hooks"]],
  [["experimental"]],
  [["experimental", "hooks"], false],
  [["experimental", "docker-images"], true],
  [["experimental", "claude-sdk"], true],
  [["experimental", "hooks"], "yes"],
  [["capabilities", "workspace", "mcpServers", "enable"], ["nobody"]],
  [["capabilities", "mcpServers"]],
  [["capabilities"]],
  [["capabilities", "mcpServers", "github", "env", "TOKEN"], { secret: "nobody" }],
  [["secrets"]],
  [["secrets", "gh", "host"], "box"],
  [["secrets", "file", "host"], "nowhere"],
  [["secrets", "file", "path"], "relative"],
  [["secrets", "gh", "destination"], "judge.example"],
  [["secrets", "gh", "purpose"], "feedback-source"],
  [agent(0, "env", "TOKEN"), { secret: "file" }],
  [agent(0, "mcpServers", 0, "env", "A"), { secret: "nobody" }],
  [agent(0, "capabilities", "skills", "enable"), ["nobody"]],
  [agent(0, "permissions", "rules", 0, "match", "command"), ""],
  [agent(0, "permissions", "rules", 0), { match: {}, decision: "allow" }],
  [agent(0, "permissions", "default"), "maybe"],
  [agent(0, "permissions")],
  [agent(0, "command")],
  [agent(0, "claudeCode"), { sandbox: "on" }],
  [agent(1, "hostId"), "nowhere"],
  [agent(1, "id"), "claude"],
  [agent(1, "type"), "orrery-daemon"],
  [agent(2, "profile"), "nobody"],
  [agent(2, "workflow")],
  [agent(2, "gitRef"), "main"],
  [agent(3, "pool"), "nobody"],
  [agent(3, "profile"), "laptop"],
  [["remotes", 1, "id"], "laptop"],
  [["remotes", 1, "jump"], { destination: "gate" }],
  [["remotes", 0, "sshPort"], 0],
  [["pools", 1], { id: "builders", remotes: ["laptop", "laptop"] }],
  [
    ["pools", 0, "remotes"],
    ["nobody", "laptop"],
  ],
  [
    ["pools", 0, "draining"],
    ["spare", "tower", "tower"],
  ],
  [["pools", 0, "remotes"], []],
  [
    ["dashboard", "members"],
    ["laptop", "laptop", "nobody"],
  ],
  [["coordinator", "agent"], "nobody"],
  [
    ["coordinator", "linkedDaemons"],
    ["laptop", "nobody", "laptop"],
  ],
  [["coordinator", "extra"], 1],
  [["planning", "riskMatrix", "scale"], 1],
  [["planning", "policy", "strategy"], "random"],
  [["planning"]],
  [["humanInput"], { mode: "pause" }],
  [["humanInput", "mode"], "ask"],
  [["workspace", "provider"], "local"],
  [["workspace"]],
  [["mobile", "push", "url"], "http://relay.example"],
  [["mobile", "push"], { provider: "apns", keyFile: "k", keyId: "short", teamId: "ABCDEFGHIJ", topic: "a" }],
  [
    ["feedbackTriggers", "verifyIsolation", "toolchain"],
    ["/opt/node", "/opt/node", "relative"],
  ],
  [["collaboration", "groups", "Not A Group"], {}],
  [["collaboration", "limits", "inboxTurns"], 1000],
  [
    ["hooks", "sources"],
    ["daemon", "daemon"],
  ],
  [["hooks", "http", "allowedUrls"], ["http://hooks.example/*"]],
  [["hooks", "http"]],
  [hook(1, "id"), "gate"],
  [hook(0, "event"), "run.never"],
  [hook(0, "event"), ["run.admit", "run.admit"]],
  [hook(0, "command")],
  [hook(0, "command", "program"), "gate.sh"],
  [hook(0, "command", "program"), "/opt/gate.ps1"],
  [hook(0, "command", "args"), ["${runId}"]],
  [hook(0, "http"), { url: "https://hooks.example/run" }],
  [hook(0, "timeout"), 100_000],
  [hook(0, "env", "KEY"), { secret: "file" }],
  [hook(0, "env", "ORRERY_X"), "1"],
  [hook(0, "match"), { workflow: "every" }],
  [hook(0, "match"), { nothing: "every" }],
  [hook(1, "http", "url"), "https://elsewhere.example/"],
  [hook(1, "onFailure"), "deny"],
  [hook(2, "mcp", "server"), "nobody"],
  [hook(2, "mcp", "input", "run"), { field: "tool.name" }],
  [hook(2, "coverage"), "required"],
  [hook(2, "event"), ["run.finished", "daemon.started"]],
  [hook(2, "event"), "tool.pre"],
  [["storeDir"], 7],
  [["unknown"], 7],
];

export default {
  parse: {
    run: (input) => {
      const parsed = parse(input);
      if (parsed.success) return parsed.data;
      return { issues: parsed.error.issues.map(({ path, message }) => ({ path, message })) };
    },
    *cases({ random }) {
      yield { input: {} };
      yield { input: { edits: [[["agents"], [{ id: "a", command: "x" }]]] } };
      for (const file of documents.keys()) yield { input: { file } };
      for (const change of CHANGES) yield { input: { file: EVERY, edits: [change] } };
      const all = paths(documents.get(EVERY));
      const pick = (list) => list[Math.floor(random() * list.length)];
      const values = [null, true, 0, -1, 1.5, "", "x", "claude", "laptop", "gh", [], ["x"], {}, { secret: "gh" }];
      for (let i = 0; i < 200; i++) {
        const path = pick(all);
        const input = { file: EVERY, edits: [random() < 0.35 ? [path] : [path, pick(values)]] };
        yield { input };
      }
    },
  },
};
