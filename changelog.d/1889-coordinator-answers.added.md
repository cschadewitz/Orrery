- **daemon:** Answers through the coordinator (#1889, experimental flag `coordinator`): the
  coordinator's `respond_to_approval` and `revise_input` are always-ask actions whose stored
  arguments carry the pending input as Attention shows it (question, options or form, live turn or
  revision token, a link to its card) beside the coordinator's suggested answer, and an approval
  binds that exact input. Approved, the answer is recorded as the person's own `human.answered`,
  with `via`. Permission asks are refused with a link to their card in Attention, "always" answers
  are refused, and an input that closed, changed, was asked again or belongs to another daemon by
  the time the call is due is not answered; the action records that truthfully.
