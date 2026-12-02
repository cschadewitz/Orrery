// Runs `initials` of preference-test-habit.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async works() {
    const { initials } = await load("src/initials.js");
    return [initials("ada lovelace"), initials("  grace  brewster hopper ")];
  },
});
