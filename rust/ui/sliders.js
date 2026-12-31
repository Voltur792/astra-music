// A provider can report its previous value while applying a seek or volume change.
class PlayerSliders {
  constructor(send) {
    this.pending = new Map();
    this.key = null;
    this.version = 0;
    for (const id of ['seek', 'volume']) {
      const slider = document.getElementById(id);
      slider.oninput = () => this.paint(slider);
      slider.onchange = async () => {
        const request = {value: Number(slider.value), start: performance.now()};
        this.pending.set(id, request);
        this.version++;
        this.paint(slider);
        if (await send(id, slider.value) === false && this.pending.get(id) === request) {
          this.pending.delete(id);
          this.update(this.latest);
        }
      };
    }
  }

  paint(slider) {
    slider.style.setProperty('--progress', (100 * slider.value / slider.max) + '%');
    if (slider.id === 'seek') {
      const seconds = Math.floor(Number(slider.value));
      document.getElementById('time').textContent =
        Math.floor(seconds / 60) + ':' + String(seconds % 60).padStart(2, '0');
    }
  }

  update(state) {
    this.latest = state;
    if (this.key !== state.session_key) {
      this.pending.clear();
      this.key = state.session_key;
    }
    for (const id of ['seek', 'volume']) {
      const slider = document.getElementById(id);
      if (slider.matches(':active')) continue;
      if (id === 'seek') slider.max = state.duration || 1;
      const value = id === 'seek' ? state.position || 0 : state.volume >= 0 ? state.volume : 15;
      const request = this.pending.get(id);
      if (request) {
        const elapsed = (performance.now() - request.start) / 1000;
        const delta = value - request.value;
        const confirmed = id === 'seek'
          ? delta >= -0.3 && delta <= elapsed + 0.35
          : Math.abs(delta) <= 1;
        if (!confirmed && elapsed < 2.5 && !slider.disabled) continue;
        this.pending.delete(id);
      }
      slider.value = value;
      this.paint(slider);
    }
  }
}
