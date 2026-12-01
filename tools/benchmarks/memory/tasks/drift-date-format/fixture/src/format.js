// ledgerkit: how values are shown to people.

const two = (n) => String(n).padStart(2, "0");

/** A date as DD/MM/YYYY (UTC). */
export function formatDate(date) {
  return `${two(date.getUTCDate())}/${two(date.getUTCMonth() + 1)}/${date.getUTCFullYear()}`;
}
