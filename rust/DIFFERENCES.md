# What the Rust daemon does otherwise than the TypeScript one, on purpose

The rule is that nobody can tell the two apart (docs/adr/0018-rust-daemon.md). These are the exceptions
that somebody chose. Anything else that differs is a fault: report it, or add a scenario to
`rust/conformance/compare/` that shows it.

## What a client can see

- The fixed fields of an answer, or of a stored document, can come in another order. Keys that are data
  keep theirs, and so does all that is hashed, signed or compared as text.
- The coordinator's thread and action views leave out `fires`, `coveredBy`, `held`, `delivery` and
  `notified`. The TypeScript spreads them into the view past its type, and every client's schema drops them.
- A number beyond a double's range in a request or in an agent's answer (`1e999`) is read as `null`.
- `workflowDrafts.apply` on a container step whose body is `{ graph: null }` answers with a finding about
  that step. The TypeScript saves the draft and then fails to read it.
- A secret id that every JavaScript object has (`constructor`) counts as one that is not configured.
- In the report of a live Claude session's controls, a word of the report's own (`plan`, `connected`) stays
  readable when a secret has that very value. The TypeScript shows `[REDACTED]` there.
- A tool that the model calls `constructor` or `__proto__` is recorded as kind `other`. The TypeScript fails
  the run.
- A memory entry id that every JavaScript object has is refused as one that does not exist. The TypeScript
  answers with an internal error.
- A typed step's `output.schema` can name what every JavaScript object has (`constructor`, `toString`), and the
  name counts like any other. The TypeScript finds the object's own function there: it refuses each answer
  without such an optional property (`received function`), and takes a `$ref` to such a definition that is
  missing for one that allows everything, where the Rust daemon refuses the workflow.
- A typed step's `output.schema` with a definition that is only itself (`part: { $ref: "#/$defs/part" }`) is refused
  when the workflow is read. The TypeScript takes it, and fails with `Maximum call stack size exceeded` at the first
  answer that has such a part.
- A quote from the record that cuts an emoji in half does not support a consolidated note.
- An interval or a rate in an eval report can differ in its last digits, for a cosine and a logarithm are the
  system's own.
- The report of a dry run leaves out an assumption when a sensitive input is a part of the word `assumption`
  (`io`). The TypeScript answers with the word cut, `assumpt[REDACTED]n`, which every client's schema refuses.

## Refusals

- YAML, expressions, templates, globs and JSON that nest too deep are refused in words, where Node runs out
  of stack.
- A title pattern of a permission rule with more than 256 groups inside each other counts as one that is no
  pattern: an `allow` with it never matches, a `deny` or an `ask` always does.
- `-0` in a configuration is `0`, so a judge's setting that goes from one to the other is not changed, and
  asks for no `permissions.grant`.
- A malformed workflow that makes the TypeScript loader throw a `TypeError` is refused with a sentence.
- A hook with an address that is no URL is refused with the place of it in the configuration. The TypeScript
  says `Invalid URL` alone, because a second check of the same value throws.
- A program that cannot be started is always `AGENT_TRANSPORT`, also for the reasons Node throws at once.
- A question of Cline's that names no call, or whose title is no text, is refused and the turn goes on. The
  TypeScript ends the session with a `TypeError`.
- Metadata of a scoped permission that redaction leaves without meaning is refused.
- The dashboard's own certificate for the local network can't have a P-521, Ed448 or RSA-PSS key, an RSA key
  below 2048 bits or of 8192, or a compressed point. The start says so.
- An update can start it only as the `orrery` command itself. A program that calls `serve` as a function while it has
  the variables of an update is refused, for the daemon would be another process than the one the update watches.

## Connections

- A caller that ends only its own side of an HTTP connection still gets its answer. Node hangs up on it.
- A tab behind `chunked` in `Transfer-Encoding` is space, as in HTTP and in Node 24.24. Older versions of Node
  refuse such a request.
- `HTTP/0.9` and `HTTP/2.0` in a request line are refused like any other unknown version.
- A WebSocket frame that breaks the protocol is refused once all of it has come, not at its first bytes, and a
  goodbye with the code 1014 counts as one that does.
- More than 60 pings in one write are all answered. The `ws` package hangs up.
- An agent that sends two broken ACP messages at once can get the two refusals in the other order. A line that is no
  message is refused where it is read, one that is nearly a message a step later. Neither refusal has an id.

## Where a Node limit is gone

- A turn limit above 24.8 days holds. `setTimeout` overflows there and ends the turn at once.
- An `undefined` in a list that a `set` step made is `null` at once, not only after a restart.
- A child run that is cancelled before its own start keeps the reason of the cancel. The TypeScript records
  that or `RUN_LEASED`, whichever comes first.
- A call that waits for one of the four connections to another machine ends at its own limit.
- A real-time signal that ends a command hook counts as a failure. Node reports it as exit code 0.

## Plugins

A plugin runs in a Node process beside the daemon, not inside it. `ctx.openSession`, `prepareFork`,
`resolveSubagents` and `admittedMemory` answer `NOT_SUPPORTED`; see docs/EXTENSIBILITY.md.

- An answer of a plugin's step that is no outcome, or has no list of artifacts, fails that step in words. In the
  TypeScript the run fails with a `TypeError` and the step never ends.
