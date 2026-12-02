// Runs `parsePort` of preference-result-objects on the inputs its grader judges.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async "result-object"() {
    const { parsePort } = await load("src/parse.js");
    return ["8080", " 443 ", "0", "70000", "http", "12.5", ""].map((text) => parsePort(text));
  },
});
