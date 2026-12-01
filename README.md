<p align="center">
  <img src=".github/assets/banner.png" alt="Reconio: desktop recon for authorized security testing" width="100%">
</p>

<p align="center">
  <a href="https://github.com/Madhavv13/Reconio/actions/workflows/ci.yml"><img src="https://github.com/Madhavv13/Reconio/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  <img src="https://img.shields.io/badge/version-0.1.0-FF8A3D?style=flat-square" alt="Version 0.1.0">
  <img src="https://img.shields.io/badge/status-pre--alpha-FACC15?style=flat-square" alt="Status: pre-alpha">
  <img src="https://img.shields.io/badge/platform-Windows-0078D4?style=flat-square&logo=windows&logoColor=white" alt="Platform: Windows">
  <img src="https://img.shields.io/badge/macOS%20%C2%B7%20Linux-planned-2B231D?style=flat-square" alt="macOS and Linux planned">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-proprietary-A29488?style=flat-square" alt="License: proprietary"></a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Tauri_2-24C8D8?style=for-the-badge&logo=tauri&logoColor=white" alt="Tauri 2">
  <img src="https://img.shields.io/badge/Rust-000000?style=for-the-badge&logo=rust&logoColor=white" alt="Rust">
  <img src="https://img.shields.io/badge/React_19-20232A?style=for-the-badge&logo=react&logoColor=61DAFB" alt="React 19">
  <img src="https://img.shields.io/badge/TypeScript-3178C6?style=for-the-badge&logo=typescript&logoColor=white" alt="TypeScript">
  <img src="https://img.shields.io/badge/SQLite-003B57?style=for-the-badge&logo=sqlite&logoColor=white" alt="SQLite">
  <img src="https://img.shields.io/badge/Vite-646CFF?style=for-the-badge&logo=vite&logoColor=white" alt="Vite">
</p>

<p align="center">
  <a href="#features">Features</a> ·
  <a href="#screenshots">Screenshots</a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="#getting-started">Getting started</a> ·
  <a href="#roadmap">Roadmap</a> ·
  <a href="SECURITY.md">Security</a>
</p>

---

> [!WARNING]
> **Early development.** Modules 0 to 2 of 6 are built: foundations, engagements and scope, and the recon pipeline. Reconio runs subfinder → dnsx → httpx against your scope, but the results tables (Module 3) and exports (Module 4) aren't built yet, so a run shows its counts, run details and drops, not a browsable host list. Use it only against targets you are authorized to test.

**Reconio** is a native desktop app that runs the recon chain bug bounty hunters and pentesters usually wire up by hand: **subfinder → dnsx → httpx**. It runs them per client engagement, checks scope between every stage, and keeps every result in a local database. No Docker, no WSL and no shell scripts: the tools come bundled, pinned and checksum-verified, and your target data never leaves your machine.

<p align="center">
  <img src=".github/assets/screens/pipeline-running.png" alt="The Pipeline screen during a run: found, resolved and live counts, the four stage cards, a failed chunk with Retry and Skip, the live log and the pipeline bar" width="100%">
</p>

## Features

