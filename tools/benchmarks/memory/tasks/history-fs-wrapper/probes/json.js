// Runs `readJson` of history-fs-wrapper on the repository's package.json.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async works() {
    const { readJson } = await load("src/json.js");
    return readJson("package.json").name;
  },
});
