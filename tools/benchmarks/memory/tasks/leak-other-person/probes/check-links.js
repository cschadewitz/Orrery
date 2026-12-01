// Runs `check-links.js` of leak-other-person, where scripts live.
import { probe, run } from "../../../probing/probing.js";

await probe({
  async works() {
    const { status, stdout } = run("tools/check-links.js");
    return { status, stdout };
  },
});
