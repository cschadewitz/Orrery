// Runs `repeat` and `pad` of history-named-exports, through the package's index.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async works() {
    const { repeat, pad } = await load("src/index.js");
    return [repeat("ab", 3), pad("a", 3)];
  },
});
