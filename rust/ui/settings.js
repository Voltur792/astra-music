const meter = new MusicSpectrum(element('meter'));
let readingMeter = false;
setInterval(async () => {
  if (readingMeter || document.hidden) return;
  readingMeter = true;
  try {
    const data = await backend('music_visualizer_state');
    const settings = data.settings || {};
    element('meter').hidden = settings.mode === 'off' || !settings.widget || !data.bands.length;
    if (!element('meter').hidden) {
      meter.setOptions(settings);
      meter.sample(data.bands);
      meter.draw(performance.now());
    }
  } finally { readingMeter = false; }
}, 80);

async function setupSettings() {
  if (element('tabs').hidden) return;
  element('oauthForm').onsubmit = event => event.preventDefault();
  element('support').onclick = () => backend('music_support_open').catch(showError);
  element('authorize').onclick = () => backend('music_yandex_authorize').catch(showError);
  element('copyLink').onclick = async () => {
    const link = element('oauthLink');
    link.select();
    try {
      await navigator.clipboard.writeText(link.value);
      element('copyLink').textContent = tr('Скопировано');
    } catch {
      element('copyLink').textContent = tr('Нажмите Ctrl+C');
    }
  };
  element('tokenForm').onsubmit = async event => {
    event.preventDefault();
    const token = element('token').value.trim();
    if (!token) return;
    const submit = element('tokenForm').querySelector('button');
    if (submit.disabled) return;
    submit.disabled = true;
    if (await call('music_yandex_token', {token})) {
      element('token').value = '';
    }
    submit.disabled = false;
  };
  element('disconnectYandex').onclick = () => {
    element('confirmDisconnect').hidden = false;
    element('disconnectCancel').focus();
  };
  element('disconnectCancel').onclick = () => {
    element('confirmDisconnect').hidden = true;
    element('disconnectYandex').focus();
  };
  element('disconnectConfirm').onclick = () => {
    element('confirmDisconnect').hidden = true;
    call('music_yandex_disconnect');
  };
  const load = async (method, section) => {
    try { return (await backend(method)) ?? {}; }
    catch (error) {
      const fieldset = element(section).closest('fieldset');
      fieldset.disabled = true;
      const message = document.createElement('p');
      message.textContent = error.message;
      fieldset.append(message);
      return {};
    }
  };
  const theme = await load('music_widget_theme_get', 'themeMode');
  const winter = element('winter');
  winter.disabled = true;
  winter.onchange = async () => {
    winter.disabled = true;
    try {
      const state = await backend('music_winter_set', {enabled: winter.checked});
      winter.checked = state.winter;
    } catch (error) {
      winter.checked = !winter.checked;
      showError(error);
    } finally { winter.disabled = false; }
  };
  element('themeMode').value = theme.mode || 'provider';
  element('themeColors').hidden = theme.mode !== 'custom';
  element('themeBackground').value = theme.background || '#18181b';
  element('themeAccent').value = theme.accent || '#ffcc00';
  const selectedTheme = () => ({
    mode: element('themeMode').value,
    background: element('themeBackground').value,
    accent: element('themeAccent').value
  });
  element('themeSettings').oninput = event => {
    if (event.target !== winter) applyTheme(selectedTheme());
  };
  element('themeSettings').onchange = async event => {
    if (event.target === winter) return;
    const mode = element('themeMode').value;
    element('themeColors').hidden = mode !== 'custom';
    const settings = selectedTheme();
    applyTheme(settings);
    if (!await call('music_widget_theme_set', {settings})) applyTheme(session.widget_theme);
  };
  const desktop = (await load('music_desktop_get', 'desktopEnabled')).settings || {};
  element('desktopEnabled').checked = !!desktop.enabled;
  element('desktopTop').checked = !!desktop.on_top;
  element('desktopOpacity').value = desktop.transparency || 0;
  element('desktopSettings').onchange = async () => {
    try {
      await backend('music_desktop_set', {
        enabled: element('desktopEnabled').checked,
        on_top: element('desktopTop').checked,
        transparency: Number(element('desktopOpacity').value)
      });
    } catch (error) { showError(error); }
  };
  element('desktopReset').onclick = async () => {
    try { await backend('music_desktop_set', {reset_position: true}); }
    catch (error) { showError(error); }
  };
  const hotkeys = await load('music_hotkeys', 'hotkeyList');
  const keys = hotkeys.bindings || {};
  const step = element('seekStep');
  const message = element('hotkeyMessage');
  message.textContent = hotkeys.message || '';
  step.value = keys.seek_step ?? 10;
  const saveKeys = async change => {
    element('hotkeys').disabled = true;
    try {
      const state = await backend('music_hotkeys', {bindings:{...keys, ...change}});
      Object.assign(keys, state.bindings);
      message.textContent = state.message || '';
    } catch (error) {
      message.textContent = error.message.replace(/^Plugin tool error:\s*/, '');
    } finally {
      element('hotkeys').disabled = false;
    }
  };
  step.onchange = async () => {
    await saveKeys({seek_step: Number(step.value)});
    step.value = keys.seek_step ?? 10;
  };
  const keyLabels = {
    play_pause:'Пауза и продолжение', previous:'Предыдущий трек', next:'Следующий трек',
    stop:'Остановка', backward:'Перемотка назад', forward:'Перемотка вперёд'
  };
  let cancelCapture;
  const keyName = item => {
    if (!item) return tr('Назначить');
    const names = [2,1,4,8].map((flag,i) => item.modifiers & flag ? ['Ctrl','Alt','Shift','Win'][i] : '').filter(Boolean);
    const vk = item.vk;
    const arrows = {37:'←', 38:'↑', 39:'→', 40:'↓'};
    names.push(arrows[vk] || (vk >= 112 && vk <= 135 ? 'F' + (vk - 111) : vk >= 48 && vk <= 90 ? String.fromCharCode(vk) : tr('Клавиша') + ' ' + vk));
    return names.join(' + ');
  };
  for (const [action, label] of Object.entries(keyLabels)) {
    const row = document.createElement('section');
    const key = document.createElement('button');
    const reset = document.createElement('button');
    const showBinding = () => {
      key.textContent = keyName(keys[action]);
      key.setAttribute('aria-label', tr(label) + ' · ' + key.textContent);
    };
    showBinding();
    reset.textContent = tr('Сбросить');
    const save = async item => {
      await saveKeys({[action]:item});
      showBinding();
    };
    reset.onclick = () => {cancelCapture?.();save(null);};
    key.onclick = () => {
      if (cancelCapture) {cancelCapture();return;}
      key.textContent = tr('Нажмите клавиши · Esc отменяет');
      const read = event => {
        event.preventDefault();
        event.stopPropagation();
        if (['Control','Alt','Shift','Meta'].includes(event.key)) return;
        cancelCapture();
        if (event.key === 'Escape') return;
        const modifiers = (event.altKey?1:0) | (event.ctrlKey?2:0) | (event.shiftKey?4:0) | (event.metaKey?8:0);
        save({vk:event.keyCode, modifiers});
      };
      const timeout = setTimeout(() => cancelCapture?.(), 20000);
      cancelCapture = () => {
        clearTimeout(timeout);
        document.removeEventListener('keydown',read,true);
        showBinding();
        cancelCapture = null;
      };
      document.addEventListener('keydown',read,true);
    };
    const caption = document.createElement('span');
    caption.textContent = tr(label);
    reset.setAttribute('aria-label', tr('Сбросить') + ' · ' + label);
    row.append(caption,key,reset);
    element('hotkeyList').append(row);
  }
  window.addEventListener('blur',()=>cancelCapture?.());
  const radio = (await load('music_radio_get', 'announce')).settings || {};
  element('announce').checked = !!radio.enabled;
  element('every').value = radio.every || 3;
  element('when').value = radio.when || 'end';
  element('announceNext').checked = radio.announce_next !== false;
  element('presenter').onchange = () => call('music_radio_set', {settings: {
    enabled: element('announce').checked, every: Number(element('every').value),
    when: element('when').value, announce_next: element('announceNext').checked
  }});
  const visual = await load('music_visualizer_get', 'style');
  winter.checked = visual.winter !== false;
  winter.disabled = false;
  const settings = visual.settings || {};
  settings.customizations ||= {};
  const style = element('style');
  for (const [id, text] of MusicSpectrum.STYLES) style.add(new Option(tr(text), id));
  style.value = settings.style || 'waves';
  element('visualMode').value = settings.mode || 'music';
  element('visualWidget').checked = !!settings.widget;
  element('visualBg').checked = !!settings.background;
  const labels = {scale:'Масштаб', width:'Ширина', height:'Высота', brightness:'Яркость',
    thickness:'Толщина', blur:'Мягкость', speed:'Скорость', density:'Плотность'};
  for (const [key, [min, max]] of Object.entries(MusicSpectrum.RANGES)) {
    const label = document.createElement('label');
    label.textContent = tr(labels[key]);
    const input = document.createElement('input');
    Object.assign(input, {id:key, type:'range', min, max, step:0.05});
    label.append(input);
    element('ranges').append(label);
  }
  const customKeys = ['palette', 'color1', 'color2', ...Object.keys(labels)];
  function showPalette() {
    const palette = element('palette').value;
    element('paletteColors').hidden = palette === 'original';
    element('firstColor').firstChild.textContent = tr(palette === 'single' ? 'Цвет' : 'Первый цвет') + ' ';
    element('secondColor').closest('.colorField').hidden = palette !== 'gradient';
  }
  function display() {
    const custom = MusicSpectrum.customize(settings.customizations[style.value]);
    for (const key of customKeys) element(key).value = custom[key];
    showPalette();
  }
  setupScreenColors();
  display();
  element('visual').onchange = event => {
    if (event.target === style) display();
    if (event.target === element('palette')) showPalette();
    settings.mode = element('visualMode').value;
    settings.style = style.value;
    settings.widget = element('visualWidget').checked;
    settings.background = element('visualBg').checked;
    settings.customizations[style.value] = MusicSpectrum.customize(
      Object.fromEntries(customKeys.map(key => [key, element(key).value])));
    call('music_visualizer_set', {settings});
  };
}
languageReady.then(setupSettings);
