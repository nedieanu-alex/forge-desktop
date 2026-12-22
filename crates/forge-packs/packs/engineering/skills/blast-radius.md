---
name: blast-radius
description: Find what a change could break elsewhere before it ships, and prove the one fact that makes it safe by running real code. Use for a diff you do not trust.
---
# Blast radius

Listing callers is not the job; a search does that. The job is the breakage a search will not show. A write-up that sounds right is worthless until the facts under it are proven.

## How sure are you
For each fact the safety depends on, get as far down this list as is cheap and say where you stopped.
1. You said so. Worth nothing alone.
2. You pointed at the line (`file:line`, or the library's own source).
3. You walked the failure step by step and showed it cannot happen.
4. You ran a script or test that calls the real code and fails loudly if you are wrong.
5. You reproduced it in the running app.

## Steps
1. Read the change: symbols added, changed, deleted, and what now behaves differently, including what the diff does not spell out.
2. Find the one fact it is safe because of (for example "this call only drops already dead cache entries"). Spend your time there, not on a long list of maybes.
3. Look where search stops: the source and pinned version of libraries you call, timing (teardown, async order), serialized formats, database columns, another language reading the same bytes, feature flags, code several hops downstream.
4. Give each risk a likelihood and a cost. Keep confirmed risks apart from checked and cleared ones. A search that finds nothing is still an answer. Never invent a caller or an API.
5. Run the script or test that proves the fact and show what happened.
6. For a wide change, use the arena or interrogate skill.

## Hand back
- What changed, including the non-obvious part.
- The one safety fact, the level you reached, the proof. If unproven, write "unproven".
- Risks: how it breaks, `file:line`, likelihood, cost, how to check.
- Cleared: what you checked and why it is fine.
- Before you merge: the cheapest test that would catch the real bug.
Remove anything private before the text goes anywhere public.
