const surfaces = [
  "button:enabled",
  ".account",
  ".card",
  ".rows",
  ".kpi",
  ".googleForm",
  ".googleAccounts",
  "article.modal",
  ".hero",
].join(",");
const glassEnabled = matchMedia("not (prefers-reduced-transparency: reduce)");
let active;
let frame;
let x, y;

function clearLight() {
  cancelAnimationFrame(frame);
  frame = undefined;
  if (!active) return;
  active.removeAttribute("data-glass-light");
  active.style.removeProperty("--rim-angle");
  active = undefined;
}

function paintLight() {
  frame = undefined;
  const surface = document.elementFromPoint(x, y)?.closest(surfaces);
  if (surface !== active) clearLight();
  if (!surface) return;
  const rect = surface.getBoundingClientRect();
  if (surface !== active) {
    active = surface;
    active.setAttribute("data-glass-light", "");
  }
  // Measure the direction from the center, clockwise from the top edge.
  const dx = x - rect.left - rect.width / 2;
  const dy = y - rect.top - rect.height / 2;
  if (Math.hypot(dx, dy) < 3 && surface.style.getPropertyValue("--rim-angle"))
    return;
  surface.style.setProperty("--rim-angle", Math.atan2(dx, -dy) + "rad");
}

function trackPointer(event) {
  if (!glassEnabled.matches || event.pointerType === "touch") return;
  x = event.clientX;
  y = event.clientY;
  frame ??= requestAnimationFrame(paintLight);
}

document.addEventListener("pointermove", trackPointer, { passive: true });
document.addEventListener("pointerover", trackPointer, { passive: true });
document.addEventListener("pointerleave", clearLight);
document.addEventListener("pointercancel", clearLight);
document.addEventListener("scroll", clearLight, true);
window.addEventListener("blur", clearLight);
glassEnabled.addEventListener("change", clearLight);

if (import.meta.hot) {
  import.meta.hot.dispose(() => {
    clearLight();
    document.removeEventListener("pointermove", trackPointer);
    document.removeEventListener("pointerover", trackPointer);
    document.removeEventListener("pointerleave", clearLight);
    document.removeEventListener("pointercancel", clearLight);
    document.removeEventListener("scroll", clearLight, true);
    window.removeEventListener("blur", clearLight);
    glassEnabled.removeEventListener("change", clearLight);
  });
}
