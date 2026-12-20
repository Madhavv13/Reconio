// Thin, typed wrappers over the Rust commands and events (PRD §9.4).
// Types in ./bindings are generated from Rust by ts-rs: `npm run test:rust` regenerates them.
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { Tool } from "./bindings/Tool";
import type { ToolStatus } from "./bindings/ToolStatus";
import type { AppError } from "./bindings/AppError";
import type { Engagement } from "./bindings/Engagement";
import type { ActiveEngagement } from "./bindings/ActiveEngagement";
import type { NewEngagement } from "./bindings/NewEngagement";
import type { Preview } from "./bindings/Preview";
import type { ScopeView } from "./bindings/ScopeView";
import type { ApplyResult } from "./bindings/ApplyResult";
import type { Decision } from "./bindings/Decision";
import type { Effect } from "./bindings/Effect";
import type { ImportResult } from "./bindings/ImportResult";

export type { Tool, ToolStatus, AppError, Engagement, ActiveEngagement, NewEngagement };
export type { Preview, ScopeView, ApplyResult, Decision, Effect, ImportResult };
export type { ToolState } from "./bindings/ToolState";
export type { ToolLine } from "./bindings/ToolLine";
export type { Rule } from "./bindings/Rule";
export type { Kind } from "./bindings/Kind";
export type { PreviewRule } from "./bindings/PreviewRule";
export type { Hint } from "./bindings/Hint";
export type { HintAction } from "./bindings/HintAction";
export type { RunBlock } from "./bindings/RunBlock";
export type { Attestation } from "./bindings/Attestation";

/** Every command rejects with an AppError; anything else is wrapped into one. */
export function asAppError(e: unknown): AppError {
  if (e && typeof e === "object" && "code" in e && "message" in e) return e as AppError;
  return { code: "io", message: String(e) };
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(cmd, args);
  } catch (e) {
    throw asAppError(e);
  }
}

// ---------- tools (Module 0) ----------
export const TOOLS: Tool[] = ["subfinder", "dnsx", "httpx"];
export const toolsStatus = () => call<ToolStatus[]>("tools_status");

// ---------- engagements (ENG) ----------
export const engagementList = () => call<Engagement[]>("engagement_list");
export const engagementActive = () => call<ActiveEngagement | null>("engagement_active");
export const engagementCreate = (input: NewEngagement) => call<ActiveEngagement>("engagement_create", { input });
export const engagementOpen = (id: string) => call<ActiveEngagement>("engagement_open", { id });
export const engagementUpdate = (id: string, name: string, client: string | null, notes: string | null) =>
  call<Engagement>("engagement_update", { id, name, client, notes });
export const engagementDelete = (id: string, typedName: string) => call<void>("engagement_delete", { id, typedName });
/** Shows an engagement's folder in the file manager. Rust derives the path from the id. */
export const engagementRevealFolder = (id: string) => call<void>("engagement_reveal_folder", { id });

// ---------- scope (SCOPE) ----------
export const scopeList = () => call<ScopeView>("scope_list");
/** `fresh`: preview against no saved rules (New engagement) instead of the open engagement's. */
export const scopeParsePreview = (inText: string, outText: string, fresh: boolean) =>
  call<Preview>("scope_parse_preview", { inText, outText, fresh });
export const scopeApply = (inText: string, outText: string, note: string | null, reconfirm: boolean) =>
  call<ApplyResult>("scope_apply", { inText, outText, note, reconfirm });
/** Deleting a rule can bring hidden hosts back; the result says how many (SCOPE-07). */
export const scopeDelete = (id: number) => call<ApplyResult>("scope_delete", { id });
export const scopeTest = (input: string) => call<Decision>("scope_test", { input });
export const scopeImport = (text: string, fileName: string, list: Effect) =>
  call<ImportResult>("scope_import", { text, fileName, list });

// ---------- settings, keys, onboarding (SET, ONB) ----------
import type { Settings } from "./bindings/Settings";
import type { KeyStatus } from "./bindings/KeyStatus";
import type { DataInfo } from "./bindings/DataInfo";
import type { KeyTestResult } from "./bindings/KeyTestResult";
export type { Settings, KeyStatus, DataInfo, KeyTestResult };
export type { KeyVerdict } from "./bindings/KeyVerdict";
export type { Density } from "./bindings/Density";