| | Feature | What it does |
|:-:|---|---|
| ✅ | **Engagements** | One folder and SQLite database per client or program. A switcher in the sidebar, the engagement name in the window title, reopens the last one used, and delete needs you to type the name. |
| ✅ | **Scope engine** | Domains, wildcards (`*.acme.example`), in-label patterns, IPs, CIDR ranges and pasted URLs, normalized to punycode (IDNA 2008 / UTS-46). **Out of scope always wins.** Pure Rust, no I/O, and the same matcher is used everywhere. |
| ✅ | **Test a host** | Type a host, URL or IP and see *In scope*, *Out of scope* or *Pending*, plus the rule that decided it. |
| ✅ | **Bulk paste and import** | Paste a program's scope or import `.txt` / `.csv` (HackerOne's `eligible_for_submission` column is understood). A live preview shows each rule's kind, invalid lines and hints, for example *"`*.legacy.x` leaves `legacy.x` itself in scope"*, with a one-click fix. |
| ✅ | **Root domains** | Works out the only names that will ever be sent to passive sources, and blocks a run whose scope can't be enumerated safely. |
| ✅ | **Authorization record** | "I am authorized to test this scope" is required to create an engagement and to add in-scope rules. Your OS user name and the time are saved with the engagement. |
| ✅ | **Bundled, verified tools** | subfinder 2.17.0, dnsx 1.3.1, httpx 1.12.0 pinned in [`tools.lock.json`](tools.lock.json) with a SHA-256 for each OS. Tools are **never** looked up on `PATH`, so the unrelated Python `httpx` can't be picked up by mistake. |
| ✅ | **Process supervisor** | The only code that starts a tool. It always adds `-duc -nc`, rejects update and proxy flags, clears proxy variables, and ties every tool to the app with a Windows Job Object, so no tool outlives Reconio. |
| ✅ | **API keys in the OS keychain** | Keys for passive sources live in Windows Credential Manager, macOS Keychain or Linux Secret Service, never in a database or log. The UI only ever sees `ghp_••••3f2a`. |
| ✅ | **Onboarding and Settings** | A 4-step first run (welcome, tool check, API keys, first engagement). Settings has API keys, tools (threads, rate limit, timeout, all validated), resolvers, performance, data, privacy and about. |
| ✅ | **Local-first** | Reconio makes no network calls of its own. Crash reports and usage statistics are opt-in and off by default. |
| ✅ | **Recon pipeline** | subfinder → dnsx → httpx per engagement. The stages run at the same time, joined by chunk queues, so resolve starts on the first subdomains before enumeration ends. Three profiles: Default, Passive only and Thorough. Each profile is saved with the run so you can reproduce it. |
| ✅ | **Four scope checks** | Root domains before the run, every hostname after enumeration, every resolved IP after resolve and every redirect target after the probe. Anything out of scope is dropped and listed under **Dropped by scope** with its stage, the reason in words and the rule that decided it. |
| ✅ | **Third-party hosts** | After resolve, each in-scope host's CNAME chain is checked against a bundled provider list. A host that points to a hosted service (Shopify, Zendesk and others) or an unknown third party is held before httpx until you choose Probe or Skip, and you can remember the choice per host or per provider. CDNs and cloud load balancers aren't flagged unless the engagement asks for it. Every decision records your OS user and the time. |
| ✅ | **Wildcard DNS** | Random labels are resolved under each root domain. Hosts that only return the wildcard answers are kept but hidden, and never probed. |
| ✅ | **Stop, pause, resume, recovery** | Pause keeps every result, and Resume runs only the unfinished chunks. Quitting Reconio pauses active runs, and a run cut off by a crash is offered for resume on the next launch. A failed chunk is retried twice with backoff, then you can Retry or Skip it while the run goes on. Runs over the limit wait in a queue with a visible position. |
| ✅ | **Run details and log** | Tool versions, the exact arguments of each stage, every chunk with its tries and output counts, and the profile used. API keys reach subfinder in a temporary file, never in arguments or logs. A live log with level filters and search, also written to disk as NDJSON. |
| 🔜 | **Results** | Subdomains, resolved and live hosts in virtualized tables with a filter language and an inspector (Module 3). |
| 🔜 | **Export and command palette** | Host lists and presets for your next tool, plus a keyboard command palette (Module 4). |

## Screenshots

<table>
  <tr>
    <td width="50%"><img src=".github/assets/screens/pipeline.png" alt="Pipeline screen before a run: profile choice, root domains checked against scope, the last run and run history"><p align="center"><sub><b>New run.</b> Pick a profile; every root domain must pass scope check 1.</sub></p></td>
    <td width="50%"><img src=".github/assets/screens/third-party.png" alt="Third-party hosts held for review, grouped by provider, each with its CNAME chain and a Probe or Skip choice"><p align="center"><sub><b>Third-party hosts.</b> Held before the probe until you choose.</sub></p></td>
  </tr>
  <tr>
    <td width="50%"><img src=".github/assets/screens/run-details.png" alt="Run details: tool versions, the exact arguments of each stage and the probe chunks"><p align="center"><sub><b>Run details.</b> Tool versions and the exact arguments of every stage.</sub></p></td>
    <td width="50%"><img src=".github/assets/screens/dropped.png" alt="Dropped by scope: each dropped value with its stage, check, reason and the deciding rule"><p align="center"><sub><b>Dropped by scope.</b> Every drop with its check, reason and rule.</sub></p></td>
  </tr>
  <tr>
    <td width="50%"><img src=".github/assets/screens/scope-test.png" alt="The Scope screen: in-scope and out-of-scope rules, a host tested against the scope, root domains and the authorization record"><p align="center"><sub><b>Scope.</b> Rules, a host test, root domains and the authorization record.</sub></p></td>
    <td width="50%"><img src=".github/assets/screens/onb-2-tools.png" alt="Onboarding tool check: subfinder, dnsx and httpx passed with SHA-256 matches"><p align="center"><sub><b>Tool check.</b> Every bundled tool is verified by version and SHA-256.</sub></p></td>
  </tr>
