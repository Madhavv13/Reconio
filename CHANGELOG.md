# Changelog

All notable changes to Reconio are recorded here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/).

## [Unreleased] — 0.1.0

### Added

- **Module 2: pipeline engine** (2026-12-01): subfinder → dnsx → httpx per engagement, with stages joined by chunk queues so resolve starts before enumeration ends. Default, Passive only and Thorough profiles, each saved with its run. Adapters with supported version ranges and tolerant parsers, tested on recorded tool output. Scope checks 2 to 4 between the stages, pending hosts decided by their IPs, and Reconio's own wildcard DNS check. Hosts whose CNAME points to a third party are held before the probe until the user chooses Probe or Skip; the choice can be remembered per host or provider, and the policy is set in Engagement settings. Stop, Pause and Resume; quitting pauses active runs; a run cut off by a crash is offered for resume. Failed chunks are retried twice, then can be retried or skipped. Runs over the limit wait in a queue. New screens: Pipeline, Run details, Dropped by scope and Third-party hosts, plus the floating pipeline bar. The run log is written as NDJSON, and API keys reach subfinder only through a temporary file. A test checks that no tool outlives a killed Reconio.
- **Repository showcase** (2026-11-15): README with banner and screenshots, architecture, design and runner docs, Windows CI, a security policy, contributing notes and issue/PR templates.
- **Accessibility check** (2026-11-15): `npm run test:a11y` checks every screen and dialog in Edge with axe-core, at 1440 × 900 and at 200% zoom, plus keyboard paths. Ctrl +/− zoom is on, the smallest window is 640 × 480, and layouts reflow down to 720 px.
- **Onboarding and Settings** (2026-11-15): a 4-step first run (welcome, tool check, API keys, first engagement). Settings has API keys, tools, resolvers, performance, data, privacy and about. API keys are stored in the OS keychain and shown masked.
- **Module 1: engagements and scope** (2026-11-14): one SQLite database per engagement, with forward-only migrations and backups. Engagements can be created, switched, edited and deleted (type the name to confirm). Scope parser, normalizer and matcher: domains, wildcards, patterns, IPs, CIDR and URLs, with IDN to punycode, and out of scope always wins. The Scope screen has a test box, root domains, bulk paste, `.txt` / `.csv` import, preview hints and an authorization record. Includes a scope regression suite with proptest.
- **Module 0: foundations** (2026-11-14): Tauri 2 + React + TypeScript shell styled from the Reconio Liquid Glass design system, with locally bundled fonts. Pinned subfinder, dnsx and httpx with SHA-256 verification (`npm run fetch-tools`). The process supervisor forces `-duc -nc`, rejects update and proxy flags, clears proxy variables, and uses a Windows Job Object so no tool outlives the app. TypeScript bindings are generated from Rust.

### Fixed

- Tool output after a line that isn't valid UTF-8 is no longer lost; bad bytes are replaced and reading goes on. The output-drift warning no longer says "0 lines could not be parsed" when only new fields were seen (2026-11-23).
- Dialogs return focus to the button that opened them, even when a button inside has autofocus (2026-11-19).
- Blank window on start, and an error boundary added so a failing screen can be reloaded (2026-11-14).
