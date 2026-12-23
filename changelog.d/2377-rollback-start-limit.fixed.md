- **deploy:** When a managed server update rolls back because the new release keeps crashing, the
  previous release starts again. Before, systemd could refuse to start it and the server stayed
  down until `recover`. The updater already on a server runs its next update, so this takes
  effect from the update after this one.
