import gsap from "gsap";

// NFR-A4: every GSAP tween in the app goes through here, so reduced motion is honoured in one place.
// The setting is read on every call, not once at start-up, so a change in the OS takes effect at once.
const query = () => matchMedia("(prefers-reduced-motion: reduce)");

export const prefersReducedMotion = () => query().matches;

/** Moves an element's props (x, width) to `to`: a short ease normally, a jump when motion is reduced or `jump` is set. */
export function glide(el: gsap.TweenTarget, to: gsap.TweenVars, jump = false) {
  if (jump || prefersReducedMotion()) gsap.set(el, to);
  else gsap.to(el, { ...to, duration: 0.34, ease: "expo.out", overwrite: "auto" });
}

// If the setting turns on while a tween runs, finish it where it is going instead of animating on.
if (typeof matchMedia === "function") {
  query().addEventListener("change", (e) => {
    if (e.matches) gsap.globalTimeline.getChildren().forEach((t) => t.progress(1));
  });
}
