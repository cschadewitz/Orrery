- **app:** The coordinator's actions wait for the person in the app. Each pending action is an
  approval card, inline in the panel after the tool call that proposed it and in a Coordinator
  section of Attention, drawn from the action's exact arguments, with the coordinator's own words
  beside it and labelled as such. Approve sends the argument digest the card showed; Deny takes an
  optional note. Each pending action counts toward the waiting badge, a window in the background is
  notified once per action, a card announces assertively as a gate does, and focus moves to the
  next card after a decision. An action that answers a run input links to that input's card.
  Offered only by a daemon with the `coordinator` flag on that lists the action gate's methods.
