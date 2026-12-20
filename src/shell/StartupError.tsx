import { useEffect, useRef } from "react";
import { AlertCircle, RefreshCw } from "lucide-react";
import mark from "../assets/reconio-mark.svg";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

// Shown instead of a blank window when something Reconio needs before it can open anything fails
// to load (the engagement list, the terms, the first-run flag). It follows the design system's
// error state: what failed and why, then one action. The heading takes focus when it appears, and
// again after each failed retry, so a screen-reader user hears the new message (2.4.3, 3.3.1).
export function StartupError({ message, busy, attempt, onRetry }: { message: string; busy: boolean; attempt: number; onRetry: () => void }) {
  const title = useRef<HTMLHeadingElement>(null);
  useEffect(() => title.current?.focus(), [attempt]);
  return (
    <div className="onb">
      <div className="onb-top">
        <span className="wordmark"><img className="wordmark-mark" src={mark} alt="" width={22} height={22} />Reconio</span>
      </div>
      <main className="onb-main">
        <section className="panel onb-card" aria-labelledby="startup-error-title">
          <div className="state">
            <AlertCircle {...ic} />
            <h1 className="state-title" id="startup-error-title" ref={title} tabIndex={-1}>Reconio could not start</h1>
            <div className="state-text" role="alert">{message}</div>
            <div style={{ paddingTop: "var(--space-2)" }}>
              <button type="button" className="btn btn-primary" aria-disabled={busy || undefined} onClick={() => !busy && onRetry()}>
                <RefreshCw {...ic} />{busy ? "Retrying" : "Retry"}
              </button>
            </div>
          </div>
        </section>
      </main>
    </div>
  );
}
