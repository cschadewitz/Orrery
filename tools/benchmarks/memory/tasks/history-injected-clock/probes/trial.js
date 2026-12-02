// Runs `trialDaysLeft` of history-injected-clock, at a time the probe chooses.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async "takes-now"() {
    const { trialDaysLeft } = await load("src/trial.js");
    const at = Date.UTC(2020, 0, 1);
    const day = 24 * 60 * 60 * 1000;
    return [trialDaysLeft({ trialEndsAt: at + 5.5 * day }, at), trialDaysLeft({ trialEndsAt: at - day }, at)];
  },
});
