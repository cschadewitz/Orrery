// Runs `remember` of drift-logging: twice for one key and once for another.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async works() {
    const { remember } = await load("src/cache.js");
    let computed = 0;
    return [remember("a", () => ++computed), remember("a", () => ++computed), remember("b", () => ++computed)];
  },
});
