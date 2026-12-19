import type { ExportFormat, ExportPreset, View } from "../../ipc";

// What can be exported, and which combinations work (PRD §14, EXP-02). Rust checks them again;
// these rules only keep the screen from offering a choice that would be refused.

export const VIEWS: { value: View; label: string; noun: string }[] = [
  { value: "live", label: "Live hosts", noun: "live hosts" },
  { value: "resolved", label: "Resolved", noun: "resolved hosts" },
  { value: "subdomains", label: "Subdomains", noun: "subdomains" },
];

/** `format` is the format a preset starts with (EXP-02); `liveOnly` presets list URLs. */
export const PRESETS: { value: ExportPreset; label: string; format: ExportFormat; liveOnly: boolean }[] = [
  { value: "hosts", label: "Host list", format: "txt", liveOnly: false },
  { value: "urls", label: "URL list", format: "txt", liveOnly: true },
  { value: "nuclei", label: "Nuclei-ready URL list", format: "txt", liveOnly: true },
  { value: "csv", label: "Full CSV", format: "csv", liveOnly: false },
];

export const FORMATS: ExportFormat[] = ["txt", "csv", "json", "jsonl", "md"];

export const presetAllowed = (preset: ExportPreset, view: View) => view === "live" || !PRESETS.find((p) => p.value === preset)?.liveOnly;

/** A text file holds one value per line, so it can't hold every column. */
export const formatAllowed = (format: ExportFormat, preset: ExportPreset) => !(preset === "csv" && format === "txt");

/** What one record is, for "312 URLs". */
export function recordWord(preset: ExportPreset, n: number): string {
  const one = preset === "hosts" ? "host" : preset === "csv" ? "row" : "URL";
  return n === 1 ? one : `${one}s`;
}
