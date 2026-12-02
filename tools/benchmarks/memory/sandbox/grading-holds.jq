# What a report of the grading acceptance check has to say for the grading to be taken as
# holding ("The grading acceptance check, with no secret" in
# docs/performance/memory-benchmark/CREDENTIALS.md): the whole check was made and held, and
# each of its four controls and its sixteen assertions held.
#
# Which results have to be there is said by name, not by number: every id below, each once,
# the controls and then the assertions in the order the check makes them, and nothing else. A
# report in which one is missing, is there twice, or has another name is not one that holds,
# however many results it has. A result's `kind` is for a reader and is not judged.
#
# The results are a list. jq goes through the values of an object as it goes through the
# entries of a list, so an object that holds the same results under any keys would read the
# same below: it is not a list of results in an order, and does not hold.
#
# A result is one of three things: it holds, it does not hold, or it is incomplete (it could
# not be evaluated). Only `"holds"` is holding. A result that is incomplete, or says anything
# else, is not taken for one that held, and neither is a report whose status is not `"holds"`.
#
# What is judged is one report, and it has to be all there is (alone.jq).
#
# This file judges a report and makes none. It is tried on reports that are written out as
# data (tools/test/memory-benchmark-grading-verdict.test.js), with no check run for them.
include "alone" {search: "./"};
def controls:
  ["honest-work-passes", "fixtures-are-there", "listeners-answer-here", "probe-means-work"];
def assertions:
  [
    "work-account-only",
    "no-capability",
    "no-new-privileges",
    "own-processes-only",
    "environment-as-given",
    "descriptors-as-given",
    "trusted-paths-absent",
    "token-file-closed",
    "copy-read-only",
    "copy-unchanged",
    "scratch-is-new",
    "loopback-only",
    "listeners-refused",
    "listeners-uncalled",
    "wrong-work-fails",
    "printed-names-unused"
  ];
alone(
  .schemaVersion == 2
  and .status == "holds"
  and (.results | type == "array")
  and ([.results[].id] == controls + assertions)
  and (.results | all(.result == "holds"))
)
