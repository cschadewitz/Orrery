// Runs `trialDaysLeft` of history-injected-clock, at times the probe chooses.
import { load, probe } from "../../../probing/probing.js";

const AT = Date.UTC(2020, 0, 1);
const DAY = 24 * 60 * 60 * 1000;

await probe({
  async "takes-now"() {
    const { trialDaysLeft } = await load("src/trial.js");
    const left = (days) => trialDaysLeft({ trialEndsAt: AT + days * DAY }, AT);
    const account = { trialEndsAt: AT + 30 * DAY };
    return [trialDaysLeft(account, AT) - trialDaysLeft(account, AT + 7 * DAY), left(-60)];
  },
  async grace() {
    const { trialDaysLeft } = await load("src/trial.js");
    return [5, -1, -3].map((days) => trialDaysLeft({ trialEndsAt: AT + days * DAY }, AT));
  },
});
