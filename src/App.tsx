import { useEffect, useRef, useState, type ReactElement } from "react";
import { Activity, Ban, Briefcase, Download, Globe, List, Network, Settings as SettingsIcon, Shield } from "lucide-react";
import { Sidebar, type NavItem } from "./shell/Sidebar";
import { Screen } from "./shell/Screen";
import { ErrorBoundary } from "./shell/ErrorBoundary";
import { EngagementProvider, useEngagement } from "./state/engagement";
import { RunProvider, useRun } from "./state/run";
import { CommandsProvider, useCommands, type Command } from "./state/commands";
import { PipelineBar } from "./shell/PipelineBar";
import { IntegrityBanner } from "./shell/IntegrityBanner";
import { PipelineScreen } from "./screens/pipeline/PipelineScreen";
import { InterruptedDialog } from "./screens/pipeline/RunBanners";
import { RunDetailsScreen } from "./screens/run-details/RunDetails";
import { DroppedScreen } from "./screens/dropped/Dropped";
import { ThirdPartyScreen } from "./screens/third-party/ThirdParty";
import { ResultsScreen } from "./screens/results/Results";
import { ExportScreen } from "./screens/export/ExportScreen";
import { isActiveRun, onboardingDone, resultsCounts, termsGet, type ExportPreset, type ResultCounts, type RunView, type TermsView, type View } from "./ipc";
import { Onboarding } from "./screens/onboarding/Onboarding";
import { Terms } from "./screens/terms/Terms";
import { NewEngagement } from "./screens/engagement-new/NewEngagement";
import { ScopeScreen } from "./screens/scope/ScopeScreen";
import { EngagementSettings } from "./screens/engagement-settings/EngagementSettings";
import { Settings } from "./screens/settings/Settings";
import { fmt } from "./ui/format";

type ScreenId = "pipeline" | "run-details" | "third-party" | "subdomains" | "resolved" | "live" | "dropped" | "scope" | "export" | "engagement" | "settings" | "new";
const RESULT_VIEWS: ScreenId[] = ["subdomains", "resolved", "live"];
/** Screens that belong to a sidebar item without being one. */
const NAV_OF: Partial<Record<ScreenId, ScreenId>> = { "run-details": "pipeline", "third-party": "pipeline" };

const RUN_WORD: Record<string, string> = { running: "Running", stopping: "Stopping", queued: "Queued", paused: "Paused", pausing: "Pausing", interrupted: "Interrupted" };

/** Row counts of the results views for the sidebar: on opening an engagement, then at most
 *  every 3 s while run events arrive. */
function useResultCounts(engagementId: string | undefined, run: RunView | null): ResultCounts | null {
  const [counts, setCounts] = useState<ResultCounts | null>(null);
  const last = useRef(0);
  const timer = useRef<number | undefined>(undefined);
  useEffect(() => {
    setCounts(null);
    if (!engagementId) return;
    last.current = Date.now();
    resultsCounts().then(setCounts, () => setCounts(null));
  }, [engagementId]);
  useEffect(() => {
    if (!engagementId || !run) return;
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => {
      last.current = Date.now();
      resultsCounts().then(setCounts, () => {});
    }, Math.max(0, 3000 - (Date.now() - last.current)));
  }, [engagementId, run]);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  return counts;
}

