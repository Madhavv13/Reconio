import { useState } from "react";
import { ChevronDown, ChevronUp, Clock, ExternalLink, Settings } from "lucide-react";
import { asAppError, programOpenUrl, type ProgramView } from "../../ipc";
import { fmtDay } from "../../ui/format";
import { PLATFORMS } from "../program/draft";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;
/** Lines of the program rules shown before "Show all". */
const PREVIEW_LINES = 3;

// The program card on the Scope screen (ENG-09; mockup scope.html): what the program says,
// next to the scope it limits. The rules are plain text with their line breaks, never HTML or
// Markdown. The program page opens through Rust, which reads the stored URL.
export function ProgramCard({ view, onEdit }: { view: ProgramView; onEdit: () => void }) {
  const p = view.profile;
  const [all, setAll] = useState(false);
  const [openError, setOpenError] = useState<string | null>(null);
  const lines = p.rules?.split("\n") ?? [];
  const platform = PLATFORMS.find((o) => o.value === p.platform)?.label;

  const open = async () => {
    setOpenError(null);
    try {
      await programOpenUrl();
    } catch (e) {
      setOpenError(asAppError(e).message);
    }
  };

  return (
    <section className="panel" aria-labelledby="pc-title">
      <div className="panel-head">
        <h2 className="panel-title" id="pc-title">Program</h2>
        {platform && <span className="tag">{platform}</span>}
        {p.scope_copied_at && <span className="meta muted">Scope copied {fmtDay(p.scope_copied_at)}</span>}
        <span className="spacer" />
        <button type="button" className="btn btn-sm btn-plain" onClick={onEdit}><Settings {...ic} />Edit program</button>
      </div>
      <div className="panel-body stack">
        {view.scope_stale && view.scope_age_days != null && (
          <div className="callout callout-warn banner" role="status">
            <Clock {...ic} />
            <div className="grow">Program scope copied {view.scope_age_days} days ago. It may have changed.</div>
            <div className="callout-actions"><button type="button" className="btn btn-sm" onClick={onEdit}>Update the date</button></div>
          </div>
        )}
        {(p.url || p.handle || view.limits) && (
          <dl className="kv">
            {p.url && (
              <>
                <dt>Program page</dt>
                <dd>
                  <span className="row wrap">
                    <span>{p.url}</span>
                    <button type="button" className="btn btn-sm btn-plain" aria-label={`Open in browser: ${p.url}`} onClick={() => void open()}>
                      <ExternalLink {...ic} />Open in browser
                    </button>
                  </span>
                  {openError && <span className="field-error" role="alert">{openError}</span>}
                </dd>
              </>
            )}
            {p.handle && <><dt>Your handle</dt><dd>{p.handle}</dd></>}
            {view.limits && <><dt>Limits</dt><dd>{view.limits}</dd></>}
          </dl>
        )}
        {p.rules && (
          <>
            <div className="field">
              <span className="field-label" id="pc-rules-l">Rules</span>
              <div className="well" id="pc-rules" role="group" aria-labelledby="pc-rules-l" style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere", fontFamily: "var(--font-sans)", fontSize: 14, lineHeight: "20px" }}>
                {(all ? lines : lines.slice(0, PREVIEW_LINES)).join("\n")}
              </div>
            </div>
            {lines.length > PREVIEW_LINES && (
              <div className="row">
                <button type="button" className="btn btn-sm" aria-expanded={all} aria-controls="pc-rules" onClick={() => setAll(!all)}>
                  {all ? <ChevronUp {...ic} /> : <ChevronDown {...ic} />}
                  {all ? "Show fewer" : `Show all ${lines.length} lines`}
                </button>
              </div>
            )}
          </>
        )}
      </div>
    </section>
  );
}
