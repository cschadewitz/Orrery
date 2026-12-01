# What the report of run-outside.js has to say of a command of the benchmark's job: the
# sandbox was made, all eight checks of what a probe saw in it held, and the command ran
# outside it to its end, with status 0 and with nothing gone wrong around it.
.status == "ran"
and .command.status == 0
and (.closed | length == 8 and all(.ok == true))
and (.error == null)
