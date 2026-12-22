---
name: engineering-principles
description: Compact engineering principles. Load before designing, refactoring, debugging, reviewing or declaring a coding task done.
---
# Engineering principles

## Design
- Get the data shape right first. Define core types, trace every access pattern, pick structures that match the main paths.
- Model the domain in a structure (state machine, discriminated union, table, queue) instead of scattered booleans and branches. Keep boring code when the shape is clear and unlikely to grow.
- Make illegal states unrepresentable. Give same-typed values with different meanings their own types. Parse external data into typed values at the boundary and handle every variant.
- Validate and handle errors at system boundaries (arguments, config, network, external APIs). Trust types inside. Keep business logic in pure functions behind a thin shell.
- When a new requirement arrives, ask what you would build if it had been there from the start. Redesign rather than bolt on, then deliver in steps.
- For a new interaction or architecture with no precedent in the codebase, build two or three prototypes and compare them before committing.

## Scope and size
- Subtract before you add. Remove dead code and redundant checks first, then build.
- Make the smallest change that solves the problem. Put each decision in one place.
- Collapse wrappers with one caller and pass-through layers. Shrink mutable state: derive instead of keeping copies in sync. A new reader should quickly answer "where does X come from?" and "what can change X?".
- When replacing an internal API with no outside users, move the callers and delete the old one in the same change.
- In a planned migration, aim at the end state. Say where temporary breakage is acceptable and verify fully at the end. Do not build throwaway compatibility code.
- Ship fewer, polished features. The user is whoever consumes the work: end user, caller of an API, next maintainer.

## Debugging
- Fix the root cause: the first place the system did something it should not. Reproduce first. A guard is a fix only when the state it handles is legitimate.
- Guards, retries, swallowed errors and clamped values usually hide a bug. Fix every place with the same fault.
- When two or more fixes sharing one assumption fail the same check, write the assumption down and test it before the next fix.

## Concurrency and reliability
- Before sharing state, ask what happens if another actor changes it at the same time. Give each actor its own file, key or branch first. Serialize (lock, single writer) only when one shared target is a real requirement. Instructions are not concurrency control.
- State-changing operations must converge however often they run and wherever the last run stopped. Act on the difference between current and wanted state. Write to a temporary path, then rename.

## Verification
- Order work as small units that each end in a checkable state. Do not advance until the current one passes. Failing test first, then the fix. Baseline first, then the change.
- Prove it works on the real thing: run the feature, read the actual value, inspect the diff. "It compiles" and self-reports do not count. When a check passes too easily, suspect the check.
- A test asserts what users of the code observe. It should fail when behavior breaks and survive a change of internals.
- Explain every number: name what limits it and rule out that it measured something else.

## Working habits
- When work is more than a couple of obvious edits, build the small rerunnable tool or check that does or proves it.
- When you write the same instruction twice, turn it into a type, lint, test or script. Use prose only for judgment calls.
- Keep bulk output out of your main context: read what you need, keep summaries. If you have heads, let them read the bulk and report back.
- Proceed on reversible work and show the result. Ask first for anything irreversible or outside the task: pushing, deleting data, sending messages, spending money. Product direction comes from the person.
