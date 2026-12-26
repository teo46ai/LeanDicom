# Memory policy

`policy::compute_limits(MemorySnapshot, ResourcePolicy, reserved) → EffectiveResourceLimits` is **pure and deterministic** (no system calls, clock or side effects). The numbers below are the assumptions of `ResourcePolicy::default()`. They are a testable starting point, **not** a clinical or universal optimum. All of them are configurable.

## Assumptions
- Hard limit = 25% of total RAM, at least 256 MiB, at most 16 GiB (configured ceiling; independent of instantaneous pressure; changed with `set_hard_limit`).
- OS reserve = max(512 MiB, 10% of total).
- Capacity = `add_back + max(0, available − OS reserve)`. `add_back = min(allocated bytes, process working set)`, and **0** when the working set is unknown (05B correction; 05A added reserved bytes and produced excess capacity).
- Soft target = `min(hard × level multiplier, capacity)`, at least 32 MiB. Multipliers: Normal 100, Elevated 75, High 50, Critical 25 (%).
- Level: available < 512 MiB or load ≥ 92 → Critical; < 1 GiB or ≥ 85 → High; < 15% of total or ≥ 75 → Elevated. The C++ thresholds are kept (`PressureThresholds`).
- Foreground share = 25% of soft (at least 16 MiB, at most soft/2). Background share = soft − foreground share.
- Decode working budget = capacity/4, clamped to [64, 512] MiB and at most soft/2 (same idea as the C++ `available/4` clamp).
- **Cache target SUGGESTION** = 25% of soft; level ceiling 256/128/32/16 MiB (C++: ≥85 → 32, ≥92 → 16); at least 4 MiB. It is not mixed with the global limit: the cache manager enforces it.
- Volume admission suggestion = 60% of soft (upper bound for a single volume).
- No provider: hard 512 MiB, soft 256 MiB, Elevated (no invented hardware data).

## Profiles (mock provider; `tests/profiles.rs`)
| Profile | Level | Hard | Soft | Foreground share | Background share | Decode | Cache suggestion | Volume ≤ |
|---|---|---|---|---|---|---|---|---|
| A 4 GiB / 600 MiB available | High | 1 GiB | 88 MiB | 22 MiB | 66 MiB | 44 MiB | 22 MiB | 52.7 MiB |
| B 8 GiB / 2 GiB | Normal | 2 GiB | 1.2 GiB | 307 MiB | 922 MiB | 307 MiB | 256 MiB | 737 MiB |
| C 16 GiB / 6 GiB | Normal | 4 GiB | 4 GiB | 1 GiB | 3 GiB | 512 MiB | 256 MiB | 2.3 GiB |
| D 32 GiB / 20 GiB | Normal | 8 GiB | 8 GiB | 2 GiB | 6 GiB | 512 MiB | 256 MiB | 4.7 GiB |
| E 64 GiB / 48 GiB | Normal | 16 GiB | 16 GiB | 4 GiB | 12 GiB | 512 MiB | 256 MiB | 9.5 GiB |
| F 32 GiB / 300 MiB | Critical | 8 GiB | 32 MiB | 16 MiB | 16 MiB | 16 MiB | 8 MiB | 19 MiB |
| G 16 GiB, load 95% | Critical | 4 GiB | 1 GiB | 256 MiB | 768 MiB | 512 MiB | 16 MiB | 614 MiB |
| H no provider | Elevated | 512 MiB | 256 MiB | 64 MiB | 192 MiB | 64 MiB | 64 MiB | 154 MiB |

Reading: in A, a 2000 MiB volume (1024×1024×1000×2) is not accepted (hard 1 GiB). In C, the soft target is also 4 GiB, so a single volume up to 2.3 GiB is suggested. In G, the hard limit stays fixed but the soft target drops to a quarter. This table only shows the policy's behavior. It was not measured on real machines.

## Hysteresis and recovery (`PressureController`)
- **Worsening is applied immediately** (when the level rises or the soft target drops).
- **Recovery is gradual.** No growth happens until `recovery_samples` (3) consecutive healthy samples **and** `recovery_cooldown` (5 s) have passed. At each step the level drops one step, and the soft target rises by 25% of the raw target (`recovery_step_percent`). A bad sample resets the counter.
- The clock is supplied from outside (`update_pressure(now)`). Tests do not wait for real time.
- An invalid sample (available > total, total 0, load > 100) and a provider error → conservative fallback limits (`provider_available = false`).
- If the limit drops below current reservations: active buffers are not broken, counters are not reduced, new low-priority work is refused, and `over_soft_target` is visible as an eviction request.
- The soft target (dynamic, via pressure or `update_soft_target`) and the hard limit (configuration, `set_hard_limit`) change separately.

## Differences from C++
C++ only limited the cache target (4–256 MiB clamp), and it also set the `pixelWork` limit to `available/4` (64–512 MiB). In Rust, the policy for all classes is in one place, scalable and configurable. The cache suggestion is separate from the global limit. An oversized job "runs isolated" in C++ (the limit is exceeded). In Rust, the hard limit is not exceeded.

## Memory concepts (05B review)
| Concept | Meaning | Effect on capacity |
|---|---|---|
| reserved | Permit taken from the manager; may not be RAM yet | None (never added back) |
| allocated | Payload really allocated by `TrackedBuffer` | Only the part limited by the working set |
| committed / private bytes | OS commitment; reported, not counted | None |
| resident (working set) | Physically resident; reported by the provider | Upper bound of the add-back |
| available physical | OS measurement; our own resident memory is already subtracted | Basis |
| reclaimable | Reported by the cache; no external owner | Does not increase capacity; determines the `unreclaimable_over_soft` report |

Scenarios are in `lean-resources/tests/accounting.rs`: A (1 GiB reserved / 100 MiB allocated → only 100 MiB), B (1 GiB allocated / 200 MiB resident → 200 MiB), C (500 MiB cache held by the viewer → not reclaimable), D (fully reclaimable), E (two scans and decode sharing one manager, no double counting). When the working set is unknown, nothing is added. Our own memory may then be subtracted twice (conservative). Missing measurements are not invented.
