import { useEffect, useRef, useState } from "react";
import { ArrowRight, TriangleAlert } from "lucide-react";
import mark from "../../assets/reconio-mark.svg";
import { asAppError, termsAccept, type TermsView } from "../../ipc";
import { announce } from "../../ui/a11y";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

/** The terms text: `## ` starts a heading, a blank line ends a paragraph. */
function parse(text: string): { heading?: string; body?: string }[] {
  return text
    .split(/\n{2,}|\n(?=## )/)
    .map((b) => b.trim())
    .filter(Boolean)
    .flatMap((b) => {
      if (!b.startsWith("## ")) return [{ body: b }];
      const [head, ...rest] = b.split("\n");
      return [{ heading: head.slice(3) }, ...(rest.length ? [{ body: rest.join(" ").trim() }] : [])];
    });
}

/** The terms text as headings and paragraphs, in a region that can be scrolled with the keyboard. */
export function TermsText({ text }: { text: string }) {
  return (
    <div className="terms-scroll" tabIndex={0} role="region" aria-label="Terms of Service and Acceptable Use Policy, scrollable">
      {parse(text).map((b, i) =>
        b.heading ? <h3 key={i} className="body-strong">{b.heading}</h3> : <p key={i} className="state-text" style={{ maxWidth: "none" }}>{b.body}</p>,
      )}
    </div>
  );
}

// PRD 15.3: the Terms of Service and Acceptable Use Policy are accepted before anything else, at
// first launch and again whenever their version changes. There is no mockup for this step, so it is
// built from the onboarding kit: the same top bar and card as the other first-launch steps.
export function Terms({ view, onAccepted }: { view: TermsView; onAccepted: (v: TermsView) => void }) {
  const [agreed, setAgreed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const title = useRef<HTMLHeadingElement>(null);
  const again = view.accepted_version !== null;

  // Nothing has focus on first launch: start at the heading, so the terms are read first.
  useEffect(() => title.current?.focus(), []);

  const accept = async () => {
    setBusy(true);
    setError(null);
    try {
      onAccepted(await termsAccept(view.version));
      announce("Terms accepted.");
    } catch (e) {
      setError(asAppError(e).message);
      setBusy(false);
    }
  };

  return (
    <div className="onb">
      <div className="onb-top">
        <span className="wordmark"><img className="wordmark-mark" src={mark} alt="" width={22} height={22} />Reconio</span>
      </div>
      <main className="onb-main">
        <section className="panel onb-card" style={{ width: 760 }} aria-labelledby="terms-title">
          <div className="panel-head">
            <h1 className="panel-title" id="terms-title" ref={title} tabIndex={-1}>Terms of Service and Acceptable Use Policy</h1>
            <span className="spacer" />
            <span className="meta muted">Version {view.version}</span>
          </div>
          <div className="panel-body stack">
            <p className="state-text" style={{ maxWidth: "none" }}>
              {again ? "These terms have changed since you last accepted them. Read them and accept to keep using Reconio." : "Read these terms. You must accept them before you use Reconio."}
            </p>
            {view.placeholder && (
              <div className="callout callout-warn">
                <TriangleAlert {...ic} />
                <div>
                  <div className="callout-title">Placeholder text</div>
                  <div className="muted">This text was written from the product requirements. It is not the final legal text, which the founder still has to supply.</div>
                </div>
              </div>
            )}
          </div>
          <TermsText text={view.text} />
          <div className="panel-body stack">
            <label className="row" style={{ gap: "var(--space-3)", alignItems: "flex-start" }}>
              <input type="checkbox" className="check" checked={agreed} onChange={(e) => setAgreed(e.target.checked)} style={{ marginTop: 2 }} />
              <span>I have read and accept the Terms of Service and the Acceptable Use Policy. I will test only systems I own or am authorized to test.</span>
            </label>
            {error && <span className="field-error" role="alert">{error}</span>}
          </div>
          <div className="onb-foot">
            <span className="meta muted">If you do not accept, close Reconio.</span>
            <span className="spacer" />
            <button type="button" className="btn btn-primary" disabled={!agreed || busy} onClick={accept}>Accept and continue<ArrowRight {...ic} /></button>
          </div>
        </section>
      </main>
    </div>
  );
}
