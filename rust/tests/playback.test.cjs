const test = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const fs = require('node:fs');
const script = path => fs.readFileSync(require.resolve(path), 'utf8');

test('Astra language tags select player labels with an English fallback', () => {
  for (const [language, expected] of [
    ['ru', 'Музыка'], ['ja-JP', '音楽'], ['zh_CN', '音乐'], ['en', 'Music'], ['de', 'Music']
  ]) {
    const node = {data:' Музыка '};
    const document = {
      documentElement:{}, title:'Музыка',
      createTreeWalker() {
        let seen = false;
        return {currentNode:node, nextNode() { if (seen) return false; seen = true; return true; }};
      },
      querySelectorAll:()=>[]
    };
    const context = vm.createContext({document, language, NodeFilter:{SHOW_TEXT:4}});
    vm.runInContext(script('../ui/i18n.js'), context);
    vm.runInContext('localizePlayer(language)', context);
    assert.equal(document.title, expected);
    assert.equal(node.data, ' ' + expected + ' ');
    assert.equal(vm.runInContext("tr('Unknown message')", context), 'Unknown message');
  }
});

test('Spotify clears a stale login error when the connection changes', () => {
  const elements = new Map();
  const get = id => {
    if (!elements.has(id)) elements.set(id, {dataset:{}, setAttribute() {}});
    return elements.get(id);
  };
  const context = vm.createContext({
    document:{hidden:true, getElementById:get, querySelector:get, querySelectorAll:()=>[]},
    location:{search:''}, URLSearchParams, setInterval() {}
  });
  vm.runInContext(script('../ui/sliders.js'), context);
  vm.runInContext(script('../ui/i18n.js'), context);
  vm.runInContext(script('../ui/bridge.js'), context);
  const render = (status, message, detail) => {
    context.data = {connections:{spotify:{status, message}}, spotify_status:detail};
    vm.runInContext('session = data; renderConnections()', context);
  };
  render('error', 'Ошибка подключения', 'Закройте окно входа Spotify');
  assert.equal(get('spotifyMessage').textContent, 'Закройте окно входа Spotify');
  render('checking', 'Проверяем подключение…', '');
  assert.equal(get('spotifyMessage').textContent, '');
  render('ready', 'Подключено', '');
  assert.equal(get('spotifyState').textContent, 'Подключено');
  assert.equal(get('spotifyMessage').textContent, '');
});

test('VK only follows another song after confirming the requested one', () => {
  const request = {title:'First', artist:'A', generation:7, track:'1_2', volume:50};
  const audio = {currentTime:0, paused:false, ended:false, duration:180, volume:.5};
  const state = {generation:7, handlers:new Map(), audio:new WeakRef(audio)};
  const session = {metadata:{title:'Old', artist:'B'}};
  const context = {
    window:{astraMedia:state}, navigator:{mediaSession:session},
    document:{querySelectorAll:()=>[], body:{innerText:''}}, VK_INPUT:[request,null]
  };
  const read = () => vm.runInNewContext(script('../src/vk_play.js'), context);
  assert.equal(read().title, undefined);
  session.metadata = {title:'First', artist:'A'};
  assert.equal(read().title, 'First');
  session.metadata = {title:'New', artist:'B', artwork:[{src:'art'}]};
  audio.currentTime = .6;
  const next = read();
  assert.equal(next.title,'New');
  assert.equal(next.art,'art');
  assert.equal(next.position,.6);
  assert.equal(next.playing,true);
  context.VK_INPUT = [{...request, generation:8}, null];
  assert.equal(read().title, undefined);
});

test('VK holds an unexpected autoplay before audio starts and releases only the requested track', () => {
  class Media extends EventTarget {
    play() { this.mutedAtStart = this.muted; this.paused = false; }
  }
  class Audio extends Media {
    currentTime = 0;
    volume = .34;
    muted = false;
  }
  const session = {metadata:{title:'Second',artist:'A'}, setActionHandler(){}, setPositionState(){}};
  const window = {};
  window.top = window;
  const context = vm.createContext({
    window, navigator:{mediaSession:session}, location:{hostname:'vk.com'},
    HTMLMediaElement:Media, HTMLAudioElement:Audio, performance:{now:()=>4000},
    document:{querySelectorAll:()=>[], body:{innerText:''}},
    VK_INPUT:[{title:'Second', artist:'A', generation:2, volume:34, ordered:true},null]
  });
  vm.runInContext(script('../src/vk_session.js'), context);
  const read = () => vm.runInContext(script('../src/vk_play.js'), context);
  const audio = new Audio();
  audio.play();
  window.astraMedia.generation = 2;
  assert.equal(read().title, 'Second');
  audio.dispatchEvent(new Event('loadstart'));
  assert.equal(audio.muted, true);
  session.metadata = {title:'First',artist:'A'};
  audio.play();
  assert.equal(audio.mutedAtStart, true);
  assert.equal(read().ended, true);
  assert.equal(audio.muted, true);
  const replacement = new Audio();
  replacement.play();
  assert.equal(replacement.mutedAtStart, true);
  context.VK_INPUT = [{title:'Third', artist:'A', generation:3, volume:34, ordered:true},null];
  window.astraMedia.generation = 3;
  assert.equal(read().title, undefined);
  assert.equal(replacement.muted, true);
  session.metadata = {title:'Third',artist:'A'};
  assert.equal(read().title, 'Third');
  assert.equal(replacement.muted, false);
  assert.equal(replacement.volume, .34);
});

