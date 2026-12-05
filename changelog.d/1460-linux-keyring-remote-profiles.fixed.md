- **app:** On Linux, Orrery's window no longer freezes while the system keyring's unlock prompt
  is open during a remote profile credential import or a connect that signs in. Profile
  credentials now ask the keyring without blocking, and still refuse exactly as before when the
  prompt is cancelled: nothing is written without the keyring's key. Credentials saved by 0.8.x
  stay readable.
