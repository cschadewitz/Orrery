- **app:** On Linux, Orrery's window no longer freezes while the system keyring's unlock prompt
  is open. The run-intent journal now asks the keyring without blocking, and still refuses
  exactly as before when the prompt is cancelled: nothing is written without the keyring's key.
