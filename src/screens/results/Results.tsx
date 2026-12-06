import { useCallback, useEffect, useRef, useState } from "react";
import { Globe, List, Network, Play } from "lucide-react";
import { Screen } from "../../shell/Screen";
import type { FilterError, LiveRow, ResolvedRow, SubRow, View } from "../../ipc";
import { useEngagement } from "../../state/engagement";
import { announce } from "../../ui/a11y";
import { fmt, fmtTime } from "../../ui/format";
import { FilterBar, FilterErrorNote } from "./FilterBar";
import { ResultsTable, type Col, type Totals } from "./ResultsTable";
import { useFilter } from "./useFilter";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

const None = ({ text = "None" }: { text?: string }) => <span className="faint">{text}</span>;

const shapeOf = (s: number | null) => (s == null ? "serr" : s < 300 ? "s2xx" : s < 400 ? "s3xx" : s < 500 ? "s4xx" : "s5xx");
const ERROR_WORD: Record<string, string> = { timeout: "Timeout", reset: "Reset", tls: "TLS error", refused: "Refused", dns: "DNS error" };
function statusWord(s: number | null, error: string | null): string {
  if (s == null) return (error && ERROR_WORD[error]) ?? "No response";
  return s < 200 ? "Info" : s < 300 ? "OK" : s < 400 ? "Redirect" : s < 500 ? "Client error" : "Server error";
}

/** RES-09: a status shows its shape, its code and its class in words, never colour alone. */
export function StatusChip({ status, error }: { status: number | null; error: string | null }) {
  return <span className={`status ${shapeOf(status)}`}>{status ?? "err"} {statusWord(status, error)}</span>;
}

const providerTag = (p: string | null) => (p ? <span className="tag">{p === "unknown" ? "Third party" : p}</span> : null);

const SUB_COLS: Col<SubRow>[] = [
  { id: "host", header: "Host", sort: "host", data: true, cell: (r) => r.host, title: (r) => r.host },
  { id: "sources", header: "Sources", sort: "sources", cell: (r) => (r.sources.length ? <span className="row" style={{ gap: 4 }}>{r.sources.map((s) => <span key={s} className="tag">{s}</span>)}</span> : <None />) },
  { id: "resolved", header: "Resolved", sort: "resolved", cell: (r) => (r.resolved ? "Yes" : <None text="No" />) },
  { id: "first", header: "First seen", sort: "first_seen", data: true, cell: (r) => fmtTime(r.first_seen_at) },
  { id: "last", header: "Last seen", sort: "last_seen", data: true, cell: (r) => fmtTime(r.last_seen_at) },
  {
    id: "notes", header: "",
    cell: (r) => (
      <span className="row" style={{ gap: 4 }}>
        {r.wildcard && <span className="tag">Wildcard</span>}
        {r.pending && <span className="tag">Pending scope</span>}
        {providerTag(r.third_party)}
      </span>
    ),
  },
];

const list = (v: string[]) => (v.length ? v.join(", ") : <None />);

const RES_COLS: Col<ResolvedRow>[] = [
  { id: "host", header: "Host", sort: "host", data: true, cell: (r) => r.host, title: (r) => r.host },
  { id: "a", header: "A", sort: "a", data: true, cell: (r) => list(r.a), title: (r) => r.a.join(", ") || undefined },
  { id: "aaaa", header: "AAAA", sort: "aaaa", data: true, cell: (r) => list(r.aaaa), title: (r) => r.aaaa.join(", ") || undefined },
  { id: "cname", header: "CNAME", sort: "cname", data: true, cell: (r) => list(r.cname), title: (r) => r.cname.join(" → ") || undefined },
  { id: "records", header: "Records", sort: "records", num: true, cell: (r) => fmt(r.a.length + r.aaaa.length + r.cname.length) },
  { id: "first", header: "First seen", sort: "first_seen", data: true, cell: (r) => fmtTime(r.first_seen_at) },
  { id: "notes", header: "", cell: (r) => providerTag(r.third_party) },
];

const LIVE_COLS: Col<LiveRow>[] = [
  { id: "host", header: "URL", sort: "url", data: true, cell: (r) => r.url, title: (r) => r.url },
  { id: "status", header: "Status", sort: "status", cell: (r) => <StatusChip status={r.status} error={r.error} /> },
  { id: "title", header: "Title", sort: "title", cell: (r) => r.title || <None text={r.status == null ? "No response" : "No title"} />, title: (r) => r.title ?? undefined },
  { id: "tech", header: "Technologies", sort: "tech", cell: (r) => (r.tech.length ? r.tech.join(", ") : <None text="None found" />), title: (r) => r.tech.join(", ") || undefined },
  { id: "server", header: "Server", sort: "server", data: true, cell: (r) => r.server || <None /> },
  { id: "ip", header: "IP", sort: "ip", data: true, cell: (r) => r.ip || <None /> },
  { id: "length", header: "Length", sort: "length", num: true, cell: (r) => (r.length != null ? fmt(r.length) : "–") },
  { id: "time", header: "Time", sort: "time", num: true, cell: (r) => (r.time_ms != null ? `${fmt(r.time_ms)} ms` : "–") },
  { id: "notes", header: "", cell: (r) => (r.cdn ? <span className="tag">CDN, {r.cdn}</span> : null) },
];

