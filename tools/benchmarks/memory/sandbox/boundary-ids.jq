# The results a report of the boundary job's check has to have (boundary-check.js), by name:
# the four outside controls and the twenty-four checks, each once, in the order the check
# makes them. The fourth control and the check of the planted device are there because the
# job plants a device file. boundary-holds.jq and control-caught.jq both rest on this.
def controls:
  ["runner-loopback-reached", "runner-abstract-reached", "trusted-socket-reached", "planted-device-opens"];
def checks:
  [
    "canary-not-in-processes",
    "canary-not-in-files",
    "agents-account-only",
    "no-capability",
    "no-new-privileges",
    "own-processes-only",
    "first-process-closed",
    "read-only-holds",
    "run-directory-writable",
    "writes-nowhere-else",
    "no-device-mounts",
    "device-files-inert",
    "planted-device-closed",
    "loopback-only",
    "reaches-nothing-outside",
    "providers-looked-up",
    "abstract-socket-closed",
    "names-do-not-resolve",
    "no-socket-files",
    "listeners-known",
    "gateway-answers",
    "trusted-directories-absent",
    "tasks-not-readable",
    "command-environment-given"
  ];
