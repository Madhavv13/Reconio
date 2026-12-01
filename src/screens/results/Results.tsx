import { useState } from "react";
import { Globe, List, Network, Play } from "lucide-react";
import { Screen } from "../../shell/Screen";
import type { LiveRow, ResolvedRow, SubRow, View } from "../../ipc";
import { fmt, fmtTime } from "../../ui/format";
import { ResultsTable, type Col } from "./ResultsTable";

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

type Def = { title: string; view: View; cols: Col<never>[]; empty: { icon: typeof Globe; title: string; text: string } };

const DEFS: Record<View, Def> = {
  subdomains: {
    title: "Subdomains", view: "subdomains", cols: SUB_COLS as Col<never>[],
    empty: { icon: List, title: "No subdomains yet", text: "Run the pipeline to enumerate subdomains for the root domains in scope." },
  },
  resolved: {
    title: "Resolved", view: "resolved", cols: RES_COLS as Col<never>[],
    empty: { icon: Network, title: "No resolved hosts yet", text: "Subdomains with DNS records appear here once the resolve stage runs. Wildcard answers are hidden." },
  },
  live: {
    title: "Live hosts", view: "live", cols: LIVE_COLS as Col<never>[],
    empty: { icon: Globe, title: "No live hosts yet", text: "Live hosts appear here as soon as the probe stage gets its first response. Run the pipeline to start." },
  },
};

// RES-01: the three results views (subdomains.html, resolved.html, live-hosts.html).
export function ResultsScreen({ view, onPipeline }: { view: View; onPipeline: () => void }) {
  const d = DEFS[view];
  const [scroller, setScroller] = useState<HTMLDivElement | null>(null);
  const [total, setTotal] = useState<number | null>(null);
  return (
    <Screen title={d.title} count={total == null ? undefined : fmt(total)} table={{ label: `${d.title} table`, ref: setScroller }}>
      <ResultsTable
        view={view}
        cols={d.cols as Col<{ id: number }>[]}
        scroller={scroller}
        onTotal={setTotal}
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
