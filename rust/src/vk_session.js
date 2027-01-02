// Media Session exposes setters only. Keep the page's registered actions and clock.
(() => {
  if (window !== window.top || !['vk.com', 'vk.ru'].includes(location.hostname)) return;
  const session = navigator.mediaSession;
  if (!session) return;
  const handlers = new Map();
  const setAction = session.setActionHandler.bind(session);
  session.setActionHandler = (name, handler) => {
    setAction(name, handler);
    if (handler) handlers.set(name, handler);
    else handlers.delete(name);
  };
  const setPosition = session.setPositionState.bind(session);
  const state = window.astraMedia = { handlers };
  const observed = new WeakSet();
  // VK can start its own next song before the next WebView poll. Hold new
  // audio at the source, including when VK reuses the same element.
  const hold = audio => {
    if (!state.ordered || state.audio?.deref() !== audio) return;
    audio.muted = true;
    state.held = state.audio;
  };
  // VK can play through an audio element outside the document tree.
  const play = HTMLMediaElement.prototype.play;
  HTMLMediaElement.prototype.play = function (...args) {
    if (this instanceof HTMLAudioElement) {
      const previous = state.audio?.deref();
      state.audio = new WeakRef(this);
      if (!observed.has(this)) {
        observed.add(this);
        this.addEventListener('loadstart', () => hold(this));
        this.addEventListener('ended', () => hold(this));
      }
      if (previous !== this || this.currentTime < 0.5) hold(this);
      if (state.volume != null) this.volume = state.volume / 100;
      if (window.astraVoiceLease) this.muted = true;
    }
    return play.apply(this, args);
  };
  session.setPositionState = position => {
    setPosition(position);
    state.position = position?.position;
  };
})();
