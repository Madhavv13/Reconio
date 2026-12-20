// Development only: counts how often a component renders, for the render-count check in
// tests/a11y (NFR-P3). `window.__renders` holds the counts. In a production build
// `import.meta.env.DEV` is false and the call does nothing.
export function countRender(name: string) {
  if (!import.meta.env.DEV) return;
  const w = window as unknown as { __renders?: Record<string, number> };
  const r = (w.__renders ??= {});
  r[name] = (r[name] ?? 0) + 1;
}