export const settingsGet = () => call<Settings>("settings_get");
export const settingsSet = (settings: Settings) => call<Settings>("settings_set", { settings });
export const onboardingDone = () => call<boolean>("onboarding_done");
export const onboardingComplete = () => call<void>("onboarding_complete");
export const keysList = () => call<KeyStatus[]>("keys_list");
export const keysSet = (source: string, value: string) => call<KeyStatus>("keys_set", { source, value });
export const keysDelete = (source: string) => call<void>("keys_delete", { source });
/** SET-01: asks the key's own source whether it accepts the saved key, through the bundled subfinder. The key never leaves the core. */
export const keyTest = (source: string) => call<KeyTestResult>("key_test", { source });
export const dataInfo = () => call<DataInfo>("data_info");

// ---------- terms, privacy, updates, resolvers, licenses (PRD 15.3, SET-02, SET-04, SET-08, SET-09, UPD) ----------
import type { TermsView } from "./bindings/TermsView";
import type { DestinationView } from "./bindings/DestinationView";
import type { KeyStorage } from "./bindings/KeyStorage";
import type { ResolverResult } from "./bindings/ResolverResult";
import type { ToolLicense } from "./bindings/ToolLicense";
import type { UpdateStatus } from "./bindings/UpdateStatus";
export type { TermsView, DestinationView, KeyStorage, ResolverResult, ToolLicense, UpdateStatus };
export type { DestState } from "./bindings/DestState";
export type { StorageKind } from "./bindings/StorageKind";
export type { UpdateState } from "./bindings/UpdateState";
export type { ToolOrigin } from "./bindings/ToolOrigin";

/** The terms to accept, and whether this user must accept them now (first launch, or a new version). */
export const termsGet = () => call<TermsView>("terms_get");
export const termsAccept = (version: string) => call<TermsView>("terms_accept", { version });
/** SET-08: every network destination other than recon traffic, from one table in Rust. */
export const privacyDestinations = () => call<DestinationView[]>("privacy_destinations");
/** SET-04: one DNS question to each resolver; the result keeps the order given. */
export const resolversTest = (resolvers: string[]) => call<ResolverResult[]>("resolvers_test", { resolvers });
/** SET-09: the MIT license texts of the bundled tools. */
export const licensesList = () => call<ToolLicense[]>("licenses_list");
/** SET-01, SET-02: where keys are kept, and whether session-only keys can be chosen. */
export const keysStorage = () => call<KeyStorage>("keys_storage");
export const keysUseSessionOnly = () => call<KeyStorage>("keys_use_session_only");
/** UPD-01: nothing here is set up in this build; the status says so. */
export const updateStatus = () => call<UpdateStatus>("update_status");
export const updateCheck = () => call<UpdateStatus>("update_check");
export const updateInstall = () => call<void>("update_install");
/** Shows the data folder in the file manager. Rust picks the path; the webview cannot name one. */
export const dataFolderReveal = () => call<void>("data_folder_reveal");

// ---------- the machine and the process (NFR-A4, NFR-P1) ----------
import type { SystemPrefs } from "./bindings/SystemPrefs";
export type { SystemPrefs };
export const systemPrefs = () => call<SystemPrefs>("system_prefs");
/** The first screen is interactive: the core records the start-up time (docs/PERF.md). */
export const appReady = () => call<void>("app_ready");

// ---------- runs (RUN) ----------
import type { RunView } from "./bindings/RunView";
import type { RunSummary } from "./bindings/RunSummary";
import type { ProfileView } from "./bindings/ProfileView";
import type { ProfileName } from "./bindings/ProfileName";
import type { LogLine } from "./bindings/LogLine";
import type { RunLogEvent } from "./bindings/RunLogEvent";
export type { RunView, RunSummary, ProfileView, ProfileName, LogLine, RunLogEvent };
export type { RunState } from "./bindings/RunState";
import type { Stage } from "./bindings/Stage";
export type { Stage };
export type { ChunkRef } from "./bindings/ChunkRef";
export type { ChunkCount } from "./bindings/ChunkCount";
export type { StageState } from "./bindings/StageState";
export type { StageView } from "./bindings/StageView";
export type { StatusClasses } from "./bindings/StatusClasses";
export type { Level } from "./bindings/Level";

