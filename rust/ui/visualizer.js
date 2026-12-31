const canvas = document.querySelector("#spectrum");
const spectrum = new MusicSpectrum(canvas);
const winter = new WinterScene(document.querySelector("#winterScene"));
let settings = { mode: "music", widget: true, background: false, style: "waves", intensity: .82 };
let playing = false;
let pending = false;
let frameId;
let sizeChecked = 0;
async function fitWindow() {
  if (!window.astra?.getWindowSize || performance.now() - sizeChecked < 500) return;
  sizeChecked = performance.now();
  const size = parse(await window.astra.getWindowSize());
  const height = Number(size?.height);
  if (!Number.isFinite(height) || height <= 0) return;
  const value = Math.min(height, innerHeight) + 'px';
  if (canvas.style.height === value) return;
  canvas.style.height = value;
  winter.canvas.style.height = value;
  winter.resize();
}
function parse(value) {
  for (let i = 0; i < 6; i++) {
    if (typeof value === "string") value = JSON.parse(value);
    else if (typeof value?.result_json === "string") value = value.result_json;
    else break;
  }
  return value;
}
function enabled() { return settings.background && settings.mode !== "off" && (settings.mode === "all" || playing); }
async function sync() {
  if (pending || !window.astra?.callBackend) return;
  pending = true;
  try {
    void fitWindow().catch(() => {});
    const state = parse(await window.astra.callBackend("music_visualizer_state", {}));
    if (!state?.settings) throw new Error("Missing visualizer state");
    winter.setEnabled(state.winter !== false);
    const previousMode = settings.mode;
    settings = { ...settings, ...state.settings };
    playing = Boolean(state.playing);
    const active = enabled();
    if (previousMode !== settings.mode || (!active && !canvas.hidden)) spectrum.clear();
    canvas.hidden = !active;
    if (enabled()) {
      spectrum.setOptions(settings);
      canvas.style.opacity = .72 + .2 * Math.max(0, (spectrum.custom.brightness - 1) / 1.5);
      if (state.bands?.length) spectrum.sample(state.bands);
      else spectrum.clear();
    }
  } catch (_) {
    playing = false;
    spectrum.clear();
    canvas.hidden = true;
  } finally { pending = false; }
}
const timer = setInterval(sync, 80);
void sync();
let lastFrameAt = 0;
function frame(now) {
  if (now - lastFrameAt >= 33) {
    if (enabled()) spectrum.draw(now);
    winter.draw(now);
    lastFrameAt = now;
  }
  frameId = requestAnimationFrame(frame);
}
frameId = requestAnimationFrame(frame);
window.addEventListener("beforeunload", () => {
  clearInterval(timer);
  cancelAnimationFrame(frameId);
});
