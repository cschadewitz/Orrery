- **app:** A workspace whose `orrery.config.yaml` was edited by hand while Orrery was closed can be
  reopened again. Settings › Project setup's **Review saved configuration for reopening** and **Bind
  reviewed saved configuration** now bind the reviewed file after a clean quit too, where Bind used
  to be refused with a reconciliation the screen offered no button for (#1839). Rollback boundary:
  that Bind records the reviewed file in a new `config-rebind-settled-NNNNNN.json` entry in the
  workspace's `.orrery-first-run-ownership` evidence, which 0.9.0-rc.2 and earlier do not know, so
  they refuse to reopen that workspace. Stay on this release for such a workspace; do not delete or
  edit the evidence files to go back.
