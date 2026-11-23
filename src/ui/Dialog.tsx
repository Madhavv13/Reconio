import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import { restoreFocus } from "./a11y";

/** Everything Tab can reach inside the dialog. Disabled and hidden controls are skipped. */
const FOCUSABLE =
  "input:not([disabled]):not([type=hidden]), textarea:not([disabled]), select:not([disabled]), button:not([disabled]), [href], [tabindex]:not([tabindex='-1'])";

type Props = {
  title: string;
  onClose: () => void;
  children: ReactNode;
  /** Buttons for the dialog-actions row. One primary or danger button per dialog. */
  actions: ReactNode;
  width?: number;
  alert?: boolean;
};

// Modal dialog on thick glass over a scrim (design system: dialog, scrim). Esc and the
// scrim close it; focus moves into it on open and back to the opener on close.
export function Dialog({ title, onClose, children, actions, width, alert }: Props) {
  const id = useId();
  const ref = useRef<HTMLDivElement>(null);
  // Parents pass a new onClose on every render; keep the latest without re-running the effect,
  // which would move focus back to the first field on every keystroke or click.
  const close = useRef(onClose);
  close.current = onClose;
  // The control that opened the dialog, read during the first render: by the time an effect
  // runs, React has already moved focus to an autoFocus button inside the dialog.
  const [opener] = useState(() => document.activeElement as HTMLElement | null);

  useEffect(() => {
    // Focus the field the user came to fill in: [autofocus], then a text box, then the first button.
    const q = (sel: string) => ref.current?.querySelector<HTMLElement>(sel);
    const first =
      q("[autofocus]") ?? q("textarea:not([disabled])") ?? q("input:not([type=checkbox]):not([type=radio]):not([disabled])") ?? q("button:not([disabled])");
    first?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") close.current();
      if (e.key === "Tab" && ref.current) {
        const items = [...ref.current.querySelectorAll<HTMLElement>(FOCUSABLE)];
        if (!items.length) return;
        const [a, z] = [items[0], items[items.length - 1]];
        if (e.shiftKey && document.activeElement === a) {
          z.focus();
          e.preventDefault();
        } else if (!e.shiftKey && document.activeElement === z) {
          a.focus();
          e.preventDefault();
        }
      }
    };
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("keydown", onKey);
      // 2.4.3: back to the opener, or to the screen title if the opener is gone.
      restoreFocus(opener);
    };
  }, []);

  return (
    <div className="scrim" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div
        ref={ref}
        className="dialog"
        role={alert ? "alertdialog" : "dialog"}
        aria-modal="true"
        aria-labelledby={id}
        style={width ? { width } : undefined}
      >
        <h2 className="dialog-title" id={id}>{title}</h2>
        {children}
        <div className="dialog-actions">{actions}</div>
      </div>
    </div>
  );
}
