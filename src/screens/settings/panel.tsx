import type { ReactNode } from "react";

/** A Settings panel: title, optional actions on the right, then its rows. */
export function Panel({ title, actions, children }: { title: string; actions?: ReactNode; children: ReactNode }) {
  return (
    <section className="panel">
      <div className="panel-head"><h2 className="panel-title">{title}</h2><span className="spacer" />{actions}</div>
      {children}
    </section>
  );
}

/** One setting: its name and a line of help on the left, the control on the right. */
export function SetRow({ title, hint, hintId, children }: { title: string; hint: ReactNode; /** Lets the control point at the hint with aria-describedby. */ hintId?: string; children?: ReactNode }) {
  return (
    <div className="set-row">
      <div className="set-text"><span className="body-strong">{title}</span><span className="meta muted" id={hintId}>{hint}</span></div>
      {children}
    </div>
  );
}