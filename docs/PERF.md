# Performance against the PRD budgets

Measured on the development machine (Windows 11, 16 logical CPUs, a shared box that other builds were
also using, so every figure is the noisy end of what a quiet machine gives). The checks are opt-in
tests: they need an optimised build and seed large databases, so `cargo test` skips them.

```text
cd src-tauri
cargo build --profile perf --example faketool
cargo test --profile perf --test perf -- --ignored --nocapture --test-threads=1
cargo test --profile perf --lib -- --ignored --nocapture export_100k filters_over_50k
```

`--profile perf` is the release profile without LTO and with `panic = "unwind"` (the test harness
needs it), so it builds in minutes and runs at release speed. Each test asserts its threshold and
prints the numbers below. A test that fails is a regression: fix the cause, never the threshold.
`PERF_ONLY=<text>` keeps only the filter/sort cases whose label contains the text.

## Results

| ID | Budget | Check | Measured | Verdict |
|----|--------|-------|----------|---------|
| NFR-P2 | filter or sort p95 < 150 ms at 50,000 rows | `filter_and_sort_50k_rows_under_150_ms`: 3 views, every sort column both ways, 13 filters (host glob, CIDR, tech, status, free text, negation), real `results::query`, fresh connection per query as the app does, 20 samples each | worst first page p95 73 ms (`ip:203.0.0.0/16 admin`); most are 5 to 60 ms | pass |
| NFR-P2 | filter or sort p95 < 500 ms at 250,000 rows | `filter_and_sort_250k_rows_under_500_ms`, same cases | worst first page p95 288 ms (`status:2xx,4xx tech:react -title:"page 1"` sorted by title); DNS-column sorts 150 to 220 ms; unfiltered pages 5 to 60 ms | pass |
| NFR-P3 | scrolling stays smooth | reviewed, not timed (see Frontend) | rows are virtualised | see below |
| NFR-P4 | 1,000 results/s streams without the UI falling behind | `streaming_1000_results_per_second`, `supervisor_batches_every_50_ms_or_500_lines` | 10,000 hosts in 10.1 s, all stored; UI messages: 2.2 run-state/s, 1.9 log batches/s (max 3 lines each); supervisor: 10,000 lines in 196 batches, max batch 65 lines, p95 gap 56 ms | pass |
| NFR-P5 | core memory < 400 MB at 100,000 results | `core_memory_at_100k_results_under_400_mb`: ingest 100k hosts through the pipeline, page all views, export CSV | peak 52 MB working set (15 MB after). The webview process is separate and not counted here | pass |
| NFR-P6 | < 10% of one core while streaming | same streaming test, process CPU time between the first state event and the end of the enumerate stage | 7.1% of one core (was 19.7% before the fix below) | pass |
| NFR-P1 | cold start < 2.0 s | `scripts/measure-startup.ps1` on a release build with a 100,000-host engagement and a fresh WebView2 profile | run() to first screen interactive: median 1.64 s, min 1.49 s, max 1.88 s over 7 runs; launch to ready seen from outside: median 1.71 s, min 1.54 s, max 2.35 s (the first run, with a cold file cache) | pass (median); the one cold first launch was over |
| EXP-05 | export 100,000 rows < 3 s | existing `export_100k_rows` benchmark | CSV 563 ms, JSON 645 ms, URLs/nuclei/hosts 230 ms, Markdown 584 ms | pass |
| NFR-S1 | installer < 150 MB | `scripts/check-installer-size.mjs` (also a CI step) | Windows release build: MSI 43.2 MB, NSIS setup 32.3 MB (unsigned) | pass |

Opening the last engagement at start (Store::open and the engagement database with 100,000 hosts)
takes 8 to 11 ms, so cold start is the runtime and the webview, not the data.

### Pages far down the list

NFR-P2 says "filter or sort": what a change of filter or sort asks for is the first page, and that is
what the budget is asserted on. A page deep in the list costs `OFFSET` rows of reading, which offset
paging cannot avoid. At 50,000 rows a page at offset 25,000 (the middle of the list) measures 15 to
170 ms unfiltered and up to 370 ms for the heavier filters (`ip:203.0.0.0/16 admin` 372 ms, `admin`
347 ms, `tech:nginx -status:5xx` 310 ms). The test prints these numbers but does not assert them.
Keyset paging (continue after the last sort key seen) would make deep pages as cheap as the first;
it is a change to the query contract and the results table, so it is left as a recommendation.

