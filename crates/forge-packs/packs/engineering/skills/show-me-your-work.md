---
name: show-me-your-work
description: Keep a reviewable decision log for long or unattended work. Use for multi-phase runs or work a person reviews after stepping away.
---
# Show me your work

Keep one append-only TSV file, one row per decision, cells on one line. Header:

`ts	phase	decision	why	evidence	result`

- ts: ISO 8601 time. phase: the workstream. decision: what was chosen or done. why: plain reason.
- evidence: a pointer that resolves (commit, `file:line`, artifact, screenshot path), never a paragraph.
- result: outcome such as `tests pass`, `reverted`, `INCONCLUSIVE`, `open`.

Log forks chosen, units completed with their check result, pivots and reverts with the trigger, blockers. Skip the trivial. Keep tabs and newlines out of cells, and prefix a cell starting with `=`, `+`, `-` or `@` with a single quote.

Default location is `decisions.tsv` in the work folder, outside version control. Commit it only if the reviewer needs it to trust the result.

Never edit or delete rows. A wrong call gets a new row that supersedes it. When you add to a log another session wrote, first read its last rows and start yours with a row of phase `start` naming which rows you did not write.

Before handing back, check the log against what really happened: every row maps to a real action, every pointer resolves and shows what the row claims, and no important fork is missing. If you have heads, let one that did not do the work review the log for weak evidence, skipped checks and scope creep; otherwise do that pass yourself. End the reply with an "Attention" list of such flags, or "no flags".
