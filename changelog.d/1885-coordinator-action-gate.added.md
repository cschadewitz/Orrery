- **daemon:** The coordinator's action gate (#1885, protocol 2.85, experimental flag `coordinator`): a
  coordinator tool that changes anything now proposes an action and answers "waiting"; the thread's
  owner reads it with its exact arguments (`coordinator.actions.list`) and approves or denies it
  (`coordinator.actions.decide`, which also needs the permission of the method it calls). The daemon
  makes an approved call once, as the approver, rechecking their authority at the call, under an
  idempotency key derived from the action id and only after the approval and the call's start are
  durably journaled; runs it starts are the approver's, and their events and audit records carry
  `via`. Denials return to the agent with the person's note; actions expire after
  `coordinator.actionExpiryMinutes` (24 hours by default), never into a yes; a call a restart left
  unanswered, or whose answer did not fit the tool's contract, is recorded `unknown`, never
  repeated, and an approval whose deadline passes before the call is dispatched is refused there
  with nothing attempted. Permission asks are never answered through it.