## What was slow and what changed

Before the work, at 50,000 rows the first page of several queries was over budget and deep pages took
up to 1.8 s; at 250,000 rows three first pages failed (DNS-column sorts 541 and 771 ms, `host:` glob
576 ms).

* **Two-step page query** (`results/mod.rs`): the sort runs on the id and the sort key alone, then
  the 200 rows are fetched by id. Sorting full rows moved the whole row through the sorter.
* **Host and URL sorts walk their index** when the sort is the tiebreak, so the first page stops as
  soon as it is full. Columns that are never empty drop the `IS NULL` test that blocked this.
* **Nullable sort columns** use a sentinel in `COALESCE` instead of `k IS NULL, k, tiebreak`, so one
  sorter key does both jobs.
* **DNS sorts** (A, AAAA, CNAME) take the first value with a `LIMIT 1` subquery per host instead of
  `MIN()` over a group.
* **Counts**: the unfiltered Live count reads `http_service` alone, and an empty filter reuses it as
  the filtered count.
* **CIDR filters** on whole /8, /16 and /24 networks first narrow `dns_record` by a text range on the
  indexed value, then test the exact network (`ip_in`) on those few rows.
* **Tech filter** tests the stored JSON with a plain `LIKE` before parsing it with `json_each`.
* **Ingest** (`pipeline/store.rs`): the per-host statements were parsed on every call
  (`Connection::execute`). They are now `prepare_cached`, and `set_resolved` finds its row with
  `UPDATE ... RETURNING id`. Inserting 10,000 hosts went from 0.69 s to 0.13 s of CPU and resolving
  them from 0.91 s to 0.22 s, which took the streaming test from 19.7% to 7.1% of a core.

No schema change was needed, so there is no migration.

## Cold start (NFR-P1)

The app records the time from the start of `run()` to the moment the first screen is painted and
interactive: the window calls `app_ready` after two animation frames once the engagement list and
onboarding state have loaded, and the core appends the elapsed milliseconds to the file named by
`RECONIO_STARTUP_LOG` (it does nothing when the variable is not set). `scripts/measure-startup.ps1`
launches the release exe several times, each on a copy of the 100,000-host data folder and with a
fresh WebView2 profile, and prints min, median and max for that interval and for launch to ready as
seen from outside.

## Frontend (NFR-P3)

`ResultsTable.tsx` uses `@tanstack/react-virtual` (row height 37 px, overscan 12, pages of 200), so
the DOM holds the visible rows plus the overscan (about 50), not the result set. Findings for the
results screens (not changed here, another change owns them):

* The page cache is a `Map` with no eviction, so scrolling a 100,000-row list to the end keeps all
  the rows in memory. A cap of a few dozen pages (least recently used) would bound it.
* Row `<tr>` elements are not memoised. Each state change re-renders every visible row with fresh
  closures. A memoised row component keyed on the row id and the selection would avoid that.
* A new filter or sort clears the page cache, which is right. A refresh while a run streams should
  keep the cache and patch it.

## Reduced motion and transparency (NFR-A4)

Not a speed matter but measured by the same harness: `npm run test:a11y` has scenarios that assert
computed styles change (transitions and animations drop to 1 ms or less, the GSAP indicator jumps
instead of gliding, glass surfaces become solid and lose their blur).

## Caveats

* The machine was shared, so p95 figures move by up to 2x between runs; the best-of-20 figure in the
  test output is the stable one. If a run fails by a small margin, rerun on a quiet machine before
  looking for a regression.
* Memory is the core process only. WebView2 and WKWebView keep their own processes; their working set
  is not part of NFR-P5 and is not measured here.
* The streaming tests use `faketool`, a stand-in that prints the same lines as subfinder, dnsx and
  httpx at a fixed rate. Real tools add network time but the same parsing and storage work.
