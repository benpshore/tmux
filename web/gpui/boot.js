import init, { start, ready, render } from "./transcript.js";

// The parent retains a selectable text view, including if GPU startup fails.
let latest = "";
let jump = true;
let active = false;
let failed = false;
const signal = name => window.frameElement?.dispatchEvent(new Event(name));

function fallback() {
  if (failed) return;
  failed = true;
  signal("gpui-error");
}

function draw() {
  if (!active || failed) return;
  try {
    render(latest, jump);
    jump = false;
  } catch {
    fallback();
  }
}

window.render = (text, reset = false) => {
  latest = text;
  jump ||= reset;
  draw();
};

window.addEventListener("error", fallback);
window.addEventListener("unhandledrejection", fallback);
const timeout = setTimeout(fallback, 20000);

// Some Chromium viewports report the host pixel grid instead of this frame's
// DPR. GPUI 0.3.0 samples ResizeObserverEntry once at window creation. In the
// affected iframe only, select its Safari path (CSS contentRect × DPR).
async function checkPixelSize() {
  const proto = ResizeObserverEntry.prototype;
  const key = "devicePixelContentBoxSize";
  const descriptor = Object.getOwnPropertyDescriptor(proto, key);
  if (!descriptor?.configurable) return;
  const mismatch = await new Promise(resolve => {
    const observer = new ResizeObserver(([entry]) => {
      observer.disconnect();
      const width = entry.devicePixelContentBoxSize?.[0]?.inlineSize;
      resolve(!width || Math.abs(width - entry.contentRect.width * devicePixelRatio) > 1);
    });
    observer.observe(document.documentElement);
  });
  if (!mismatch) return;
  delete proto[key];
  return () => Object.defineProperty(proto, key, descriptor);
}

async function boot() {
  await init();
  const restore = await checkPixelSize();
  try {
    start();
    while (!failed && !ready()) {
      await new Promise(resolve => setTimeout(resolve, 30));
    }
  } finally {
    restore?.();
  }
  clearTimeout(timeout);
  if (failed) return;
  active = true;
  draw();
  if (!failed) signal("gpui-ready");
}
boot().catch(fallback);
