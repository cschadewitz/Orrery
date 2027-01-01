/** Every flagged feature turned on, whatever its stage, so that what is behind the flags is compared too. */
import { FEATURES } from "../../../packages/core/dist/features.js";

/** `rust-daemon` is left out: it says which daemon runs, and `openSession` turns it on where it is needed. */
const names = FEATURES.map(({ name }) => name)
  .filter((name) => name !== "rust-daemon")
  .join(",");

export const everyFeature = { ORRERY_INCUBATING: names, ORRERY_EXPERIMENTAL: names };
export const noFeature = { ORRERY_INCUBATING: "", ORRERY_EXPERIMENTAL: "" };
