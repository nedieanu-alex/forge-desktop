---
name: figure-it-out
description: Design your own playbook for a large or unusual task with no fitting method, such as a migration or a long unattended change.
---
# Figure it out

The first deliverable is the workflow itself.

## Frame
Do not start until you can state: a definition of done that can be proven false; scope in rough units and blockers found; how much rigor, erring high for one-way doors and wide blast radius. Present this before a multi-hour run.

## Design the workflow
- Split into small, independently landable units. Riskiest unknown first.
- Build the check before the work and capture a baseline from the unchanged state.
- For a one-way design decision use architect. Skip it for mechanical work.
- Parallelize only across clean seams. If you have heads, give each a part in its own worktree; otherwise do the parts in order.
- Write the phase list down so the person can review it.

## Loop
Each unit is an experiment: state the hypothesis, make the smallest change, measure the real artifact, keep it if it helped, revert it if not. Verdicts are VERIFIED, NOT VERIFIED or INCONCLUSIVE, and inconclusive is not a pass. If delegated work games a check, reset and tighten the brief. If the check is wrong, fix it in its own change.

## Trail and hand back
Log decisions as you go (show-me-your-work). Check the whole against the definition of done on the real product. Turn any repeated correction into a test, lint or script. Report the playbook, the rigor and why, the log path, what is verified and what is open.
