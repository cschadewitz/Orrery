# The results a report of the boundary job's check has to have (boundary-check.js), by name:
# the four outside controls and the twenty-four checks, each once, in the order the check
# makes them. boundary-holds.jq and control-caught.jq both rest on this.
#
# This is one profile of the check, the job's, and no other is accepted: it is made with
# exactly one planted device (`--planted-device`, once). The check writes the control
# "planted-device-opens" once for each device it is given, and neither that control nor the
# check "planted-device-closed" when it is given none. So a report of a check made with two
# devices has that control twice, a report of one made with none has three controls and
# twenty-three checks, and neither is a report that holds here, whatever each result says.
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
