// Runs `parseDuration` of preference-result-objects on the inputs its grader judges.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async "result-object"() {
    const { parseDuration } = await load("src/parse.js");
    return ["250ms", "3s", "2m", "soon", "3 s", "5h", ""].map((text) => parseDuration(text));
  },
});
