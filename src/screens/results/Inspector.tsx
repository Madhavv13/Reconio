import { useEffect, useRef, useState, type ReactNode } from "react";
import { AlertCircle, Copy, ExternalLink, List, Network, RefreshCw, Globe, X } from "lucide-react";
import { asAppError, resultsHost, resultsOpenUrl, type HostDetail, type LiveRow, type ThirdPartyInfo, type View } from "../../ipc";
import { announce } from "../../ui/a11y";
import { copyText } from "../../ui/clipboard";
import { fmt, fmtTime } from "../../ui/format";
import { StatusChip } from "./StatusChip";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

const None = ({ text = "None" }: { text?: string }) => <span className="faint">{text}</span>;

/** One value per line, so a long list never runs off the sheet. */
const Lines = ({ items, empty = "None" }: { items: string[]; empty?: string }) =>
  items.length ? <>{items.map((x, i) => <div key={`${i}-${x}`}><bdi>{x}</bdi></div>)}</> : <None text={empty} />;

const DECISION: Record<string, string> = { held: "Held, waiting for your choice", probe: "Probe", skip: "Skip, not probed" };

function how(t: ThirdPartyInfo): string | null {
  const provider = t.provider === "unknown" ? "unknown third parties" : t.provider;
  switch (t.how) {
    case "remembered_host": return "Remembered for this host";
    case "remembered_provider": return `Remembered for ${provider}`;
    case "policy": return "Engagement policy";
    case "provider": return `Chosen for ${provider}`;
    case "host": return "Chosen for this host";
    default: return null;
  }
}

/** Why a host has no HTTP response, in words. */
function notProbed(d: HostDetail): string {
  if (d.wildcard) return "Only wildcard DNS answers, so it is never probed.";
  if (d.third_party?.decision === "held") return "Held as a third-party host until you choose Probe or Skip.";
  if (d.third_party?.decision === "skip") return "Skipped as a third-party host.";
  if (d.pending) return "Waiting for its IPs to be checked against scope.";
  if (!d.resolved) return "Not resolved, so not probed.";
  return "No HTTP response recorded yet.";
}

async function open(h: LiveRow) {
  try {
    await resultsOpenUrl(h.id);
  } catch (e) {
    announce(asAppError(e).message);
  }
}

function Response({ h }: { h: LiveRow }) {
  return (
    <div className="well insp-response">
      <div className="insp-url">
        <span className="data"><bdi>{h.url}</bdi></span>
        <StatusChip status={h.status} error={h.error} />
      </div>
      <dl className="kv">
        <dt>Title</dt><dd>{h.title ? <bdi>{h.title}</bdi> : <None text={h.status == null ? "No response" : "No title"} />}</dd>
        <dt>Server</dt><dd>{h.server ? <bdi>{h.server}</bdi> : <None />}</dd>
        <dt>Technologies</dt><dd><Lines items={h.tech} empty="None found" /></dd>
        <dt>Content type</dt><dd>{h.content_type ? <bdi>{h.content_type}</bdi> : <None />}</dd>
        <dt>Length</dt><dd>{h.length != null ? `${fmt(h.length)} bytes` : <None />}</dd>
        <dt>Response time</dt><dd>{h.time_ms != null ? `${fmt(h.time_ms)} ms` : <None />}</dd>
        <dt>IP</dt><dd>{h.ip ? <bdi>{h.ip}</bdi> : <None />}</dd>
        <dt>CDN</dt><dd>{h.cdn ? <bdi>{h.cdn}</bdi> : <None text="No" />}</dd>
        {h.location && <><dt>Redirects to</dt><dd><bdi>{h.location}</bdi><div className="faint">Recorded, not followed</div></dd></>}
      </dl>
      <button type="button" className="btn btn-sm btn-plain insp-open" aria-label={`Open in browser: ${h.url}`} onClick={() => void open(h)}>
        <ExternalLink {...ic} />Open in browser
      </button>
    </div>
  );
}

