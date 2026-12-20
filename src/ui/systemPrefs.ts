import { systemPrefs } from "../ipc";

// NFR-A4: the OS "reduce transparency" setting. WebView2 and WKWebView do not report it to CSS, so the
// Rust core reads it and this puts it on <html> as data-reduce-transparency, which src/styles/a11y.css
// answers with solid surfaces. It is read at start-up and again whenever the window gets focus back,
// which is when someone has just come from the OS settings.
function apply() {
  systemPrefs()
    .then((p) => {
      if (p.reduce_transparency) document.documentElement.dataset.reduceTransparency = "true";
      else delete document.documentElement.dataset.reduceTransparency;
    })
    .catch(() => {
      /* No setting known: keep what the media query says. */
    });
}

export function watchSystemPrefs() {
  apply();
  window.addEventListener("focus", apply);
}
