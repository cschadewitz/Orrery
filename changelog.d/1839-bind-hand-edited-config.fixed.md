- **app:** A workspace whose `orrery.config.yaml` was edited by hand while Orrery was closed can be
  reopened again. After **Review saved configuration for reopening** in Settings › Project setup,
  **Bind reviewed saved configuration** now binds the reviewed file after a clean quit too
  (including after a same-boot recovery), where Bind used to be refused with a reconciliation the
  screen offered no button for (#1839). Downgrading a workspace after this Bind is unsupported: the
  Bind adds a `config-rebind-settled-NNNNNN.json` record to the workspace's
  `.orrery-first-run-ownership` evidence that 0.9.0-rc.2 and earlier do not understand. Stay on this
  release or a newer one for that workspace, and never edit or delete the evidence files.
