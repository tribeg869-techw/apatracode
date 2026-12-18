---
name: systematic-debugging
description: Find the root cause before changing code
topic: Debugging
---
1. Reproduce the problem and record the exact error or wrong behavior.
2. Gather evidence: logs, stack traces, diffs, recent changes and relevant inputs.
3. Narrow down the responsible layer; test hypotheses instead of guessing.
4. Fix the cause at the right layer and add a regression test when practical.
5. Re-run the reproduction and report the result.
