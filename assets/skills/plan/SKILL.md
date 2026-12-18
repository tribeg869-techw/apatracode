---
name: plan
description: Plan a non-trivial change before editing
topic: Planning
---
Use this skill when the task needs more than a small obvious edit.

1. Explore the repository first: read the relevant files and tests, and check git status.
2. State assumptions and open questions explicitly.
3. Write a short plan: goal, touched files, steps, verification for each step, and risks.
4. Prefer the smallest change that solves the task. Do not refactor unrelated code.
5. Before finishing, run the checks you planned and report what ran, what passed, and what failed.
6. In Spark mode, stay read-only and hand the plan to the user.
