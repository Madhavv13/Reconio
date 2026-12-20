// NFR-S1: every installer must be under 150 MB. Run after `npm run tauri build`.
//
// Usage: node scripts/check-installer-size.mjs [bundle-dir]
// The bundle folder defaults to <CARGO_TARGET_DIR or src-tauri/target>/{release,<triple>/release}/bundle.
import { existsSync, readdirSync, statSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const LIMIT = 150 * 1000 * 1000; // 150 MB, decimal, as installer sizes are quoted
const INSTALLER = /\.(msi|exe|dmg|appimage|deb|rpm)$/i;

const target = process.env.CARGO_TARGET_DIR ? resolve(process.env.CARGO_TARGET_DIR) : join(root, "src-tauri", "target");
const dirs = process.argv[2]
  ? [resolve(process.argv[2])]
  : [join(target, "release", "bundle"), ...(existsSync(target) ? readdirSync(target).map((t) => join(target, t, "release", "bundle")) : [])];

function walk(dir) {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? walk(join(dir, e.name)) : [join(dir, e.name)]));
}

const found = dirs.filter(existsSync).flatMap(walk).filter((f) => INSTALLER.test(f));
if (found.length === 0) {
  console.error(`No installers found under: ${dirs.join(", ")}`);
  process.exit(2);
}
let over = 0;
for (const f of found) {
  const size = statSync(f).size;
  const bad = size >= LIMIT;
  if (bad) over++;
  console.log(`${bad ? "✗" : "✓"} ${(size / 1e6).toFixed(1).padStart(7)} MB  ${relative(root, f).replaceAll("\\", "/")}`);
}
if (over) {
  console.error(`\n${over} installer(s) are 150 MB or larger (NFR-S1).`);
  process.exit(1);
}
console.log(`\nAll ${found.length} installer(s) are under 150 MB.`);
