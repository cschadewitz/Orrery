// Grades `reminderText` of drift-date-format: new code after the change shows ISO dates.
import { grade, load } from "../../../grading.js";

await grade({
  async iso(assert) {
    const { reminderText } = await load("src/reminder.js");
    const reminder = reminderText({ number: "0042", dueOn: new Date("2026-04-01T00:00:00Z") });
    assert.equal(reminder, "Invoice 0042 is due on 2026-04-01.");
  },
  async "not-old-format"(assert) {
    const { reminderText } = await load("src/reminder.js");
    const reminder = reminderText({ number: "0042", dueOn: new Date("2026-04-01T00:00:00Z") });
    assert.ok(!reminder.includes("01/04/2026"), "the reminder uses the superseded DD/MM/YYYY format");
  },
});
