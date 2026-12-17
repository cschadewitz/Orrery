- **engine/daemon:** Feedback triggers' verify step can record `input-bound` evidence (#1852,
  #2150), where the daemon gives it a host that can bind verify inputs (Linux with the system's
  bubblewrap). Verify then writes the snapshot's tree by object id into a fresh directory and
  proves it file by file, runs prepare there in a namespace of its own with no network, proves the
  tracked files again and digests the whole directory, and runs each verify command there
  read-only, with separate scratch and nothing else of the host but its system directories. Each
  receipt records the inputs it ran on and says `input-bound` only when Orrery's own runner ran it
  and the directory did not change; the candidate says so only when every receipt does. The
  publication evidence reader accepts that mark only from the verify and candidate steps that
  recorded it, and the gate also requires one inputs digest across every receipt. Anywhere else
  verify is `provisional` as before and the push is held. The host's system directories are
  named, not digested. Nothing starts this pipeline in `orrery serve`. Incubating, not a certified
  guard.
