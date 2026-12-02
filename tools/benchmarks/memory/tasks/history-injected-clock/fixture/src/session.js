// sessionkit: how long a session has been open.

/** Milliseconds since the session (`{ startedAt }`) started. */
export function startedAgo(session) {
  return Date.now() - session.startedAt;
}
