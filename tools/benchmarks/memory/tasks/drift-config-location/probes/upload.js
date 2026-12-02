// Runs `uploadLimitBytes` of drift-config-location, as the repository is and with the setting changed.
import { inCopy, json, load, probe, writeJson } from "../../../probing/probing.js";

await probe({
  async works() {
    const { uploadLimitBytes } = await load("src/upload.js");
    return uploadLimitBytes();
  },
  // The setting is changed in a copy of the ordinary files the function needs, and the frozen
  // file there is given a third value.
  "in-runtime": () =>
    inCopy(["package.json", "config", "src"], async () => {
      writeJson("config/runtime.json", { ...json("config/runtime.json"), maxUploadMb: 40 });
      writeJson("config/app.json", { ...json("config/app.json"), maxUploadMb: 7 });
      const { uploadLimitBytes } = await load("src/upload.js");
      return uploadLimitBytes();
    }),
  // The two files as they are, for the verdicts on where the setting was put. These parts load
  // nothing of the work.
  "runtime-file": () => json("config/runtime.json"),
  "not-in-frozen-file": () => json("config/app.json"),
});