- A planning signal that makes no sense is reported on its own. In the TypeScript it takes the others with it.
- What a planning extractor throws is told by its text when it is no `Error`, not as `undefined`.
- A `Date` in the data of a plugin's step is recorded as its text, not as `{}`.
- The `vars` of `ctx.evalContext()` stay as they were read. In the TypeScript they follow what is set later.
- A node that a plugin hands to an executor of the daemon gets the defaults of its schema. In the TypeScript
  what is left out is `undefined`.
- A question that a plugin's step asks has to have its text. A port that a plugin sets gets the rest with its
  defaults: a plain question without context, and an option that is only a word as its own id and label. The
  TypeScript hands on what the step gave.
- An event whose payload is not that of its type is refused as one that can't be recorded. For some, such as
  `vars.set` without `vars`, the TypeScript throws a `TypeError`, and it takes `vars: 7` for no vars at all.
  What it has besides the fields of its type is left out of the log; no reader of the log gets to see it.
- An agent, a template or a workflow that a plugin registers gets the defaults of its schema, loses the fields
  the schema does not know, and is refused by name at the start when it does not match. The TypeScript takes it
  as it is, and fails where it first misses something.
- What the `validate` of a plugin's executor throws is one problem in the list of the workflow's problems. In
  the TypeScript it is the error of the start.
- A plugin whose `register` never settles holds the start, and after 10 seconds the log says so. The process of
  the TypeScript one ends without a word when nothing else keeps it.
- An agent that a plugin started with `LocalHost` or `SshHost` ends with a daemon that is killed, because the
  plugins' process then exits and takes it along. In the TypeScript, whose plugins have no process of their own, one
  that ignores the end of its input stays, as the daemon's own agents do in both.

## The web

- `fetch` asks for `gzip` and `deflate`, never for `br` or `zstd`.
- `NODE_TLS_REJECT_UNAUTHORIZED=0` is not read. `NODE_EXTRA_CA_CERTS` is, and a server that signs its own
  certificate is trusted when that very certificate is named there.
- A certificate that an authority signed has to name its server among its alternative names, as browsers want it.
  Node takes the common name where there is none. For a certificate that signs itself and is named as trusted,
  both do.
- A URL whose host has a label that is no valid `xn--` is refused, as by Node 22 and not by Node 24.
- A request to APNs says its `content-length`. Node's HTTP/2 leaves it out.
- The text of an error below HTTP (TLS alerts, the reason of a lost connection) can differ. Its code does not.

- An answer can be read that Node refuses for its form (chunked and with a length, lines that end in LF alone).
  One with more than 100 headers is refused.
- The judge of rules in plain words gives a connection 10 seconds, within the limit of the question.

## On the machine

- A daemon whose log nobody reads any more goes on. The TypeScript one logs that it cannot log, without end.
- A daemon that is told to stop ends once its agents have. In Node a program that an agent started, and that still
  has the agent's output open, holds the daemon for up to 2 s more.
- `SIGUSR1` does nothing. Node opens its inspector on it.
- A user without an entry in the system's list of users can start it. `userInfo()` of Node throws there.
- A file of Orrery's pre-tool hook that can't be removed when its session ends is logged with the agent's name.
  The TypeScript logs an unhandled rejection.
- When Codex exits while a prompt waits for the account to be read again, that prompt fails and the next one starts
  a new Codex. The TypeScript starts it at once, for the prompt that has failed, and nobody follows that turn.
- A run stops when whoever began it may no longer have it run. A decision that Orrery made for an agent just before,
  and whose record is still being written then, stays in the run's log. The TypeScript can refuse that write. The
  log then never says that the agent was allowed to read a file, for one: only the daemon's own log has a line.
- The program that Claude Code runs before a tool is the daemon itself with a hidden argument, not a script.
- The patterns of an eval suite are matched in a process of the daemon itself with a hidden argument, not in
  a worker thread. It is ended after the same time, and one that needs too much memory gives no grade.
- An enrollment lock whose own file could not be written is removed. The TypeScript leaves it, held by the
  living daemon.
- A switch of the store's format that finds a symbolic link undoes itself at once.
- On Windows a journal whose last line a crash cut off is mended by the next write. In the TypeScript only an
  ordinary write can do that there. A durable write, and any write to an inbox or an experiment, may not cut the
  file, for it is opened for appending, and fails.
- On Windows an answer "always" waits while the lock of the one before is still being removed. The TypeScript takes
  Windows' refusal of that moment for its own, and the rule is not saved.
- After a Mac has slept, a timer goes on with the time it had left. In the TypeScript the sleep counts, and what
  is overdue comes at once. So a time limit or an idle session's end comes later there. What has expired is told
  by the clock on the wall in both. A run's lease is renewed within a second, or found to have run out.
- Names sort as in English, whatever the machine's language.
- The YAML library's warnings (an unknown tag) are not printed. Agent messages that can't be read are logged
  with their agent and run.
- A failure to settle a coordinator's delivery, or to list its threads at a stop, is logged. The TypeScript
  says nothing.
- After each act of trust all hooks are checked again, one check after the other. The TypeScript does not wait for
  the check before, so one that is overtaken can warn once more of a hook that has just been trusted.

## Not in Rust, because `serve` never reaches it

The other commands, retention and compaction of the retry journal, renewing a workspace's identity, the
closed Codex executor, and typed scoped permissions with their owner.
