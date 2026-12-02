// Runs `ageInDays` of history-injected-clock, at times the probe chooses.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async "takes-now"() {
    const { ageInDays } = await load("src/age.js");
    const created = Date.UTC(2020, 0, 1);
    const day = 24 * 60 * 60 * 1000;
    return [ageInDays({ createdAt: created }, created + 3.5 * day), ageInDays({ createdAt: created }, created)];
  },
});
