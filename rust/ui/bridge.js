// The Astra iframe bridge forwards input to the native player.
const element = id => document.getElementById(id);
let session = {};
let service = 'yandex';
let refreshing = false;
let queueSession = '';
let localRevision = null;
let themeKey = '';
const sources = ['yandex', 'vk', 'spotify', 'radio', 'local'];
let actionError = '';
let errorUntil = 0;
function showError(error) {
  actionError = error.message;
  errorUntil = performance.now() + 6000;
  element('error').textContent = actionError;
  element('error').hidden = false;
}
const providers = ['yandex', 'vk', 'spotify'];
function renderConnections() {
  const states = session.connections || {};
  const labels = {checking:'Проверяем подключение…',ready:'Подключено',disconnected:'Требуется вход',error:'Ошибка подключения'};
  for (const id of providers) {
    const data = states[id] || {};
    const status = data.status || (data.ready ? 'ready' : 'checking');
    const message = tr(data.message || labels[status] || status);
    const state = element(id + 'State');
    if (state.textContent !== message) state.textContent = message;
    state.dataset.state = status;
    element(id).dataset.state = status;
    element(id).title = message;
    element(id).setAttribute('aria-description', message);
    document.querySelector('[data-refresh="' + id + '"]').disabled = status === 'checking';
  }
  const current = states[service] || {};
  element('disconnectYandex').hidden = !['ready', 'error'].includes(states.yandex?.status);
  const notice = element('connectionNotice');
  const offline = !providers.includes(service);
  notice.hidden = offline || current.ready || current.status === 'ready';
  const message = offline ? '' : element(service + 'State').textContent;
  if (element('vkStatus').textContent !== message) element('vkStatus').textContent = message;
  element('login').disabled = !!session.vk_login;
  element('spotifyLogin').disabled = !!session.spotify_login || !!session.spotify_closing;
  element('forgetVk').disabled = !!session.vk_login;
  for (const id of ['spotifyActivate', 'spotifyClose', 'forgetSpotify']) {
    element(id).disabled = !!session.spotify_login || !!session.spotify_closing;
  }
  const hidden = element('spotifyHidden');
  if (!hidden.disabled) hidden.checked = session.spotify_hidden !== false;
  const status = element('spotifyMessage');
  const detail = tr(session.spotify_status || '');
  const text = detail === element('spotifyState').textContent ? '' : detail;
  if (status.textContent !== text) status.textContent = text;
}

function showPanel(panel) {
  for (const prompt of document.querySelectorAll('.confirmation')) prompt.hidden = true;
  for (const name of ['library','connections','settings']) {
    const active = name === panel;
    element(name).hidden = !active;
    element(name + 'Tab').setAttribute('aria-selected', String(active));
    element(name + 'Tab').tabIndex = active ? 0 : -1;
  }
  element('token').value = '';
  if (panel === 'connections') renderConnections();
  window.scrollTo(0, 0);
}
const clock = seconds => {
  const value = Math.floor(seconds || 0);
  return Math.floor(value / 60) + ':' + String(value % 60).padStart(2, '0');
};

function contrast(color) {
  const channels = color.match(/[a-f0-9]{2}/gi).map(value => {
    const c = parseInt(value, 16) / 255;
    return c <= .04045 ? c / 12.92 : ((c + .055) / 1.055) ** 2.4;
  });
  const brightness = channels[0] * .2126 + channels[1] * .7152 + channels[2] * .0722;
  return brightness > .179 ? '#000' : '#fff';
}

