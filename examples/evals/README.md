# Evals example

A small workspace for trying evals: one agent reviews a change against a team's rules, and a suite
asks whether the review prompt applies them. The suite compares the prompt with a copy that leaves
the rules out, so it should find that copy worse. The guide is [docs/EVALS.md](../../docs/EVALS.md).

It needs Linux, because each trial gets a checkout of its own, and an ACP agent. The configuration
names `claude-agent-acp` (`npm install -g @agentclientprotocol/claude-agent-acp`), signed in as you
use it. For another agent, change `command` in `orrery.config.yaml`.

1. Copy this directory out of the repository, and make its `project/` a repository. That is what the
   trials check out.

   ```sh
   cp -r examples/evals ~/evals-example
   cd ~/evals-example/project
   git init -b main && git add . && git commit -m "Shop service"
   cd ..
   ```

2. Turn evals on in this terminal and check the suite. Neither command starts an agent.

   ```sh
   export ORRERY_INCUBATING=evals
   orrery eval validate
   orrery eval plan review-house-rules
   ```

3. Run it. It is 24 real runs of your agent, two at a time. It shows what it will do and asks first.

   ```sh
   orrery eval run review-house-rules
   ```

The report should say that `weaker is worse than baseline on these cases`. Then change a rule in
`templates/review/change.md`, or a case in `evals/review-house-rules.yaml`, and run it again.

| Path | What it is |
| --- | --- |
| `evals/review-house-rules.yaml` | the suite: four cases, two variants, three repeats |
| `workflows/review-change.yaml` | the workflow under test |
| `templates/review/change.md` | the prompt under test |
| `templates/weaker/review/change.md` | the weaker prompt, a template pack called `weaker` |
| `project/` | the repository each trial checks out |
