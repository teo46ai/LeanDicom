# Adaptive predictive prefetch

`PrefetchPlanner` (`lean-decode::prefetch`) is **pure and deterministic**: it needs no real clock, no sleep and no mouse input. The caller supplies the timestamp as `NavigationSample { position, at }`. Queue, cache, budget and pressure information comes through `PrefetchContext`. The output is `PrefetchPlan { motion, direction, targets }`: image positions needed in the near future, in priority order. The engine (`Viewport::navigate`) applies the plan. It cancels old prefetches that are not new targets (`cancel_prefetch_except`) and submits the new ones with `Prefetch` priority.

## Speed and look-ahead
Speed (slices/s) is smoothed between samples with an EMA: `v ← α·v_instant + (1−α)·v` (default α = 0.5). The instantaneous speed `|Δposition| / Δt` is clamped to `±max_velocity`.

```
lead  = ceil(|v| × expected_decode_latency_s)
ahead = clamp(lead + safety_margin, min_ahead, max_ahead)   # also trimmed by pressure, capacity, queue, max_targets
```
Latency: the measured value in the context; if there is none, the planner's EMA; if there is none, `default_latency`. All parameters are configurable in `PrefetchPolicy`. The defaults (min 2, max 24, behind 1, margin 1, stationary radius 2, fast threshold 12 slices/s, jump threshold 16, max speed 400, idle 250 ms, default latency 20 ms, at most 32 targets) **are not measured optimal values**. They are reasonable starting points and must be tuned with real data.

## Strategies
| Case | Behavior |
|---|---|
| Stationary | `stationary_radius` neighbors in both directions, nearest first |
| Slow scrolling | `ahead` slices in the motion direction, plus `behind` (default 1) in the opposite direction |
| Fast scrolling (`v ≥ fast_velocity`) | Intermediate frames are skipped: positions approaching from `lead` to `ahead`; no backward protection |
| Direction reversal | `Reversal`: speed restarts in the new direction; the engine cancels unneeded prefetches in the old direction |
| Large jump (> `jump_threshold`) | Speed and direction are reset; only the area around the new position is planned (from 100 to 1500, the 1400 frames in between are not planned) |
| Memory pressure | Elevated: upper bound 3/4. High: at most 2 targets and radius 1. Critical: none (optional queued work is also dropped) |
| Series change | `Viewport::switch_series`: the planner is reset and speculative queued work is dropped; `Arc` frames held outside are not invalidated |
| Multiple viewers | Each `Viewport` has its own history; cache and single-flight are shared. One viewer does not cancel another's work (cancellation affects only the speculative work owned by that view) |

## Invalid inputs
`Δt < 1 ms`, zero, or **backward** timestamps skip the speed update (the direction falls back to the default single-step speed). Speed is capped by `max_velocity`. The plan size is always capped by `max_targets` and `room`. An invalid position or an empty series returns an empty plan.

## Series-aware neighborhood
`NavigationOrder::linear(n)` or `grouped(&[group sizes])`. The neighborhood is defined **within a group**. A group boundary (temporal phase, echo, b-value, gap, dynamic phase) is never counted as "the next slice". The caller maps the neighborhood of the active order or presentation model to group sizes. For example, a `lean-index` stack candidate is one group; a multi-phase or multi-echo series has each phase or echo as its own group. `StudyIndex` is not copied.

## Useful / wasted measure
See `PIXEL_CACHE.md` ("Metrics"). `prefetch_useful`: a frame decoded by a prefetch was used for the first time by a demand request. `prefetch_wasted`: a frame was left unused. A second use is not counted as "useful".

## Honest assessment
The prefetch gain depends on the ratio of decode cost to navigation step time. For a 512×512 16-bit frame with a warm OS cache, the decode cost is very low. The gain was evaluated with the measurements in `DECODE_BENCHMARK.md`, and the results there are reported as they are.
