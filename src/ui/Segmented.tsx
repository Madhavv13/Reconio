import { useLayoutEffect, useRef } from "react";
import { glide } from "./motion";

type Props<T extends string> = {
  label: string;
  value: T;
  /** A disabled option stays visible but can't be chosen. */
  options: { value: T; label: string; disabled?: boolean }[];
  onChange: (v: T) => void;
  /** Compact, for panel heads (the log's level filter). */
  size?: "sm";
};

// Segmented control (design system: seg, seg-thumb). The thumb slides to the pressed option,
// the same motion as glass.js slideX: 0.34 s expo.out, none under reduced motion.
export function Segmented<T extends string>({ label, value, options, onChange, size }: Props<T>) {
  const root = useRef<HTMLDivElement>(null);
  const thumb = useRef<HTMLSpanElement>(null);
  const first = useRef(true);

  useLayoutEffect(() => {
    const btn = root.current?.querySelector<HTMLButtonElement>('button[aria-pressed="true"]');
    if (!btn || !thumb.current) return;
    const props = { x: btn.offsetLeft, width: btn.offsetWidth };
    glide(thumb.current, props, first.current);
    first.current = false;
  }, [value]);

  return (
    <div className="seg" role="group" aria-label={label} ref={root} style={size === "sm" ? { height: "var(--size-control-sm)" } : undefined}>
      <span className="seg-thumb" ref={thumb} />
      {options.map((o) => (
        <button key={o.value} type="button" aria-pressed={o.value === value} disabled={o.disabled} onClick={() => onChange(o.value)} style={size === "sm" ? { height: 20, fontSize: 12 } : undefined}>
          {o.label}
        </button>
      ))}
    </div>
  );
}
