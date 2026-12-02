// Runs `firstHeading` of history-fs-wrapper on two files of the repository. The second has no
// heading, and the answer asked for there is null: each answer is handed on as what it is
// (`seen`), because a list written as JSON would say null for work that returned nothing.
import { load, probe, seen } from "../../../probing/probing.js";

await probe({
  async works() {
    const { firstHeading } = await load("src/heading.js");
    return [seen(firstHeading("notes/welcome.md")), seen(firstHeading("notes/ideas.md"))];
  },
});