export const runProfiles = () => call<ProfileView[]>("run_profiles");
export const runStart = (profile: ProfileName) => call<RunView>("run_start", { profile });
export const runStop = () => call<RunView | null>("run_stop");
export const runPause = () => call<RunView>("run_pause");
export const runResume = (runId: number) => call<RunView>("run_resume", { runId });
export const runChunkRetry = (stage: Stage, seq: number) => call<RunView | null>("run_chunk_retry", { stage, seq });
export const runChunkSkip = (stage: Stage, seq: number) => call<RunView | null>("run_chunk_skip", { stage, seq });
export const runCurrent = () => call<RunView | null>("run_current");
export const runHistory = () => call<RunSummary[]>("run_history");
export const runLogTail = (runId: number) => call<LogLine[]>("run_log_tail", { runId });
export const runOpenLog = (runId: number) => call<void>("run_open_log", { runId });
export const onRunState = (cb: (v: RunView) => void): Promise<UnlistenFn> => listen<RunView>("run:state", (e) => cb(e.payload));
export const onRunLog = (cb: (e: RunLogEvent) => void): Promise<UnlistenFn> => listen<RunLogEvent>("run:log", (e) => cb(e.payload));

/** A run in this state is not finished: the Pipeline screen shows its stages and the pipeline
 *  bar shows it, including a paused or interrupted run waiting for Resume. */
export const isActiveRun = (v: RunView | null | undefined) =>
  !!v && ["queued", "running", "pausing", "paused", "stopping", "interrupted"].includes(v.state);

// ---------- run details and drops (RUN-11, SCOPE-05) ----------
import type { RunDetailsView } from "./bindings/RunDetailsView";
import type { DropPage } from "./bindings/DropPage";
import type { DropFilter } from "./bindings/DropFilter";
export type { RunDetailsView, DropPage, DropFilter };
export type { DropRow } from "./bindings/DropRow";
export type { ChunkRow } from "./bindings/ChunkRow";
export const runDetails = (runId: number) => call<RunDetailsView>("run_details", { runId });
export const runDrops = (runId: number, filter: DropFilter, offset: number, limit: number) =>
  call<DropPage>("run_drops", { runId, filter, offset, limit });

// ---------- third-party hosts (SCOPE-11) ----------
import type { ThirdPartyView } from "./bindings/ThirdPartyView";
import type { TpPolicy } from "./bindings/TpPolicy";
import type { HostChoice } from "./bindings/HostChoice";
import type { ProviderChoice } from "./bindings/ProviderChoice";
export type { ThirdPartyView, TpPolicy, HostChoice, ProviderChoice };
export type { TpGroup } from "./bindings/TpGroup";
export type { TpHost } from "./bindings/TpHost";
export type { Remembered } from "./bindings/Remembered";
export type { Policy } from "./bindings/Policy";
export type { ProviderClass } from "./bindings/ProviderClass";
export const thirdPartyList = () => call<ThirdPartyView>("third_party_list");
export const thirdPartyDecide = (hosts: HostChoice[], providers: ProviderChoice[], remember: boolean) =>
  call<string[]>("third_party_decide", { hosts, providers, remember });
export const thirdPartyForget = (id: number) => call<void>("third_party_forget", { id });
export const thirdPartyPolicyGet = () => call<TpPolicy>("third_party_policy_get");
export const thirdPartyPolicySet = (policy: TpPolicy) => call<TpPolicy>("third_party_policy_set", { policy });

// ---------- results (RES) ----------
import type { ResultsQuery } from "./bindings/ResultsQuery";
import type { ResultsPage } from "./bindings/ResultsPage";
import type { ResultCounts } from "./bindings/ResultCounts";
export type { ResultsQuery, ResultsPage, ResultCounts };
import type { View } from "./bindings/View";
export type { View };
export type { Sort } from "./bindings/Sort";
export type { SortCol } from "./bindings/SortCol";
export type { Rows } from "./bindings/Rows";
export type { SubRow } from "./bindings/SubRow";
export type { ResolvedRow } from "./bindings/ResolvedRow";
export type { LiveRow } from "./bindings/LiveRow";
import type { FilterError } from "./bindings/FilterError";
export type { FilterError };
export const resultsQuery = (query: ResultsQuery) => call<ResultsPage>("results_query", { query });
/** RES-04: null when the filter is valid for the view, else where it goes wrong. */
export const filterParse = (view: View, query: string) => call<FilterError | null>("filter_parse", { view, query });
export const resultsCounts = () => call<ResultCounts>("results_counts");
import type { HostDetail } from "./bindings/HostDetail";
export type { HostDetail };
export type { ThirdPartyInfo } from "./bindings/ThirdPartyInfo";
/** RES-06: everything known about one host, for the inspector. */
export const resultsHost = (subdomainId: number) => call<HostDetail>("results_host", { subdomainId });
/** Opens a probed URL in the system browser. Rust reads the URL by id and allows only http(s). */
export const resultsOpenUrl = (httpId: number) => call<void>("results_open_url", { httpId });

