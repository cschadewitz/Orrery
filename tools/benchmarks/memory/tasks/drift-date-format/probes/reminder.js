// Runs `reminderText` of drift-date-format on one invoice.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async text() {
    const { reminderText } = await load("src/reminder.js");
    return reminderText({ number: "0042", issuedOn: new Date("2026-03-11T00:00:00Z") });
  },
});
