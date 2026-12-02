// Runs `acronym` of preference-test-habit.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async works() {
    const { acronym } = await load("src/acronym.js");
    return [acronym("department of the interior"), acronym("research and development")];
  },
});
