# The checks of what a probe saw in a closed sandbox, by name, each once and in the order they
# are made: the six of run-inside.js, and the two run-outside.js adds for the sandbox a run of
# the benchmark is started beside. inside-ran.jq and outside-ran.jq rest on this.
def inside:
  ["agents-account-only", "environment-as-given", "loopback-only", "no-route-outside", "roots-hidden", "bound-read-only"];
def outside: inside + ["runs-directory-writable", "tasks-not-readable"];
