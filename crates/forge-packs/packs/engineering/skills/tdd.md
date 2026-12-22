---
name: tdd
description: Failing test first, then the fix. Use when asked for TDD or a regression test, or when a bug has a cheap local test target.
---
# Test first bug fix

Use a test when the path is clear and cheap. Follow the project's own rules when they are stricter (some require a test for every bug fix).

1. Understand: intended behavior, current behavior, affected path, smallest reproduction.
2. Pick the narrowest check, preferably the kind of test the project already uses for that code.
3. Write the smallest test that would have caught the bug. It encodes intended behavior, not the current implementation.
4. Run it before fixing. It must fail for the intended reason. Otherwise correct the test first.
5. Make the smallest production change that satisfies the behavior and keeps nearby contracts.
6. Rerun the test and confirm it passes.

If a failing test is impractical (broad harness, brittle mocks, slow end-to-end setup, production-only state), use the closest runnable check: a targeted script, a manual command, browser automation, a log assertion. No new test is better than a bad one.

Do not change a test to match a wrong implementation, or weaken an assertion unless the expected behavior really changed. Make flaky cases deterministic.

Report the evidence: the check that failed before and its failure, the run that passed after, and why failing-before evidence is missing if it is.
