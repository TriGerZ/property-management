# Receipt issuance performance measurement (#64)

**Decision:** retain synchronous PDF rendering. No runtime change or speculative pool change. Measured full/partial PDF construction is a small fraction of transaction occupancy, and normal one-request readiness remains comparable to archived controls. At concurrent bursts the five-connection pool does delay readiness, particularly when issuing fresh receipts; the dominant measured readiness phase is checkout, not the probe query nor the PDF renderer. Keep the existing transaction/row-lock/archive semantics. Re-evaluate only if intended real workload shows user-visible delays or readiness budget violations.

## Environment and fixture

- Exact measured code: [`9530398d9a676af334868fecedb8a1434226590d`](https://github.com/TriGerZ/property-management/commit/9530398d9a676af334868fecedb8a1434226590d) (clean release build). The following documentation-only reconciliation at `9ade69e349f9072dfcc547d517d51c00d3b1ed0b` changes only `docs/architecture.md`, `docs/development.md` and `docs/rust-roadmap.md`; measured runtime unchanged. Built with `cargo +1.101.0 build --locked --release --bin property-management -j 4`, Rust 1.101.0 (4fe83d837, 2026-12-22). Unmodified binary SHA256 `ae6e018ecfe430503c17e79f6a27f6139f9814aa2d1316ac22b4ab1ccabef250`.
- Native Debian 13.7 x86-64, Linux 6.18.64, AMD EPYC 9V74, 9 logical CPUs available (0–8), 9,967 MiB RAM, no swap. cgroup CPU/memory quota files unavailable. Shared cloud scheduling variability not controlled; load average 3.79 at primary start, 2.17 at phase start (preceding build). No competing benchmark/build was deliberately started during measurement. Other host activity was not controlled. Same host, native loopback HTTP and PostgreSQL; not production Docker/image SLA.
- PostgreSQL 18.7 (official PGDG Debian package 18.7-1.pgdg13+5), 128 MB shared_buffers, fsync and synchronous_commit on, max_connections=100, Europe/Paris timezone. App pool max=5; default Tokio multithread executor.
- Eight fictitious properties/leases × 60 completed historical months = 480 dues and 480 credits; 240 exact €1,000 / 240 partial €600. €384,000 total, no payment changes. Seed through canonical pending periods and identity snapshots. Prepared 40 full +40 partial PDFs through real app POST/GET; each archive SHA-256 checked. Reset cloned disposable fixture DB/app before each case, verify guard token and dedicated PostgreSQL cluster system identifier. Five additional fresh warmups of each type per case (excluded); measured IDs disjoint from warmups. Distinct workload IDs per wave (not contention on same due). Each wave contains C=1,5,10 workload requests plus concurrently released readiness and liveness, minimum 50ms cadence; 100 requests per cell (100/20/10 waves), 3 randomized repeats. Idle 100 probe-only waves ×3. Persistent HTTP connections; latency includes response body fully received; GET consumes PDF, POST does not follow redirect. Wave model is burst workload, not maximum sustained throughput.
- ALL 57 uninstrumented cells passed: 5,400 measured workload requests, 2,640 readiness +2,640 liveness observations; 1,800 fresh measured documents. All expected HTTP statuses/redirects, all fresh PDFs GET successfully, first/last fresh retry bytes equal, every prepared archive SHA-256 preserved, all measured archived GET bytes verified. Due/payment snapshot MD5, amount totals, receipt counts and matching aggregate pending and tracking counts per cell. Zero failed requests. Private fixture guards and no access to production data.

## Primary unmodified release results

Latency in milliseconds: median / nearest-rank p95 / p99, pooled over 3 trials (not average percentiles). p99 of 60- or 30-sample probe sets is descriptive near maximum, not a population tail estimate. Different requests may share a wave. Sample size, not iteration count alone, determines the tail precision.

| Kind | Mode | C | Workload | Readiness | Liveness |
|---|---|---:|---|---|---|
| full | fresh | 1 | 41.56 / 90.76 / 392.96 (n=300) | 3.14 / 10.87 / 17.89 (n=300) | 1.90 / 7.06 / 13.47 (n=300) |
| full | fresh | 5 | 94.97 / 196.57 / 232.05 (n=300) | 6.92 / 90.10 / 150.48 (n=60) | 3.95 / 16.45 / 22.05 (n=60) |
| full | fresh | 10 | 211.63 / 367.61 / 485.37 (n=300) | 126.11 / 344.72 / 482.19 (n=30) | 4.96 / 18.08 / 19.11 (n=30) |
| full | get | 1 | 4.50 / 16.29 / 35.53 (n=300) | 3.82 / 15.18 / 24.56 (n=300) | 2.17 / 9.40 / 22.29 (n=300) |
| full | get | 5 | 8.06 / 22.39 / 100.29 (n=300) | 6.76 / 21.77 / 150.42 (n=60) | 3.41 / 11.43 / 43.47 (n=60) |
| full | get | 10 | 11.87 / 35.69 / 65.96 (n=300) | 10.20 / 37.27 / 61.56 (n=30) | 5.98 / 15.07 / 18.12 (n=30) |
| full | idle | 0 | — | 2.16 / 10.06 / 24.99 (n=300) | 1.30 / 7.35 / 15.10 (n=300) |
| full | retry | 1 | 8.59 / 31.78 / 212.22 (n=300) | 4.68 / 16.82 / 71.61 (n=300) | 2.62 / 12.15 / 30.04 (n=300) |
| full | retry | 5 | 11.69 / 51.29 / 97.88 (n=300) | 5.78 / 25.20 / 63.18 (n=60) | 3.48 / 25.79 / 39.53 (n=60) |
| full | retry | 10 | 16.94 / 49.86 / 62.06 (n=300) | 12.59 / 46.64 / 48.82 (n=30) | 7.28 / 23.13 / 24.03 (n=30) |
| partial | fresh | 1 | 46.20 / 108.21 / 175.47 (n=300) | 2.66 / 12.48 / 23.76 (n=300) | 1.73 / 7.29 / 17.65 (n=300) |
| partial | fresh | 5 | 175.17 / 429.16 / 546.95 (n=300) | 9.38 / 198.82 / 427.11 (n=60) | 3.41 / 12.62 / 59.15 (n=60) |
| partial | fresh | 10 | 183.07 / 431.64 / 601.61 (n=300) | 80.28 / 335.21 / 598.55 (n=30) | 6.49 / 21.74 / 23.14 (n=30) |
| partial | get | 1 | 5.19 / 21.12 / 53.15 (n=300) | 4.04 / 19.52 / 44.70 (n=300) | 2.47 / 10.71 / 39.00 (n=300) |
| partial | get | 5 | 10.72 / 33.42 / 195.62 (n=300) | 10.13 / 35.85 / 199.83 (n=60) | 6.04 / 19.30 / 70.69 (n=60) |
| partial | get | 10 | 15.02 / 49.61 / 62.05 (n=300) | 12.86 / 73.03 / 76.27 (n=30) | 7.70 / 28.69 / 58.94 (n=30) |
| partial | retry | 1 | 10.11 / 28.75 / 62.41 (n=300) | 3.33 / 10.60 / 16.98 (n=300) | 2.12 / 8.69 / 13.97 (n=300) |
| partial | retry | 5 | 29.35 / 91.34 / 137.33 (n=300) | 9.10 / 50.67 / 63.94 (n=60) | 4.40 / 18.64 / 25.32 (n=60) |
| partial | retry | 10 | 40.35 / 185.99 / 265.12 (n=300) | 16.97 / 173.59 / 216.14 (n=30) | 5.42 / 131.63 / 132.97 (n=30) |

Fresh readiness C1 p95 is 10.87/12.48 ms full/partial compared with idle 10.06 ms and archived GET 15.18/19.52 ms. C5 fresh readiness p95 90.10/198.82 ms versus archival GET 21.77/35.85 ms and retry 25.20/50.67 ms; individual fresh C5 p95s full 90.10, 129.38, 49.08 and partial 255.36, 198.82, 115.96 ms. C10 fresh readiness p95 344.72/335.21 ms, at/above the 5-slot pool. Fresh C1/C5/C10 live p95 7.06/7.29, 16.45/12.62, 18.08/21.74 ms full/partial; no comparable fresh-dependent liveness spike. Rare cloud outliers appear in archived controls as well (individual full retry C1 max 946.60 ms), limiting causal attribution of isolated measurements.

## Temporary phase build

Same release toolchain/fixture, separate disposable clone, timing around existing operations and one TSV emitted after commit. No production code change; readiness instrumentation explicitly checks out one connection and runs same `SELECT current_setting('TimeZone') = 'Europe/Paris'` on it then releases. Measured checkout includes SQLx acquire/validation/connection establishment where needed, scheduling; issue acquire+BEGIN includes BEGIN, not pure pool wait. Lock step includes SQL service and actual lock waiting, not pure lock wait. Render duration is wall time around synchronous PDF generation, not CPU cycles. Remaining active transaction covers required queries/eligibility and other processing. **All 36 phase cells pass**, 3 repeats each full/partial fresh/retry ×C1/5/10, 3,600 issuance observations, 1,560 readiness and 1,560 liveness. Matched exact IDs and multiplicity, warm/validation excluded. No instrumentation in the repository candidate or running application; the temporary benchmark clone was retained privately.

| Kind/mode | C | Render med / p95 | Tx active med / p95 | Issue acquire+BEGIN med / p95 | Composite lock med / p95 | Archive med / p95 | Commit med / p95 | Remaining txn med / p95 |
|---|---:|---|---|---|---|---|---|---|
| full fresh | 1 | 0.50 / 2.69 | 37.94 / 80.87 | 1.26 / 5.12 | 1.42 / 5.64 | 3.59 / 12.74 | 1.94 / 6.71 | 28.25 / 62.31 |
| full fresh | 5 | 0.81 / 4.98 | 96.35 / 204.71 | 1.92 / 12.86 | 2.47 / 16.73 | 6.72 / 27.53 | 3.72 / 17.40 | 77.08 / 156.23 |
| full fresh | 10 | 0.98 / 4.08 | 106.36 / 264.82 | 44.95 / 265.07 | 3.15 / 23.30 | 9.65 / 42.01 | 6.01 / 27.26 | 78.59 / 214.21 |
| full retry | 1 | 0.00 / 0.00 | 3.24 / 9.97 | 1.06 / 4.58 | 1.11 / 4.43 | 0.00 / 0.00 | 1.70 / 6.15 | 0.00 / 0.00 |
| full retry | 5 | 0.00 / 0.00 | 6.51 / 19.77 | 2.09 / 10.08 | 2.22 / 10.49 | 0.00 / 0.00 | 4.19 / 12.96 | 0.00 / 0.00 |
| full retry | 10 | 0.00 / 0.00 | 7.66 / 28.76 | 6.29 / 28.26 | 2.29 / 14.48 | 0.00 / 0.00 | 4.98 / 18.81 | 0.00 / 0.00 |
| partial fresh | 1 | 0.65 / 3.33 | 49.27 / 113.29 | 1.31 / 5.91 | 0.94 / 4.68 | 4.12 / 12.82 | 2.32 / 7.32 | 38.17 / 82.90 |
| partial fresh | 5 | 1.06 / 5.48 | 113.71 / 225.76 | 2.42 / 16.06 | 2.49 / 13.39 | 5.99 / 30.78 | 3.89 / 18.16 | 89.28 / 176.09 |
| partial fresh | 10 | 1.10 / 5.02 | 116.80 / 238.55 | 46.22 / 242.30 | 2.98 / 17.13 | 7.92 / 27.74 | 4.62 / 27.18 | 91.52 / 194.52 |
| partial retry | 1 | 0.00 / 0.00 | 7.02 / 23.12 | 1.26 / 4.98 | 0.86 / 4.35 | 0.00 / 0.00 | 2.17 / 8.10 | 2.10 / 10.19 |
| partial retry | 5 | 0.00 / 0.00 | 18.67 / 62.18 | 2.88 / 13.36 | 2.76 / 14.48 | 0.00 / 0.00 | 6.00 / 26.54 | 5.45 / 28.00 |
| partial retry | 10 | 0.00 / 0.00 | 16.64 / 43.29 | 8.16 / 47.96 | 2.59 / 9.65 | 0.00 / 0.00 | 5.11 / 16.16 | 4.80 / 18.46 |

| Kind/mode | C | Ready checkout med / p95 | Ready query med / p95 | Observed zero idle slots / n | Phase HTTP med / p95 (workload) | Phase HTTP med / p95 (ready) |
|---|---:|---|---|---|---|---|
| full fresh | 1 | 0.64 / 3.34 | 0.63 / 3.54 | 0 / 300 | 41.56 / 87.66 | 3.08 / 13.61 |
| full fresh | 5 | 0.87 / 96.00 | 0.86 / 3.45 | 11 / 60 | 103.85 / 219.62 | 6.06 / 106.43 |
| full fresh | 10 | 87.49 / 405.63 | 1.08 / 10.21 | 17 / 30 | 189.27 / 430.11 | 92.24 / 414.19 |
| full retry | 1 | 0.55 / 2.83 | 0.52 / 2.82 | 0 / 300 | 5.72 / 17.46 | 2.62 / 8.97 |
| full retry | 5 | 1.17 / 10.30 | 0.75 / 5.85 | 14 / 60 | 11.55 / 43.14 | 7.10 / 23.15 |
| full retry | 10 | 6.40 / 46.72 | 1.65 / 4.98 | 19 / 30 | 19.55 / 78.53 | 13.51 / 94.84 |
| partial fresh | 1 | 0.65 / 3.79 | 0.61 / 3.85 | 0 / 300 | 54.36 / 118.83 | 3.47 / 13.19 |
| partial fresh | 5 | 1.55 / 100.76 | 0.83 / 7.69 | 12 / 60 | 121.49 / 248.90 | 7.11 / 116.40 |
| partial fresh | 10 | 91.00 / 252.79 | 0.50 / 21.94 | 20 / 30 | 188.47 / 394.67 | 99.48 / 276.40 |
| partial retry | 1 | 0.63 / 3.48 | 0.57 / 3.33 | 0 / 300 | 10.00 / 31.94 | 3.26 / 12.98 |
| partial retry | 5 | 1.36 / 23.24 | 1.34 / 6.95 | 8 / 60 | 26.58 / 92.19 | 6.07 / 36.38 |
| partial retry | 10 | 17.28 / 63.42 | 0.64 / 5.43 | 23 / 30 | 31.83 / 86.37 | 21.70 / 66.93 |

Phase HTTP repeats qualitative pattern. Exact distributions differ due independent runs and instrument observer effect; primary product latency remains uninstrumented. Full fresh C1 PDF median 0.50ms vs 37.94ms active transaction; partial 0.65ms vs 49.27ms. At C5/C10 render median 0.81–1.10ms vs 96–117ms transaction. Even p95 render ≤5.49ms versus transaction p95 up to265ms. Ratios of separate medians (not median per-request ratios) roughly 1% at C5/C10; no reason to introduce asynchronous worker/semaphore and longer-held transaction lock. At C5 readiness checkout p95 96.00/100.76ms vs query3.45/7.69ms; C10 checkout 405.63/252.79 vs query10.21/21.94ms. No zero-idle observation C1; zero-idle 11/60 and 12/60 C5, 17/30 and 20/30 C10 fresh at ready entry. Larger checkout includes scheduling, yet observed pool occupancy and long transaction active time explain delayed readiness much better than render. Some fresh partial remaining-transaction work is comparatively slow, but no SQL subquery profiling or target-machine benchmark here; do not infer a specific database query bug.

## Actual lock wait control

Separate from normal latency distributions. PostgreSQL `log_lock_waits=on`, `deadlock_timeout=10ms` in phase-only cluster. There were **no nominal workload lock waits logged at or beyond this threshold**; no claim that every lock wait was zero. In independent full/partial controls, held an unissued synthetic due row in another actual transaction, waited until two HTTP issue requests in pg_stat_activity had wait_event_type=Lock and SELECT FOR UPDATE, held an additional ~100ms, checked probes, released.
- Full: observed extra hold 170.79ms (includes probes, scheduling); app POSTs 262.72 and 263.63ms. PG logged 198.62ms transaction wait and 197.36ms tuple wait, second waiter additionally 52.69ms transaction wait. Ready 62.14ms, live0.68ms; one archive, repeat SHA unchanged.
- Partial: observed extra hold 107.59ms; POSTs 177.68 and 166.05ms. PG logged 123.54ms transaction wait and 124.06ms tuple wait, second waiter additionally 35.59ms transaction wait. Ready7.06ms, live0.33ms; one archive, repeat SHA unchanged.
Both cases had two successful 303s, exactly one document and matching aggregate pending and tracking counts, unchanged due/payment invariants. The measured composite lock step full 206/255ms, partial126/163ms includes SQL work; PG actual lock durations above are separate, not summed across different holders/waiters. Held-lock experiment is not nominal workload.

## Reproduction protocol


The benchmark used temporary standard-library Python HTTP and shell helpers; the method below specifies the workload, synthetic fixture, guards and timing boundaries without adding a permanent benchmark framework or instrumentation to the application. This is a measurement protocol, not a CI latency gate. Use only a **new disposable native cluster**, never a real portfolio or an existing PostgreSQL server.

### Build and isolate

```sh
git clone https://github.com/TriGerZ/property-management.git
cd property-management
git checkout --detach 9530398d9a676af334868fecedb8a1434226590d
rustup toolchain install 1.101.0 --profile minimal
cargo +1.101.0 build --locked --release --bin property-management -j 4
rustc +1.101.0 --version
postgres --version
```

With native PostgreSQL 18.7 available on PATH, select unused loopback DB and app ports. Initialize a new empty directory (`initdb -D "$BENCH_PGDATA" -U bench64_admin --auth-local=trust --auth-host=trust --no-locale --encoding=UTF8`) and start only inside an isolated test environment (`postgres -D "$BENCH_PGDATA" -h 127.0.0.1 -k '' -p "$BENCH_PGPORT"`). This trusting authentication is appropriate only for the isolated loopback test process, not a normal server. Record its system identifier using `SELECT system_identifier FROM pg_control_system()` as the bootstrap admin. Create a non-superuser role `property_manager LOGIN NOSUPERUSER NOCREATEROLE NOCREATEDB` and database `property_management_test` owned by this role. Start the release binary with:

```sh
export DATABASE_URL="postgresql://property_manager@127.0.0.1:$BENCH_PGPORT/property_management_test"
export BIND_ADDR="127.0.0.1:$BENCH_APPPORT"
export INTEGRATION_TEST_TOKEN="$(python3 -c 'import secrets; print(secrets.token_hex(32))')"
target/release/property-management
```

Use a separate shell in the same isolated environment. Verify `GET http://$BIND_ADDR/integration-check` with header `X-Integration-Test-Token: $INTEGRATION_TEST_TOKEN` returns exactly `property-management:disposable-empty`. The app runs migrations automatically. Confirm DB/user/cluster identity and absence of portfolio data independently before any writes. After seeding require the same guard returns `property-management:disposable-ready`. Keep token and connection values out of logs.

### Fixture and timing algorithm

1. Seed eight fictional personal properties, labels `BENCH64-01` to `BENCH64-08`, each with one 60-month lease starting first day of the month 60 months before the test date and ending last day of the preceding month. Set rent 90,000 cents, provisions of 10,000 cents, due day 5, kind `empty`, deposit 90,000 cents, advance and original deposit basis advance 1 month, financial tracking enabled from lease start. Use comparable-length owner/tenant/postal identities, `example.invalid` email addresses and fictional city. Set bank references `BENCH64-F-NN` for odd-numbered properties and `BENCH64-P-NN` for even.
2. Insert dues using `pending_periods` (`lease_id, period_start, period_end, greatest(due_on,period_start), rent_cents, charges_cents, scheduled_charge_type`) for these leases with `NOT partial`, in lease/period order; the canonical snapshot trigger populates parties. Set `identity_confirmed=true` on these fictional dues. Insert one payment per due ordered by due ID, uniquely referenced `BENCH64-CREDIT-ID`, receipt date on due date, 100,000 cents for full, 60,000 for partial. Assert 240 settled/240 partial-eligible, 480 unchanged dues/payments, total 38,400,000 cents and zero payment changes.
3. Manifest records `kind,due_id,payment_id,version,ordinal`; rank by due ID within each kind and compute observed version using the exact `due_version_sql!` in [ledger/postgres.rs](../src/ledger/postgres.rs). For POST use `/receipts/{due_id}?version={URL_ENCODED_VERSION}` or `/payment-receipts/{payment_id}?version={URL_ENCODED_VERSION}`, with same-origin `Origin` header and empty body. Expect HTTP 303 with `/rent/{due_id}#receipt-action` or `/rent/{due_id}#payment-{payment_id}`. GET the respective unparameterized route, require 200, PDF content type and PDF header. Download actual bytes and calculate SHA-256. Do not retry an uncertain POST.
4. Issue endpoints for ordinals 1–40 per kind, GET and hash each archive. Stop app and disconnect clients. In the **verified unique disposable cluster only**, create a template DB from this fixture; before every case stop previous app and verify unchanged cluster identifier, then replace only `property_management_test` from that template. Start fresh app and check guard and initial invariants. Reset per case, not per wave. The physical template preserves version token inputs including row `xmin`.
5. At case start, use 10 readiness calls with five worker threads to warm the pool. For each kind retry ordinal 40 and verify its archive hash, then issue last five ordinals 236–240. These requests are excluded from measured results.
6. For each kind/mode/concurrency, use a standard-library `ThreadPoolExecutor(max_workers=C+2)`, one persistent loopback HTTP connection per worker and a barrier with C workload workers plus two probe workers. Fresh: ordinals 41–140 exactly once. GET/retry: cycle through ordinals 1–39, distinct within each wave. Start a monotonic wall timer immediately before request send, stop after full response body. Hash after timer. One `/readyz` and one `/livez` probe per wave, clock-until-body consumed. With C1/C5/C10 use 100/20/10 waves, minimum 50 ms between wave starts. For idle use only the two probes and 100 waves. Shuffle case order per trial with Python `random.Random(6400+trial).shuffle(cases)`; 3 trials. Keep raw times and status, case, trial, wave and probe/workload overlap metadata. Use median and nearest-rank percentile `sorted_times[ceil(q*n)-1]` on actual pooled same-cell observations.
7. For fresh cases GET every measured PDF, then check first and last fresh PDF byte equality after POST retry. Re-download/hashes all prepared archives for every case; check hashes measured archived GETs too. SQL before/after checks: properties/leases 8, dues/payments 480, total amount 38,400,000 cents, zero payment_changes; snapshot hash each ordered table using `md5(string_agg(to_jsonb(row)::text, ',' ORDER BY row.id))`. Baseline 40 full/40 partial archives and matching aggregate pending and tracking counts, no delivered dates or email consent. Every case adds exactly five warmup archives of each kind; fresh adds 100 of measured kind, GET/retry adds none. Require matching aggregate pending and tracking counts against expected archive counts for full and partial documents; this is not a per-row immutable tracking-content check. Any unexpected value/status/timeout fails the case.

### Diagnostic phase only

In a **separate disposable clone**, add monotonic timestamps around `pool.begin()`, initial partial payment allocation, `lock_due()`, `d.pdf()`, archival and `tx.commit()` in [ledger/issuance.rs](../src/ledger/issuance.rs). Emit timing once after commit (after row lock release), with synthetic route ID, due ID and new/retry marker; do not log PDFs, identities, SQL parameters or credentials. Active transaction = after BEGIN to after commit; other transaction = active minus measured parts. For readiness, instrument explicit pool checkout and the existing SQL query (unchanged SQL) with separate timers and idle/size counters. Run the same release profile and fixture/guard/verification for the 36 fresh/retry cells; match synthetic IDs and exact measured occurrence counts to exclude warmup and validation. Compare instrumented end-to-end to unmodified results but retain unmodified primary as product latency.

Enable `log_lock_waits=on` and `deadlock_timeout=10ms` only in isolated diagnostic PostgreSQL. As separate control for each kind, use one unissued due (ordinal 221 in this experiment), acquire row lock with independent `BEGIN; SELECT id FROM rent_dues WHERE id = ... FOR UPDATE;`, launch two actual issue HTTP calls, require two sessions observed in `pg_stat_activity` where application user/database match, `wait_event_type='Lock'`, and query is the due's `FOR UPDATE`. After both queued, wait another 100ms, probe readiness/liveness, then commit holder. Verify both issue redirects, exactly one additional archive and matching aggregate pending and tracking counts, unchanged retry bytes and due/payment snapshot hashes. Read actual wait/acquired duration from PostgreSQL logs, separately from application composite lock time. Never include these artificial waits in nominal aggregate.

Cleanly shut down the app and dedicated PostgreSQL process; only clean up the isolated fixture. Do not copy diagnostic changes into production code. No future performance threshold is claimed by this experiment. If actual local use requires concurrent issuance, measure its target hardware and readiness latency budget before changing concurrency, preserving [backend P0 scenarios](rust-roadmap.md#p0--make-receipt-issuance-safer-to-change).
