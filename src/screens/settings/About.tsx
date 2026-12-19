import { Fragment, useEffect, useState } from "react";
import { FileText, ScrollText } from "lucide-react";
import { getVersion } from "@tauri-apps/api/app";
import icon from "../../assets/reconio-app-icon.svg";
import { licensesList, termsGet, type Settings as S, type TermsView, type ToolLicense } from "../../ipc";
import { Dialog } from "../../ui/Dialog";
import { fmtTime } from "../../ui/format";
import { TermsText } from "../terms/Terms";
import { useTools } from "./useTools";
import { UpdatesPanel } from "./Updates";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

/** SET-09: the MIT license text of each bundled tool, as shipped with it. */
function LicensesDialog({ onClose }: { onClose: () => void }) {
  const [list, setList] = useState<ToolLicense[] | null>(null);
  useEffect(() => {
    licensesList().then(setList);
  }, []);
  return (
    <Dialog title="Open source licenses" onClose={onClose} width={640} actions={<button type="button" className="btn btn-primary" onClick={onClose}>Close</button>}>
      <p className="meta muted">subfinder, dnsx and httpx are made by ProjectDiscovery and shipped unmodified, as separate programs, under the MIT license. Reconio includes no GPL code.</p>
      <div className="terms-scroll" tabIndex={0} role="region" aria-label="Licenses of the bundled tools, scrollable">
        {list?.map((l) => (
          <Fragment key={l.tool}>
            <h3 className="body-strong">{l.tool}, {l.license}</h3>
            <span className="data-sm muted">{l.holder}, {l.source}</span>
            <pre className="well" style={{ whiteSpace: "pre-wrap", margin: 0 }}>{l.text}</pre>
          </Fragment>
        ))}
      </div>
    </Dialog>
  );
}

function TermsDialog({ terms, onClose }: { terms: TermsView; onClose: () => void }) {
  return (
    <Dialog title="Terms of Service and Acceptable Use Policy" onClose={onClose} width={640} actions={<button type="button" className="btn btn-primary" onClick={onClose}>Close</button>}>
      <p className="meta muted">
        Version {terms.version}{terms.accepted_at ? `, accepted ${fmtTime(terms.accepted_at)}` : ""}.{terms.placeholder ? " This is placeholder text, not the final legal text." : ""}
      </p>
      <TermsText text={terms.text} />
    </Dialog>
  );
}

// About (SET-09; mockup settings.html): icon and wordmark, app version, tool versions with their
// licenses, then Updates (UPD-01).
export function AboutSection({ s, save }: { s: S; save: (n: S) => Promise<boolean> }) {
  const [version, setVersion] = useState("");
  const [terms, setTerms] = useState<TermsView | null>(null);
  const [dialog, setDialog] = useState<"licenses" | "terms" | null>(null);
  const { status } = useTools();
  useEffect(() => {
    getVersion().then(setVersion);
    termsGet().then(setTerms);
  }, []);
  return (
    <div className="stack" style={{ gap: "var(--space-4)" }}>
      <section className="panel">
        <div className="panel-body stack" style={{ justifyItems: "start", gap: "var(--space-4)", padding: "var(--space-6)" }}>
          <div className="about-head">
            <img className="app-icon" src={icon} alt="" width={64} height={64} />
            <div className="stack" style={{ gap: 6 }}>
              <span className="wordmark wordmark-lg">Reconio</span>
              <span className="meta muted">Recon for authorized engagements</span>
            </div>
          </div>
          <dl className="kv">
            <dt>Version</dt><dd>{version}</dd>
            {(["subfinder", "dnsx", "httpx"] as const).map((t) => (
              <Fragment key={t}>
                <dt>{t}</dt>
                <dd>{status?.find((x) => x.tool === t)?.detected_version ?? "…"}, MIT</dd>
              </Fragment>
            ))}
            {terms && <><dt>Terms</dt><dd>{terms.accepted_version ? `Version ${terms.accepted_version}, accepted ${terms.accepted_at ? fmtTime(terms.accepted_at) : ""}` : "Not accepted"}</dd></>}
          </dl>
          <p className="meta faint">subfinder, dnsx and httpx are made by ProjectDiscovery and shipped unmodified under the MIT license.</p>
          <div className="row">
            <button type="button" className="btn btn-sm btn-plain" onClick={() => setDialog("licenses")}><FileText {...ic} />Open source licenses</button>
            {terms && <button type="button" className="btn btn-sm btn-plain" onClick={() => setDialog("terms")}><ScrollText {...ic} />Terms of Service</button>}
          </div>
        </div>
      </section>
      <UpdatesPanel s={s} save={save} />
      {dialog === "licenses" && <LicensesDialog onClose={() => setDialog(null)} />}
      {dialog === "terms" && terms && <TermsDialog terms={terms} onClose={() => setDialog(null)} />}
    </div>
  );
}
