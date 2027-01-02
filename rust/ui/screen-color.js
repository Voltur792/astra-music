// Use the browser's picker when supported, otherwise ask the native helper.
async function pickScreenColor(input, active) {
  if (typeof window.EyeDropper === 'function') {
    try {
      return (await new window.EyeDropper().open()).sRGBHex;
    } catch (error) {
      if (error.name === 'AbortError') return null;
      if (error.name !== 'NotAllowedError' && error.name !== 'NotSupportedError') throw error;
    }
  }
  let result = await backend('music_screen_color', {action:'start', mode:'screen', initial:input.value});
  while (result.pending) {
    active.session = result.session;
    await new Promise(resolve => setTimeout(resolve, 200));
    result = await backend('music_screen_color', {action:'poll', session:active.session});
  }
  active.session = null;
  return result.color;
}

function setupScreenColors() {
  let active;
  const buttons = [];
  const cancel = () => {
    if (active?.session) backend('music_screen_color', {action:'cancel', session:active.session}).catch(() => {});
  };
  window.addEventListener('pagehide', cancel);
  for (const input of document.querySelectorAll('#settings input[type=color]')) {
    const label = input.closest('label');
    const field = document.createElement('div');
    field.className = 'colorField';
    const button = document.createElement('button');
    button.type = 'button';
    button.textContent = tr('Пипетка');
    button.setAttribute('aria-label', tr('Выбрать цвет с экрана') + ' · ' + label.textContent.trim());
    label.before(field);
    field.append(label, button);
    buttons.push(button);
    const notice = field.closest('fieldset').querySelector('.colorNotice');
    button.onclick = async () => {
      if (active) return;
      active = {};
      for (const item of buttons) item.disabled = true;
      notice.textContent = tr('Выберите цвет на экране. Esc — отмена.');
      try {
        const color = await pickScreenColor(input, active);
        if (!color || input.matches(':disabled') || input.closest('[hidden]')) {
          notice.textContent = tr('Выбор отменён.');
          return;
        }
        if (!/^#[0-9a-f]{6}$/i.test(color)) throw new Error(tr('Некорректный цвет.'));
        input.value = color;
        input.dispatchEvent(new Event('input', {bubbles:true}));
        input.dispatchEvent(new Event('change', {bubbles:true}));
        notice.textContent = '';
      } catch (error) {
        cancel();
        notice.textContent = error.message || tr('Не удалось выбрать цвет.');
      } finally {
        active = null;
        for (const item of buttons) item.disabled = false;
      }
    };
  }
}
