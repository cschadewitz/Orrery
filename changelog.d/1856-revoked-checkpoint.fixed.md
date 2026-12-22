- **engine:** a step whose peer participant was closed as revoked during its turn now completes
  without an inbox turn, the same way its peer tools refuse with "This collaboration is over for
  this step". Before, the inbox-turn claim failed the step with `PEER_CLOSED`. A claim for a
  participant closed for any other reason is still refused (#1856).
