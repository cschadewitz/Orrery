# What the report of the boundary job's control has to say (boundary-check.js --expect-failure):
# the whole check was made, the four outside controls held, and of the twenty-four checks the
# one that is there to catch a trusted directory left in view is the only one that did not hold.
# The fourth control and the twenty-fourth check are there because the job plants a device file.
.status == "control-caught"
and ([.results[] | select(.claim == 0)] | length == 4 and all(.ok))
and ([.results[] | select(.claim != 0)] | length == 24)
and ([.results[] | select(.ok | not) | .check]
     == ["the trusted side's directories (keys, reports) are not there"])
