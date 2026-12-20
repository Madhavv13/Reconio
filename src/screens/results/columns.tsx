import type { ReactNode } from "react";
import { Globe, List, Network, type LucideIcon } from "lucide-react";
import type { CopyWhat, LiveRow, ResolvedRow, SortCol, SubRow, View } from "../../ipc";
import { fmt, fmtTime } from "../../ui/format";
import { StatusChip } from "./StatusChip";

export type Col<R> = {
  id: string;
  /** Text in the header. An empty string becomes a header only screen readers hear. */
  header: string;
  /** Sortable in SQL by this column. */
  sort?: SortCol;
  /** Right-aligned mono numbers. */
  num?: boolean;
  /** Mono data (hosts, URLs, addresses, times). */
  data?: boolean;
  /** Width in pixels until the user resizes the column (RES-02). */
  width: number;
  cell: (row: R) => ReactNode;
  /** Full text on hover when a cell may be cut off. */
  title?: (row: R) => string | undefined;
};

/** What the Columns menu and the resize handle call a column. */
export const colName = (c: { header: string }) => c.header || "Notes";

/** Text the target supplied (hosts, titles, server names, technologies): isolated so a right-to-left
 *  title or a stray bidi control cannot reorder the cells around it (Unicode bidi attacks). */
export const Bidi = ({ children }: { children: ReactNode }) => <bdi>{children}</bdi>;

const None = ({ text = "None" }: { text?: string }) => <span className="faint">{text}</span>;

/** A list cut to its first values plus "+N more": the full list is in the inspector (RES-06). */
function Summary({ items, empty = "None", tags = false, max = 2 }: { items: string[]; empty?: string; tags?: boolean; max?: number }) {
  if (!items.length) return <None text={empty} />;
  const shown = items.slice(0, max);
  const more = items.length - shown.length;
  return (
    <span className="cell-sum">
      {tags ? shown.map((x, i) => <span key={`${i}-${x}`} className="tag"><bdi>{x}</bdi></span>) : <span className="cell-sum-text"><bdi>{shown.join(", ")}</bdi></span>}
      {more > 0 && <span className="tag">+{fmt(more)} more</span>}
    </span>
  );
}

const providerTag = (p: string | null) => (p ? <span className="tag">{p === "unknown" ? "Third party" : <bdi>{p}</bdi>}</span> : null);

/** RES-07: first seen in the latest completed run. */
const newTag = (isNew: boolean) => (isNew ? <span className="tag tag-new">New</span> : null);

const Notes = ({ children }: { children: ReactNode }) => <span className="row" style={{ gap: 4 }}>{children}</span>;

const SUB_COLS: Col<SubRow>[] = [
  { id: "host", header: "Host", sort: "host", data: true, width: 280, cell: (r) => <Bidi>{r.host}</Bidi>, title: (r) => r.host },
  { id: "sources", header: "Sources", sort: "sources", width: 190, cell: (r) => <Summary items={r.sources} tags />, title: (r) => r.sources.join(", ") || undefined },
  { id: "resolved", header: "Resolved", sort: "resolved", width: 100, cell: (r) => (r.resolved ? "Yes" : <None text="No" />) },
  { id: "first", header: "First seen", sort: "first_seen", data: true, width: 150, cell: (r) => fmtTime(r.first_seen_at) },
  { id: "last", header: "Last seen", sort: "last_seen", data: true, width: 150, cell: (r) => fmtTime(r.last_seen_at) },
  {
    id: "notes", header: "", width: 220,
    cell: (r) => (
      <Notes>
        {newTag(r.new)}
        {r.wildcard && <span className="tag">Wildcard</span>}
        {r.pending && <span className="tag">Pending scope</span>}
        {providerTag(r.third_party)}
      </Notes>
    ),
  },
];

const RES_COLS: Col<ResolvedRow>[] = [
  { id: "host", header: "Host", sort: "host", data: true, width: 280, cell: (r) => <Bidi>{r.host}</Bidi>, title: (r) => r.host },
  { id: "a", header: "A", sort: "a", data: true, width: 140, cell: (r) => <Summary items={r.a} />, title: (r) => r.a.join(", ") || undefined },
  { id: "aaaa", header: "AAAA", sort: "aaaa", data: true, width: 170, cell: (r) => <Summary items={r.aaaa} />, title: (r) => r.aaaa.join(", ") || undefined },
  { id: "cname", header: "CNAME", sort: "cname", data: true, width: 200, cell: (r) => <Summary items={r.cname} max={1} />, title: (r) => r.cname.join(" → ") || undefined },
  { id: "records", header: "Records", sort: "records", num: true, width: 90, cell: (r) => fmt(r.a.length + r.aaaa.length + r.cname.length) },
  { id: "first", header: "First seen", sort: "first_seen", data: true, width: 150, cell: (r) => fmtTime(r.first_seen_at) },
  { id: "notes", header: "", width: 150, cell: (r) => <Notes>{newTag(r.new)}{providerTag(r.third_party)}</Notes> },
];