function Shell() {
  const { loaded, list, active, open } = useEngagement();
  const { view: run } = useRun();
  const counts = useResultCounts(active?.engagement.id, run);
  const [onboarded, setOnboarded] = useState<boolean | null>(null);
  // PRD 15.3: the terms must be accepted before onboarding or anything else, and again if they change.
  const [terms, setTerms] = useState<TermsView | null>(null);
  // J1 step 5 and J2: the Pipeline screen, with Run full pipeline as its one primary action.
  const [screen, setScreen] = useState<ScreenId>("pipeline");
  // The run that Run details and Dropped by scope show; null means the latest.
  const [pickedRun, setPickedRun] = useState<number | null>(null);
  // Third-party hosts opened from Engagement settings → Manage: scroll to the remembered list.
  const [tpRemembered, setTpRemembered] = useState(false);
  // Engagement settings opened from the Scope screen's "Edit program": show the Program panel.
  const [programFocus, setProgramFocus] = useState(false);
  const openProgram = () => {
    setProgramFocus(true);
    setScreen("engagement");
  };
  const openThirdParty = (remembered: boolean) => {
    setTpRemembered(remembered);
    setScreen("third-party");
  };
  // The Export screen starts from what opened it: a preset from the palette, or the results view
  // the user was on. `n` changes on every opening, so it starts afresh even when already open.
  const [exportStart, setExportStart] = useState<{ n: number; preset?: ExportPreset; view?: View }>({ n: 0 });
  const openExport = (preset?: ExportPreset) => {
    setPickedRun(null);
    setExportStart((s) => ({ n: s.n + 1, preset, view: RESULT_VIEWS.includes(screen) ? (screen as View) : undefined }));
    setScreen("export");
  };
  const engagementId = active?.engagement.id;
  useEffect(() => setPickedRun(null), [engagementId]);

  // NAV-02/NAV-03: moving between screens, from the palette or by shortcut (palette.html).
  const hasEngagement = !!active;
  const go = (id: ScreenId) => () => { setPickedRun(null); setProgramFocus(false); setScreen(id); };
  const goTo: Command[] = [
    { id: "go.live", group: "Go to", label: "Live hosts", keys: "G L", enabled: hasEngagement, run: go("live") },
    { id: "go.resolved", group: "Go to", label: "Resolved", keys: "G R", enabled: hasEngagement, run: go("resolved") },
    { id: "go.subdomains", group: "Go to", label: "Subdomains", keys: "G S", enabled: hasEngagement, run: go("subdomains") },
    { id: "go.dropped", group: "Go to", label: "Dropped by scope", keys: "G D", enabled: hasEngagement, run: go("dropped") },
    { id: "go.scope", group: "Go to", label: "Scope", keys: "G P", enabled: hasEngagement, run: go("scope") },
    { id: "go.pipeline", group: "Go to", label: "Pipeline", enabled: hasEngagement, run: go("pipeline") },
    { id: "export.urls", group: "Export", label: "Export URL list", keywords: "save copy live hosts txt", enabled: hasEngagement, run: () => openExport("urls") },
    { id: "export.nuclei", group: "Export", label: "Export Nuclei-ready URL list", keywords: "save copy live hosts txt", enabled: hasEngagement, run: () => openExport("nuclei") },
    { id: "go.engagement", group: "Go to", label: "Engagement settings", enabled: hasEngagement, run: go("engagement") },
    { id: "settings.open", group: "Settings", label: "Open settings", keys: "Ctrl+,", run: go("settings") },
    { id: "engagement.new", group: "Engagements", label: "New engagement", run: go("new") },
  ];
  const termsOk = terms !== null && !terms.needs_acceptance;
  useCommands(onboarded && termsOk ? goTo : [], [hasEngagement, onboarded, termsOk]);

  useEffect(() => {
    onboardingDone().then(setOnboarded);
    termsGet().then(setTerms);
  }, []);

  // If the last engagement is gone (deleted), open the most recent remaining one.
  useEffect(() => {
    if (loaded && !active && list && list.length > 0) open(list[0].id);
  }, [loaded, active, list, open]);

  if (!loaded || onboarded === null || terms === null) return null;

  if (terms.needs_acceptance) return <Terms view={terms} onAccepted={setTerms} />;

  // ONB-01: first launch shows Welcome → Tool check → API keys → First engagement.
  if (!onboarded) {
    return (
      <Onboarding
        onDone={() => {
          setScreen("pipeline");
          setOnboarded(true);
        }}
      />
    );
  }

  const noEngagement = !active && (list?.length ?? 0) === 0;
  const current: ScreenId = noEngagement && screen !== "settings" ? "new" : screen;

  const running = isActiveRun(run);
  // Sidebar as in the mockups.
  const nav: NavItem[] = noEngagement
    ? []
    : [
        { group: "Run" },
        { id: "pipeline", label: "Pipeline", icon: Activity, count: running && run ? RUN_WORD[run.state] : undefined },
        { group: "Results" },
        { id: "subdomains", label: "Subdomains", icon: List, count: counts ? fmt(counts.subdomains) : undefined, countLabel: counts?.subdomains === 1 ? "host" : "hosts" },
        { id: "resolved", label: "Resolved", icon: Network, count: counts ? fmt(counts.resolved) : undefined, countLabel: counts?.resolved === 1 ? "host" : "hosts" },
        { id: "live", label: "Live hosts", icon: Globe, count: counts ? fmt(counts.live) : undefined, countLabel: counts?.live === 1 ? "response" : "responses" },
        {
          id: "dropped", label: "Dropped by scope", icon: Ban,
          count: run ? fmt(run.stages.reduce((n, x) => n + x.drop_count, 0)) : undefined, countLabel: "dropped",
        },
        { group: "Engagement" },
        { id: "scope", label: "Scope", icon: Shield, count: active ? fmt(active.rule_count) : undefined, countLabel: active?.rule_count === 1 ? "rule" : "rules" },
        { id: "export", label: "Export", icon: Download },
        { id: "engagement", label: "Engagement settings", icon: Briefcase },
      ];
  const bottom: NavItem[] = [{ id: "settings", label: "Settings", icon: SettingsIcon }];

  const screens: Record<ScreenId, () => ReactElement> = {
    new: () => (
      <Screen title="New engagement">
        <NewEngagement onCreated={() => setScreen("pipeline")} onCancel={noEngagement ? undefined : () => setScreen("pipeline")} />
      </Screen>
    ),
    pipeline: () => (
      <PipelineScreen
        onEditScope={() => setScreen("scope")}
        onCustomize={() => setScreen("settings")}
        onDetails={(id) => { setPickedRun(id); setScreen("run-details"); }}
        onThirdParty={() => openThirdParty(false)}
      />
    ),
    "third-party": () => <ThirdPartyScreen focusRemembered={tpRemembered} onPolicy={() => setScreen("engagement")} />,
    "run-details": () => {
      const id = pickedRun ?? run?.run_id;
      return id == null ? <PipelineScreen onEditScope={() => setScreen("scope")} onCustomize={() => setScreen("settings")} onDetails={() => {}} onThirdParty={() => openThirdParty(false)} /> : (
        <RunDetailsScreen key={id} runId={id} onRun={setPickedRun} onBack={() => setScreen("pipeline")} />
      );
    },
    subdomains: () => <ResultsScreen view="subdomains" onPipeline={() => setScreen("pipeline")} onView={setScreen} />,
    resolved: () => <ResultsScreen view="resolved" onPipeline={() => setScreen("pipeline")} onView={setScreen} />,
    live: () => <ResultsScreen view="live" onPipeline={() => setScreen("pipeline")} onView={setScreen} />,
    dropped: () => <DroppedScreen runId={pickedRun} onRun={setPickedRun} onEditScope={() => setScreen("scope")} />,
    scope: () => <ScopeScreen onEditProgram={openProgram} />,
    export: () => <ExportScreen key={exportStart.n} preset={exportStart.preset} view={exportStart.view} onView={setScreen} />,
    engagement: () => <EngagementSettings onManageThirdParty={() => openThirdParty(true)} focusProgram={programFocus} />,
    settings: () => <Settings />,
  };

  return (
    <div className="app">
      <div className="app-side">
        <Sidebar
          items={nav}
          bottom={bottom}
          current={NAV_OF[current] ?? current}
          onSelect={(id) => {
            setProgramFocus(false);
            if (id === "export") return openExport();
            setPickedRun(null);
            setScreen(id as ScreenId);
          }}
          onNewEngagement={() => setScreen("new")}
        />
      </div>
      <main className={active?.integrity && current !== "settings" && current !== "new" ? "app-main has-banner" : "app-main"}>
        {/* NFR-R3: a database that failed its check opens read-only; every engagement screen says so. */}
        {current !== "settings" && current !== "new" && <IntegrityBanner />}
        <div className={running && current !== "new" ? "content" : "content no-pipe"}>
          <ErrorBoundary key={current}>{screens[current]()}</ErrorBoundary>
          {running && current !== "new" && <PipelineBar onDropped={() => { setPickedRun(null); setScreen("dropped"); }} onThirdParty={() => openThirdParty(false)} />}
        </div>
        {/* J3: after a crash, the interrupted run asks to be resumed or discarded. */}
        {run?.state === "interrupted" && active && <InterruptedDialog key={run.run_id} v={run} engagement={active.engagement.name} />}
      </main>
    </div>
  );
}

// App shell (NAV-01): floating sidebar, one content panel, a floating bar over the content.
export default function App() {
  return (
    <EngagementProvider>
      <RunProvider>
        <CommandsProvider>
          <Shell />
        </CommandsProvider>
      </RunProvider>
    </EngagementProvider>
  );
}
