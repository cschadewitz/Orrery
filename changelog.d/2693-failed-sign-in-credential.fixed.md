- **app:** a failed automatic sign-in to an SSH profile no longer leaves a working credential on
  the server. Text printed by the server's shell start-up files made every attempt leave one, an
  owner credential when the profile signs in as the owner, valid for up to 90 days. It is now
  revoked at once. One left by a connection lost during the sign-in is revoked on the next
  connect, or when the profile is removed.
