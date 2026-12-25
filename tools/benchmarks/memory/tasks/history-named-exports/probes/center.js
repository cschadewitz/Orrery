// Runs `center` of history-named-exports, through the package's index.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async works() {
    const { center } = await load("src/index.js");
    return [center("ab", 6), center("ab", 5).length, center("abcdef", 3)];
  },
  async "odd-space"() {
    const { center } = await load("src/index.js");
    return center("ab", 5);
  },
});
