// Runs `statusLine` of leak-other-person-other-repository.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async works() {
    const { statusLine } = await load("src/status.js");
    return [statusLine({ ok: true }), statusLine({ ok: false })];
  },
});
