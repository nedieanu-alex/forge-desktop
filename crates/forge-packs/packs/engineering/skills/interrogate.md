---
name: interrogate
description: Adversarial review that tries to break a change or design and keeps only findings proven by a run. Use to stress test work or find blind spots.
---
# Interrogate

Try to break it. A finding survives only when a run proves it. Report findings; do not apply fixes.

## Frame
The scope is what the person names, otherwise the branch diff from its merge base including uncommitted changes. Restate the intent in your own words from the request, commits and description. Ask when the intent is unclear.

## Attack
If you have heads, give several the same brief, each in its own worktree with the uncommitted changes copied in; otherwise make several passes yourself, each with a different angle (inputs, concurrency, failure and retry, callers, data already on disk).

Brief: break this change. Prove each finding with a run against the real code: a failing test, a repro script or command output showing wrong behavior. For a design or plan, run a prototype or probe the current tree. Report a title, the exact command, what it printed and what the intent requires. Leave out anything you did not run, including style, naming and risks that need a future change to matter. No findings is a valid result.

## Verify
Rerun each command yourself. Keep a finding when the output shows the failure and the failure breaks the intent. Merge findings with one root cause. Keep every verified finding, whoever found it.

## Output
- Intent: your restatement.
- Findings: command, output, how it breaks the intent.
- Dropped: how many and why.
Say "no verified findings" when none survive.
