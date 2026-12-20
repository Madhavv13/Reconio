import { useCallback, useEffect, useRef, useState } from "react";
import { filterParse, type FilterError, type View } from "../../ipc";
import { announce } from "../../ui/a11y";
import { fmt } from "../../ui/format";

/** Each view's filter for this session, per engagement. Saved filters (RES-05) come later. */
const session = new Map<string, string>();

/** Sets a view's filter before it opens, for "Show in Resolved" in the inspector. */
export function presetFilter(scope: string, view: View, text: string) {
  session.set(`${scope}\u0000${view}`, text);
}

/** The filter a view shows for this engagement: the last one that was valid. The Export screen
 *  exports the view with it (EXP-01). */
export function sessionFilter(scope: string, view: View): string {
  return (session.get(`${scope}\u0000${view}`) ?? "").trim();
}

/** A pause in typing before the filter is checked and applied. */
const TYPE_DELAY = 250;
/** A longer pause before an error shows, so an unfinished term like `status:` isn't flagged
 *  while it is still being typed. Enter shows it at once. */
const ERROR_DELAY = 450;

export type FilterState = {
  /** What is typed in the filter field. */
  text: string;
  /** The last valid filter: the one the table shows (RES-04 keeps the previous result on an error). */
  active: string;
  /** The error in `text`, once it is shown. */
  error: FilterError | null;
  /** Typing: checked after a pause. */
  type: (text: string) => void;
  /** Chips, Enter, Escape and Clear: checked at once. Resolves to the error, if any. */
  apply: (text: string) => Promise<FilterError | null>;
};

// RES-04: the filter text, checked in Rust (`filter_parse`) before the table uses it.
export function useFilter(view: View, scope: string): FilterState {
  const key = `${scope}\u0000${view}`;
  const [text, setText] = useState(() => session.get(key) ?? "");
  const [active, setActive] = useState(() => (session.get(key) ?? "").trim());
  const [error, setError] = useState<FilterError | null>(null);
  // Only the newest check may change state.
  const seq = useRef(0);
  const typing = useRef<number | undefined>(undefined);
  const showing = useRef<number | undefined>(undefined);
  // The error last read out, so the same one is not read again on the next keystroke.
  const said = useRef("");

  useEffect(() => () => {
    window.clearTimeout(typing.current);
    window.clearTimeout(showing.current);
  }, []);

  const check = useCallback(
    async (t: string, errorDelay: number): Promise<FilterError | null> => {
      const n = ++seq.current;
      window.clearTimeout(showing.current);
      // A failed call is not a filter error: results_query reports anything that goes wrong.
      const e = await filterParse(view, t).catch(() => null);
      if (n !== seq.current) return e;
      if (e) {
        const key = `${e.pos}:${e.len}:${e.message}`;
        if (errorDelay === 0) {
          // Enter, Escape, a chip: the caller reads the error out.
          said.current = key;
          setError(e);
        } else {
          showing.current = window.setTimeout(() => {
            if (n !== seq.current) return;
            setError(e);
            // Typing: the error appears after a pause and nothing else says so (4.1.3). Read it
            // once when it first shows or changes, not on every keystroke that leaves it as it was.
            if (said.current !== key) {
              said.current = key;
              announce(`Filter error at character ${fmt(e.pos + 1)}: ${e.message}`);
            }
          }, errorDelay);
        }
      } else {
        said.current = "";
        setError(null);
        setActive(t.trim());
        session.set(key, t);
      }
      return e;
    },
    [view, key],
  );

  const type = useCallback(
    (t: string) => {
      setText(t);
      // The old error points at text that has changed.
      setError(null);
      seq.current++;
      window.clearTimeout(typing.current);
      window.clearTimeout(showing.current);
      typing.current = window.setTimeout(() => void check(t, ERROR_DELAY), TYPE_DELAY);
    },
    [check],
  );

  const apply = useCallback(
    (t: string) => {
      setText(t);
      window.clearTimeout(typing.current);
      return check(t, 0);
    },
    [check],
  );

  return { text, active, error, type, apply };
}

// ---------- status-class chips (live-hosts.html) ----------

export const STATUS_CLASSES = ["2xx", "3xx", "4xx", "5xx", "err"] as const;
export type StatusClass = (typeof STATUS_CLASSES)[number];

/** The first `status:` term that is not negated, with simple values. */
const STATUS_TERM = /(^|\s)status:([^\s"]*)(?=\s|$)/i;

/** The values of the filter's `status:` term, lowercase. */
export function statusValues(text: string): string[] {
  const m = STATUS_TERM.exec(text);
  return m ? m[2].toLowerCase().split(",").filter(Boolean) : [];
}

/** The filter text with a status class added to or removed from its `status:` term. The chips
 *  edit the text, so the text stays the one description of the filter. */
export function toggleStatus(text: string, cls: StatusClass): string {
  const m = STATUS_TERM.exec(text);
  if (!m) return [text.trim(), `status:${cls}`].filter(Boolean).join(" ");
  const vals = m[2].split(",").filter(Boolean);
  const on = vals.some((v) => v.toLowerCase() === cls);
  const next = on ? vals.filter((v) => v.toLowerCase() !== cls) : [...vals, cls];
  const start = m.index + m[1].length;
  const before = text.slice(0, start);
  const after = text.slice(m.index + m[0].length);
  if (next.length) return `${before}status:${next.join(",")}${after}`;
  return [before.trimEnd(), after.trimStart()].filter(Boolean).join(" ");
}
