import { useCallback, useEffect, useState } from "react";
import { asAppError, savedFilterDelete, savedFilterList, savedFilterSave, type SavedFilter, type View } from "../../ipc";

export type SavedFilters = {
  list: SavedFilter[];
  /** Why the list could not be read, if it could not. */
  error: string | null;
  /** Rejects with the AppError's message when Rust refuses the name or the filter. */
  save: (name: string, query: string) => Promise<SavedFilter>;
  remove: (f: SavedFilter) => Promise<void>;
};

// RES-05: the view's saved filters in this engagement. Rust checks every name and query.
export function useSavedFilters(view: View): SavedFilters {
  const [list, setList] = useState<SavedFilter[]>([]);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(
    () =>
      savedFilterList(view)
        .then((l) => {
          setList(l);
          setError(null);
        })
        .catch((e) => setError(asAppError(e).message)),
    [view],
  );
  useEffect(() => void load(), [load]);

  const save = useCallback(
    async (name: string, query: string) => {
      const f = await savedFilterSave(view, name, query);
      await load();
      return f;
    },
    [view, load],
  );

  const remove = useCallback(
    async (f: SavedFilter) => {
      await savedFilterDelete(f.id);
      await load();
    },
    [load],
  );

  return { list, error, save, remove };
}
