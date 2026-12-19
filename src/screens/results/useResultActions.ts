import { useCallback, useEffect, useRef, useState } from "react";
import { asAppError, resultsCopy, resultsOpenUrl, type View } from "../../ipc";
import { announce } from "../../ui/a11y";
import { copyText } from "../../ui/clipboard";
import { fmt } from "../../ui/format";
import type { CopyKind } from "./columns";
import type { RowSelection } from "./useSelection";

/** How long the bar shows what a copy did. */
const STATUS_MS = 3000;

type Args = {
  view: View;
  /** The filter the table shows: "select all" means the rows this keeps. */
  filter: string;
  /** The snapshot the table shows, so the copy holds the rows the count was taken from (RES-10). */
  snapshot: number | null;
  selection: RowSelection;
};

export type ResultActions = {
  /** Copies the checked rows' hosts, URLs or IPs (RES-08). Rust builds the text. */
  copy: (kind: CopyKind) => Promise<void>;
  /** Opens a Live hosts row's URL in the system browser (RES-08). */
  open: (row: { id: number; name: string }) => Promise<void>;
  /** What the last copy did, for a few seconds; the screen reader already heard it. */
  status: string | null;
};

// The clipboard and browser actions of the results views (RES-08).
export function useResultActions({ view, filter, snapshot, selection }: Args): ResultActions {
  const [status, setStatus] = useState<string | null>(null);
  const timer = useRef<number | undefined>(undefined);
  useEffect(() => () => window.clearTimeout(timer.current), []);

  const say = useCallback((text: string) => {
    setStatus(text);
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => setStatus(null), STATUS_MS);
  }, []);

  const request = selection.request;
  const copy = useCallback(
    async (kind: CopyKind) => {
      try {
        const r = await resultsCopy(view, filter, kind.what, request, snapshot);
        if (r.count === 0) {
          const none = `The checked rows have no ${kind.many}.`;
          announce(none);
          say(none);
          return;
        }
        const what = `${fmt(r.count)} ${r.count === 1 ? kind.one : kind.many}`;
        if (await copyText(r.text, what)) say(`${what} copied`);
        else say("Copy failed");
      } catch (e) {
        announce(`The rows could not be copied. ${asAppError(e).message}`);
        say("Copy failed");
      }
    },
    [view, filter, snapshot, request, say],
  );

  const open = useCallback(async (row: { id: number; name: string }) => {
    try {
      await resultsOpenUrl(row.id);
      announce(`Opened ${row.name} in your browser.`);
    } catch (e) {
      announce(asAppError(e).message);
    }
  }, []);

  return { copy, open, status };
}
