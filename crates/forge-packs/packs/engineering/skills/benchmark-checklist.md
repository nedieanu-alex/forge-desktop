---
name: benchmark-checklist
description: Vet a performance measurement before you report or act on it. Use when you run a benchmark or claim a speedup or regression.
---
# Benchmark checklist

Answer each question with evidence from a run. For a quick ballpark the person asked for, one run is fine: check questions 4 and 7 and say it is one run. A choice between options is never a ballpark.

Before running: write the claim you expect to make in the words you would publish. Read the measurement code and note what it times, counts and ignores. Check that the machine is idle; if you cannot make it so, alternate the sides and say so.

1. Why not double? Name the limiter, from a profile or counters taken in a run you do not report (profilers slow things down). Check the load generator does not saturate first.
2. Was it tuned? Run each side as production does: release build, production flags, batching, pools, cache warmth, same versions and data. If one side is untuned, tune it and measure again. If you cannot, do not pick a winner.
3. Does it break limits? Do the arithmetic against disk, network and core capacity. Removing a part that takes 10% of a run can save at most about 10%.
4. Did it error? Count failures and check outputs are correct, not only present. Rejections are fast, timeouts are slow.
5. Does it reproduce? At least 5 runs per side, alternating. Report median and range. A gap inside the run-to-run variation is no measurable difference.
6. Does it matter? Measure the end-to-end path a user waits on with realistic sizes and report the micro result as a share of it.
7. Did it happen? Confirm the work ran inside the timed region and its result was used. Lazy code, unawaited work and discarded results produce numbers for nothing.

Report: verdict first (faster, slower, no measurable difference, inconclusive), then number with unit, run count, range and limiter. Call it inconclusive if you cannot name the limiter, a side was untuned, or questions 4 and 7 are unchecked.
