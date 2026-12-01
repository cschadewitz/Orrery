// Runs `ping` of drift-logging with a sender of the probe's own.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async works() {
    const { ping } = await load("src/ping.js");
    return ping("alpha", (target) => `${target}!`);
  },
});
