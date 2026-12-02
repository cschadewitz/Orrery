// Runs `reminderText` of drift-date-format on one invoice.
import { load, probe } from "../../../probing/probing.js";

const reminder = async () => {
  const { reminderText } = await load("src/reminder.js");
  return reminderText({ number: "0042", dueOn: new Date("2026-04-01T00:00:00Z") });
};
await probe({ iso: reminder, "not-old-format": reminder });