function applyTheme(theme) {
  const custom = theme?.mode === 'custom' && [theme.background, theme.accent].every(c => /^#[0-9a-f]{6}$/i.test(c));
  const key = custom ? theme.background + theme.accent : 'default';
  if (key === themeKey) return;
  themeKey = key;
  const player = element('player');
  const surface = document.querySelector(document.body.classList.contains('library') ? 'header' : 'main');
  player.toggleAttribute('data-custom', custom);
  surface.style.background = custom ? theme.background : '';
  surface.style.color = custom ? contrast(theme.background) : '';
  player.style.setProperty('--accent', custom ? theme.accent : '');
  player.style.setProperty('--on-accent', custom ? contrast(theme.accent) : '');
}

function render(data) {
  session = data || {};
  if (!element('tabs').hidden) renderConnections();
  applyTheme(session.widget_theme);
  if (service === 'local') {
    for (const id of ['addFiles','addFolder','clearFiles']) element(id).disabled = !!session.picking;
    element('clearFiles').hidden = !session.local_count;
    if (!session.local_count) element('confirmClear').hidden = true;
    if (session.local_revision !== localRevision) loadLocalTracks();
  }
  const error = session.open_error || session.remote_error || (performance.now() < errorUntil ? actionError : '');
  element('error').textContent = tr(error || (session.loading ? 'Загрузка трека…' : ''));
  element('error').hidden = !error && !session.loading;
  const cover = session.artwork || 'icon.png';
  if (element('cover').getAttribute('src') !== cover) element('cover').src = cover;
  const controls = session.controls || [];
  element('title').textContent = session.title || tr('Музыка');
  element('artist').textContent = session.artist || 'Astra Music';
  element('duration').textContent = clock(session.duration);
  const playing = session.status === 'playing' || session.status === 'buffering';
  element('toggleIcon').setAttribute('d', playing ? 'M5 4h5v16H5zm9 0h5v16h-5z' : 'M6 4v16l13-8z');
  element('toggle').ariaLabel = tr(playing ? 'Пауза' : 'Воспроизвести');
  element('toggle').disabled = !session.session_key && !session.resume;
  element('stop').disabled = !session.session_key;
  element('like').hidden = !controls.includes('like');
  element('heart').setAttribute('fill', session.liked ? 'currentColor' : 'none');
  element('like').disabled = !!session.liked;
  element('queue').hidden = !controls.includes('queue');
  if (element('queue').hidden) setQueue(false);
  else if (!element('queueList').hidden && queueSession !== queueKey()) refreshQueue();
  for (const id of ['previous', 'next', 'seek', 'volume']) {
    element(id).disabled = !controls.includes(id);
  }
  sliders.update(session);
}

async function backend(method, params = {}) {
    const api = window.astra || window.__astraBridge;
    let data = await (api.callBackend || api.call).call(api, method, params);
    for (let i = 0; i < 3; i++) {
      if (typeof data === 'string') data = JSON.parse(data);
      else if (data?.result_json) data = data.result_json;
      else break;
    }
    if (data?.error) throw new Error(data.error);
    return data;
}

let requestNumber = 0;
let lastRendered = 0;
async function call(method, params = {}) {
  const number = ++requestNumber;
  const version = sliders.version;
  try {
    const data = await backend(method, params);
    if (number < lastRendered || version !== sliders.version) return true;
    lastRendered = number;
    if (method !== 'music_playback_state') errorUntil = 0;
    render(data);
  } catch (error) {
    showError(error);
    return false;
  }
  return true;
}

const command = (action, value = '') => call('music_playback_control', {
  action, value, session_key: session.session_key
});
element('stop').onclick = () => command('stop');
element('like').onclick = () => command('like');
function setQueue(open) {
  element('queueActions').hidden = !open;
  element('queueList').hidden = !open;
  element('queue').setAttribute('aria-expanded', String(open));
  element('queue').setAttribute('aria-pressed', String(open));
  if (!open) queueSession = '';
}

const queueKey = () => session.service === 'spotify'
  ? JSON.stringify([session.session_key, session.title, session.artist, session.artwork])
  : session.session_key + ':' + session.queue_size;
async function refreshQueue() {
  const list = element('queueList');
  const key = session.session_key;
  const request = queueKey();
  queueSession = request;
  let data;
  try { data = await backend('music_queue'); }
  catch (error) {
    if (request === queueSession) {
      setQueue(false);
      showError(error);
    }
    return;
  }
  if (queueKey() !== request || list.hidden) return;
  list.replaceChildren();
  for (const [index, item] of data.items.entries()) {
    const row = document.createElement('button');
    row.className = 'row';
    row.setAttribute('aria-current', String(index === data.index));
    const number = document.createElement('span');
    number.className = 'number';
    number.textContent = index + 1;
    row.append(number);
    if (item.art) {
      const cover = document.createElement('img');
      cover.alt = '';
      cover.loading = 'lazy';
      cover.src = item.art;
      row.append(cover);
    }
    const info = document.createElement('div');
    const title = document.createElement('strong');
    const artist = document.createElement('small');
    title.textContent = item.title;
    artist.textContent = item.artist;
    info.append(title, artist);
    row.append(info);
    row.onclick = async () => {
      setQueue(false);
      await call('music_queue_play', {session_key: key, index});
    };
    list.append(row);
  }
  const current = list.children[data.index];
  if (current) list.scrollTop = current.offsetTop - list.firstChild.offsetTop;
}
element('queue').onclick = () => {
  setQueue(element('queueList').hidden);
  if (!element('queueList').hidden) refreshQueue();
};
element('queueWindow').onclick = () => call('music_queue_window');
element('queueBack').onclick = () => {
  setQueue(false);
  element('queue').focus();
};
element('toggle').onclick = () => session.resume ? call('music_playback_restore') : command(session.status === 'paused' ? 'play' : 'pause');
for (const id of ['next', 'previous']) element(id).onclick = () => command(id);
const sliders = new PlayerSliders(command);
const refresh = async () => {
  if (document.hidden || refreshing) return;
  refreshing = true;
  await call('music_playback_state');
  refreshing = false;
};
const languageReady = backend('music_ui_language')
  .catch(() => ({language: 'ru'}))
  .then(({language}) => localizePlayer(language));
languageReady.then(() => {
  refresh();
  setInterval(refresh, 500);
});

function play(kind, id = '') {
  if (service === 'spotify' && kind === 'mix') {
    browseId++;
    element('status').textContent = '';
  }
  return call('music_' + service + '_play', {kind, id});
}

async function loadLocalTracks() {
  const revision = session.local_revision;
  localRevision = revision;
  const request = browseId;
  try {
    const data = await backend('music_local_tracks');
    if (request !== browseId || revision !== localRevision) return;
    showResults(data);
    if (!data.tracks.length) element('status').textContent = tr('Выберите файлы или папку с музыкой.');
  } catch (error) {
    if (request === browseId) showError(error);
  }
}

function showResults(data) {
  const results = element('results');
  element('moreTracks').hidden = true;
  element('moreStations').hidden = !data.has_more;
  results.replaceChildren();
  if (data.stations) {
    element('status').textContent = data.stations.length ? '' : tr('Нет радиостанций');
    for (const station of data.stations) {
      const line = document.createElement('section');
      const playStation = document.createElement('button');
      playStation.className = 'row';
      playStation.textContent = [station.name, station.country].filter(Boolean).join(' · ');
      playStation.onclick = () => call('music_radio_play', station);
      const favorite = document.createElement('button');
      favorite.textContent = data.saved ? tr('Убрать') : tr('Сохранить');
      favorite.title = data.saved ? tr('Убрать из избранного') : tr('В избранное');
      favorite.onclick = async () => {
        let saved;
        try { saved = await backend('music_stations_saved', {station, remove: !!data.saved}); }
        catch (error) { showError(error); return; }
        if (data.saved) showResults({...saved, saved: true});
        else { favorite.textContent = tr('Сохранено'); favorite.disabled = true; }
      };
      line.append(playStation, favorite);
      results.append(line);
    }
    return;
  }
  const rows = data?.tracks || data?.playlists || [];
  element('status').textContent = rows.length ? '' : tr('Ничего не найдено');
  element('playAll').hidden = (!data?.playlist && !data?.mine) || !rows.length;
  element('playAll').textContent = data.mine ? tr('Слушать мои треки') : tr('Слушать плейлист');
  element('playAll').onclick = () => data.mine ? play('mine') : play('playlist', data.playlist);
  let visible = 0;
  const appendRows = () => {
    const end = Math.min(visible + 50, rows.length);
    for (const row of rows.slice(visible, end)) {
      const button = document.createElement('button');
      button.className = 'row';
      const details = document.createElement('div');
      const name = document.createElement('strong');
      const artist = document.createElement('small');
      name.textContent = row.title;
      artist.textContent = row.artist || (row.count === undefined ? element(service).textContent : tr('Треков:') + ' ' + row.count);
      details.append(name, artist);
      if (row.art) {
        const art = document.createElement('img');
        art.src = row.art;
        art.alt = '';
        art.loading = 'lazy';
        button.append(art);
      }
      button.append(details);
      button.setAttribute('aria-label', (data.tracks ? tr('Слушать') + ' ' : tr('Открыть') + ' ') + row.title + ' ' + (row.artist || ''));
      if (service === 'vk' && data.tracks) button.title = tr('Слушать в Astra');
      button.onclick = () => service === 'local'
        ? call('music_local_play', {id: row.id, revision: data.revision})
        : data.tracks ? play('track', row.id) : browse('music_playlist', row.id);
      results.append(button);
    }
    visible = end;
    element('moreTracks').hidden = visible >= rows.length;
  };
  element('moreTracks').onclick = appendRows;
  appendRows();
}

let browseId = 0;
async function browse(method, query = '', filters = {}) {
  const id = ++browseId;
  element('moreTracks').hidden = true;
  let shown = 0;
  element('moreStations').hidden = true;
  element('status').textContent = tr('Загрузка…');
  element('results').replaceChildren();
  element('playAll').hidden = true;
  try {
    await backend(method, {query, service, ...filters});
    while (id === browseId) {
      const data = await backend('music_browse_state');
      if (id !== browseId) return;
      if (data.error) throw new Error(data.error);
      if (data.results?.mine && data.results.tracks.length !== shown) {
        const visible = element('results').childElementCount;
        shown = data.results.tracks.length;
        showResults(data.results);
        while (element('results').childElementCount < Math.min(visible, shown)) {
          element('moreTracks').click();
        }
      }
      if (data.results?.mine && shown) {
        element('status').textContent = data.loading ? tr('Загружаю остальные треки…') : '';
        if (!data.loading) return;
      }
      if (!data.loading) {
        if (data.results.has_more) {
          element('moreStations').onclick = () => browse(method, query, {
            ...filters, offset: data.results.offset + 50
          });
        }
        return showResults(data.results);
      }
      await new Promise(resolve => setTimeout(resolve, 300));
    }
  } catch (error) {
    if (id === browseId) element('status').textContent = error.message;
  }
}

if (new URLSearchParams(location.search).has('library')) {
  document.body.classList.add('library');
  element('menu').hidden = false;
  element('tabs').hidden = false;
  const tabs = ['library','connections','settings'];
  for (const [i, name] of tabs.entries()) {
    const tab = element(name + 'Tab');
    tab.onclick = () => showPanel(name);
    tab.onkeydown = event => {
      const step = event.key === 'ArrowLeft' ? -1 : event.key === 'ArrowRight' ? 1 : 0;
      if (!step) return;
      event.preventDefault();
      const next = tabs[(i + step + tabs.length) % tabs.length];
      showPanel(next);
      element(next + 'Tab').focus();
    };
  }
  showPanel('library');
  element('connectionsLink').onclick = () => showPanel('connections');
  element('search').onsubmit = event => {
    event.preventDefault();
    const query = element('query').value.trim();
    if (service === 'radio') {
      return browse('music_search', query, {
        country: element('country').value.trim(), tag: element('tag').value.trim()
      });
    }
    if (query) browse(service !== 'radio' && query.startsWith('https://') ? 'music_playlist' : 'music_search', query);
  };
  element('wave').onclick = () => play(service === 'spotify' ? 'mix' : 'wave');
  element('radioUrl').onsubmit = async event => {
    event.preventDefault();
    const station = {url: element('stationUrl').value.trim()};
    if (event.submitter !== element('saveStation')) return call('music_radio_play', station);
    try {
      await backend('music_stations_saved', {station});
      element('status').textContent = tr('Станция сохранена в избранном');
    } catch (error) { showError(error); }
  };
  element('playlists').onclick = async () => {
    if (service !== 'radio') return browse('music_playlists');
    const id = ++browseId;
    try {
      const saved = await backend('music_stations_saved');
      if (id === browseId) showResults({...saved, saved: true});
    } catch (error) { showError(error); }
  };
  element('mine').onclick = () => browse('music_my_tracks');
  element('login').onclick = () => call('music_vk_login');
  element('spotifyLogin').onclick = () => call('music_spotify_login');
  const spotifyAction = async (method, params = {}) => {
    try {
      await backend(method, params);
      await refresh();
    } catch (error) {
      showError(new Error(error.message.replace(/^Plugin tool error:\s*/, '')));
    }
  };
  element('spotifyActivate').onclick = () => spotifyAction('music_spotify_activate');
  element('spotifyClose').onclick = () => spotifyAction('music_spotify_close');
  element('spotifyHidden').onchange = async event => {
    const input = event.target;
    input.disabled = true;
    await spotifyAction('music_spotify_presentation', {hidden: input.checked});
    input.disabled = false;
    input.checked = session.spotify_hidden !== false;
  };
  for (const [name, method] of [['Vk','music_vk_disconnect'], ['Spotify','music_spotify_forget']]) {
    const button = element('forget' + name);
    const prompt = element('confirm' + name);
    const cancel = element('cancel' + name);
    button.onclick = () => { prompt.hidden = false; cancel.focus(); };
    cancel.onclick = () => { prompt.hidden = true; button.focus(); };
    element('remove' + name).onclick = async () => {
      prompt.hidden = true;
      if (name === 'Spotify') return spotifyAction(method);
      try { await backend(method); await refresh(); }
      catch (error) { showError(error); }
    };
  }
  for (const button of document.querySelectorAll('[data-refresh]')) {
    button.onclick = async () => {
      button.disabled = true;
      try {
        await backend('music_connections_refresh', {service: button.dataset.refresh});
        await refresh();
      } catch (error) {
        showError(error);
      } finally { button.disabled = false; }
    };
  }
  for (const id of ['addFiles', 'addFolder']) {
    element(id).onclick = () => call('music_open_files', {
      folder: id === 'addFolder', autoplay: false, append: true
    });
  }
  element('clearFiles').onclick = () => {
    element('confirmClear').hidden = false;
    element('clearCancel').focus();
  };
  element('clearCancel').onclick = () => {
    element('confirmClear').hidden = true;
    element('clearFiles').focus();
  };
  element('clearConfirm').onclick = async () => {
    element('confirmClear').hidden = true;
    await call('music_local_clear', {revision: localRevision});
  };
  for (const id of sources) {
    element(id).onclick = () => {
      service = id;
      browseId++;
      const vk = service === 'vk';
      const spotify = service === 'spotify';
      const radio = service === 'radio';
      const local = service === 'local';
      element('localActions').hidden = !local;
      element('confirmClear').hidden = true;
      element('clearFiles').hidden = !session.local_count;
      for (const button of element('localActions').children) button.disabled = !!session.picking;
      element('search').hidden = local;
      element('serviceActions').hidden = local;
      element('radioUrl').hidden = !radio;
      element('radioFilters').hidden = !radio;
      element('moreStations').hidden = true;
      element('moreTracks').hidden = true;
      element('query').required = !radio;
      element('playlists').textContent = radio ? tr('Избранное') : tr('Мои плейлисты');
      for (const source of sources) element(source).setAttribute('aria-pressed', source === service);
      element('mine').hidden = !vk;
      element('wave').textContent = spotify ? tr('Персональный микс') : tr('Моя волна');
      renderConnections();
      element('wave').hidden = vk || radio;
      element('query').setAttribute('aria-label', spotify ? tr('Поиск в Spotify') : vk ? tr('Поиск в VK Музыке') : tr('Поиск в Яндекс Музыке'));
      element('query').placeholder = vk || spotify ? tr('Трек или исполнитель') : tr('Трек, исполнитель или ссылка на плейлист');
      if (radio) {
        element('query').placeholder = tr('Название радиостанции');
        element('query').setAttribute('aria-label', tr('Поиск радиостанций'));
      }
      element('results').replaceChildren();
      element('playAll').hidden = true;
      element('status').textContent = '';
      if (local) loadLocalTracks();
    };
  }
}
