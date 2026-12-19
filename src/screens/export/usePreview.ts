import { useEffect, useState } from "react";
import { asAppError, exportPreview, type ExportPreview, type ExportSpec } from "../../ipc";

/** A pause after a choice changes before the preview is asked for (EXP-03). */
const DELAY = 200;

export type PreviewState = {
  /** The newest preview that arrived. It stays on screen while the next one loads. */
  data: ExportPreview | null;
  /** Why the newest request failed. */
  error: string | null;
  /** The newest request has not answered yet. */
  loading: boolean;
};

/** EXP-03: the first lines of the export, kept up to date as the choices change. Only the
 *  newest request may change what is shown, so a slow old answer never replaces a new one. */
export function usePreview(spec: ExportSpec): PreviewState {
  const [state, setState] = useState<PreviewState>({ data: null, error: null, loading: true });
  const key = JSON.stringify(spec);

  useEffect(() => {
    let stale = false;
    setState((s) => ({ ...s, loading: true }));
    const timer = window.setTimeout(() => {
      exportPreview(JSON.parse(key) as ExportSpec).then(
        (data) => !stale && setState({ data, error: null, loading: false }),
        (e) => !stale && setState({ data: null, error: asAppError(e).message, loading: false }),
      );
    }, DELAY);
    return () => {
      stale = true;
      window.clearTimeout(timer);
    };
  }, [key]);

  return state;
}
