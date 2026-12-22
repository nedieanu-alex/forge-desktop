---
name: arena
description: Produce several independent candidates for one artifact, pick a base and graft the best parts of the rest. Use when one attempt would lock in the wrong shape.
---
# Arena

If you have heads, give each one a candidate; otherwise write the candidates one after another, each from a different starting idea, before judging any of them.

1. Frame. State the artifact each candidate must produce. Every candidate gets the same prompt, so the prompt is the contract. Write 3 to 6 concrete, gradeable criteria for this task. Candidates see the task, not the criteria.
2. Fan out. At least two candidates, each with its own output location (a separate worktree or folder, never shared files). Ask each for the artifact plus a short note: alternatives considered and rejected. Note any candidate that produced nothing and go on.
3. Second opinion. If you can, have one more head that wrote no candidate score them against the criteria and recommend a base.
4. Pick. Read every candidate fully. Score criterion by criterion, not on overall feel. Choose the base a maintainer can extend most easily without breaking invariants. On a tie, take the cleaner boundary or smaller interface. If your pick and the second opinion differ, reread both notes before deciding.
5. Graft. Walk each losing candidate once more for the one or two things worth porting. Fold them in by hand so the result keeps one mental model.
6. Verify the combined result like any other work. If checking finds a problem, either the framing was wrong (reframe and rerun) or a candidate had caught it (go back to grafting).

If the candidates converge, take the consensus shape. If they diverge wildly, the framing was too vague: rewrite it and run again instead of averaging.

Hand back the artifact plus: the base and why, each graft and its source, what was rejected, dropouts and the verification result.
