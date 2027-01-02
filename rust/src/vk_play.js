// Keep the site's player in charge of playback. Match the exact catalog row
// before starting, then check the current Media Session and the site's clock.
(() => {
  const [request, command] = VK_INPUT;
  const state = window.astraMedia;
  if (!state) return null;
  state.ordered = !!request.ordered;
  const session = navigator.mediaSession;
  const normalize = value => String(value || '').trim().toLowerCase().replace(/\s+/g, ' ');
  const matches = () => normalize(session.metadata?.title) === normalize(request.title)
    && normalize(session.metadata?.artist) === normalize(request.artist);
  const play = '[aria-label="Воспроизвести"],[aria-label="Play"],.audio_row__play_btn';
  const pause = '[aria-label="Приостановить"],[aria-label="Пауза"],[aria-label="Pause"]';
  const rows = [...document.querySelectorAll('[data-audio]')].flatMap(row => {
    try {
      const audio = JSON.parse(row.dataset.audio);
      return Array.isArray(audio) ? [{row, audio}] : [];
    } catch { return []; }
  });
  let row = rows.find(({audio}) => audio[1] + '_' + audio[0] === request.track)?.row;
  if (!row && request.duration > 0 && request.artist && request.title) {
    const candidates = rows.filter(({audio}) =>
      normalize(audio[3]) === normalize(request.title) &&
      normalize(audio[4]) === normalize(request.artist) &&
      Math.abs(Number(audio[5]) - request.duration) <= 1);
    if (candidates.length === 1) row = candidates[0].row;
  }
  const button = row?.querySelector(play);
  const started = state.generation === request.generation;
  const previousAudio = state.controlledAudio?.deref();
  const metadata = session.metadata;
  if (started && state.switching === request.generation && matches()) {
    state.switching = null;
  }
  if (started && state.switching === request.generation && performance.now() - state.switchTime > 3500) {
    state.switching = null;
    state.generation = null;
    return { generation: request.generation, navigate: !!request.reuse, phase: 'metadata' };
  }
  const changed = started && state.accepted === request.generation && !matches();
  if (changed && state.ordered && metadata?.title) {
    const audio = state.audio?.deref();
    if (audio) {
      audio.muted = true;
      state.held = state.audio;
    }
    return { generation: request.generation, ended: true };
  }
  if (started && state.accepted === request.generation && previousAudio?.ended && !changed) {
    return { generation: request.generation, ended: true };
  }
  const sameTrack = matches() && state.handlers.has('play');
  const shortcut = !started && request.reuse && !row && !sameTrack && request.direction &&
    state.generation != null && state.accepted === state.generation;
  const handler = shortcut && state.handlers.get(request.direction);
  const control = shortcut && !handler && document.querySelector(request.direction === 'nexttrack'
    ? '[aria-label="Следующий трек"],[aria-label="Next track"],.audio_page_player_next'
    : '[aria-label="Предыдущий трек"],[aria-label="Previous track"],.audio_page_player_prev');
  if (handler || control) {
    state.generation = request.generation;
    state.switching = request.generation;
    state.switchTime = performance.now();
    if (handler) handler({action: request.direction});
    else control.click();
    return { generation: request.generation, phase: 'metadata' };
  }
  if (!started && request.reuse && !row && !sameTrack) {
    return { generation: request.generation, navigate: true };
  }
  if (!started && sameTrack && (row || performance.now() > 3500)) {
    state.generation = request.generation;
    state.handlers.get('play')({action: 'play'});
  } else if (!started && (button || row?.querySelector(pause))) {
    state.generation = request.generation;
    if (request.reuse) {
      state.switching = request.generation;
      state.switchTime = performance.now();
    }
    if (button && !row.querySelector(pause)) button.click();
  }
  if (!started || (!matches() && !changed) || !metadata?.title) {
    return { generation: request.generation, phase: !row ? 'missing' : !started ? 'button' : 'metadata' };
  }
  state.accepted = request.generation;
  const audio = state.audio?.deref();
  if (audio && state.held?.deref() === audio && !window.astraVoiceLease) {
    audio.muted = false;
    state.held = null;
  }
  if (request.voice && audio && window.astraVoiceLease === request.voice) {
    audio.muted = true;
    if (state.voiceSource !== audio && !audio.paused && !audio.ended) {
      state.voiceSource = audio;
      window.voiceAudio({lease:request.voice}).catch(()=>{});
    }
  }
  const action = command?.action;
  if (audio && state.controlledAudio?.deref() !== audio) {
    state.controlledAudio = state.audio;
    if (!changed && (!started || state.volume == null)) state.volume = request.volume;
  }
  if (action === 'volume' && audio) {
    state.volume = command.value;
    if (!window.astraVoiceLease) audio.muted = false;
  } else if (action === 'seek' && audio) {
    const duration = Number.isFinite(audio.duration) ? audio.duration : request.duration;
    const seekTime = Math.min(command.value, duration);
    if (state.handlers.has('seekto')) {
      state.handlers.get('seekto')({action: 'seekto', seekTime});
    } else {
      audio.currentTime = seekTime;
    }
  } else if (action && state.handlers.has(action)) {
    state.handlers.get(action)({action});
  } else if (action === 'pause') {
    (row?.querySelector(pause) || document.querySelector(pause))?.click();
  } else if (action === 'play') {
    button?.click();
  }
  const clock = document.body?.innerText.match(/\b(\d{1,3}):(\d\d)\b/);
  if (audio && state.volume != null && audio.volume !== state.volume / 100) {
    audio.volume = state.volume / 100;
  }
  if (audio && state.volume == null) state.volume = Math.round(audio.volume * 100);
  const position = audio?.currentTime ?? state.position ?? (clock ? Number(clock[1]) * 60 + Number(clock[2]) : 0);
  const playing = audio ? !audio.paused && !audio.ended
    : session.playbackState === 'playing' || !!document.querySelector(pause);
  return {
    generation: request.generation, position, playing,
    title: metadata.title, artist: metadata.artist || '',
    duration: Number.isFinite(audio?.duration) ? audio.duration : null,
    volume: audio ? (audio.muted ? 0 : Math.round(audio.volume * 100)) : null,
    art: session.metadata?.artwork?.[0]?.src || ''
  };
})()
