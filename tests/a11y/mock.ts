// Fake Rust core for the accessibility check (npm run test:a11y). It answers every IPC command
// the app uses with seeded data, so each screen can be rendered in a normal browser and scanned.
// It is only loaded by tests/a11y/harness.html and never ships in the app.
//
// ?state=fresh   first launch: onboarding, no engagements
// ?state=seeded  onboarding done, two engagements, acme.example open with scope rules
// ?run=done      (default) the last run completed; ?run=none no runs yet; ?run=running run 4 is going
// ?run=interrupted|paused|queued  run 4 in that state
// ?program=none (default) |set|stale  the engagement's program profile, with run caps when set
// ?terms=new  the terms are not accepted yet (first launch); ?terms=changed  an older version was accepted
// ?keychain=none  no keychain is available (Linux with no Secret Service)
// ?keytest=on  the keys for GitHub, SecurityTrails and VirusTotal are saved; Test key answers Works, Rejected and Could not check; ?keytest=busy  Test key is refused because a run is active
// ?fail=terms|engagements  terms_get or engagement_list fails until __mock.heal() (startup error screen)
// ?earlylog=1  run_start sends its first log batch before it answers, as the core can
// ?fail=results  results_query fails until __mock.heal() (the table's error state and Retry)
// ?scopeblock=1  scope_list says a run cannot start; ?toolbad=1  httpx fails the tool check;
// ?startfail=1  the core refuses run_start; ?slow=1  terms_accept, engagement_create and
// saved_filter_save take 700 ms, so a button can be seen busy
// ?origin=pack|custom  the tools come from a tool pack or a custom binary; ?resolvers=partial|none  some or no resolver answers
// ?engagements=none  onboarding done, but no engagement exists (Settings still opens)
// ?rules=none|in  the open engagement has no scope rules, or in-scope rules only
// ?details=empty  Run details of a run that has not started a stage: no tools, arguments or chunks
// ?transparency=reduce  the OS asks for reduced transparency (system_prefs)
import { emit } from "@tauri-apps/api/event";
import type { ExportSpec, FilterError, LiveRow, ResolvedRow, ResultsQuery, SortCol, SubRow, View } from "../../src/ipc";
import type { ActiveEngagement, CapsView, ChunkRow, ProgramIssue, ProgramProfile, ProgramView, ThirdPartyView, TpHost, TpPolicy, Decision, DropRow, Engagement, KeyStatus, LogLine, Preview, PreviewRule, ProfileView, Rule, RunSummary, RunView, Settings, StageView, ToolStatus } from "../../src/ipc";
import type { Hint } from "../../src/ipc/bindings/Hint";
import type { Kind } from "../../src/ipc/bindings/Kind";

const now = Math.floor(Date.now() / 1000);

const settings: Settings = {
  tools: {
    subfinder: { threads: 10, rate_limit: 0, timeout: 30 },
    dnsx: { threads: 50, rate_limit: 300, timeout: 5 },
    httpx: { threads: 25, rate_limit: 100, timeout: 10 },
  },
  resolvers: ["1.1.1.1", "1.0.0.1", "8.8.8.8", "8.8.4.4"],
  performance: { runs_at_once: 2, chunks_per_stage: 2, density: "comfortable", keep_running_in_background: false, notify_when_run_ends: true },
  privacy: { check_for_updates: false, send_crash_reports: false, send_usage_statistics: false },
};

const SOURCES = [
  ["github", "GitHub"],
  ["chaos", "Chaos"],
  ["securitytrails", "SecurityTrails"],
  ["virustotal", "VirusTotal"],
  ["censys", "Censys"],
  ["shodan", "Shodan"],
] as const;

function kindOf(v: string): Kind {
  if (/^[\d.]+\/\d+$/.test(v) || /:.*\/\d+$/.test(v)) return "cidr";
  if (/^\d+\.\d+\.\d+\.\d+$/.test(v) || v.includes(":")) return "ip";
  if (v.startsWith("*.") && v.split("*").length === 2) return "wildcard";
  if (v.includes("*")) return "pattern";
  return "domain";
}

