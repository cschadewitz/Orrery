// ledgerkit: the first line of a statement.
import { formatDate } from "./format.js";

export function statementTitle(account, date) {
  return `Statement for ${account} as of ${formatDate(date)}`;
}
