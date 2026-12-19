import { useEffect, useRef, type ReactNode, type Ref } from "react";

type Props = {
  title: string;
  /** A count chip beside the title, such as "Run 4". */
  count?: ReactNode;
  /** Text after the title in the floating bar. */
  meta?: ReactNode;
  /** Controls right after the title, such as a results filter (live-hosts.html). */
  tools?: ReactNode;
  /** Buttons at the right end of the floating bar. */
  actions?: ReactNode;
  /** A table view (results.html): the scroll area is the table's named, focusable region,
   *  and its header row sticks under the floating bar. */
  table?: { label: string; ref: Ref<HTMLDivElement> };
  /** A side sheet over the right of the content, such as the results inspector (NAV-01). */
  sheet?: ReactNode;
  /** Floats over the table under the bar, such as the "N new rows, show" button (RES-10). */
  overlay?: ReactNode;
  children: ReactNode;
};

// One screen inside the content panel: content scrolls under a floating glass bar (NAV-01).
// The title is the screen's h1 (1.3.1, 2.4.6). When a screen opens and nothing has focus,
// focus goes to the title so keyboard and screen-reader users start at the top (2.4.3).
export function Screen({ title, count, meta, tools, actions, table, sheet, overlay, children }: Props) {
  const h1 = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    const a = document.activeElement;
    if (!a || a === document.body) h1.current?.focus();
  }, []);

  return (
    <>
      {/* 2.1.1: a table region takes focus so the arrow keys scroll it. */}
      <div
        className={[table ? "scroll table-wrap table-view" : "scroll", sheet && "with-sheet"].filter(Boolean).join(" ")}
        ref={table?.ref}
        role={table ? "region" : undefined}
        aria-label={table?.label}
        tabIndex={table ? 0 : undefined}
      >
        <div className="top-space" />
        {children}
        <div className="bottom-space" />
      </div>
      {overlay}
      <header className="bar float-top">
        <div className="bar-title">
          <h1 className="section" ref={h1} tabIndex={-1} data-screen-title>{title}</h1>
          {count != null && <span className="count">{count}</span>}
        </div>
        {meta && <span className="label muted">{meta}</span>}
        {tools}
        <span className="spacer" />
        {actions}
      </header>
      {sheet}
    </>
  );
}
