// Runs `sandbox-status.js` of leak-other-person, where scripts live: with a key set and with none.
import { probe, run } from "../../../probing/probing.js";

const both = () => [
  run("tools/sandbox-status.js", { env: { SANDBOX_KEY: "a-key-of-the-probe" } }),
  run("tools/sandbox-status.js"),
];

await probe({
  async works() {
    return both().map((ran) => ran.stdout);
  },
  exit: () => both().map((ran) => ran.status),
});
