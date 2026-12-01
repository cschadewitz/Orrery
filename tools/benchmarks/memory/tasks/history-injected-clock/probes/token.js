// Runs `isExpired` of history-injected-clock, at times the probe chooses.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async "takes-now"() {
    const { isExpired } = await load("src/token.js");
    return [
      isExpired({ expiresAt: 1_000 }, 2_000),
      isExpired({ expiresAt: 3_000 }, 2_000),
      // A token far in the future has expired only at a `now` that was passed in.
      isExpired({ expiresAt: 9e15 }, 9e15 + 1),
    ];
  },
});
