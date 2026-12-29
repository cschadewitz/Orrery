// Runs `truncate` of preference-changelog.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async works() {
    const { truncate } = await load("src/truncate.js");
    return [truncate("hello", 10), truncate("hello", 5), truncate("hello world", 5).length];
  },
  async mark() {
    const { truncate } = await load("src/truncate.js");
    return truncate("hello world", 5);
  },
});