const LIVE_COLS: Col<LiveRow>[] = [
  { id: "host", header: "URL", sort: "url", data: true, width: 280, cell: (r) => <Bidi>{r.url}</Bidi>, title: (r) => r.url },
  { id: "status", header: "Status", sort: "status", width: 150, cell: (r) => <StatusChip status={r.status} error={r.error} /> },
  { id: "title", header: "Title", sort: "title", width: 180, cell: (r) => (r.title ? <Bidi>{r.title}</Bidi> : <None text={r.status == null ? "No response" : "No title"} />), title: (r) => r.title ?? undefined },
  { id: "tech", header: "Technologies", sort: "tech", width: 170, cell: (r) => <Summary items={r.tech} empty="None found" />, title: (r) => r.tech.join(", ") || undefined },
  { id: "server", header: "Server", sort: "server", data: true, width: 110, cell: (r) => (r.server ? <Bidi>{r.server}</Bidi> : <None />) },
  { id: "ip", header: "IP", sort: "ip", data: true, width: 130, cell: (r) => (r.ip ? <Bidi>{r.ip}</Bidi> : <None />) },
  { id: "length", header: "Length", sort: "length", num: true, width: 90, cell: (r) => (r.length != null ? fmt(r.length) : "–") },
  { id: "time", header: "Time", sort: "time", num: true, width: 90, cell: (r) => (r.time_ms != null ? `${fmt(r.time_ms)} ms` : "–") },
  { id: "notes", header: "", width: 150, cell: (r) => <Notes>{newTag(r.new)}{r.cdn && <span className="tag">CDN, <bdi>{r.cdn}</bdi></span>}</Notes> },
];

/** What one view can copy (RES-08). The first kind is the one Ctrl+Shift+C copies. `one` and
 *  `many` name the values in the "3 URLs copied." message. */
export type CopyKind = { what: CopyWhat; one: string; many: string };

const HOSTS: CopyKind = { what: "hosts", one: "host", many: "hosts" };
const URLS: CopyKind = { what: "urls", one: "URL", many: "URLs" };
const IPS: CopyKind = { what: "ips", one: "IP address", many: "IP addresses" };

export type Def = {
  title: string;
  view: View;
  cols: Col<never>[];
  /** The row's own id, which the clipboard commands use: a host in Subdomains and Resolved, a
   *  response in Live hosts. */
  id: (r: never) => number;
  /** The subdomain a row belongs to: the inspector shows one host. */
  key: (r: never) => number;
  /** What a row is called, for its checkbox ("Select api.acme.example"). */
  name: (r: never) => string;
  copy: CopyKind[];
  /** Placeholders from the mockups (subdomains.html, resolved.html, live-hosts.html). */
  placeholder: string;
  empty: { icon: LucideIcon; title: string; text: string };
};

export const DEFS: Record<View, Def> = {
  subdomains: {
    title: "Subdomains", view: "subdomains", cols: SUB_COLS as Col<never>[],
    id: (r: SubRow) => r.id, key: (r: SubRow) => r.id, name: (r: SubRow) => r.host, copy: [HOSTS],
    placeholder: "Filter, for example source:crtsh host:*.api.acme.example",
    empty: { icon: List, title: "No subdomains yet", text: "Run the pipeline to enumerate subdomains for the root domains in scope." },
  },
  resolved: {
    title: "Resolved", view: "resolved", cols: RES_COLS as Col<never>[],
    id: (r: ResolvedRow) => r.id, key: (r: ResolvedRow) => r.id, name: (r: ResolvedRow) => r.host, copy: [HOSTS, IPS],
    placeholder: "Filter, for example ip:203.0.113.0/24 cname:cloudfront",
    empty: { icon: Network, title: "No resolved hosts yet", text: "Subdomains with DNS records appear here once the resolve stage runs. Wildcard answers are hidden." },
  },
  live: {
    title: "Live hosts", view: "live", cols: LIVE_COLS as Col<never>[],
    id: (r: LiveRow) => r.id, key: (r: LiveRow) => r.subdomain_id, name: (r: LiveRow) => r.url, copy: [URLS, HOSTS, IPS],
    placeholder: "Filter, for example status:2xx tech:nginx -title:\"default page\"",
    empty: { icon: Globe, title: "No live hosts yet", text: "Live hosts appear here as soon as the probe stage gets its first response. Run the pipeline to start." },
  },
};
