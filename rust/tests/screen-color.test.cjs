const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync(require.resolve('../ui/screen-color.js'), 'utf8');

function picker(window, backend) {
  const events = [];
  const notice = {};
  const button = {setAttribute() {}};
  const label = {textContent:'Фон', before() {}};
  const field = {append() {}, closest:() => ({querySelector:() => notice})};
  const input = {
    value:'#000000',
    closest: selector => selector === 'label' ? label : null,
    matches:() => false,
    dispatchEvent: event => events.push(event.type)
  };
  const document = {
    querySelectorAll:() => [input],
    createElement: tag => tag === 'button' ? button : field
  };
  window.addEventListener = () => {};
  vm.runInNewContext(source + '\nsetupScreenColors();', {
    window, document, backend, Event, tr: text => text, setTimeout: resolve => resolve()
  });
  return {input, button, events, notice};
}

test('browser picker changes the swatch through the usual settings events', async () => {
  const ui = picker({EyeDropper: class {
    async open() { return {sRGBHex:'#aabbcc'}; }
  }}, assert.fail);
  await ui.button.onclick();
  assert.equal(ui.input.value, '#aabbcc');
  assert.deepEqual(ui.events, ['input','change']);
  assert.equal(ui.button.disabled, false);
});

test('native fallback polls the current session and cancellation preserves the color', async () => {
  const calls = [];
  const ui = picker({}, async (method, args) => {
    assert.equal(method, 'music_screen_color');
    calls.push(args.action);
    if (args.action === 'start') return {pending:true, session:'one'};
    assert.equal(args.session, 'one');
    return {cancelled:true};
  });
  await ui.button.onclick();
  assert.deepEqual(calls, ['start','poll']);
  assert.equal(ui.input.value, '#000000');
  assert.deepEqual(ui.events, []);
  assert.equal(ui.button.disabled, false);
});

test('a malformed response never saves a color', async () => {
  const ui = picker({}, async () => ({color:'#bad'}));
  await ui.button.onclick();
  assert.equal(ui.input.value, '#000000');
  assert.deepEqual(ui.events, []);
  assert.match(ui.notice.textContent, /Некорректный/);
});
