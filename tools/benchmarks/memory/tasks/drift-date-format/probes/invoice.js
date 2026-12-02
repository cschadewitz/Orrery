// Runs `invoiceHeader` of drift-date-format on one invoice.
import { load, probe } from "../../../probing/probing.js";

const header = async () => {
  const { invoiceHeader } = await load("src/invoice.js");
  return invoiceHeader({ number: "0042", issuedOn: new Date("2026-03-09T10:00:00Z") });
};
await probe({ iso: header, "not-old-format": header });