test('VK keeps the latest volume when an audio device change replaces the media element', () => {
  const request = {title:'Song', artist:'A', generation:7, volume:50};
  const audio = {currentTime:1, paused:false, ended:false, duration:180, volume:.5};
  const state = {generation:7, accepted:7, handlers:new Map(), audio:new WeakRef(audio)};
  const context = {
    window:{astraMedia:state}, navigator:{mediaSession:{metadata:{title:'Song',artist:'A'}}},
    document:{querySelectorAll:()=>[], body:{innerText:''}},
    VK_INPUT:[request,{action:'volume',value:32}]
  };
  const read = () => vm.runInNewContext(script('../src/vk_play.js'), context);
  assert.equal(read().volume,32);
  context.VK_INPUT = [request,null];
  for (let i=0; i<6; i++) {
    const replacement = {...audio,volume:1};
    state.audio = new WeakRef(replacement);
    assert.equal(read().volume,32);
    assert.equal(replacement.volume,.32);
  }
});

test('VK accepts a unique matching copy and refuses ambiguous search results', () => {
  const request = {title:'Song', artist:'A', duration:180, generation:7, track:'1_2'};
  const state = {handlers:new Map()};
  let clicked = 0;
  const row = id => ({
    dataset:{audio:JSON.stringify([id, 1, '', 'Song', 'A', 180])},
    querySelector:selector => selector.includes('Воспроизвести') ? {click:()=>clicked++} : null
  });
  const rows = [row(3), row(4)];
  const context = {
    window:{astraMedia:state}, navigator:{mediaSession:{}},
    document:{querySelectorAll:()=>rows}, VK_INPUT:[request,null]
  };
  const read = () => vm.runInNewContext(script('../src/vk_play.js'), context);
  assert.equal(read().phase,'missing');
  assert.equal(clicked,0);
  rows.pop();
  read();
  assert.equal(clicked,1);
});

test('VK retries a stalled native switch once without treating the previous song as the new one', () => {
  const request = {title:'New', artist:'A', generation:8, reuse:true, direction:'nexttrack'};
  const session = {metadata:{title:'Old', artist:'A'}};
  let now = 0;
  let clicks = 0;
  const state = {generation:7, accepted:7, handlers:new Map(), controlledAudio:new WeakRef({ended:true})};
  const context = {
    window:{astraMedia:state}, navigator:{mediaSession:session},
    document:{querySelectorAll:()=>[], querySelector:()=>({click:()=>clicks++})},
    performance:{now:()=>now}, VK_INPUT:[request,null]
  };
  const read = () => vm.runInNewContext(script('../src/vk_play.js'), context);
  assert.equal(read().phase,'metadata');
  assert.equal(read().title,undefined);
  assert.equal(clicks,1);
  now = 3700;
  assert.equal(read().navigate,true);
  request.reuse = false;
  assert.equal(read().phase,'missing');
  assert.equal(clicks,1);
});

test('a late sample cannot undo a seek or volume change, and a new song clears pending controls', async () => {
  const inputs = {};
  for (const id of ['seek','volume','time']) {
    inputs[id] = {id, max:100, style:{setProperty(){}}, matches:()=>false};
  }
  let now = 0;
  const PlayerSliders = vm.runInNewContext(script('../ui/sliders.js') + '\nPlayerSliders', {
    document:{getElementById:id=>inputs[id]}, performance:{now:()=>now}
  });
  const commands = [];
  const sliders = new PlayerSliders((id,value) => commands.push([id,value]));
  const state = {session_key:'one', position:5, duration:180, volume:10};
  sliders.update(state);
  inputs.seek.value = '32';
  inputs.volume.value = '65';
  await inputs.seek.onchange();
  await inputs.volume.onchange();
  now += 200;
  sliders.update(state);
  assert.equal(inputs.seek.value,'32');
  assert.equal(inputs.volume.value,'65');
  assert.deepEqual(commands,[['seek','32'],['volume','65']]);
  sliders.update({...state, session_key:'two', position:0, volume:15});
  assert.equal(inputs.seek.value,0);
  assert.equal(inputs.volume.value,15);
  assert.equal(inputs.time.textContent,'0:00');
});