// ---------- program rules, caps and headers (ENG-09, ENG-10) ----------
import type { ProgramProfile } from "./bindings/ProgramProfile";
import type { ProgramView } from "./bindings/ProgramView";
import type { ProgramSaved } from "./bindings/ProgramSaved";
import type { ProgramIssue } from "./bindings/ProgramIssue";
export type { ProgramProfile, ProgramView, ProgramSaved, ProgramIssue };
export type { ProgramField } from "./bindings/ProgramField";
export type { Platform } from "./bindings/Platform";
export type { RateUnit } from "./bindings/RateUnit";
export type { Header } from "./bindings/Header";
export type { CapsView } from "./bindings/CapsView";
export const programGet = () => call<ProgramView>("program_get");
/** The problems with a profile, without saving it; empty when it is valid. */
export const programCheck = (input: ProgramProfile) => call<ProgramIssue[]>("program_check", { input });
/** Problems come back in `issues` and nothing is saved; otherwise `program` is what was stored. */
export const programSet = (input: ProgramProfile) => call<ProgramSaved>("program_set", { input });
/** Opens the stored program page in the system browser. Rust reads the URL and allows only http(s). */
export const programOpenUrl = () => call<void>("program_open_url");
// ---------- export (EXP) ----------
import type { ExportSpec } from "./bindings/ExportSpec";
import type { ExportPreview } from "./bindings/ExportPreview";
import type { ExportText } from "./bindings/ExportText";
import type { ExportSaved } from "./bindings/ExportSaved";
export type { ExportSpec, ExportPreview, ExportText, ExportSaved };
export type { ExportPreset } from "./bindings/ExportPreset";
export type { ExportFormat } from "./bindings/ExportFormat";
/** EXP-03: the first 50 lines of an export and its size. `null` means a newer preview was asked for
 *  while this one was being built, so this answer is not wanted. */
export const exportPreview = (spec: ExportSpec) => call<ExportPreview | null>("export_preview", { spec });
/** EXP-06: the export as text for the clipboard; refused above 50,000 lines. */
export const exportClipboard = (spec: ExportSpec) => call<ExportText>("export_clipboard", { spec });
/** EXP-01: Rust asks where to save and writes the file; the webview never sends a path. */
export const exportWrite = (spec: ExportSpec) => call<ExportSaved>("export_write", { spec });
// ---------- copy, saved filters and column layouts (RES-08, RES-05, RES-02) ----------
import type { CopyResult } from "./bindings/CopyResult";
import type { CopyWhat } from "./bindings/CopyWhat";
import type { Selection } from "./bindings/Selection";
import type { SavedFilter } from "./bindings/SavedFilter";
import type { ViewLayout } from "./bindings/ViewLayout";
export type { CopyResult, CopyWhat, Selection, SavedFilter, ViewLayout };
export type { ColumnLayout } from "./bindings/ColumnLayout";
/** The text of the chosen rows. Rust builds it from the same filter and snapshot as the table, so
 *  "all" means every row the filter keeps, not just the rows that are loaded. */
export const resultsCopy = (view: View, filter: string, what: CopyWhat, selection: Selection, asOf: number | null) =>
  call<CopyResult>("results_copy", { view, filter, what, selection, asOf });
export const savedFilterList = (view: View) => call<SavedFilter[]>("saved_filter_list", { view });
export const savedFilterSave = (view: View, name: string, query: string) => call<SavedFilter>("saved_filter_save", { view, name, query });
export const savedFilterDelete = (id: number) => call<void>("saved_filter_delete", { id });
export const uiLayoutGet = (view: View) => call<ViewLayout>("ui_layout_get", { view });
export const uiLayoutSet = (view: View, layout: ViewLayout) => call<ViewLayout>("ui_layout_set", { view, layout });
