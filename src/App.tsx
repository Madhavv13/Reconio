import { useCallback, useEffect, useRef, useState, type ReactElement } from "react";
import { Activity, AlertTriangle, Ban, Briefcase, Download, Globe, History, List, Network, Pause, Play, Plus, RotateCcw, Search, Settings as SettingsIcon, Shield, Square } from "lucide-react";
import { Sidebar, type NavItem } from "./shell/Sidebar";
import { Screen } from "./shell/Screen";
import { ErrorBoundary } from "./shell/ErrorBoundary";
import { EngagementProvider, useEngagement } from "./state/engagement";
import { RunProvider, useRun } from "./state/run";
import { CommandsProvider, useCommands, type Command } from "./state/commands";
import { PipelineBar, type RunDialog } from "./shell/PipelineBar";
import { PaletteHost, openPalette } from "./shell/CommandPalette";
import { IntegrityBanner } from "./shell/IntegrityBanner";
import { StartupError } from "./shell/StartupError";
import { PipelineScreen } from "./screens/pipeline/PipelineScreen";
import { InterruptedDialog } from "./screens/pipeline/RunBanners";
import { RunDetailsScreen } from "./screens/run-details/RunDetails";
import { DroppedScreen } from "./screens/dropped/Dropped";
import { ThirdPartyScreen } from "./screens/third-party/ThirdParty";
import { ResultsScreen } from "./screens/results/Results";
import { ExportScreen } from "./screens/export/ExportScreen";
import { appReady, asAppError, isActiveRun, onboardingDone, resultsCounts, scopeList, termsGet, type ExportPreset, type ResultCounts, type RunView, type TermsView, type View } from "./ipc";
import { Onboarding } from "./screens/onboarding/Onboarding";
import { Terms } from "./screens/terms/Terms";
import { NewEngagement } from "./screens/engagement-new/NewEngagement";
import { ScopeScreen } from "./screens/scope/ScopeScreen";
import { EngagementSettings } from "./screens/engagement-settings/EngagementSettings";
import { SECTIONS as SETTINGS_SECTIONS, Settings, type SettingsSection } from "./screens/settings/Settings";
import { FILTER_INPUT_ID } from "./screens/results/FilterBar";
import { fmt } from "./ui/format";
import { useTools } from "./screens/settings/useTools";
import { announce } from "./ui/a11y";
import { countRender } from "./ui/renderCount";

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
  countRender("Shell");
  const { loaded, list, active, open, loadError, retryLoad } = useEngagement();
  const { view: run, startPicked, starting, startError, pause, resume, stop } = useRun();
  const counts = useResultCounts(active?.engagement.id, run);
  const [onboarded, setOnboarded] = useState<boolean | null>(null);
  // PRD 15.3: the terms must be accepted before onboarding or anything else, and again if they change.
  const [terms, setTerms] = useState<TermsView | null>(null);
  // M3: a failed startup call shows an error with Retry instead of a blank window.
  const [bootError, setBootError] = useState<string | null>(null);
  const [retrying, setRetrying] = useState(false);
  const [attempt, setAttempt] = useState(0);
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
  // Settings opens on the section the palette asked for; `n` remounts it for each request.
  const [settingsStart, setSettingsStart] = useState<{ n: number; section?: SettingsSection }>({ n: 0 });
  // NAV-02: the command palette, and the Stop or Discard dialog that the pipeline bar shows.
  const [runDialog, setRunDialog] = useState<RunDialog>(null);

  // NAV-02/NAV-03: everything the palette lists and every shortcut (palette.html, settings.html).
  const hasEngagement = !!active;
  const noEngagement = !active && (list?.length ?? 0) === 0;
  const current: ScreenId = noEngagement && screen !== "settings" ? "new" : screen;
  const running = isActiveRun(run);
  // M6: why a run cannot start for scope or tools, the same reasons the Pipeline screen shows.
  // The palette lists them next to Run full pipeline, and Ctrl+Enter takes the user to the
  // Pipeline screen, where the error is visible and focused.
  const { block: toolBlock } = useTools();
  const [scopeBlock, setScopeBlock] = useState<string | null>(null);
  const ruleCount = active?.rule_count;
  useEffect(() => {
    if (!engagementId) return setScopeBlock(null);
    let live = true;
    scopeList().then((v) => live && setScopeBlock(v.block?.message ?? null), () => {});
    return () => { live = false; };
  }, [engagementId, ruleCount, current]);
  const [refusals, setRefusals] = useState(0);
  const goPipelineWith = (reason: string) => {
    announce(`The run cannot start. ${reason}`);
    setPickedRun(null);
    setProgramFocus(false);
    setScreen("pipeline");
    setRefusals((n) => n + 1);
  };
  // The core can still refuse a start the checks above allowed: show its reason on the Pipeline screen.
  useEffect(() => {
    if (!startError) return;
    setScreen("pipeline");
    setRefusals((n) => n + 1);
  }, [startError]);
  // The pipeline bar, which owns the Pause, Resume and Stop buttons, shows on every screen but New engagement.
  const barShown = running && current !== "new";
  useEffect(() => {
    if (!barShown) setRunDialog(null);
  }, [barShown]);
  const go = (id: ScreenId) => () => { setPickedRun(null); setProgramFocus(false); setScreen(id); };
  const rid = run?.run_id;
  const rstate = run?.state;
  const runWhy = (...needs: [boolean, string][]) => needs.find(([bad]) => bad)?.[1];
  const startWhy = runWhy(
    [!hasEngagement, "Open an engagement first."],
    [current === "new", "Finish or cancel the new engagement first."],
    [running, `Run ${rid} is already ${rstate === "queued" ? "queued" : "active"}.`],
    [starting, "A run is starting."],
    [!!scopeBlock, scopeBlock ?? ""],
    [!!toolBlock, `The tool check failed. ${toolBlock}`],
  );
  const pauseWhy = runWhy([!barShown, "No run is active."], [rstate !== "running", `Run ${rid} is ${rstate}, so it cannot be paused now.`]);
  const resumeWhy = runWhy([!barShown, "No run is active."], [rstate !== "paused" && rstate !== "interrupted", `Run ${rid} is ${rstate}. Only a paused or interrupted run can resume.`]);
  const stopWhy = runWhy(
    [!barShown, "No run is active."],
    [rstate === "interrupted", `Run ${rid} was interrupted. Resume it, or use Discard the rest on the Pipeline screen.`],
    [rstate === "stopping" || rstate === "pausing", `Run ${rid} is already ${rstate}.`],
  );
  const failed = (e: unknown) => announce(asAppError(e).message);
  const goTo: Command[] = [
    { id: "palette.open", group: "General", label: "Command palette", keys: "Ctrl+K", inPalette: false, run: openPalette },
    ...(list ?? [])
      .filter((x) => x.id !== engagementId)
      .map((x): Command => ({
        id: `engagement.open.${x.id}`, group: "Engagements", label: `Open ${x.name}`, keywords: `switch engagement ${x.client ?? ""}`, icon: Briefcase,
        run: () => {
          if (screen === "new") setScreen("pipeline");
          open(x.id).then(() => announce(`Opened ${x.name}.`), failed);
        },
      })),
    { id: "engagement.new", group: "Engagements", label: "New engagement", keywords: "create add", icon: Plus, run: go("new") },
    { id: "run.start", group: "Run", label: "Run full pipeline", keywords: "start scan recon", keys: "Ctrl+Enter", typing: false, icon: Play, enabled: !startWhy, why: startWhy, run: () => void startPicked(), onRefused: () => (startWhy && (scopeBlock || toolBlock) ? goPipelineWith(startWhy) : startWhy && announce(startWhy)) },
    {
      id: "run.pause", group: "Run", label: "Pause run", keywords: "hold wait", icon: Pause, enabled: !pauseWhy, why: pauseWhy,
      run: () => pause().then(() => announce(`Pausing run ${rid}. Unfinished chunks wait for Resume.`), failed),
    },
    { id: "run.resume", group: "Run", label: "Resume run", keywords: "continue", icon: RotateCcw, enabled: !resumeWhy, why: resumeWhy, run: () => resume().catch(failed) },
    {
      id: "run.stop", group: "Run", label: "Stop run", keywords: "cancel end discard queue", icon: Square, enabled: !stopWhy, why: stopWhy,
      run: () => {
        if (rstate === "queued") stop().then(() => announce(`Run ${rid} removed from the queue.`), failed);
        else setRunDialog(rstate === "paused" ? "discard" : "stop");
      },
    },
    { id: "run.details", group: "Run", label: "Open run details", keywords: "history exact arguments", icon: History, enabled: hasEngagement && !!run, run: go("run-details") },
    { id: "run.third-party", group: "Run", label: "Review third-party hosts", keywords: "cname held", icon: AlertTriangle, enabled: hasEngagement, run: () => openThirdParty(false) },
    { id: "go.live", group: "Go to", label: "Live hosts", icon: Globe, keys: "G L", enabled: hasEngagement, run: go("live") },
    { id: "go.resolved", group: "Go to", label: "Resolved", icon: Network, keys: "G R", enabled: hasEngagement, run: go("resolved") },
    { id: "go.subdomains", group: "Go to", label: "Subdomains", icon: List, keys: "G S", enabled: hasEngagement, run: go("subdomains") },
    { id: "go.dropped", group: "Go to", label: "Dropped by scope", icon: Ban, keys: "G D", enabled: hasEngagement, run: go("dropped") },
    { id: "go.scope", group: "Go to", label: "Scope", icon: Shield, keys: "G P", enabled: hasEngagement, run: go("scope") },
    { id: "go.pipeline", group: "Go to", label: "Pipeline", icon: Activity, enabled: hasEngagement, run: go("pipeline") },
    { id: "go.engagement", group: "Go to", label: "Engagement settings", icon: Briefcase, enabled: hasEngagement, run: go("engagement") },
    {
      id: "results.filter", group: "Results", label: "Focus the filter", keywords: "search query", keys: "/", icon: Search, enabled: RESULT_VIEWS.includes(current),
      run: () => {
        const el = document.getElementById(FILTER_INPUT_ID) as HTMLInputElement | null;
        el?.focus();
        el?.select();
      },
    },
    { id: "export.urls", group: "Export", label: "Export URL list", keywords: "save copy live hosts txt", icon: Download, enabled: hasEngagement, run: () => openExport("urls") },
    { id: "export.nuclei", group: "Export", label: "Export Nuclei-ready URL list", keywords: "save copy live hosts txt", icon: Download, enabled: hasEngagement, run: () => openExport("nuclei") },
    { id: "settings.open", group: "Settings", label: "Open settings", icon: SettingsIcon, keys: "Ctrl+,", run: go("settings") },
    ...SETTINGS_SECTIONS.map((x): Command => ({
      id: `settings.${x.id}`, group: "Settings", label: x.label, keywords: "settings preferences", icon: x.icon,
      run: () => {
        setSettingsStart((s) => ({ n: s.n + 1, section: x.id }));
        go("settings")();
      },
    })),
  ];
  const termsOk = terms !== null && !terms.needs_acceptance;
  // The registry is rebuilt whenever anything the palette shows changes: labels, availability, reasons.
  const signature = JSON.stringify(goTo.map((c) => [c.id, c.label, c.enabled, c.why]));
  useCommands(onboarded && termsOk ? goTo : [], [onboarded, termsOk, signature]);

  const loadStartup = useCallback(
    () =>
      Promise.all([onboardingDone(), termsGet()]).then(
        ([o, t]) => {
          setOnboarded(o);
          setTerms(t);
          setBootError(null);
        },
        (e) => setBootError(asAppError(e).message),
      ),
    [],
  );
  useEffect(() => {
    void loadStartup();
  }, [loadStartup]);
  const retryStartup = () => {
    setRetrying(true);
    announce("Retrying.");
    Promise.all([loadError ? retryLoad() : null, bootError ? loadStartup() : null]).finally(() => {
      setRetrying(false);
      setAttempt((n) => n + 1);
    });
  };

  // NFR-P1: once the first screen has painted, tell the core, which records the start-up time.
  useEffect(() => {
    if (!loaded || onboarded === null) return;
    const id = requestAnimationFrame(() => requestAnimationFrame(() => void appReady().catch(() => {})));
    return () => cancelAnimationFrame(id);
  }, [loaded, onboarded]);

  // If the last engagement is gone (deleted), open the most recent remaining one.
  useEffect(() => {
    if (loaded && !active && list && list.length > 0) open(list[0].id);
  }, [loaded, active, list, open]);

  const problem = loadError ?? bootError;
  if (problem && (!loaded || onboarded === null || terms === null)) return <StartupError message={problem} busy={retrying} attempt={attempt} onRetry={retryStartup} />;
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
        focusError={refusals}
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
    settings: () => <Settings key={settingsStart.n} start={settingsStart.section} />,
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
          onPalette={openPalette}
        />
      </div>
      <main className={active?.integrity && current !== "settings" && current !== "new" ? "app-main has-banner" : "app-main"}>
        {/* NFR-R3: a database that failed its check opens read-only; every engagement screen says so. */}
        {current !== "settings" && current !== "new" && <IntegrityBanner />}
        <div className={barShown ? "content" : "content no-pipe"}>
          <ErrorBoundary key={current}>{screens[current]()}</ErrorBoundary>
          {barShown && <PipelineBar onDropped={() => { setPickedRun(null); setScreen("dropped"); }} onThirdParty={() => openThirdParty(false)} dialog={runDialog} setDialog={setRunDialog} />}
        </div>
        {/* J3: after a crash, the interrupted run asks to be resumed or discarded. */}
        {run?.state === "interrupted" && active && <InterruptedDialog key={run.run_id} v={run} engagement={active.engagement.name} />}
      </main>
      <PaletteHost />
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
