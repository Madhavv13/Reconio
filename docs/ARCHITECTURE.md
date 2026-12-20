# Architecture

Reconio is a [Tauri 2](https://tauri.app) desktop app: a React + TypeScript interface in the operating system's webview, and a Rust core that owns storage, scope decisions, secrets and every tool process. The recon tools (subfinder, dnsx, httpx) are pure-Go binaries bundled next to the app as Tauri sidecars.

```mermaid
flowchart TB
  subgraph Webview["Webview (WebView2 / WKWebView / WebKitGTK)"]
    UI["React screens<br/>src/screens"]
    IPC["src/ipc<br/>wrappers + generated types"]
  end
  subgraph Core["Rust core (src-tauri/src)"]
    CMD["commands/<br/>typed IPC"]
    ENG["engagements.rs"]
    SCOPE["scope/<br/>parse · normalize · match · hints · roots"]
    DB["db/<br/>SQLite, migrations"]
    KEYS["keys.rs<br/>OS keychain"]
    TOOLS["tools/<br/>registry + tool check"]
    PIPE["pipeline/<br/>adapters · orchestrator · runs"]
    SUP["supervisor/<br/>spawn, Job Object"]
  end
  BIN["binaries/<br/>subfinder · dnsx · httpx"]
  UI --> IPC --> CMD
  CMD --> ENG --> DB
  CMD --> SCOPE
  CMD --> KEYS
  CMD --> TOOLS --> SUP --> BIN
  CMD --> PIPE
  PIPE --> SCOPE
  PIPE --> DB
  PIPE --> KEYS
  PIPE --> SUP
```

## Boundaries

**The webview names actions; the core builds commands.** The webview never passes raw tool arguments or paths. Each IPC command (`engagement_create`, `scope_apply`, `scope_test`, `keys_set`, `tools_status`, `run_start`, `run_pause`, `third_party_decide` and the rest, in [commands/](../src-tauri/src/commands)) takes typed input, and the core decides what runs. A run's progress reaches the UI as two events: the run's state and batches of log lines. The capability file ([capabilities/default.json](../src-tauri/capabilities/default.json)) doesn't expose Tauri's shell plugin, and the content security policy in [tauri.conf.json](../src-tauri/tauri.conf.json) allows only local resources and IPC.

**Types are generated, not hand-written.** Rust structs and enums derive [ts-rs](https://github.com/Aleph-Alpha/ts-rs) bindings, which `npm run test:rust` regenerates into `src/ipc/bindings`. If a field changes in Rust, the TypeScript build fails until the UI catches up.

## Scope engine (`src-tauri/src/scope`)

Pure code with no I/O. Every scope decision in the product goes through one matcher: the scope test box, the root-domain list, the four pipeline checks, and later the exports. So a host is judged the same way everywhere.

| File | Job |
|---|---|
| `normalize.rs` | One entered value → kind (domain, wildcard, pattern, IP, CIDR) and canonical form. URLs are reduced to their host, and names become lowercase punycode (IDNA 2008, UTS-46). |
| `parse.rs` | Pasted lists and `.txt` / `.csv` imports → a preview of new rules, duplicates and invalid lines. Understands bullets, comments, `!` exclusions and HackerOne's `eligible_for_submission` column. |
| `matcher.rs` | Rules indexed per effect. **Out of scope always wins.** A hostname that matches no name rule is *pending* when in-scope IP or CIDR rules exist, and is decided once its IPs are known. |
| `hints.rs` | Flags rules that don't mean what people usually expect, e.g. an in-scope `*.x` doesn't cover `x` itself, or a URL path was dropped. Each hint offers a one-rule fix. |
| `roots.rs` | Root domains to enumerate, and scope check 1: why a scope can't start a run. |

The regression suite in [tests/scope_regression.rs](../src-tauri/tests/scope_regression.rs) replays real-world scope cases from [fixtures/scope_cases.json](../src-tauri/tests/fixtures/scope_cases.json) and runs proptest property checks. A failure there blocks a release.

## Pipeline (`src-tauri/src/pipeline`)

The run engine: subfinder → dnsx → httpx per engagement, with a scope check at every stage boundary. The webview only starts, stops and watches runs. The core builds every argument and writes every result.

```text
roots ─ check 1 ─ enumerate (subfinder) ─ check 2 ─▶ chunk queue ─ resolve (dnsx)
      ─ check 3 + wildcard + third party ─▶ chunk queue ─ probe (httpx) ─ check 4 ─▶ results
```

| File | Job |
|---|---|
| `adapters/` | One adapter per tool, with a supported version range, an argument builder and a tolerant NDJSON parser. The pipeline never handles raw flags or raw JSON. Unknown fields and lines that don't parse are counted and reported as output drift. Parsers are tested on real recorded output in [tests/fixtures/](../src-tauri/tests/fixtures). |
| `orchestrator.rs` | The stages run at the same time, joined by channels, so resolve starts on the first subdomains before enumeration ends. Every chunk is written to `run_chunk` before it starts and marked when it ends. A failed chunk is retried twice with backoff, then listed as failed while the stage goes on. |
| `manager.rs` | Runs across engagements: one run per engagement, a global limit, and a queue with a visible position. Stop, Pause, Resume, crash recovery, and Retry or Skip of a failed chunk. Quitting Reconio pauses active runs. |
| `resume.rs` | Rebuilds what is left of a run from its database: unfinished chunks, plus hosts that passed a check but never reached their next stage. Pause, a crash and Retry all resume through here. |
| `store.rs` | The run's own connection to the engagement database. Every write deduplicates by natural key (`ON CONFLICT DO UPDATE`), so a retried or resumed chunk never duplicates results. |
| `wildcard.rs` | Resolves random labels under each root. A host whose every address is a wildcard answer is kept with `wildcard = 1`, hidden from the views and never probed. |
| `thirdparty.rs` | Checks each in-scope host's CNAME chain against [providers.json](../src-tauri/src/pipeline/providers.json). A host served by a third party is held before the probe, or probed or skipped by a remembered decision (host beats provider) or by the engagement's policy. Every decision records the OS user and the time. |
| `profile.rs` | The Default, Passive only and Thorough profiles. Each is a versioned JSON document saved with its run. Limits come from Settings → Tools. |
| `provider_config.rs` | Writes subfinder's provider config with API keys from the keychain into a temporary file that only the OS user can read, and deletes it when the chunk ends. Keys never appear in arguments or logs. |
| `log.rs` | The run log: NDJSON in `logs/<run_id>.log`, rotated at 50 MB, and batched to the UI. |
| `details.rs` | Read-only views of a stored run: Run details (tool versions, exact arguments with temporary paths replaced, chunks, profile) and the Dropped by scope list. |

Tests drive the whole pipeline with a stand-in tool ([examples/faketool.rs](../src-tauri/examples/faketool.rs)) in [tests/pipeline.rs](../src-tauri/tests/pipeline.rs). [tests/orphans.rs](../src-tauri/tests/orphans.rs) kills a process mid-run with `TerminateProcess` and checks that no tool outlives it.

## Processes (`src-tauri/src/supervisor`, `src-tauri/src/tools`)

- **Tools are resolved, never searched for.** `tools::resolve_path` finds the sidecar next to the app executable. `PATH` is never consulted, because a different program with the same name (for example Python's `httpx`) must never run.
- **Pinned and verified.** `scripts/fetch-tools.mjs` downloads each release zip named in [tools.lock.json](../tools.lock.json), checks its SHA-256, and writes `binaries/manifest.json`. The tool check (onboarding and Settings) compares every binary's SHA-256 and version against that manifest.
- **One way to start a process.** `supervisor::final_args` always adds `-duc` (no update check) and `-nc` (no colour), and rejects self-update and proxy flags. `build_command` clears proxy environment variables.
- **Nothing outlives Reconio.** On Windows every tool joins a Job Object created with `KILL_ON_JOB_CLOSE`, and the handle is never closed, so the OS ends every tool when Reconio exits for any reason, including a crash or Task Manager. On Unix, tools run in their own process group, and on Linux also with `PR_SET_PDEATHSIG`.
- **Output is batched.** Lines stream to the UI at most once every 50 ms or every 500 lines, so a fast tool can't flood the webview.

## Storage (`src-tauri/src/db`, `src-tauri/src/engagements.rs`)

```text
<OS data dir>/Reconio/              (%APPDATA%\Reconio on Windows; RECONIO_DATA_DIR overrides)
├─ app.db                           engagement index, settings, profiles
└─ engagements/<uuid>/
   ├─ engagement.db                 scope rules, runs, stages, chunks, subdomains, DNS records,
   │                                HTTP services, drops, third-party decisions
   ├─ logs/                         one NDJSON log per run
   ├─ tmp/                          short-lived provider configs (deleted after each chunk)
   └─ backups/
```

- SQLite through `rusqlite` (bundled), in WAL mode with `synchronous=NORMAL` and foreign keys on.
- Migrations ([sql/](../src-tauri/src/db/sql)) only go forward and run in one transaction. An existing database is copied to `backups/` first.
- The app state locks the engagement index, then the open engagement, always in that order. A running pipeline writes through its own connection, and WAL lets it and the UI work at the same time.
- Schema v2 (Module 2) adds each chunk's finish time and output count, and who decided a third-party host, how and when.
- Deleting an engagement removes its whole folder, and only after the user types its name.

## Secrets (`src-tauri/src/keys.rs`)

API keys for passive sources live only in the OS keychain (Windows Credential Manager, macOS Keychain, Linux Secret Service). They're never written to a database, log, export or crash report. The UI only receives a masked form such as `ghp_••••••••3f2a`. The raw key is read only when the core builds subfinder's provider config for a run.

Keys go through a small `KeyStore` trait, so the Linux case can be tested anywhere. If no keychain exists (on Linux, no Secret Service), Reconio says so and saves nothing; the user may choose session-only keys, held in memory and gone on exit. There is never a plaintext fallback. **Test key** (SET-01) runs the pinned subfinder with only that source and a provider config holding only that key, through the same supervisor and private temporary folder as a run, and reports Works, Rejected or Could not check; the key never reaches the webview, and it is refused while a run is making requests. On Linux keys live in the Secret Service (keyring's `sync-secret-service` store with pure-Rust crypto), not the session-scoped kernel keyutils store.

## Privacy gating, updates and tool packs (`privacy.rs`, `update.rs`, `tools/pack.rs`)

Every network call that Reconio makes, other than recon traffic, is a row in one table in `privacy.rs`. Settings → Privacy is built from that table, and the code that connects calls `privacy::allow` first, so a switch that is off means no connection. Nothing is set up in this build: the update endpoint, the updater key, the tool-pack service and key, and any crash or statistics service are empty constants, and the screens say "Not set up in this build".

- `update.rs` has the status, the gated check and the guard that stops an update while any run is active (UPD-03). `commands/update.rs` is the only code that talks to `tauri-plugin-updater`. The webview is granted none of the plugin's commands.
- `tools/pack.rs` defines the Ed25519-signed tool manifest and the checks for an installed pack. A pack is used only if its signature, platform, `min_app` and SHA-256 all pass; otherwise the bundled sidecar is used. There is no download code.
- `terms.rs` stores the accepted terms version and time in `app.db`. A new version asks again, and runs refuse to start until the terms are accepted.

## Frontend (`src`)

- `shell/` holds the app frame: the sidebar with the engagement switcher, the floating pipeline bar, the `<Screen>` wrapper (title, focus) and an error boundary.
- `state/run.tsx` keeps the live run state from the core's events, shared by the pipeline bar and the run screens.
- `screens/` has one folder per screen, each ported from its design mockup.
- `ui/` has the shared pieces: `Dialog` (focus trap), `Segmented`, `TableWrap`, and the `a11y.ts` helpers.
- `styles/design/` holds the design-system tokens and components, synced by `npm run sync-design`. See [DESIGN.md](DESIGN.md).
