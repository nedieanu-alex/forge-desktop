---
name: typescript-best-practices
description: TypeScript rules for types, narrowing and boundaries. Use when reading or editing any .ts or .tsx file.
---
# TypeScript best practices

- Discriminated unions for variants: `{ kind: "loading" } | { kind: "ready"; diff: Diff } | { kind: "error"; error: string }`, not one object with optional fields. One discriminant name everywhere.
- Brand primitives that must not be mixed: `type AgentId = string & { readonly __brand: "AgentId" }`. Create them through a guard that really checks, never with `as`.
- Build types that cannot hold bad values: `[T, ...T[]]` for non-empty, `[T, T][]` for pairs, start plus duration instead of start and end.
- Keep plain `T[]` while every operation on it is total. Strengthen when you find yourself writing `!`, a cast or a "should never happen" throw.
- External data is `unknown`, not `any`: network, IPC, `JSON.parse`, files, environment, database rows.
- Before hand-writing a guard, use the runtime schema library the repository already has and infer the type from the schema. Do not add a dependency for one guard.
- No `as` without validation first. To remove one, find why inference fails: missing discriminant, too wide a source type, unparsed boundary.
- Narrow in this order: discriminant, `in`, `typeof` or `instanceof`, user guard, and `as` last. A guard that does not verify its claim is worse than a cast.
- Exhaustiveness: `default: { const _exhaustive: never = x; ... }` so a new variant fails the build.
- `satisfies` to check a value without widening its literal types.
- Parse at the boundary, trust inside.
- Derive with `Pick`, `Omit`, `Parameters`, `ReturnType`, `Awaited`, `typeof` or generated schema types before declaring a new interface.
- Pass an options object instead of positional arguments, except on hot paths.
- Do not mock what you can run. Check UI in a running build.
- Structured logging with enough context to debug from an id. No stray `console.log` in shipped code.

The project's own lint and style rules win where they differ.
