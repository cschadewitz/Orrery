# What the report of the boundary job's control has to say (boundary-check.js --expect-failure):
# the whole check was made, the four outside controls held, and of the twenty-four checks the
# one that is there to catch a trusted directory left in view is the only one that did not hold.
#
# Which results have to be there is said by name (boundary-ids.jq), as in boundary-holds.jq,
# in a list and not in an object that holds the same results under keys, and the report has to
# be all there is to judge (alone.jq).
#
# Each result has to say whether it held, as `true` or `false` and nothing else. The one check
# says `false`: a result of that name with no `ok`, or with `null` or any other value, is
# evidence that is not whole, and is not a check that was seen not to hold. Every other result
# says `true`.
include "alone" {search: "./"};
include "boundary-ids" {search: "./"};
alone(
  .status == "control-caught"
  and (.results | type == "array")
  and ([.results[] | select(.claim == 0) | .id] == controls)
  and ([.results[] | select(.claim != 0) | .id] == checks)
  and (.results | all(if .id == "trusted-directories-absent" then .ok == false else .ok == true end))
)