type Def = {
  title: string;
  view: View;
  cols: Col<never>[];
  /** Placeholders from the mockups (subdomains.html, resolved.html, live-hosts.html). */
  placeholder: string;
  empty: { icon: typeof Globe; title: string; text: string };
};

const DEFS: Record<View, Def> = {
  subdomains: {
    title: "Subdomains", view: "subdomains", cols: SUB_COLS as Col<never>[],
    placeholder: "Filter, for example source:crtsh host:*.api.acme.example",
    empty: { icon: List, title: "No subdomains yet", text: "Run the pipeline to enumerate subdomains for the root domains in scope." },
  },
  resolved: {
    title: "Resolved", view: "resolved", cols: RES_COLS as Col<never>[],
    placeholder: "Filter, for example ip:203.0.113.0/24 cname:cloudfront",
    empty: { icon: Network, title: "No resolved hosts yet", text: "Subdomains with DNS records appear here once the resolve stage runs. Wildcard answers are hidden." },
  },
  live: {
    title: "Live hosts", view: "live", cols: LIVE_COLS as Col<never>[],
    placeholder: "Filter, for example status:2xx tech:nginx -title:\"default page\"",
    empty: { icon: Globe, title: "No live hosts yet", text: "Live hosts appear here as soon as the probe stage gets its first response. Run the pipeline to start." },
  },
};

const rowsWord = (n: number) => (n === 1 ? "row" : "rows");

// RES-01: the three results views (subdomains.html, resolved.html, live-hosts.html).
export function ResultsScreen({ view, onPipeline }: { view: View; onPipeline: () => void }) {
  const { active } = useEngagement();
  const id = active?.engagement.id ?? "";
  // Another engagement starts with its own filters and rows.
  return <ResultsView key={id} scope={id} view={view} onPipeline={onPipeline} />;
}

function ResultsView({ view, scope, onPipeline }: { view: View; scope: string; onPipeline: () => void }) {
  const d = DEFS[view];
  const [scroller, setScroller] = useState<HTMLDivElement | null>(null);
  const [totals, setTotals] = useState<Totals | null>(null);
  const f = useFilter(view, scope);
  const input = useRef<HTMLInputElement>(null);
  // Set when Enter, Escape, a chip or Clear applies a filter: the next totals are read out.
  const speak = useRef(false);
  const errorId = `filter-error-${view}`;

  const describe = useCallback(
    (t: Totals) => (f.active ? `${fmt(t.total)} of ${fmt(t.unfiltered)} ${rowsWord(t.unfiltered)} match the filter.` : `${fmt(t.total)} ${rowsWord(t.total)}, no filter.`),
    [f.active],
  );

  const onTotals = useCallback(
    (t: Totals) => {
      setTotals((o) => (o && o.total === t.total && o.unfiltered === t.unfiltered ? o : t));
      if (speak.current) {
        speak.current = false;
        announce(describe(t));
      }
    },
    [describe],
  );

  const onApplied = (e: FilterError | null, text: string) => {
    if (e) announce(`Filter error at character ${fmt(e.pos + 1)}: ${e.message}`);
    // The same filter again: no new rows come, so read out what is on screen now.
    else if (text.trim() === f.active && totals) announce(describe(totals));
    else speak.current = true;
  };

  const clear = () => void f.apply("").then((e) => onApplied(e, ""));

  // "/" jumps to the filter, as the kbd hint in the field says.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "/" || e.ctrlKey || e.metaKey || e.altKey || document.querySelector(".scrim")) return;
      const t = e.target as HTMLElement | null;
      if (t && (t.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(t.tagName))) return;
      e.preventDefault();
      input.current?.focus();
      input.current?.select();
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, []);

  const count = totals == null ? undefined : f.active ? `${fmt(totals.total)} of ${fmt(totals.unfiltered)}` : fmt(totals.total);
  return (
    <Screen
      title={d.title}
      count={count}
      tools={<FilterBar ref={input} label={d.title.toLowerCase()} placeholder={d.placeholder} chips={view === "live"} f={f} errorId={errorId} onApplied={onApplied} />}
      table={{ label: `${d.title} table`, ref: setScroller }}
    >
      {f.error && <FilterErrorNote id={errorId} text={f.text} error={f.error} />}
      <ResultsTable
        view={view}
        cols={d.cols as Col<{ id: number }>[]}
        filter={f.active}
        scroller={scroller}
        onTotals={onTotals}
        onClearFilter={clear}
        empty={{
          ...d.empty,
          action: (
            <button type="button" className={view === "live" ? "btn btn-lg" : "btn"} onClick={onPipeline}>
              {view === "live" && <Play {...ic} />}Go to pipeline
            </button>
          ),
        }}
      />
    </Screen>
  );
}
