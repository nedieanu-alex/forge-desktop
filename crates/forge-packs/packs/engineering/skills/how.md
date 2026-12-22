---
name: how
description: Explain how a subsystem works, or where code belongs. Use before changing unfamiliar code. For why it is that way, use why.
---
# How

Read only: change nothing. If the scope is ambiguous, state your reading and go on.

Explain for a senior engineer who does not know this area, so they could start working in it: what the parts are, who owns which state, the runtime flow from entry point to effect, the boundaries, and the surprises. Cite `file:line` for the claims that matter and say what you inferred.

For placement questions ("which module owns this", "is this the right layer"), name the existing owner of the related state, follow the dependency direction, and give one recommendation with the reason.

If you have heads, one can do the reading and return the explanation; check its key claims before presenting it.