function normalize(token: string): { value: string; path: string | null } {
  const t = token.trim().replace(/^[-*•]\s+/, "");
  const m = /^(?:[a-z]+:\/\/)?([^/?#]+)([/?#].*)?$/i.exec(t);
  const host = (m?.[1] ?? t).toLowerCase().replace(/\.$/, "");
  const path = m?.[2] && m[2] !== "/" ? m[2] : null;
  return { value: host, path };
}

let nextRule = 1;
const rule = (pattern: string, effect: "in" | "out"): Rule => {
  const n = normalize(pattern);
  return { id: nextRule++, kind: kindOf(n.value), effect, pattern, normalized: n.value, note: null };
};

type State = {
  onboarded: boolean;
  engagements: Engagement[];
  active: string | null;
  rules: Record<string, Rule[]>;
  keys: Record<string, string | null>;
  settings: Settings;
};

function initial(): State {
  const q = new URLSearchParams(location.search);
  const fresh = q.get("state") === "fresh";
  if (fresh) return { onboarded: false, engagements: [], active: null, rules: {}, keys: {}, settings };
  if (q.get("engagements") === "none") return { onboarded: true, engagements: [], active: null, rules: {}, keys: {}, settings };
  const rulesParam = q.get("rules");
  const acme: Engagement = { id: "e-acme", name: "acme.example", client: "Acme Corp", notes: null, created_at: now - 86400, last_opened_at: now };
  const globex: Engagement = { id: "e-globex", name: "globex.example", client: null, notes: null, created_at: now - 3600, last_opened_at: now - 60 };
  return {
    onboarded: true,
    engagements: [acme, globex],
    active: acme.id,
    rules: {
      [acme.id]: rulesParam === "none" ? [] : [
        rule("acme.example", "in"),
        rule("*.acme.example", "in"),
        rule("203.0.113.0/24", "in"),
        rule("https://portal.acme.example/login", "in"),
        ...(rulesParam === "in" ? [] : [rule("*.legacy.acme.example", "out"), rule("status.acme.example", "out")]),
      ],
      [globex.id]: [rule("*.globex.example", "in")],
    },
    keys: { github: "ghp_abcdefghijklmnop3f2a" },
    settings,
  };
}

const st = initial();

// ---------- program (ENG-09, ENG-10) ----------
// ?program=none (default) no program data; ?program=set the Intigriti example, scope copied 18
// days ago; ?program=stale the same, copied 92 days ago. Runs carry the caps line when set.
const programParam = new URLSearchParams(location.search).get("program") ?? "none";
const dayStamp = (daysAgo: number) => {
  const d = new Date(Date.now() - daysAgo * 86400000);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
};
const NO_PROGRAM: ProgramProfile = { platform: null, url: null, handle: null, scope_copied_at: null, rules: null, rate_cap: null, rate_unit: "second", headers: [], user_agent: null };
let prog: ProgramProfile =
  programParam === "none"
    ? NO_PROGRAM
    : {
        platform: "intigriti",
        url: "https://app.intigriti.com/programs/acme/acme",
        handle: "pentester",
        scope_copied_at: dayStamp(programParam === "stale" ? 92 : 18),
        rules: "Automated tooling: max. 10 requests /sec.\nRequest header: X-Intigriti-Username: {Username}\nNo denial-of-service testing.\nTesting on production only with accounts created for this program.\nDo not access other users' data. Questions: <security@acme.example>",
        rate_cap: 10,
        rate_unit: "second",
        headers: [{ name: "X-Intigriti-Username", value: "{handle}" }],
        user_agent: null,
      };
const CAPS: CapsView | null =
  programParam === "none"
    ? null
    : { line: "httpx 10/s · 1 header", rate: "10/s", rate_note: "10/s (profile 100/s, program cap 10/s). The lower one is used.", headers: [{ name: "X-Intigriti-Username", value: "pentester" }] };

function programView(): ProgramView {
  const copied = prog.scope_copied_at ? new Date(`${prog.scope_copied_at}T00:00:00`).getTime() : null;
  const age = copied == null ? null : Math.floor((Date.now() - copied) / 86400000);
  const parts = [prog.rate_cap != null ? `httpx ${prog.rate_cap}/${prog.rate_unit === "second" ? "s" : "min"}` : "", prog.headers.length ? `${prog.headers.length} header${prog.headers.length === 1 ? "" : "s"}` : ""].filter(Boolean);
  return {
    profile: prog,
    has_data: JSON.stringify(prog) !== JSON.stringify(NO_PROGRAM),
    scope_age_days: age,
    scope_stale: age != null && age > 60,
    limits: parts.length ? parts.join(" · ") : null,
  };
}

/** The four problems the scenarios provoke, with the messages Rust gives. */
function programIssues(p: ProgramProfile): ProgramIssue[] {
  const out: ProgramIssue[] = [];
  if (p.url && !/^https?:\/\/[^/\s]/i.test(p.url)) out.push({ field: "url", index: null, message: "The program URL must start with https:// or http://, followed by the host." });
  if (p.rules && p.rules.length > 50000) out.push({ field: "rules", index: null, message: `The rules are ${p.rules.length.toLocaleString("en-US")} characters. The limit is 50,000. Keep the parts that matter, such as rate limits and required headers, and link the rest in the program URL.` });
  if (p.rate_cap != null && (p.rate_cap < 1 || p.rate_cap > (p.rate_unit === "second" ? 2000 : 120000))) {
    out.push({ field: "rate_cap", index: null, message: `The rate cap must be a whole number from 1 to ${p.rate_unit === "second" ? "2,000" : "120,000"} requests per ${p.rate_unit}. Leave it empty for no cap.` });
  }
  p.headers.forEach((h, i) => {
    if (h.name.toLowerCase() === "host") out.push({ field: "header_name", index: i, message: "Host is not allowed. It could send a request meant for one host to another." });
  });
  return out;
}

// ---------- runs ----------
const runParam = new URLSearchParams(location.search).get("run") ?? "done";
const stage = (stage: StageView["stage"], o: Partial<StageView>): StageView => ({
  stage, tool: stage === "enumerate" ? "subfinder" : stage === "probe" ? "httpx" : "dnsx", state: "pending",
  in_count: 0, out_count: 0, drop_count: 0, error_count: 0, chunks_done: 0, chunks_failed: 0, chunks_total: 0,
  total_known: false, started_at: null, ended_at: null, ...o,
});
function runView(id: number, state: RunView["state"]): RunView {
  const running = state !== "completed" && state !== "stopped";
  const waiting = state === "paused" || state === "interrupted";
  const t0 = now - (running ? 41 * 60 : 7 * 86400);
  return {
    engagement_id: "e-acme", run_id: id, state, profile: "default", roots: ["acme.example"], caps: CAPS,
    started_at: t0, ended_at: state === "interrupted" ? now - 480 : running ? null : t0 + 72 * 60, error: null, wildcard: 34,
    queue_position: state === "queued" ? 1 : null,
    held: state === "completed" || state === "stopped" ? 0 : 7,
    failed_chunks: state === "running" ? [{ stage: "probe", seq: 3, of: 10, hosts: 100, attempts: 3, error: "exit status 2" }] : [],
    pending_chunks: waiting ? [{ stage: "probe", chunks: 3, hosts: 267 }] : [],
    classes: { s2xx: 331, s3xx: 98, s4xx: 117, s5xx: 19, err: 23 },
    stages: [
      stage("enumerate", { state: "done", in_count: 1, out_count: 1284, drop_count: 25, chunks_done: 1, chunks_total: 1, total_known: true, started_at: t0, ended_at: t0 + 161 }),
      stage("bruteforce", { state: "skipped" }),
      stage("resolve", { state: "done", in_count: 1284, out_count: 891, drop_count: 11, chunks_done: 2, chunks_total: 2, total_known: true, started_at: t0 + 3, ended_at: t0 + 372 }),
      waiting
        ? stage("probe", { state: "paused", in_count: 700, out_count: 588, drop_count: 6, chunks_done: 7, chunks_total: 10, total_known: true, started_at: t0 + 10 })
        : running
        ? stage("probe", { state: "running", in_count: 700, out_count: 588, drop_count: 6, error_count: 1, chunks_done: 7, chunks_failed: 1, chunks_total: 10, total_known: true, started_at: t0 + 10 })
        : stage("probe", { state: "done", in_count: 891, out_count: 588, drop_count: 6, chunks_done: 9, chunks_total: 9, total_known: true, started_at: t0 + 10, ended_at: t0 + 72 * 60 }),
    ],
  };
}
let run: RunView | null =
  runParam === "none" ? null :
  ["running", "interrupted", "paused", "queued"].includes(runParam) ? runView(4, runParam as RunView["state"]) :
  runView(3, "completed");
const later = (v: RunView) => setTimeout(() => emit("run:state", v), 50);
const history = (): RunSummary[] =>
  runParam === "none" && (!run || run.state === "running")
    ? []
    : [
        { run_id: 3, profile: "default", state: "completed", started_at: now - 7 * 86400, ended_at: now - 7 * 86400 + 4320, found: 1201, resolved: 846, live: 588, dropped: 39, probed: true },
        { run_id: 2, profile: "thorough", state: "completed", started_at: now - 14 * 86400, ended_at: now - 14 * 86400 + 11040, found: 1162, resolved: 811, live: 560, dropped: 37, probed: true },
        { run_id: 1, profile: "passive", state: "stopped", started_at: now - 21 * 86400, ended_at: now - 21 * 86400 + 840, found: 1033, resolved: 702, live: 0, dropped: 12, probed: false },
      ];
const LOG: [string, LogLine["level"], string][] = [
  ["reconio", "info", "Run 4 started with the Default profile. Root domains: acme.example"],
  ["subfinder", "info", "Enumerating acme.example with default sources"],
  ["subfinder", "ok", "Found 1,284 subdomains for acme.example in 2m 41s"],
  ["reconio", "warn", "Check 2 dropped 25 hosts: *.legacy.acme.example, status.acme.example"],
  ["dnsx", "info", "Resolve chunk started, 1,000 hosts, 50 threads, 300/s"],
  ["dnsx", "ok", "Resolve chunk done, 712 of 1,000 resolved"],
  ["reconio", "warn", "Check 3 dropped 11 hosts: 203.0.113.200/29"],
  ["httpx", "info", "Probe chunk started, 100 hosts, ports 80,443"],
  ["httpx", "ok", "https://api.acme.example 200 [Acme API] nginx"],
  ["httpx", "warn", "https://grafana-staging.acme.example no response (timeout)"],
  ["httpx", "error", "Probe chunk 3 failed: exit status 2, retry 1 of 2 in 2 s"],
];
// Dropped by scope for run 3 or 4: 26 at check 2, 11 at check 3, 6 at check 4 (dropped.html).
const DROPS: DropRow[] = [];
const W = ["intranet", "vpn", "mail", "ftp", "app", "old-api", "crm", "files", "sso", "backup", "db", "jira", "wiki", "hr", "portal", "admin", "v1", "test", "beta", "media", "cdn", "shop", "api", "dev", "www"];
W.forEach((w) => DROPS.push({ id: DROPS.length + 1, value: `${w}.legacy.acme.example`, stage: "enumerate", check: 2, reason: "Hostname matches an out-of-scope rule", rule: "*.legacy.acme.example", rule_removed: false, at: now - 3000 + DROPS.length * 7 }));
DROPS.push({ id: DROPS.length + 1, value: "status.acme.example", stage: "enumerate", check: 2, reason: "Hostname matches an out-of-scope rule", rule: "status.acme.example", rule_removed: false, at: now - 2900 });
for (let i = 0; i < 11; i++) DROPS.push({ id: DROPS.length + 1, value: `${W[i]}-eu.acme.example → 203.0.113.${200 + (i % 8)}`, stage: "resolve", check: 3, reason: "Resolved IP matches an out-of-scope rule", rule: "203.0.113.200/29", rule_removed: false, at: now - 2400 + i * 30 });
for (let i = 0; i < 6; i++) DROPS.push({ id: DROPS.length + 1, value: `login.partner.example (redirect from https://${W[i]}.acme.example)`, stage: "probe", check: 4, reason: "Redirect target matches no in-scope rule", rule: null, rule_removed: false, at: now - 1200 + i * 60 });

function details(id: number) {
  const h = history().find((x) => x.run_id === id) ?? { run_id: id, profile: "default", state: run?.state ?? "running", started_at: now - 41 * 60, ended_at: null, found: 1284, resolved: 891, live: 588, dropped: 42, probed: true };
  const chunk = (stage: ChunkRow["stage"], seq: number, hosts: number, state: string, attempts: number, out: number, at: number | null): ChunkRow =>
    ({ stage, seq, hosts, state, attempts, out_count: out, finished_at: at, error: state === "failed" ? "exit status 2" : null });
  const probe: ChunkRow[] = [[96, "done"], [91, "done"], [0, "failed"], [88, "done"], [94, "done"], [90, "done"], [87, "done"], [0, "running"], [0, "pending"], [0, "pending"]]
    .map(([out, st], i) => chunk("probe", i + 1, i === 9 ? 67 : 100, st as string, st === "failed" ? 3 : st === "pending" ? 0 : 1, out as number, st === "done" || st === "failed" ? now - 1800 + i * 200 : null));
  const empty = new URLSearchParams(location.search).get("details") === "empty";
  return {
    engagement: "acme.example",
    app_version: "0.1.0",
    details: {
      run: h,
      tools: empty ? [] : [
        { stage: "enumerate", tool: "subfinder", version: "2.17.0" },
        { stage: "resolve", tool: "dnsx", version: "1.3.1" },
        { stage: "probe", tool: "httpx", version: "1.12.0" },
      ],
      args: empty ? [] : [
        { stage: "enumerate", tool: "subfinder", command: "subfinder -silent -json -cs -config <temp config> -pc <temp provider config> -t 10 -timeout 30 -duc -nc" },
        { stage: "resolve", tool: "dnsx", command: "dnsx -silent -json -a -aaaa -cname -or -r <resolvers, 8> -t 50 -rl 300 -retry 2 -duc -nc" },
        { stage: "probe", tool: "httpx", command: "httpx -silent -json -probe -sc -title -server -td -ct -cl -rt -ip -cdn -location -ob -p 80,443 -r <resolvers, 8> -t 25 -rl 100 -timeout 10 -duc -nc" },
      ],
      chunks: empty ? [] : [chunk("enumerate", 1, 1, "done", 1, 1284, now - 2400), chunk("resolve", 1, 1000, "done", 1, 712, now - 2100), chunk("resolve", 2, 284, "done", 1, 179, now - 2000), ...probe],
      caps: CAPS,
      profile_json: JSON.stringify({ name: "default", version: 1, enumerate: { tool: "subfinder", all: false, threads: 10, timeout: 30, rate: 0 }, bruteforce: { enabled: false }, resolve: { tool: "dnsx", threads: 50, rate: 300, retry: 2, records: ["a", "aaaa", "cname"] }, probe: { enabled: true, tool: "httpx", threads: 25, rate: 100, timeout: 10, ports: [80, 443], follow_redirects: false }, chunk: { resolve_size: 1000, probe_size: 100, wait_s: 2, parallel: 2 } }, null, 2),
    },
  };
}

// Third-party hosts of run 4, as in third-party.html.
const tpHost = (host: string, chain: string[], ip: string, decision = "held", how: string | null = null): TpHost =>
  ({ host, chain, ips: [ip], decision, how, decided_by: how ? "pentester" : null, decided_at: how ? now - 3600 : null, probed: decision === "probe" });
let tpPolicy: TpPolicy = { policy: "ask", cdn_as_third_party: false };
const tp: ThirdPartyView = {
  run_id: 4,
  policy: tpPolicy,
  held: 7,
  groups: [
    { provider: "Shopify", class: "hosted", out_rule: null, hosts: [
      tpHost("shop.acme.example", ["acme-shop.myshopify.com", "shops.myshopify.com"], "23.227.38.65"),
      tpHost("store-eu.acme.example", ["acme-eu.myshopify.com", "shops.myshopify.com"], "23.227.38.74")] },
    { provider: "Zendesk", class: "hosted", out_rule: null, hosts: [
      tpHost("help.acme.example", ["acme.zendesk.com"], "216.198.54.1"),
      tpHost("support.acme.example", ["acme.zendesk.com"], "216.198.54.1"),
      tpHost("kb.acme.example", ["acme-kb.zendesk.com"], "216.198.53.1")] },
    { provider: "Unknown third party", class: "unknown", out_rule: null, hosts: [
      tpHost("careers.acme.example", ["acme.jobs-hosting.example"], "198.51.100.140"),
      tpHost("promo.acme.example", ["lb-7731.pagehost.example", "edge-3.pagehost.example"], "198.51.100.88")] },
    { provider: "Heroku", class: "hosted", out_rule: null, hosts: [
      tpHost("legacy-app.acme.example", ["acme-legacy.herokuapp.com"], "54.83.1.10", "skip", "remembered_provider")] },
    { provider: "GitHub Pages", class: "hosted", out_rule: null, hosts: [
      tpHost("docs.acme.example", ["acme.github.io"], "185.199.108.153", "probe", "remembered_host")] },
  ],
  remembered: [
    { id: 1, match_kind: "provider", value: "Heroku", decision: "skip", decided_by: "pentester", decided_at: now - 7 * 86400 },
    { id: 2, match_kind: "host", value: "docs.acme.example", decision: "probe", decided_by: "pentester", decided_at: now - 7 * 86400 },
    { id: 3, match_kind: "provider", value: "Cloudflare Pages", decision: "probe", decided_by: "pentester", decided_at: now - 14 * 86400 },
  ],
};

const logLines = (): LogLine[] => LOG.map(([tool, level, msg], i) => ({ t: (now - 600 + i * 20) * 1000, tool, level, msg }));
const PROFILES: ProfileView[] = [
  { name: "default", label: "Default", hint: "subfinder with default sources, dnsx, then httpx on ports 80 and 443.", kv: [["Sources", "Default (no -all)"], ["Bruteforce", "Off, not available yet"], ["Ports", "80,443"], ["dnsx", "50 threads, 300/s"], ["httpx", "25 threads, 100/s, 10 s timeout"], ["Redirects", "Recorded, never followed"]] },
  { name: "passive", label: "Passive only", hint: "subfinder and dnsx only. No HTTP request is sent to the target.", kv: [["Sources", "Default (no -all)"], ["Bruteforce", "Off, not available yet"], ["Ports", "None, probe is off"], ["dnsx", "50 threads, 300/s"], ["httpx", "Off"], ["Redirects", "Not applicable"]] },
  { name: "thorough", label: "Thorough", hint: "All passive sources and a wider port list. Slower and louder.", kv: [["Sources", "All (-all)"], ["Bruteforce", "Off, not available yet"], ["Ports", "80,443,8080,8443,8000,8888,3000,5000,9443"], ["dnsx", "50 threads, 300/s"], ["httpx", "25 threads, 100/s, 10 s timeout"], ["Redirects", "Recorded, never followed"]] },
];

// Mirrors keys::mask: the last four characters of a long key, nothing of a short one.
const mask = (k: string) => `${/^[A-Za-z]{2,5}_/.exec(k)?.[0] ?? ""}${"•".repeat(8)}${k.length >= 16 ? k.slice(-4) : ""}`;
const roots = (rules: Rule[]) =>
  [...new Set(rules.filter((r) => r.effect === "in" && (r.kind === "domain" || r.kind === "wildcard")).map((r) => r.normalized.replace(/^\*\./, "")))]
    .filter((r, _, all) => !all.some((o) => o !== r && r.endsWith(`.${o}`)))
    .sort();

function activeView(): ActiveEngagement | null {
  const e = st.engagements.find((x) => x.id === st.active);
  if (!e) return null;
  return {
    engagement: e,
    attestation: { by: "pentester", first_at: e.created_at, at: e.created_at },
    folder: `C:\\Users\\pentester\\AppData\\Roaming\\Reconio\\engagements\\${e.id}`,
    size_bytes: 196608,
    rule_count: st.rules[e.id]?.length ?? 0,
    // ?integrity=damaged: the engagement failed its integrity check and is open read-only (NFR-R3).
    integrity: new URLSearchParams(location.search).get("integrity") === "damaged"
      ? { detail: "Tree 4 page 11 cell 3: invalid page number 902", backups: 1 }
      : null,
  };
}

function preview(inText: string, outText: string, fresh: boolean): Preview {
  const saved = fresh || !st.active ? [] : st.rules[st.active] ?? [];
  const rules: PreviewRule[] = [];
  const invalid: Preview["invalid"] = [];
  const hints: Hint[] = [];
  for (const [text, source] of [[inText, "in"], [outText, "out"]] as const) {
    text.split("\n").forEach((line, i) => {
      const t = line.replace(/#.*/, "").trim().replace(/^[-*•]\s+/, "");
      if (!t) return;
      const n = normalize(t);
      if (!/^[a-z0-9*_.:-]+(\/\d+)?$/.test(n.value) || !n.value.includes(".")) {
        invalid.push({ source, line: i + 1, text: t, reason: "Not a valid domain name" });
        return;
      }
      const kind = kindOf(n.value);
      const existing = saved.some((r) => r.normalized === n.value && r.effect === source);
      rules.push({ kind, effect: source, pattern: t, normalized: n.value, source, line: i + 1, dropped_path: n.path, existing });
      if (n.path) {
        hints.push({ code: "path_ignored", rule: t, effect: source, host: n.value, message: `Path ${n.path} ignored. Reconio checks whole hosts, so this rule is wider than the program's.`, action: null });
      }
      if (kind === "wildcard" && source === "out") {
        const base = n.value.slice(2);
        hints.push({
          code: "base_still_in_scope", rule: t, effect: source, host: base,
          message: `${base} itself is still in scope. ${n.value} excludes only its subdomains.`,
          action: { label: "Exclude it too", pattern: base, effect: "out", replace: null },
        });
      }
    });
  }
  return { rules, invalid, hints, roots: roots([...saved, ...rules.map((r) => ({ ...r, id: null, note: null }))]) };
}

const ok = (tool: ToolStatus["tool"], v: string): ToolStatus => ({
  tool, path: `C:\\Program Files\\Reconio\\${tool}.exe`, expected_version: v, detected_version: v, state: "ok", problem: null,
  origin: ({ pack: "tool_pack", custom: "custom" } as const)[new URLSearchParams(location.search).get("origin") ?? ""] ?? "bundled",
});

// ---------- terms, privacy, keychain, resolvers, updates (PRD 15.3, SET-02, SET-04, SET-08, UPD) ----------
const query = new URLSearchParams(location.search);
const TERMS_VERSION = "0.1-placeholder";
const TERMS_TEXT = "## Authorized testing only\nReconio is for recon on systems you own or have written permission to test. Add only targets that are in the scope of an engagement you are authorized to test.\n\n## What Reconio does and does not do\nReconio runs subfinder, dnsx and httpx on your computer, against the scope you set. Targets and results stay on your computer.\n\n## Your keys and your data\nYou supply your own API keys. Nothing else leaves your computer unless you turn it on in Settings, Privacy.\n\n## No warranty\nReconio is provided as it is, without warranty of any kind.\n";
let accepted: { version: string; at: number } | null =
  query.get("terms") === "new" ? null : query.get("terms") === "changed" ? { version: "0.0-older", at: now - 86400 * 30 } : { version: TERMS_VERSION, at: now - 86400 };
const termsView = () => ({
  version: TERMS_VERSION, text: TERMS_TEXT, placeholder: true,
  accepted_version: accepted?.version ?? null, accepted_at: accepted?.at ?? null, needs_acceptance: accepted?.version !== TERMS_VERSION,
});
let sessionOnly = false;
const keychainGone = query.get("keychain") === "none";
if (keychainGone) st.keys = {};
const keyTestMode = query.get("keytest");
if (keyTestMode && !keychainGone) st.keys = { github: "ghp_abcdefghijklmnop3f2a", securitytrails: "st_0123456789abcdefWXYZ", virustotal: "vt_0123456789abcdefQRST" };
const keyStorage = () => keychainGone && !sessionOnly
  ? { kind: "unavailable", os_name: "the Secret Service keyring", can_use_session_only: true, message: "the Secret Service keyring is not available, so Reconio cannot save keys. Reconio never stores keys in plain text. Start a keyring such as GNOME Keyring or KWallet and reopen Reconio, or keep keys for this session only: they are held in memory and are gone when you close Reconio." }
  : sessionOnly
    ? { kind: "session_only", os_name: "the Secret Service keyring", can_use_session_only: false, message: "Keys are held in memory for this session only. They are gone when you close Reconio, and Reconio never writes them to disk." }
    : { kind: "os_keychain", os_name: "Windows Credential Manager", can_use_session_only: false, message: "Keys are saved in Windows Credential Manager. They never reach the engagement database, logs, exports or crash reports." };
const destinations = () => [
  { id: "update_check", name: "Reconio update service", host: null, purpose: "Checks whether a newer Reconio exists, and downloads it.", sends: "The Reconio version and your operating system. Nothing about engagements, targets or results.", switch: "Check for updates", state: "not_set_up" },
  { id: "tool_pack", name: "Tool pack service", host: null, purpose: "Checks for and downloads newer builds of subfinder, dnsx and httpx.", sends: "The tool names and versions you have, and your operating system.", switch: "Check for updates", state: "not_set_up" },
  { id: "crash_reports", name: "Crash report service", host: null, purpose: "Receives crash reports.", sends: "The crash report, with host names, URLs, IP addresses, folder paths and keys removed.", switch: "Send crash reports", state: "not_set_up" },
  { id: "usage_statistics", name: "Usage statistics service", host: null, purpose: "Receives anonymous counts of which features are used.", sends: "Feature counts. No targets, results or identifiers.", switch: "Send anonymous usage statistics", state: "not_set_up" },
  { id: "resolvers", name: "The resolvers in your list", host: null, purpose: "Test resolvers sends one DNS question, for example.com, to each resolver in Settings → Resolvers.", sends: "One DNS question for example.com. No target names.", switch: null, state: "on_request" },
  { id: "key_test", name: "The passive source behind a key you test", host: null, purpose: "Test key makes subfinder ask that one source's own API for subdomains of example.com, using only that key. It runs only when you press Test.", sends: "The key you are testing, to its own source, and the reserved name example.com. No target names. It does not depend on Check for updates.", switch: null, state: "on_request" },
  { id: "passive_sources", name: "The passive sources you enable in subfinder", host: null, purpose: "subfinder asks them for subdomains of your root domains.", sends: "The root domains being enumerated, and your API key for that source.", switch: null, state: "during_runs" },
];
const updateStatus = () => ({
  state: "not_configured", current_version: "0.1.0", available_version: null, notes: null, run_active: false,
  message: "Updates are not set up in this build.",
});
const LICENSE = "MIT License\n\nCopyright (c) 2021 ProjectDiscovery, Inc.\n\nPermission is hereby granted, free of charge, to any person obtaining a copy\nof this software and associated documentation files (the \"Software\"), to deal\nin the Software without restriction, including without limitation the rights\nto use, copy, modify, merge, publish, distribute, sublicense, and/or sell\ncopies of the Software, and to permit persons to whom the Software is\nfurnished to do so, subject to the following conditions:\n\nThe above copyright notice and this permission notice shall be included in all\ncopies or substantial portions of the Software.\n\nTHE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR\nIMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,\nFITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.";
const SILENT = new Set(["8.8.4.4"]);

// ---------- results (RES) ----------
// About 1,300 seeded names for acme.example, deterministic, so sorting and paging can be checked.
const LABELS = ["api", "admin", "app", "auth", "beta", "blog", "cdn", "ci", "dev", "docs", "git", "grafana", "help", "img", "jira", "kb", "login", "mail", "media", "portal", "shop", "sso", "stage", "static", "store", "vpn", "www", "careers", "promo", "files"];
const SRC = ["crtsh", "github", "chaos", "virustotal", "securitytrails"];
const TECH = [["Nginx"], ["Nginx", "React"], ["Cloudflare"], ["Apache", "PHP"], ["Envoy"], [], ["Next.js", "Vercel"], ["IIS", "ASP.NET"],
  ["Nginx:1.18.0", "PHP:7.4.3", "WordPress:6.2", "jQuery:3.5.1", "HSTS", "Cloudflare", "Google Tag Manager", "Yoast SEO:21.1"]];
// 13 entries, so a null status lands on rows the generator keeps (it skips every third name).
const STATUS = [200, 200, 200, 200, 200, 301, 302, 401, 403, 404, 500, 503, null];
const TP: Record<string, string> = { shop: "Shopify", help: "Zendesk", careers: "unknown" };
type Res = { subs: SubRow[]; resolved: ResolvedRow[]; live: LiveRow[] };
/** RES-07: every sixth host was first seen in the latest completed run. The inspector's host detail agrees.
 *  The remainder 4 keeps them among the hosts that also answer over HTTP (a host with i % 3 === 2 has no
 *  Live row), so new:true matches rows in every view. */
const isNew = (i: number) => i % 6 === 4;
const RES: Res = (() => {
  const out: Res = { subs: [], resolved: [], live: [] };
  for (let i = 0; i < 1284; i++) {
    const label = LABELS[i % LABELS.length];
    const host = `${label}${i < LABELS.length ? "" : `-${Math.floor(i / LABELS.length)}`}.acme.example`;
    const resolved = i % 10 < 7;
    const wildcard = resolved && i % 37 === 0;
    const third = i < LABELS.length ? TP[label] ?? null : null;
    const seen = now - 86400 * 3 + i * 41;
    out.subs.push({
      id: i + 1, host, sources: SRC.filter((_, k) => (i + k) % 3 === 0 || k === i % 5), resolved, wildcard,
      pending: !resolved && i % 53 === 1, third_party: third, first_seen_at: seen, last_seen_at: seen + 3600, new: isNew(i),
    });
    if (!resolved || wildcard) continue;
    const ip = `203.0.113.${(i * 7) % 250 + 1}`;
    out.resolved.push({
      id: i + 1, host, a: [ip], aaaa: i % 5 === 0 ? [`2001:db8::${i.toString(16)}`] : [],
      cname: third === "Shopify" ? ["acme-shop.myshopify.com", "shops.myshopify.com"] : third === "Zendesk" ? ["acme.zendesk.com"] : i % 9 === 0 ? [`${label}.cdn.example`] : [],
      third_party: third, first_seen_at: seen, new: isNew(i),
    });
    if (i % 3 === 2) continue;
    const status = STATUS[i % STATUS.length];
    out.live.push({
      id: i + 1, subdomain_id: i + 1, host, url: `https://${host}`, status,
      title: status == null ? null : status === 403 ? "403 Forbidden" : i % 4 === 0 ? null : `${label[0].toUpperCase()}${label.slice(1)} · Acme`,
      tech: status == null ? [] : TECH[i % TECH.length], server: status == null ? null : i % 4 === 0 ? "cloudflare" : "nginx",
      ip, length: status == null ? null : 900 + ((i * 131) % 40000), time_ms: status == null ? null : 40 + ((i * 17) % 900),
      error: status == null ? "timeout" : null, cdn: i % 4 === 0 && status != null ? "cloudflare" : null, location: status === 301 || status === 302 ? `https://www.acme.example/${label}` : null,
      content_type: status == null ? null : "text/html; charset=utf-8", new: isNew(i),
    });
    // Some hosts answer on a second port too: the inspector lists every response.
    if (i % 11 === 0 && status != null) {
      out.live.push({
        id: 100000 + i, subdomain_id: i + 1, host, url: `https://${host}:8443`, status: 401, title: "Admin console",
        tech: ["Grafana:9.5.2", "Go"], server: null, ip, length: 1210, time_ms: 88, error: null, cdn: null, location: null,
        content_type: "text/html", new: isNew(i),
      });
    }
  }
  return out;
})();

function sortKey(col: SortCol, r: any): string | number | null {
  switch (col) {
    case "host": return r.host;
    case "url": return r.url;
    case "sources": return r.sources.length;
    case "resolved": return r.resolved ? 1 : 0;
    case "first_seen": return r.first_seen_at;
    case "last_seen": return r.last_seen_at;
    case "a": return r.a[0] ?? null;
    case "aaaa": return r.aaaa[0] ?? null;
    case "cname": return r.cname[0] ?? null;
    case "records": return r.a.length + r.aaaa.length + r.cname.length;
    case "status": return r.status;
    case "title": return r.title?.toLowerCase() ?? null;
    case "tech": return r.tech.length ? r.tech.join(",").toLowerCase() : null;
    case "server": return r.server;
    case "ip": return r.ip;
    case "length": return r.length;
    case "time": return r.time_ms;
  }
}

// A small stand-in for the Rust filter (src-tauri/src/results/filter.rs): enough of §13 to drive
// the filter bar. The Rust tests cover the language itself.
const FIELDS: Record<string, View[]> = {
  host: ["subdomains", "resolved", "live"], new: ["subdomains", "resolved", "live"],
  status: ["live"], title: ["live"], tech: ["live"], server: ["live"], port: ["live"], scheme: ["live"], cdn: ["live"], error: ["live"],
  ip: ["resolved", "live"], cname: ["resolved"], source: ["subdomains"], wildcard: ["subdomains"], thirdparty: ["subdomains", "resolved"],
};
type Term = { neg: boolean; field: string | null; vals: string[] };

/** An IP address or CIDR range as [bits, prefix, address]: IPv4 as 32 bits, IPv6 as 128. */
function parseNet(v: string): { bits: number; prefix: number; addr: bigint } | null {
  const [a, p, extra] = v.split("/");
  if (extra !== undefined) return null;
  let addr: bigint, bits: number;
  if (/^\d{1,3}(\.\d{1,3}){3}$/.test(a)) {
    const o = a.split(".").map(Number);
    if (o.some((n) => n > 255)) return null;
    addr = o.reduce((n, x) => (n << 8n) | BigInt(x), 0n);
    bits = 32;
  } else if (a.includes(":") && /^[0-9a-f:]+$/i.test(a) && a.split("::").length <= 2) {
    const [head, tail] = a.split("::");
    const h = head ? head.split(":") : [];
    const t = tail ? tail.split(":") : [];
    const mid = a.includes("::") ? Array(8 - h.length - t.length).fill("0") : [];
    const g = [...h, ...mid, ...t];
    if (g.length !== 8 || g.some((x) => x === "" || x.length > 4)) return null;
    addr = g.reduce((n, x) => (n << 16n) | BigInt(parseInt(x, 16)), 0n);
    bits = 128;
  } else return null;
  const prefix = p === undefined ? bits : Number(p);
  if (!Number.isInteger(prefix) || prefix < 0 || prefix > bits || (p !== undefined && !/^\d+$/.test(p))) return null;
  return { bits, prefix, addr };
}
/** True when `ip` lies inside the network `net` (an address alone is a network of one). */
function inNet(ip: string, net: string): boolean {
  const n = parseNet(net), x = parseNet(ip);
  if (!n || !x || n.bits !== x.bits) return false;
  const shift = BigInt(n.bits - n.prefix);
  return n.addr >> shift === x.addr >> shift;
}
const portOf = (url: string) => { const u = new URL(url); return u.port ? Number(u.port) : u.protocol === "https:" ? 443 : 80; };
function mockFilter(view: View, q: string): Term[] | FilterError {
  const terms: Term[] = [];
  const re = /(\S+)/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(q))) {
    let tok = m[1];
    const pos = m.index;
    const neg = tok[0] === "-" || tok[0] === "!";
    if (neg) tok = tok.slice(1);
    const f = /^([a-z]+):(.*)$/i.exec(tok);
    if (!f) { terms.push({ neg, field: null, vals: [tok.replace(/"/g, "").toLowerCase()] }); continue; }
    const field = f[1].toLowerCase();
    const at = pos + (neg ? 1 : 0);
    if (!FIELDS[field]) return { pos: at, len: field.length + 1, message: `There is no field called "${field}".` };
    if (!FIELDS[field].includes(view)) return { pos: at, len: field.length + 1, message: `"${field}" works in another view.` };
    if (!f[2]) return { pos: at, len: field.length + 1, message: `Expected a value after "${field}:".` };
    const vals = f[2].replace(/"/g, "").toLowerCase().split(",");
    const badValue = (value: string, hint: string): FilterError => ({ pos: at + field.length + 1, len: f[2].length, message: `"${value}" isn't a valid ${field} value. ${hint}` });
    if (field === "ip") { const bad = vals.find((v) => !parseNet(v)); if (bad !== undefined) return badValue(bad, "Use an IP address like 203.0.113.5 or a CIDR range like 203.0.113.0/24."); }
    if (field === "port") { const bad = vals.find((v) => !/^\d+$/.test(v) || Number(v) < 1 || Number(v) > 65535); if (bad !== undefined) return badValue(bad, "Use a port number from 1 to 65535."); }
    if (field === "scheme") { const bad = vals.find((v) => v !== "http" && v !== "https"); if (bad !== undefined) return badValue(bad, "Use http or https."); }
    if (field === "status" && vals.some((v) => !/^([1-5]xx|[1-5]\d\d|err)$/.test(v))) {
      return { pos: at + field.length + 1, len: f[2].length, message: `"${f[2]}" isn't a valid status value. Use a status code like 200, a class like 2xx, a range like 400-499, or err for no response.` };
    }
    terms.push({ neg, field, vals });
  }
  return terms;
}
function keeps(r: any, t: Term): boolean {
  const has = (s: string | null | undefined, v: string) => !!s && s.toLowerCase().includes(v);
  const any = t.vals.some((v) => {
    switch (t.field) {
      case null: return has(r.host, v) || has(r.title, v);
      case "host": return v.includes("*") ? new RegExp(`^${v.replace(/\./g, "\\.").replace(/\*/g, ".*")}$`).test(r.host) : r.host === v;
      case "status": return v === "err" ? r.status == null : v.endsWith("xx") ? r.status != null && Math.floor(r.status / 100) === Number(v[0]) : r.status === Number(v);
      case "title": return has(r.title, v);
      case "server": return has(r.server, v);
      case "tech": return r.tech.some((x: string) => has(x, v));
      case "source": return r.sources.includes(v);
      case "cname": return r.cname.some((x: string) => has(x, v));
      // An address or a CIDR range: the row's IP, or any A or AAAA record of a resolved host, lies inside it.
      case "ip": return (r.ip ? [r.ip] : [...(r.a ?? []), ...(r.aaaa ?? [])]).some((x: string) => inNet(x, v));
      case "port": return !!r.url && portOf(r.url) === Number(v);
      case "scheme": return !!r.url && new URL(r.url).protocol === `${v}:`;
      case "error": return !!r.error && String(r.error).toLowerCase() === v;
      case "wildcard": return String(!!r.wildcard) === v;
      case "thirdparty": return v === "true" ? !!r.third_party : v === "false" ? !r.third_party : has(r.third_party, v);
      case "cdn": return v === "true" ? !!r.cdn : v === "false" ? !r.cdn : has(r.cdn, v);
      // New in the last run: the flag each row carries, as the table shows it (RES-07).
      case "new": return String(!!r.new) === v;
      default: return true;
    }
  });
  return t.neg ? !any : any;
}

// RES-10: ?grow=1 makes a run add rows while the test goes on: 900 at first, then 8 a second. Rows
// come in the order of their host's id, so a snapshot is "every row up to this id", as in Rust.
const grow = new URLSearchParams(location.search).get("grow") === "1";
const startedAt = Date.now();
const newest = () => (grow ? Math.min(RES.subs.length, 900 + Math.floor((Date.now() - startedAt) / 125)) : RES.subs.length);
const seqOf = (r: { id: number; subdomain_id?: number }) => r.subdomain_id ?? r.id;

/** The rows of a view at a snapshot, filtered and in order. */
function matching(view: View, filter: string, sort: ResultsQuery["sort"], snapshot: number) {
  const has = st.active === "e-acme" && runParam !== "none";
  const everything: any[] = !has ? [] : (view === "subdomains" ? RES.subs : view === "resolved" ? RES.resolved : RES.live).filter((r) => seqOf(r) <= snapshot);
  const terms = mockFilter(view, filter ?? "");
  if (!Array.isArray(terms)) fail(`The filter has an error: ${terms.message}`);
  const all = everything.filter((r) => terms.every((t) => keeps(r, t)));
  const tie = (r: any) => (view === "live" ? r.url : r.host);
  const rows = [...all].sort((x, y) => {
    if (sort) {
      const a = sortKey(sort.col, x), b = sortKey(sort.col, y);
      if (a == null || b == null) { if (a !== b) return a == null ? 1 : -1; }
      else if (a !== b) return (a < b ? -1 : 1) * (sort.desc ? -1 : 1);
    }
    return (tie(x) < tie(y) ? -1 : 1) * (sort?.desc ? -1 : 1);
  });
  return { rows, unfiltered: everything.length };
}

/** A view's rows that its filter keeps, in the view's natural order, as an export reads them. */
function filtered(view: View, filter: string, asOf?: number | null) {
  return { all: matching(view, filter, null, asOf ?? newest()).rows };
}

function resultsPage(q: ResultsQuery) {
  const snapshot = q.as_of ?? newest();
  const { rows, unfiltered } = matching(q.view, q.filter, q.sort, snapshot);
  return { total: rows.length, unfiltered, hidden: HIDDEN, snapshot, rows: { view: q.view, rows: rows.slice(q.offset, q.offset + Math.max(1, Math.min(q.limit, 1000))) } };
}

// RES-08: the text Rust builds for the clipboard, from the same rows the table pages through.
const ipKey = (ip: string) => (ip.includes(":") ? `1${ip}` : `0${ip.split(".").map((n) => n.padStart(3, "0")).join(".")}`);
function resultsCopy(a: { view: View; filter: string; what: "hosts" | "urls" | "ips"; selection: { kind: "all" | "ids" | "except"; ids?: number[] }; asOf: number | null }) {
  if (a.what === "urls" && a.view !== "live") fail(`URLs can't be copied from ${a.view}.`);
  if (a.what === "ips" && a.view === "subdomains") fail("IPs can't be copied from subdomains.");
  const ids = new Set(a.selection.ids ?? []);
  const rows = matching(a.view, a.filter, null, a.asOf ?? newest()).rows.filter((r) => a.selection.kind === "all" || (a.selection.kind === "ids") === ids.has(r.id));
  const values = rows.flatMap((r) => (a.what === "hosts" ? [r.host] : a.what === "urls" ? [r.url] : a.view === "live" ? (r.ip ? [r.ip] : []) : [...r.a, ...r.aaaa]));
  const lines = [...new Set<string>(values)];
  lines.sort(a.what === "ips" ? (x, y) => (ipKey(x) < ipKey(y) ? -1 : 1) : undefined);
  return { text: lines.join("\n"), count: lines.length };
}

// RES-05: saved filters, per view. The same checks as results/saved.rs.
type Saved = { id: number; view: View; name: string; query: string };
const SAVED: Saved[] = [];
let nextSaved = 1;
function savedSave(a: { view: View; name: string; query: string }) {
  const name = a.name.trim(), query = a.query.trim();
  if (!name) fail("Enter a name for the filter.");
  if ([...name].length > 80) fail("Use at most 80 characters for the name.");
  if ([...name].some((c) => /\p{Cc}/u.test(c))) fail("The name can't contain line breaks or other control characters.");
  if (!query) fail("Type a filter first. An empty filter has nothing to save.");
  const t = mockFilter(a.view, query);
  if (!Array.isArray(t)) fail(`The filter has an error: ${t.message}`);
  if (SAVED.some((x) => x.view === a.view && x.name.toLowerCase() === name.toLowerCase())) throw { code: "name_taken", message: `A saved filter called ${name} already exists. Choose another name.` };
  if (SAVED.filter((x) => x.view === a.view).length >= 200) fail("A view can keep 200 saved filters. Delete one first.");
  const f = { id: nextSaved++, view: a.view, name, query };
  SAVED.push(f);
  return { id: f.id, name, query };
}

// RES-02: column layouts, per view. The same checks as results/layout.rs.
const COLUMNS: Record<View, string[]> = {
  subdomains: ["host", "sources", "resolved", "first", "last", "notes"],
  resolved: ["host", "a", "aaaa", "cname", "records", "first", "notes"],
  live: ["host", "status", "title", "tech", "server", "ip", "length", "time", "notes"],
};
type Layout = { columns: { id: string; hidden: boolean; width: number | null }[] };
const LAYOUTS: Partial<Record<View, Layout>> = {};
function layoutSet(view: View, layout: Layout): Layout {
  const known = COLUMNS[view];
  const seen = new Set<string>();
  const columns = layout.columns.map((c) => {
    if (!known.includes(c.id)) fail(`This view has no column called ${c.id}.`);
    if (seen.has(c.id)) fail(`The column ${c.id} is listed twice.`);
    if (c.hidden && c.id === known[0]) fail("The host column can't be hidden.");
    seen.add(c.id);
    return { ...c, width: c.width == null ? null : Math.min(800, Math.max(60, c.width)) };
  });
  for (const id of known) if (!seen.has(id)) columns.push({ id, hidden: false, width: null });
  return (LAYOUTS[view] = { columns });
}

// ---------- export (EXP) ----------
// Test switches: ?hidden=N says N hosts are hidden by scope (SCOPE-07); ?bigexport=1 makes every
// export longer than the clipboard takes (EXP-06); ?save=cancel closes the save dialog without a file.
const HIDDEN = Number(query.get("hidden") ?? 0);
const BIG_EXPORT = query.get("bigexport") === "1";
const SAVE_CANCELS = query.get("save") === "cancel";
/** Rust's CLIPBOARD_MAX_LINES. */
const CLIPBOARD_MAX_LINES = 50_000;
// A small stand-in for src-tauri/src/export: enough to drive the screen. The Rust tests cover
// every preset and format exactly.
type Cell = string | number | null;
function exportTable(s: ExportSpec): { head: string[]; rows: Cell[][]; pending: number } {
  const shown = filtered(s.view, s.filter, s.as_of).all;
  // Hosts still waiting for a scope decision are shown in the view and never exported.
  const pending = s.view === "subdomains" ? shown.filter((r) => r.pending).length : 0;
  const all = s.view === "subdomains" ? shown.filter((r) => !r.pending) : shown;
  return { ...exportShape(s, all), pending };
}
function exportShape(s: ExportSpec, all: any[]): { head: string[]; rows: Cell[][] } {
  const byFirst = (a: Cell[], b: Cell[]) => (String(a[0]) < String(b[0]) ? -1 : 1);
  if (s.preset === "hosts") return { head: ["host"], rows: [...new Set<string>(all.map((r) => r.host))].sort().map((h) => [h]) };
  if (s.preset === "urls" || s.preset === "nuclei") {
    const live = (s.preset === "nuclei" ? all.filter((r) => r.status != null) : all) as LiveRow[];
    return { head: ["url"], rows: live.map((r) => [r.url]).sort(byFirst) };
  }
  if (s.view === "live") return { head: ["url", "host", "status", "title", "server", "ip"], rows: (all as LiveRow[]).map((r) => [r.url, r.host, r.status, r.title, r.server, r.ip]) };
  if (s.view === "resolved") return { head: ["host", "a", "aaaa", "cname"], rows: (all as ResolvedRow[]).map((r) => [r.host, r.a.join(";"), r.aaaa.join(";"), r.cname.join(";")]) };
  return { head: ["host", "sources", "resolved", "wildcard"], rows: (all as SubRow[]).map((r) => [r.host, r.sources.join(";"), String(r.resolved), String(r.wildcard)]) };
}

function exportLines(s: ExportSpec): { lines: string[]; records: number; name: string; pending: number } {
  const { head, rows, pending } = exportTable(s);
  const text = (v: Cell) => (v == null ? "" : String(v));
  const csv = (v: Cell) => (/[",\n]/.test(text(v)) ? `"${text(v).replace(/"/g, '""')}"` : text(v));
  const obj = (r: Cell[]) => JSON.stringify(Object.fromEntries(head.map((h, i) => [h, r[i]])));
  const lines =
    s.format === "txt" ? rows.map((r) => text(r[0]))
    : s.format === "csv" ? [head.join(","), ...rows.map((r) => r.map(csv).join(","))]
    : s.format === "jsonl" ? rows.map(obj)
    : s.format === "md" ? [`| ${head.join(" | ")} |`, `|${head.map(() => "---|").join("")}`, ...rows.map((r) => `| ${r.map(text).join(" | ")} |`)]
    : ["{", '  "meta": {', '    "engagement": "acme.example",', `    "view": "${s.view}",`, `    "preset": "${s.preset}",`, `    "filter": ${JSON.stringify(s.filter)},`, `    "exported_at": "${new Date().toISOString()}",`, '    "reconio": "0.1.0"', "  },", '  "rows": [', ...rows.map((r, i) => `    ${obj(r)}${i < rows.length - 1 ? "," : ""}`), "  ]", "}"];
  return { lines, records: rows.length, name: `acme.example-${s.view}-${s.preset}.${s.format}`, pending };
}

/** RES-06: everything the mock knows about one host. */
function hostDetail(id: number) {
  const s = RES.subs.find((x) => x.id === id);
  if (!s || st.active !== "e-acme") throw { code: "not_found", message: "This host is no longer in the engagement. It may have been removed by a scope change." };
  const r = RES.resolved.find((x) => x.id === id);
  const target = r?.cname[r.cname.length - 1] ?? null;
  return {
    id, host: s.host, sources: s.sources, resolved: s.resolved, wildcard: s.wildcard, pending: s.pending, new: isNew(id - 1),
    a: r?.a ?? [], aaaa: r?.aaaa ?? [], cname: r?.cname ?? [],
    http: RES.live.filter((x) => x.subdomain_id === id).sort((x, y) => (x.url < y.url ? -1 : 1)),
    third_party: s.third_party
      ? { provider: s.third_party, target, decision: s.third_party === "Shopify" ? "probe" : "held", how: s.third_party === "Shopify" ? "host" : null, decided_by: s.third_party === "Shopify" ? "pentester" : null, decided_at: s.third_party === "Shopify" ? now - 7200 : null }
      : null,
    first_seen_at: s.first_seen_at, last_seen_at: s.last_seen_at, first_seen_run: 3, last_seen_run: 4,
  };
}

// ?fail=...: the call keeps failing (the app asks twice in development, with StrictMode) until a
// scenario calls window.__mock.heal(), as a retry would find the problem gone.
let healed = false;

// Test hook for the render-count scenario: pushes `batches` run:log batches of `per` lines each
// for run 4, `gap` ms apart, and resolves after the last one (the core sends up to 20 a second).
(window as unknown as { __mock: unknown }).__mock = {
  heal() { healed = true; },
  /** Removes every probed URL, so "Open in browser" on one already shown finds nothing. */
  dropAllLive() { RES.live.length = 0; },
  async streamLog(batches: number, per: number, gap: number) {
    let n = 0;
    for (let b = 0; b < batches; b++) {
      const lines: LogLine[] = Array.from({ length: per }, () => ({ t: Date.now(), tool: "httpx", level: "info", msg: `https://h${n++}.acme.example 200 [Acme] nginx` }));
      await emit("run:log", { engagement_id: "e-acme", run_id: 4, lines });
      await new Promise((r) => setTimeout(r, gap));
    }
  },
};

function fail(message: string): never {
  throw { code: "invalid", message };
}

const SLOW = new Set(["terms_accept", "engagement_create", "saved_filter_save"]);
// eslint-disable-next-line @typescript-eslint/no-explicit-any
export function handler(cmd: string, a: any = {}): unknown {
  if (query.get("slow") !== "1" || !SLOW.has(cmd)) return answer(cmd, a);
  return new Promise((resolve, reject) => setTimeout(() => { try { resolve(answer(cmd, a)); } catch (e) { reject(e); } }, 700));
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
function answer(cmd: string, a: any = {}): unknown {
  // ?fail=terms|engagements: that startup call fails until healed.
  const failing = query.get("fail");
  if ((cmd === "terms_get" && failing === "terms") || (cmd === "engagement_list" && failing === "engagements")) {
    if (!healed) {
      throw { code: "io", message: cmd === "terms_get" ? "The terms could not be read from the app data. Check that the Reconio folder is not locked by another program, then retry." : "The engagement list could not be read. The database is busy; retry in a moment." };
    }
  }
  switch (cmd) {
    case "terms_get": return termsView();
    case "terms_accept": {
      if (a.version !== TERMS_VERSION) fail("The terms changed while this screen was open. Read the current terms and accept again.");
      accepted = { version: TERMS_VERSION, at: Math.floor(Date.now() / 1000) };
      return termsView();
    }
    case "privacy_destinations": return destinations();
    case "licenses_list": return ["subfinder", "dnsx", "httpx"].map((tool) => ({ tool, license: "MIT", holder: "ProjectDiscovery, Inc.", source: `https://github.com/projectdiscovery/${tool}`, text: LICENSE }));
    case "keys_storage": return keyStorage();
    case "keys_use_session_only": sessionOnly = true; return keyStorage();
    case "resolvers_test": {
      const mode = query.get("resolvers");
      return (a.resolvers as string[]).map((resolver) => {
        const answered = mode === "none" ? false : mode === "partial" ? !SILENT.has(resolver) : true;
        return { resolver, answered, millis: answered ? 24 : null };
      });
    }
    case "update_status": return updateStatus();
    case "update_check": throw st.settings.privacy.check_for_updates
      ? { code: "not_configured", message: "Updates are not set up in this build." }
      : { code: "privacy_off", message: "Check for updates is off in Settings → Privacy, so Reconio made no connection." };
    case "update_install": throw { code: "not_configured", message: "Updates are not set up in this build." };
    case "onboarding_done": return st.onboarded;
    case "onboarding_complete": st.onboarded = true; return null;
    case "tools_status":
      return [ok("subfinder", "2.17.0"), ok("dnsx", "1.3.1"),
        query.get("toolbad") === "1" ? { ...ok("httpx", "1.12.0"), state: "missing", detected_version: null, problem: "httpx is missing. Reinstall Reconio or choose a tool pack." } : ok("httpx", "1.12.0")];
    case "engagement_list": return st.engagements;
    case "engagement_active": return activeView();
    case "engagement_open": st.active = a.id; return activeView();
    case "engagement_create": {
      const input = a.input;
      if (!input.authorized) fail("Confirm that you are authorized to test this scope.");
      if (st.engagements.some((e) => e.name.toLowerCase() === input.name.trim().toLowerCase())) fail(`An engagement called ${input.name} already exists. Choose another name.`);
      const e: Engagement = { id: `e-${st.engagements.length + 1}`, name: input.name.trim(), client: input.client, notes: null, created_at: now, last_opened_at: now };
      st.engagements.unshift(e);
      st.rules[e.id] = preview(input.in_text, input.out_text, true).rules.map((r) => rule(r.pattern, r.effect));
      st.active = e.id;
      return activeView();
    }
    case "engagement_update": {
      const e = st.engagements.find((x) => x.id === a.id)!;
      Object.assign(e, { name: a.name, client: a.client, notes: a.notes });
      return e;
    }
    case "engagement_delete": {
      const e = st.engagements.find((x) => x.id === a.id)!;
      if (a.typedName.trim() !== e.name) fail("The name you typed does not match. Nothing was deleted.");
      st.engagements = st.engagements.filter((x) => x.id !== a.id);
      st.active = null;
      return null;
    }
    case "scope_list": {
      const rules = st.rules[st.active ?? ""] ?? [];
      return {
        rules, roots: roots(rules),
        block: query.get("scopeblock") === "1" ? { message: "Root domain acme.example is also matched by the out-of-scope rule *.acme.example. Remove one of the two rules.", domain: "acme.example", rule: "*.acme.example" } : null,
      };
    }
    case "scope_parse_preview": return preview(a.inText, a.outText, a.fresh);
    case "scope_apply": {
      const p = preview(a.inText, a.outText, false);
      const fresh = p.rules.filter((r) => !r.existing);
      st.rules[st.active!].push(...fresh.map((r) => rule(r.pattern, r.effect)));
      return { added: fresh.length, newly_hidden: 0, shown_again: 0, hidden: HIDDEN, attestation: null };
    }
    case "scope_delete": {
      st.rules[st.active!] = st.rules[st.active!].filter((r) => r.id !== a.id);
      return { added: 0, newly_hidden: 0, shown_again: 0, hidden: HIDDEN, attestation: null };
    }
    case "scope_test": {
      const host = normalize(a.input).value;
      const rules = st.rules[st.active!] ?? [];
      const out = rules.find((r) => r.effect === "out" && (r.normalized === host || (r.kind === "wildcard" && host.endsWith(r.normalized.slice(1)))));
      const inn = rules.find((r) => r.effect === "in" && (r.normalized === host || (r.kind === "wildcard" && host.endsWith(r.normalized.slice(1)))));
      const d: Decision = out
        ? { verdict: "out", reason: "out_rule", rule: out }
        : inn
          ? { verdict: "in", reason: "in_rule", rule: inn }
          : { verdict: "pending", reason: "awaiting_ips", rule: null };
      return d;
    }
    case "scope_import": return { in_text: a.list === "in" ? a.text : "", out_text: a.list === "out" ? a.text : "", skipped: [] };
    case "program_get": return programView();
    case "program_check": return programIssues(a.input);
    case "program_set": {
      const issues = programIssues(a.input);
      if (issues.length) return { issues, program: null };
      prog = { ...a.input, headers: a.input.headers.filter((h: { name: string; value: string }) => h.name || h.value) };
      return { issues: [], program: programView() };
    }
    case "program_open_url": return null;
    case "settings_get": return st.settings;
    case "settings_set": {
      const s = a.settings as Settings;
      if (s.tools.httpx.threads > 300) fail("httpx threads must be 1 to 300.");
      st.settings = s;
      return s;
    }
    case "keys_list":
      if (keychainGone && !sessionOnly) return SOURCES.map(([source, label]): KeyStatus => ({ source, label, placeholder: "Paste API key", masked: null }));
      return SOURCES.map(([source, label]): KeyStatus => ({
        source, label, placeholder: source === "censys" ? "Paste API ID and secret as id:secret" : "Paste API key",
        masked: st.keys[source] ? mask(st.keys[source]!) : null,
      }));
    case "keys_set": st.keys[a.source] = a.value; return { source: a.source, label: a.source, placeholder: "", masked: mask(a.value) };
    case "keys_delete": st.keys[a.source] = null; return null;
    case "key_test": {
      if (keyTestMode === "busy") throw { code: "busy", message: "A run is using the passive sources right now. Wait for it to pause or finish, then test the key: both use the same provider rate limit." };
      const label = SOURCES.find(([s]) => s === a.source)?.[1] ?? a.source;
      const verdict = a.source === "securitytrails" ? "rejected" : a.source === "virustotal" ? "could_not_check" : "works";
      const reason = verdict === "could_not_check" ? `${label} did not answer in time` : null;
      // Slow enough for the busy state to be seen and measured.
      return new Promise((done) => setTimeout(() => done({ source: a.source, label, verdict, reason }), 600));
    }
    case "data_info":
      return { folder: "C:\\Users\\pentester\\AppData\\Roaming\\Reconio", engagements: st.engagements.map((e) => ({ id: e.id, name: e.name, size_bytes: 196608 })) };
    case "plugin:app|version": return "0.1.0";
    case "system_prefs": return { reduce_transparency: new URLSearchParams(location.search).get("transparency") === "reduce" };
    case "app_ready": return null;
    case "data_folder_reveal":
    case "engagement_reveal_folder": return null;
    case "run_profiles": return PROFILES;
    case "run_current": return st.active === "e-acme" ? run : null;
    case "run_history": return st.active === "e-acme" ? history() : [];
    case "run_log_tail": return logLines();
    case "run_open_log": return null;
    case "run_details": return details(a.runId);
    case "third_party_list": return runParam === "none" ? { ...tp, run_id: null, held: 0, groups: [] } : { ...tp, policy: tpPolicy };
    case "third_party_policy_get": return tpPolicy;
    case "third_party_policy_set": tpPolicy = a.policy; return tpPolicy;
    case "third_party_forget": tp.remembered = tp.remembered.filter((r) => r.id !== a.id); return null;
    case "third_party_decide": {
      const probe: string[] = [];
      for (const g of tp.groups) {
        const pd = a.providers.find((p: { provider: string }) => p.provider === g.provider)?.decision;
        for (const h of g.hosts) {
          const d = a.hosts.find((x: { host: string }) => x.host === h.host)?.decision ?? (h.decision === "held" ? pd : undefined);
          if (!d) continue;
          h.decision = d;
          h.how = "host";
          if (d === "probe") probe.push(h.host);
        }
      }
      tp.held = tp.groups.reduce((n, g) => n + g.hosts.filter((h) => h.decision === "held").length, 0);
      if (run) run = { ...run, held: tp.held };
      return probe;
    }
    case "results_query":
      if (query.get("fail") === "results" && !healed) {
        throw { code: "io", message: "The results database is busy. Retry in a moment." };
      }
      return resultsPage(a.query);
    case "results_host": return hostDetail(a.subdomainId);
    case "results_open_url":
      if (!RES.live.some((x) => x.id === a.httpId)) throw { code: "not_found", message: "This URL is no longer in the engagement." };
      return null;
    case "export_preview": {
      const { lines, records, name, pending } = exportLines(a.spec);
      return { file_name: name, lines: lines.slice(0, 50), total_lines: lines.length, records, pending, snapshot: a.spec.as_of ?? newest() };
    }
    case "export_clipboard": {
      const { lines, records } = exportLines(a.spec);
      if (!records) fail("Nothing to export. The view and its filter have no rows.");
      if ((BIG_EXPORT ? lines.length * 100 : lines.length) > CLIPBOARD_MAX_LINES) fail(`This export has more than ${CLIPBOARD_MAX_LINES.toLocaleString("en-US")} lines, which is more than the clipboard can take. Save it as a file instead.`);
      return { text: `${lines.join("\n")}\n`, records };
    }
    case "export_write": {
      const { records, name } = exportLines(a.spec);
      if (!records) fail("Nothing to export. The view and its filter have no rows.");
      // The user closed the save dialog: no file, and no error (EXP-01).
      if (SAVE_CANCELS) return { outcome: "cancelled" };
      return { outcome: "saved", path: `C:\\Users\\pentester\\Documents\\${name}`, records };
    }
    case "results_copy": return resultsCopy(a);
    case "saved_filter_list": return SAVED.filter((f) => f.view === a.view).sort((x, y) => x.name.toLowerCase().localeCompare(y.name.toLowerCase())).map(({ id, name, query }) => ({ id, name, query }));
    case "saved_filter_save": return savedSave(a);
    case "saved_filter_delete": {
      const i = SAVED.findIndex((f) => f.id === a.id);
      if (i < 0) throw { code: "not_found", message: "That saved filter no longer exists." };
      SAVED.splice(i, 1);
      return null;
    }
    case "ui_layout_get": return LAYOUTS[a.view as View] ?? { columns: COLUMNS[a.view as View].map((id) => ({ id, hidden: false, width: null })) };
    case "ui_layout_set": return layoutSet(a.view, a.layout);
    case "filter_parse": {
      const t = mockFilter(a.view, a.query);
      return Array.isArray(t) ? null : t;
    }
    case "results_counts": {
      const has = st.active === "e-acme" && runParam !== "none";
      return has
        ? { subdomains: RES.subs.length, resolved: RES.resolved.length, wildcard: RES.subs.filter((s) => s.wildcard).length, live: RES.live.length, pending: RES.subs.filter((s) => s.pending).length, hidden: HIDDEN }
        : { subdomains: 0, resolved: 0, wildcard: 0, live: 0, pending: 0, hidden: 0 };
    }
    case "run_drops": {
      if (runParam === "none" && !run) return { rows: [], total: 0, by_stage: [] };
      const rows = DROPS.filter((d) => a.filter === "all" || d.stage === a.filter).sort((x, y) => y.id - x.id);
      const by = (st: string) => DROPS.filter((d) => d.stage === st).length;
      return { rows: rows.slice(a.offset, a.offset + a.limit), total: rows.length, by_stage: [["enumerate", by("enumerate")], ["resolve", by("resolve")], ["probe", by("probe")]] };
    }
    case "run_start": {
      if (query.get("startfail") === "1") throw { code: "invalid", message: "The core refused the run: another run holds this engagement's database." };
      run = { ...runView(4, "running"), profile: a.profile };
      // ?earlylog=1: the first batch goes out before the answer, as it can in the real core.
      if (query.get("earlylog") === "1") {
        const started = run;
        emit("run:log", { engagement_id: "e-acme", run_id: 4, lines: logLines() });
        setTimeout(() => emit("run:state", started), 350);
        return new Promise((resolve) => setTimeout(() => resolve(started), 150));
      }
      // The real core streams log batches and state updates; send one of each.
      setTimeout(() => {
        emit("run:log", { engagement_id: "e-acme", run_id: 4, lines: logLines() });
        emit("run:state", run);
      }, 50);
      return run;
    }
    case "run_stop":
      if (!run) fail("No run is active in this engagement.");
      if (["paused", "interrupted", "queued"].includes(run!.state)) {
        run = { ...run!, state: "stopped", pending_chunks: [], queue_position: null };
        return run;
      }
      run = { ...run!, state: "stopping" };
      return run;
    case "run_pause":
      run = { ...run!, state: "pausing" };
      later((run = { ...runView(4, "paused") }));
      return { ...run, state: "pausing" };
    case "run_resume":
      run = { ...runView(4, "running"), failed_chunks: [] };
      return run;
    case "run_chunk_retry":
    case "run_chunk_skip":
      run = { ...run!, failed_chunks: run!.failed_chunks.filter((c) => !(c.stage === a.stage && c.seq === a.seq)) };
      return run;
    default:
      throw { code: "io", message: `The accessibility mock does not know the command ${cmd}.` };
  }
}
