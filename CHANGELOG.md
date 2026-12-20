# Changelog

All notable changes to Reconio are recorded here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/).

## [Unreleased] — 0.1.0

### Added

- **Module 5: performance and platforms** (2026-12-20): perf checks against every PRD §8 budget (`docs/PERF.md`): first page of 50,000 rows under 150 ms and of 250,000 under 500 ms, 1,000 results/s streaming at 7% of one core, 52 MB core memory at 100,000 results, 100,000-row export under 0.7 s. Faster two-step paging and cached ingest statements. Reduced motion and reduced transparency (read from the OS) are honoured. Every empty state says the next step. CI builds unsigned macOS (dmg) and Linux (AppImage, deb, rpm) installers and fails on any installer over 150 MB; Windows MSI is 43 MB and NSIS 32 MB.
- **Test key** (2026-12-20): each saved API key can be tested against its own source through the bundled subfinder (example.com, only when you press Test). The answer is Works, Rejected or Couldn't check, and no tool text or key reaches the screen. On Linux, keys are stored in the Secret Service.
- **Module 4: export, palette, settings** (2026-12-18): export presets (host list, URL list, Nuclei-ready, full CSV) as txt, csv, json, jsonl or md, saved through the system dialog or copied; CSV cells that could run as formulas are guarded and Markdown is escaped. Ctrl+K command palette and global shortcuts, listed in Settings → Keyboard, where single-key shortcuts can be turned off. Terms acceptance at first launch. Privacy switches now block every non-recon connection. Updater and tool-pack groundwork is built and switched off until signing keys exist.
- **Module 3b: program rules** (2026-12-18): an engagement can carry a bug bounty program's rate cap, required headers and researcher handle; runs apply them to httpx and Run details lists what was sent.
- **Module 3: results** (2026-12-17): Subdomains, Resolved and Live hosts tables with an inspector, a filter language with saved filters, multi-select and copy, a New marker, columns you can show, hide, resize and reorder, and rows that arrive during a run without moving your place.

- **Module 2: pipeline engine** (2026-12-01): subfinder → dnsx → httpx per engagement, with stages joined by chunk queues so resolve starts before enumeration ends. Default, Passive only and Thorough profiles, each saved with its run. Adapters with supported version ranges and tolerant parsers, tested on recorded tool output. Scope checks 2 to 4 between the stages, pending hosts decided by their IPs, and Reconio's own wildcard DNS check. Hosts whose CNAME points to a third party are held before the probe until the user chooses Probe or Skip; the choice can be remembered per host or provider, and the policy is set in Engagement settings. Stop, Pause and Resume; quitting pauses active runs; a run cut off by a crash is offered for resume. Failed chunks are retried twice, then can be retried or skipped. Runs over the limit wait in a queue. New screens: Pipeline, Run details, Dropped by scope and Third-party hosts, plus the floating pipeline bar. The run log is written as NDJSON, and API keys reach subfinder only through a temporary file. A test checks that no tool outlives a killed Reconio.
- **Repository showcase** (2026-11-15): README with banner and screenshots, architecture, design and runner docs, Windows CI, a security policy, contributing notes and issue/PR templates.
- **Accessibility check** (2026-11-15): `npm run test:a11y` checks every screen and dialog in Edge with axe-core, at 1440 × 900 and at 200% zoom, plus keyboard paths. Ctrl +/− zoom is on, the smallest window is 640 × 480, and layouts reflow down to 720 px.
- **Onboarding and Settings** (2026-11-15): a 4-step first run (welcome, tool check, API keys, first engagement). Settings has API keys, tools, resolvers, performance, data, privacy and about. API keys are stored in the OS keychain and shown masked.
- **Module 1: engagements and scope** (2026-11-14): one SQLite database per engagement, with forward-only migrations and backups. Engagements can be created, switched, edited and deleted (type the name to confirm). Scope parser, normalizer and matcher: domains, wildcards, patterns, IPs, CIDR and URLs, with IDN to punycode, and out of scope always wins. The Scope screen has a test box, root domains, bulk paste, `.txt` / `.csv` import, preview hints and an authorization record. Includes a scope regression suite with proptest.
- **Module 0: foundations** (2026-11-14): Tauri 2 + React + TypeScript shell styled from the Reconio Liquid Glass design system, with locally bundled fonts. Pinned subfinder, dnsx and httpx with SHA-256 verification (`npm run fetch-tools`). The process supervisor forces `-duc -nc`, rejects update and proxy flags, clears proxy variables, and uses a Windows Job Object so no tool outlives the app. TypeScript bindings are generated from Rust.

### Security

- Hosts are checked against the current scope again right before each tool starts, so a rule added while a run was paused is honoured on Resume (2026-12-20).
- DNS answers pointing at loopback, private, link-local, CGNAT or cloud-metadata addresses are dropped unless a scope rule names them; IPv4-mapped IPv6 addresses are unmapped before matching (2026-12-20).
- Hostnames from tools are validated and converted to punycode before they are stored or matched (2026-12-20).
- Third-party protection fails closed, a saved run profile is checked again on Resume, and nothing launches before the terms are accepted (2026-12-20).
- The webview can no longer open URLs or folders itself; it names an action and the core checks it. A panic hook writes a scrubbed crash log, input sizes are capped, a damaged database opens read-only, and the provider key file is owner-only on Windows too (2026-12-18).
- CI actions are pinned to commit SHAs (2026-12-20).

### Fixed

- Tool output after a line that isn't valid UTF-8 is no longer lost; bad bytes are replaced and reading goes on. The output-drift warning no longer says "0 lines could not be parsed" when only new fields were seen (2026-11-23).
- Dialogs return focus to the button that opened them, even when a button inside has autofocus (2026-11-19).
- Blank window on start, and an error boundary added so a failing screen can be reloaded (2026-11-14).
