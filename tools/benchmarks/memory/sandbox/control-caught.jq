# What the report of the boundary job's control has to say (boundary-check.js --expect-failure):
# the whole check was made, the three outside controls held, and of the twenty-one checks the one
# that is there to catch a trusted directory left in view is the only one that did not hold.
.status == "control-caught"
and ([.results[] | select(.claim == 0)] | length == 3 and all(.ok))
and ([.results[] | select(.claim != 0)] | length == 21)
and ([.results[] | select(.ok | not) | .check]
     == ["the trusted side's directories (keys, reports) are not there"])