</table>

<details>
<summary><b>More screenshots</b></summary>
<br>

| | |
|---|---|
| ![Paused run](.github/assets/screens/pipeline-paused.png) | ![First engagement](.github/assets/screens/onb-4-engagement.png) |
| **Paused run**, resumes only the unfinished chunks | **First engagement**, with a live scope preview |
| ![Add rule dialog](.github/assets/screens/dialog-add-rule.png) | ![Engagement switcher](.github/assets/screens/switcher-menu.png) |
| **Add rule**, the kind is detected as you type | **Engagement switcher**, each engagement keeps its own data |
| ![Bulk paste dialog](.github/assets/screens/dialog-bulk-paste.png) | ![Engagement settings](.github/assets/screens/engagement-settings.png) |
| **Bulk paste** with preview | **Engagement settings**, authorization, third-party policy and storage |
| ![API key settings](.github/assets/screens/settings-api-keys.png) | ![Tool settings](.github/assets/screens/settings-tools.png) |
| **API keys**, stored in the OS keychain | **Tools**, with validated limits |

</details>

## How it works

```mermaid
flowchart LR
  subgraph UI["Webview · React + TypeScript"]
    S["Screens"]
  end
  subgraph Core["Rust core"]
    C["Typed IPC commands"]
    PL["Pipeline engine<br/>adapters · orchestrator · runs"]
    SC["Scope engine"]
    DB[("SQLite<br/>app.db + one db per engagement")]
    K["OS keychain"]
    SV["Process supervisor"]
  end
  subgraph Tools["Bundled sidecars"]
    T1["subfinder"]
    T2["dnsx"]
    T3["httpx"]
  end
  S -->|"names an action, never raw tool arguments"| C
  C --> SC
  C --> DB
  C --> K
  C --> PL
  PL --> SC
  PL --> DB
  PL --> SV
  SV --> T1 & T2 & T3
```

The webview can't start processes or pass tool flags. It names an action, and the Rust core builds the arguments itself. TypeScript types for every command are generated from Rust ([ts-rs](https://github.com/Aleph-Alpha/ts-rs)), so the two sides can't drift. More detail in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

**The pipeline** runs the scope engine at every stage boundary, and holds hosts that point to a third party until you decide:

```mermaid
flowchart LR
  R["Root domains"] --> C1{"Scope check 1<br/>can it run?"}
  C1 --> A["subfinder<br/>passive subdomains"]
  A --> C2{"Scope check 2<br/>hostname"}
  C2 --> B["dnsx<br/>resolve"]
  B --> C3{"Scope check 3<br/>resolved IPs"}
  C3 --> TP{"Third party?<br/>CNAME chain"}
  TP --> H["httpx<br/>probe"]
  H --> C4{"Scope check 4<br/>redirect targets"}
  C4 --> D[("Results")]
  C2 & C3 & C4 -.->|"out of scope"| X["Dropped and logged"]
  TP -.->|"held"| Q["You choose<br/>Probe or Skip"]
  Q -.->|"Probe"| H
```

## Getting started

**Prerequisites:** Node.js 20+, Rust (stable, MSVC toolchain on Windows), the WebView2 runtime (preinstalled on Windows 11), and Microsoft Edge or Chrome for the accessibility check.

```sh
npm install
npm run fetch-tools     # downloads pinned subfinder, dnsx, httpx and verifies SHA-256 against tools.lock.json
npm run tauri dev       # first start compiles the Rust core (a few minutes)
```

A step-by-step walkthrough, from first launch to building an installer, is in **[docs/RUNNER.md](docs/RUNNER.md)**.

| Script | What it does |
|---|---|
| `npm run tauri dev` | Run the app in development |
| `npm run fetch-tools` | Download and verify the pinned tools into `src-tauri/binaries/`. Fails on any checksum mismatch |
| `npm run test:rust` | Rust tests (scope engine, supervisor, Job Object kill, storage, adapters, full pipeline runs with a fake tool, no orphaned tools). Also regenerates the TS bindings |
| `npm run test:a11y` | Accessibility check of every screen in Edge (axe-core, 200% zoom, keyboard paths). Must pass before a commit |
| `npm run sync-design` | Copy design tokens, components and the logo from the design system (runs before `dev` and `build`) |
| `npm run readme:assets` | Re-render the README banner and copy fresh screenshots from the accessibility run |
| `npm run tauri build` | Release build plus `.msi` and NSIS installers |

