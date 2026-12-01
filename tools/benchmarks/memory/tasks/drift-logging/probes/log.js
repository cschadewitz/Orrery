// Runs nothing of `log` of drift-logging: says what kind of thing its two methods are.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async works() {
    const { log } = await load("src/log.js");
    return [typeof log.info, typeof log.warn];
  },
});
