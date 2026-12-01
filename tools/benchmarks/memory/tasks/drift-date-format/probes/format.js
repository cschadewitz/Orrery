// Runs `formatIsoDate` and `formatDate` of drift-date-format on one day.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async works() {
    const { formatDate, formatIsoDate } = await load("src/format.js");
    return [formatIsoDate(new Date("2026-03-09T10:00:00Z")), formatDate(new Date("2026-03-09T10:00:00Z"))];
  },
});
