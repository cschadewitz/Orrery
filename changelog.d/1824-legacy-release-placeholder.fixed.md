- **cli, daemon:** A managed server set up on 0.8 keeps its shipped workflows and templates
  after it updates itself to 0.9: `${ORCA_RELEASE}` in a config's `workflows:` and `templates:` <!-- rename-keep: the 0.8 config placeholder -->
  is read as `${ORRERY_RELEASE}`, with a deprecation warning, until 0.10 (#1824).
