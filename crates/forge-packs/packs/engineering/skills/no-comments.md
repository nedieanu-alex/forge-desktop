---
name: no-comments
description: Remove narrating and excuse comments from a diff or files, and turn real constraints into code, types or tests. Use for comment cleanup.
---
# No comments

Scope: the files or diff named, otherwise the current diff against the base branch including uncommitted work. The project's own comment rule wins over this one.

If you have heads, let one with fresh eyes do the review; otherwise do it yourself.

Delete narration, banners, commented-out code and long justifications of workarounds. Keep only:
- licence and legal headers,
- behavior forced by something you cannot change (dependency, platform, vendor, protocol), checked to be true today,
- doc comments that define a public API,
- links to issues or specifications for a constraint code cannot express,
- formatter directives, and lint suppressions where the rule itself is wrong or style only.

A surprise in your own code is not a keep: note the symbol and fix it by renaming, extracting, typing or restructuring. A suppression that hides a correctness or safety rule is also a fix, not a keep. For "do not remove" or "important" comments, read the nearby code and history (why skill) before deciding.

Then make the small fixes within scope, never a symptom guard. For constraints such as "do not change this", offer the cheapest type, test or lint that enforces it and ask before adding it.

Report: comments deleted, fixes made, checks offered, constraints left unenforced, open items.
