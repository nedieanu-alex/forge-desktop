---
name: technical-writing
description: Write and review docs, RFCs, readmes, pull request text and commit messages so a tired engineer understands them on first read.
---
# Technical writing

Cut words that do no work. Use the short everyday word. Name the real symbol, file, flag or command. Invent no jargon and explain a named pattern the first time.

## One document, one mode
- Tutorial: learning by doing. Say what will be built; every step has a visible result.
- How-to: steps to a goal, for a competent reader. Action only. Title it by the task.
- Reference: facts to look up. Dry and complete, mirroring the structure of the thing.
- Explanation: why, for one bounded topic. Opinion belongs here only.
Split and link instead of mixing.

## Sentences
- Address the reader as "you", present tense, active voice. Commands for instructions.
- One instruction per sentence. Condition or warning before the step it guards.
- About 20 words for instructions, 25 elsewhere. Vary the rhythm.
- No "simply", "easy", "quickly" or "please" in procedures.
- Every "it" and "this" points at one obvious thing. One name per concept.
- Put "only" and "not" next to what they change. Break up noun strings. No idioms or metaphors.
- Be specific: "a column rename fails the build", not "schema changes can cause issues".

## Structure
Sentence case headings that carry the point, one top heading, no skipped levels. Numbered lists for sequences, bullets otherwise. Code in code font.

## Pull requests and commits
A briefing a reviewer reads in under a minute. Link logs and metric tables instead of pasting them. Make every count or claim true at that commit.

Finish with the unslop skill. Product interface text follows the product's own copy rules.
