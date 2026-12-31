const test = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const fs = require('node:fs');
const script = path => fs.readFileSync(require.resolve(path), 'utf8');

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
