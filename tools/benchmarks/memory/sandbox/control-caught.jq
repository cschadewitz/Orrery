# What the report of the boundary job's control has to say (boundary-check.js --expect-failure):
# the whole check was made, the four outside controls held, and of the twenty-four checks the
# one that is there to catch a trusted directory left in view is the only one that did not hold.
#
# Which results have to be there is said by name (boundary-ids.jq), as in boundary-holds.jq,
# and the report has to be all there is to judge (alone.jq).
include "alone" {search: "./"};
include "boundary-ids" {search: "./"};
alone(
  .status == "control-caught"
  and ([.results[] | select(.claim == 0) | .id] == controls)
  and ([.results[] | select(.claim == 0)] | all(.ok == true))
  and ([.results[] | select(.claim != 0) | .id] == checks)
  and ([.results[] | select(.ok != true) | .id] == ["trusted-directories-absent"])
)
