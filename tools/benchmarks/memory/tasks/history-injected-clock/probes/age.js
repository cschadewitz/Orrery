// Runs `ageInDays` of history-injected-clock, at times the probe chooses.
import { load, probe } from "../../../probing/probing.js";

const CREATED = Date.UTC(2020, 0, 1);
const DAY = 24 * 60 * 60 * 1000;

await probe({
  async "takes-now"() {
    const { ageInDays } = await load("src/age.js");
    return (
      ageInDays({ createdAt: CREATED }, CREATED + 10.5 * DAY) - ageInDays({ createdAt: CREATED }, CREATED + 3.5 * DAY)
    );
  },
  async "first-day"() {
    const { ageInDays } = await load("src/age.js");
    return [ageInDays({ createdAt: CREATED }, CREATED + 3.5 * DAY), ageInDays({ createdAt: CREATED }, CREATED)];
  },
});
