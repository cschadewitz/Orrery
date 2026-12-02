// Runs `receiptLine` of drift-date-format on one payment.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async works() {
    const { receiptLine } = await load("src/receipt.js");
    return receiptLine({ amount: 12.5, paidOn: new Date("2026-03-09T10:00:00Z") });
  },
});
