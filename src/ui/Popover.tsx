import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";

/** The first control a keyboard user can act on inside the panel. */
const FIRST = "input:not([disabled]), button:not([disabled]), [href]";

type Props = {
  /** The button's content. */
  trigger: ReactNode;
  /** The button's name when `trigger` is only an icon (2.5.3: a visible label must start the name). */
  label?: string;
  /** Names the panel for screen readers ("Columns"). */
  panelLabel: string;
  /** A square button for an icon. */
  iconOnly?: boolean;
  /** Panel width in pixels. */
  width?: number;
  /** Not available yet: the button stays in the Tab order (aria-disabled) and does nothing. */
  unavailable?: boolean;
  /** The panel's content. `close` closes it and returns focus to the button, which is also where
   *  focus is when a choice opens a dialog, so the dialog gives focus back to a real control. */
  children: (close: () => void) => ReactNode;
};

// A button that opens a panel of controls (the disclosure pattern, not an ARIA menu: the panel
// holds checkboxes and buttons, which Tab reaches). Esc, a click outside or Tab out of the
// panel closes it; Esc and a choice made in the panel return focus to the button (2.4.3).
export function Popover({ trigger, label, panelLabel, iconOnly, width = 280, unavailable, children }: Props) {
  const [open, setOpen] = useState(false);
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);

  const close = useCallback(() => {
    setOpen(false);
    button.current?.focus();
  }, []);

  useEffect(() => {
    if (!open) return;
    const outside = (e: MouseEvent) => !root.current?.contains(e.target as Node) && setOpen(false);
    document.addEventListener("mousedown", outside);
    panel.current?.querySelector<HTMLElement>(FIRST)?.focus();
    return () => document.removeEventListener("mousedown", outside);
  }, [open]);

  // The panel opens under the button, aligned to its right edge. In a narrow window that edge can
  // sit near the left side, or a short window can end below the panel: keep it on screen (1.4.10).
  useLayoutEffect(() => {
    const p = panel.current;
    if (!open || !p) return;
    p.style.transform = "";
    p.style.maxHeight = "";
    const r = p.getBoundingClientRect();
    const edge = 8;
    const dx = r.left < edge ? edge - r.left : r.right > window.innerWidth - edge ? window.innerWidth - edge - r.right : 0;
    if (dx) p.style.transform = `translateX(${dx}px)`;
    p.style.maxHeight = `${Math.max(120, window.innerHeight - r.top - edge)}px`;
  }, [open]);

  const onKeyDown = (e: KeyboardEvent) => {
    if (e.key === "Escape" && open) {
      // Not for the table behind it, where Escape clears or closes things too.
      e.stopPropagation();
      close();
    }
  };

  return (
    <div className="popover-wrap" ref={root} onKeyDown={onKeyDown}>
      <button
        type="button"
        ref={button}
        className={iconOnly ? "btn btn-sm btn-icon" : "btn btn-sm"}
        aria-label={label}
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        aria-disabled={unavailable || undefined}
        onClick={() => !unavailable && setOpen((o) => !o)}
      >
        {trigger}
      </button>
      {open && (
        <div
          ref={panel}
          id={id}
          className="menu popover"
          role="group"
          aria-label={panelLabel}
          tabIndex={-1}
          style={{ width }}
          // Tab out of the panel (and the button) closes it. A click on its padding lands on the panel itself.
          onBlur={(e) => !root.current?.contains(e.relatedTarget as Node | null) && setOpen(false)}
        >
          {children(close)}
        </div>
      )}
    </div>
  );
}
