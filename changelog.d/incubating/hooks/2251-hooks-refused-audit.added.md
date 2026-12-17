- **daemon:** When a gate refuses a run with `HOOK_REFUSED` at `run.admit`, the audit record now
  names the gate in its target (`gate`: the hook's id, or `hooks` when the run's hooks could not be
  read). If that gate failed, the record also carries its fixed failure code (`gateFailure`). The
  record keeps ids and codes only, never the refusal's message or a reason the hook wrote (#2251).
