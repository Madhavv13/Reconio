import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from "react";
import {
  asAppError, engagementActive, engagementCreate, engagementDelete, engagementList, engagementOpen, engagementUpdate,
  type ActiveEngagement, type Engagement, type NewEngagement,
} from "../ipc";

type Ctx = {
  /** null until the first load finishes. */
  list: Engagement[] | null;
  active: ActiveEngagement | null;
  loaded: boolean;
  /** Why the first load failed (the engagement list or the active engagement), else null. */
  loadError: string | null;
  /** Tries the first load again, after `loadError`. */
  retryLoad: () => Promise<void>;
  open: (id: string) => Promise<void>;
  create: (input: NewEngagement) => Promise<ActiveEngagement>;
  update: (name: string, client: string | null, notes: string | null) => Promise<void>;
  remove: (typedName: string) => Promise<void>;
  /** Re-reads the active engagement (attestation, size) and the list. */
  refresh: () => Promise<void>;
};

const EngagementContext = createContext<Ctx | null>(null);

export function EngagementProvider({ children }: { children: ReactNode }) {
  const [list, setList] = useState<Engagement[] | null>(null);
  const [active, setActive] = useState<ActiveEngagement | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    const [l, a] = await Promise.all([engagementList(), engagementActive()]);
    setList(l);
    setActive(a);
    setLoaded(true);
  }, []);

  // The first load, and Retry after it fails. A failure is kept for the shell to show; it must not
  // leave the window blank.
  const load = useCallback(async () => {
    try {
      await refresh();
      setLoadError(null);
    } catch (e) {
      setLoadError(asAppError(e).message);
    }
  }, [refresh]);

  useEffect(() => {
    void load();
  }, [load]);

  const value = useMemo<Ctx>(
    () => ({
      list,
      active,
      loaded,
      loadError,
      retryLoad: load,
      refresh,
      open: async (id) => {
        setActive(await engagementOpen(id));
        setList(await engagementList());
      },
      create: async (input) => {
        const a = await engagementCreate(input);
        setActive(a);
        setList(await engagementList());
        return a;
      },
      update: async (name, client, notes) => {
        if (!active) return;
        await engagementUpdate(active.engagement.id, name, client, notes);
        await refresh();
      },
      remove: async (typedName) => {
        if (!active) return;
        await engagementDelete(active.engagement.id, typedName);
        await refresh();
      },
    }),
    [list, active, loaded, loadError, load, refresh],
  );

  return <EngagementContext.Provider value={value}>{children}</EngagementContext.Provider>;
}

export function useEngagement(): Ctx {
  const c = useContext(EngagementContext);
  if (!c) throw new Error("useEngagement outside EngagementProvider");
  return c;
}
