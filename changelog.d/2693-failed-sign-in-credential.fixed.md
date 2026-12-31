- **app:** a failed automatic sign-in to an SSH profile no longer leaves a working credential on
  the server. Text printed by the server's shell start-up files made every attempt leave one, an
  owner credential when the profile signs in as the owner, valid for up to 90 days. The app
  now finds it in the server's own credential list and revokes it. If the connection is lost
  during the sign-in, that happens on the next connect, or when the profile is removed. This is
  best effort: when the server's list can't be read, or it stays unclear whether a credential was
  issued, one can still remain until it expires.