const Section = ({ title, children }: { title: string; children: ReactNode }) => (
  <section className="sheet-section">
    <h3 className="section">{title}</h3>
    {children}
  </section>
);

const VIEW_LINK: Record<View, { label: string; icon: typeof Globe }> = {
  subdomains: { label: "Show in Subdomains", icon: List },
  resolved: { label: "Show in Resolved", icon: Network },
  live: { label: "Show in Live hosts", icon: Globe },
};

type Props = {
  /** The subdomain id of the host. */
  id: number;
  /** Known from the row, so the head shows at once while the details load. */
  host: string;
  view: View;
  /** Bumped when Enter opens a row: focus moves to the inspector's heading. 0 means no request. */
  focusToken: number;
  onClose: () => void;
  onShowIn: (view: View, host: string) => void;
};

// RES-06: everything known about the selected host (live-hosts.html, M.inspector). A side sheet,
// not a dialog: the table stays usable and the arrow keys change the host shown here.
export function Inspector({ id, host, view, focusToken, onClose, onShowIn }: Props) {
  const [d, setD] = useState<HostDetail | null>(null);
  const [error, setError] = useState<{ message: string; gone: boolean } | null>(null);
  const [tries, setTries] = useState(0);
  const title = useRef<HTMLHeadingElement>(null);

  useEffect(() => {
    let live = true;
    setError(null);
    // Arrow keys can move through many rows quickly: ask only for the one the user stops on.
    const t = window.setTimeout(() => {
      resultsHost(id)
        .then((x) => live && setD(x))
        .catch((e) => {
          if (!live) return;
          const a = asAppError(e);
          setD(null);
          setError({ message: a.message, gone: a.code === "not_found" });
        });
    }, 80);
    return () => {
      live = false;
      window.clearTimeout(t);
    };
  }, [id, tries]);

  // Each request to focus the heading is acted on once. Results zeroes the token when the
  // inspector closes, so a later opening by pointer does not repeat an old Enter (M4).
  const handled = useRef(0);
  useEffect(() => {
    if (!focusToken || focusToken === handled.current) return;
    handled.current = focusToken;
    title.current?.focus();
  }, [focusToken]);

  const cur = d && d.id === id ? d : null;
  const first = cur?.http[0];
  const urls = cur?.http.map((h) => h.url) ?? [];
  const others = (["subdomains", "resolved", "live"] as View[]).filter(
    (v) => v !== view && (!cur || v === "subdomains" || (v === "resolved" ? cur.resolved && !cur.wildcard : cur.http.length > 0)),
  );

  return (
    <aside
      className="sheet float-right"
      aria-label="Inspector"
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.preventDefault();
          onClose();
        }
      }}
    >
      <div className="sheet-head">
        <div className="grow">
          <h2 className="data insp-title" ref={title} tabIndex={-1}><bdi>{host}</bdi></h2>
          {cur && (
            <div className="row wrap">
              {first && <StatusChip status={first.status} error={first.error} />}
              {cur.new && <span className="tag tag-new">New</span>}
              {first?.cdn && <span className="tag">CDN</span>}
              {cur.wildcard && <span className="tag">Wildcard</span>}
              {cur.pending && <span className="tag">Pending scope</span>}
              {cur.third_party && <span className="tag">{cur.third_party.provider === "unknown" ? "Third party" : <bdi>{cur.third_party.provider}</bdi>}</span>}
            </div>
          )}
        </div>
        <button type="button" className="btn btn-plain btn-icon btn-sm" aria-label="Close inspector" onClick={onClose}>
          <X {...ic} />
        </button>
      </div>

      <div className="row wrap">
        <button type="button" className="btn btn-sm" onClick={() => void copyText(host, "Host")}><Copy {...ic} />Copy host</button>
        {urls.length > 0 && (
          <button type="button" className="btn btn-sm" onClick={() => void copyText(urls.join("\n"), urls.length === 1 ? "URL" : `${fmt(urls.length)} URLs`)}>
            <Copy {...ic} />{urls.length === 1 ? "Copy URL" : "Copy URLs"}
          </button>
        )}
      </div>

      {error ? (
        <div className="callout callout-err" role="alert">
          <AlertCircle {...ic} />
          <div className="grow">
            <div className="callout-title">{error.gone ? "This host is gone" : "Details could not be loaded"}</div>
            <div>{error.message}</div>
            {!error.gone && (
              <div style={{ paddingTop: "var(--space-2)" }}>
                <button type="button" className="btn btn-sm" onClick={() => setTries((n) => n + 1)}><RefreshCw {...ic} />Retry</button>
              </div>
            )}
          </div>
        </div>
      ) : !cur ? (
        <div className="sheet-section" aria-busy="true" aria-label="Loading details">
          {[70, 45, 85, 60, 50, 75].map((w, i) => <div key={i} className="skeleton" style={{ height: 12, width: `${w}%` }} />)}
        </div>
      ) : (
        <>
          <Section title={cur.http.length > 1 ? `HTTP responses (${fmt(cur.http.length)})` : "HTTP response"}>
            {cur.http.length ? cur.http.map((h) => <Response key={h.id} h={h} />) : <p className="muted">{notProbed(cur)}</p>}
          </Section>

          <Section title="DNS records">
            <div className="well">
              <dl className="kv">
                <dt>A</dt><dd><Lines items={cur.a} /></dd>
                <dt>AAAA</dt><dd><Lines items={cur.aaaa} /></dd>
                <dt>CNAME chain</dt><dd>{cur.cname.length ? <Lines items={[cur.host, ...cur.cname].map((x, i) => (i ? `→ ${x}` : x))} /> : <None />}</dd>
              </dl>
            </div>
          </Section>

          {cur.third_party && (
            <Section title="Third party">
              <div className="well">
                <dl className="kv">
                  <dt>Provider</dt><dd>{cur.third_party.provider === "unknown" ? "Unknown third party" : <bdi>{cur.third_party.provider}</bdi>}</dd>
                  <dt>Points to</dt><dd>{cur.third_party.target ? <bdi>{cur.third_party.target}</bdi> : <None />}</dd>
                  <dt>Decision</dt><dd>{DECISION[cur.third_party.decision] ?? cur.third_party.decision}</dd>
                  {how(cur.third_party) && <><dt>How</dt><dd>{how(cur.third_party)}</dd></>}
                  {cur.third_party.decided_by && <><dt>Decided by</dt><dd>{cur.third_party.decided_by}</dd></>}
                  {cur.third_party.decided_at != null && <><dt>Decided at</dt><dd>{fmtTime(cur.third_party.decided_at)}</dd></>}
                </dl>
              </div>
            </Section>
          )}

          <Section title="Sources">
            {cur.sources.length ? <div className="row wrap">{cur.sources.map((s) => <span key={s} className="tag"><bdi>{s}</bdi></span>)}</div> : <p className="muted">None recorded.</p>}
          </Section>

          <Section title="History">
            <div className="well">
              <dl className="kv">
                <dt>First seen</dt><dd>{fmtTime(cur.first_seen_at)}, run {fmt(cur.first_seen_run)}</dd>
                <dt>Last seen</dt><dd>{fmtTime(cur.last_seen_at)}, run {fmt(cur.last_seen_run)}</dd>
              </dl>
            </div>
          </Section>
        </>
      )}

      {others.length > 0 && (
        <div className="row wrap">
          {others.map((v) => {
            const L = VIEW_LINK[v];
            return (
              <button key={v} type="button" className="btn btn-sm btn-plain" onClick={() => onShowIn(v, host)}>
                <L.icon {...ic} />{L.label}
              </button>
            );
          })}
        </div>
      )}
    </aside>
  );
}
