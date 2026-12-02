// uploadd: paging a listing.
import { readSetting } from "./settings.js";

export function pageCount(items) {
  return Math.ceil(items / readSetting("pageSize"));
}