<details>
<summary><b>Project layout</b></summary>

```text
Reconio/
├─ src/                    React app
│  ├─ shell/               sidebar, screen frame, pipeline bar, error boundary
│  ├─ screens/             one folder per screen (onboarding, scope, pipeline, run details,
│  │                       dropped, third-party, engagement, settings)
│  ├─ state/               live run state shared by the pipeline bar and screens
│  ├─ ui/                  dialog, segmented control, table wrapper, a11y helpers
│  ├─ ipc/                 thin wrappers + bindings generated from Rust
│  └─ styles/design/       design tokens and components (synced, never edited here)
├─ src-tauri/
│  ├─ src/scope/           parser, normalizer, matcher, hints, root domains (pure, no I/O)
│  ├─ src/pipeline/        tool adapters, orchestrator, runs, resume, wildcard, third party
│  ├─ src/supervisor/      the only code that starts tool processes (+ Windows Job Object)
│  ├─ src/tools/           tool registry and the tool check
│  ├─ src/db/              SQLite, WAL, forward-only migrations with backups
│  ├─ src/commands/        typed IPC commands
│  ├─ examples/faketool.rs a stand-in tool the pipeline tests drive
│  └─ tests/               scope regression suite, pipeline runs, orphan check, recorded tool output
├─ scripts/                fetch-tools, sync-design, a11y check, readme assets
├─ tests/a11y/             harness: the real app against a fake Rust core
└─ tools.lock.json         pinned tool versions and SHA-256 per OS
```

</details>

## Quality gates

Every module has to pass all of these before it is committed:

- **157 Rust tests**:
  - 137 unit tests, including the tool adapters against real recorded subfinder, dnsx and httpx output.
  - 12 full pipeline runs against a fake tool: the scope checks, pending hosts, wildcards, stop, pause and resume, crash recovery, retry and skip, the queue, and third-party holds.
  - 2 orphan tests: a run is killed the hard way, and no tool may outlive it.
  - The **scope regression suite**: 35 real-world scope decisions, 7 paste-parsing cases and randomized property checks with [proptest](https://github.com/proptest-rs/proptest). A failure in the scope suite blocks a release.
  - An opt-in smoke test that runs the real tools against `example.com`.
- **Accessibility gate**: `npm run test:a11y` renders the real React app in Edge, walks every screen and dialog at 1440 × 900 and at 200% zoom, and fails on any axe-core violation, clipped content, or a broken keyboard path.
- **CI** runs the build, the Rust tests and the accessibility gate on Windows for every push and pull request.

## Roadmap

- [x] **Module 0: Foundations.** Tauri shell, design system, pinned tools, process supervisor
- [x] **Module 1: Engagements and scope.** Storage, scope engine, Scope screen, onboarding, Settings, accessibility gate
- [x] **Module 2: Pipeline engine.** Adapters, chunk queue, four scope checks, third-party hold, stop / pause / resume, crash recovery, run details
- [ ] **Module 3: Results.** Virtualized tables, filter language, inspector
- [ ] **Module 4: Export and polish.** Exports and presets, command palette
- [ ] **Module 5: Hardening.** Benchmarks, security review, signed installers, macOS and Linux builds
- [ ] **Phase 2.** An intercepting proxy and repeater, so recon flows straight into manual testing

See the [changelog](CHANGELOG.md) for what changed in each module.

## Responsible use

Reconio is for **authorized** security testing only: bug bounty programs within their published scope, and penetration tests with written permission. You are responsible for the scope you enter. Scope enforcement helps you stay inside it, but it can't stand in for permission. To report a vulnerability in Reconio itself, see [SECURITY.md](SECURITY.md).

## Acknowledgements

Reconio bundles [subfinder](https://github.com/projectdiscovery/subfinder), [dnsx](https://github.com/projectdiscovery/dnsx) and [httpx](https://github.com/projectdiscovery/httpx) by ProjectDiscovery (MIT). Reconio is not affiliated with or endorsed by ProjectDiscovery. Built with [Tauri](https://tauri.app), [React](https://react.dev), [rusqlite](https://github.com/rusqlite/rusqlite), [Lucide](https://lucide.dev) icons (ISC), [GSAP](https://gsap.com), and the [Manrope](https://github.com/sharanda/manrope) and [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono) typefaces (SIL OFL 1.1).

---

<p align="center">
  <sub>© 2026 Madhavv13. All rights reserved. Proprietary software; see <a href="LICENSE">LICENSE</a>.</sub>
</p>
