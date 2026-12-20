import { useEffect, useRef, useState } from "react";
import { asAppError, exportPreview, type ExportPreview, type ExportSpec } from "../../ipc";

/** A pause after a choice changes before the preview is asked for (EXP-03). */
const DELAY = 200;
/** While a run adds rows the preview is read again this often, as the results views read their totals (RES-10). */
const REFRESH_MS = 2000;

export type PreviewState = {
  /** The newest preview that arrived. It stays on screen while the next one loads. */
  data: ExportPreview | null;
  /** Why the newest request failed. */
  error: string | null;
  /** The choices changed and the preview for them has not arrived. A refresh while a run goes does not set it:
   *  the lines on screen are still the lines of the same choices, just a few rows behind. */
  loading: boolean;
};

type Held = { key: string; data: ExportPreview | null; error: string | null };

/** EXP-03: the first lines of the export, kept up to date as the choices change and while a run
 *  adds rows. Only the newest request may change what is shown, so a slow old answer never replaces
 *  a new one; the core also stops the older request's query, and answers `null` for it.
 *
 *  `running` is true while a run adds rows. */
export function usePreview(spec: ExportSpec, running: boolean): PreviewState {
  const key = JSON.stringify(spec);
  const [held, setHeld] = useState<Held | null>(null);
  // Bumped for a refresh: a run adds rows, a run ends, or the core says a newer request took over.
  const [round, setRound] = useState(0);
  const wasRunning = useRef(false);

  // The refresh clock: every couple of seconds while a run goes, and once more when it ends.
  useEffect(() => {
    if (!running && !wasRunning.current) return;
    wasRunning.current = running;
    if (!running) {
      setRound((n) => n + 1);
      return;
    }
    const t = window.setInterval(() => setRound((n) => n + 1), REFRESH_MS);
    return () => window.clearInterval(t);
  }, [running]);

  useEffect(() => {
    // A stale answer (an older choice, or an older round) is dropped.
    let stale = false;
    const timer = window.setTimeout(() => {
      exportPreview(JSON.parse(key) as ExportSpec).then(
        (data) => {
          if (stale) return;
          // null: the core stopped this request for a newer one. Ask again if nothing newer follows.
          if (data == null) setRound((n) => n + 1);
          else setHeld({ key, data, error: null });
        },
        (e) => !stale && setHeld({ key, data: null, error: asAppError(e).message }),
      );
    }, DELAY);
    return () => {
      stale = true;
      window.clearTimeout(timer);
    };
  }, [key, round]);

  // The preview held belongs to the choices it was built for. For other choices there is nothing
  // to act on until the new one arrives; the old lines stay on screen meanwhile.
  const current = held != null && held.key === key;
  return { data: held?.data ?? null, error: current ? held.error : null, loading: !current };
}
