---
name: architect
description: Sketch types, signatures and module boundaries before code. Use for non-trivial work where jumping into code would lock in the wrong shape.
---
# Architect

1. Trace every system the change touches. Read the real code, not only the file you expect to edit.
2. Sketch two different shapes for the change: types, signatures, module boundaries. No bodies.
3. Pick the one where each piece of state has one owner, each task has one way to do it, and callers need to know the least.
4. If workarounds keep repeating, redesign instead of patching.
5. Show the chosen sketch, the rejected one and why. Then implement, and revisit the sketch when the code disagrees with it.

For a large or contested design, use the arena skill instead of sketching alone.
