const test = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const source = require('node:fs').readFileSync(require.resolve('../src/voice_audio.js'), 'utf8');

function player(origin, window = {}, devices = {}) {
  return vm.runInNewContext(source + '\nvoiceAudio', {
    window, location:{origin}, navigator:{mediaDevices:devices}
  });
}

test('only the authorized VK player can open a capture stream', async () => {
  let captures = 0;
  const element = {captureStream(){captures++;}, mediaKeys:{}};
  const window = {astraMedia:{audio:{deref:()=>element}}};
  assert.equal(await player('https://vk.com', window)({lease:'test'}), false);
  element.mediaKeys = null;
  assert.equal(await player('https://example.org', window)({lease:'test'}), false);
  assert.equal(captures,0);
});

test('Spotify rejects another tab and closes its tracks', async () => {
  let stops = 0;
  const video = {getSettings:()=>({displaySurface:'browser'}),
    getCaptureHandle:()=>({origin:'https://open.spotify.com',handle:'different'}), stop(){stops++;}};
  const audio = {getSettings:()=>({suppressLocalAudioPlayback:true}), stop(){stops++;}};
  const devices = {setCaptureHandleConfig(){}, getDisplayMedia:async()=>({
    getVideoTracks:()=>[video], getAudioTracks:()=>[audio], getTracks:()=>[video,audio]
  })};
  assert.equal(await player('https://open.spotify.com',{},devices)({lease:'test'}),false);
  assert.equal(stops,2);
});

test('denied browser permission does not advertise an audio route', async () => {
  const devices = {setCaptureHandleConfig(){}, getDisplayMedia:async()=>{throw Error('denied')}};
  assert.equal(await player('https://open.spotify.com',{},devices)({lease:'test'}), false);
});
