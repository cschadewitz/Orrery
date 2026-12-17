- **daemon:** A gate can refuse a run at `run.admit`, and the method then throws `HOOK_REFUSED` to
  its caller (`runs.start`). The method's failed `operation` audit record now names that gate in its
  target (`gate`: the hook's id, or `hooks` when the run's hooks could not be read). If the gate
  failed, the record also carries its fixed failure code (`gateFailure`). The record keeps ids and
  codes only, never the refusal's message or a reason the hook wrote. A durable admission
  (`runs.admit`) answers `recoverable-failure` instead and is audited as before (#2251).
