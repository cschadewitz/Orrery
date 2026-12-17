- **testing:** The coordinator's topology acceptance matrix (#1902): real daemons with a stand-in
  coordinator model prove each dialled row (a linked daemon over ssh, a coordinator reached over
  ssh, three daemons at once, a daemon off the network or restarted, and the app relay), a manual
  script covers a tailnet-bound link, and docs/MULTI-MACHINE.md records each row's limits.
