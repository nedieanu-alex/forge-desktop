---
name: prevent-repeat-mistakes
description: Turn mistakes agents keep repeating in a repository into structure, types, lints or tests. Use after the person corrects the same thing again.
---
# Prevent repeat mistakes

Assume each contributor sees only the files it opened, copies the nearest example and takes the shortest path that compiles.

1. Find the classes. Read recent commits, reverts, review comments, agent instruction files and workaround comments. A class counts once it has happened twice.
2. Fix each at the highest level that works:
   - Architecture: one owner per state, one way per task, hide internals, replace hand-synced lists with one source, delete old ways that would be copied.
   - Types, then a lint or check whose error names what to use instead. If the pattern is already common, fail only when a change adds more.
   - A behavior test. Fix tests that still pass when the behavior breaks.
   - Written rules last, for judgment calls only.
3. Fix the most frequent class first. Prove each new check fails on a real past mistake. Run the same command locally and in CI. An exception sits on the offending line with a reason, expiry date and a person's approval.
4. Keep a table in the agent instruction file pairing each rule with what enforces it.

Propose changes to CI or instruction files before making them. Report each class with its evidence, the level chosen and why a higher one did not work.
