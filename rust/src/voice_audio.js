// Run only in the dedicated VK player or the authorized Spotify tab.
// A permission denial, protected media or an unavailable capture API is final.
async function voiceAudio(request) {
  const prior = window.astraVoiceAudio;
  if (prior) {
    prior.close();
    delete window.astraVoiceAudio;
  }
  if (request.stop) return true;
  const spotify = location.origin === 'https://open.spotify.com';
  const vk = ['https://vk.com','https://vk.ru'].includes(location.origin);
  if (!spotify && !vk) return false;
  const element = vk ? window.astraMedia?.audio?.deref() : null;
  if (vk && (!element || element.mediaKeys || element.paused || element.ended ||
      typeof element.captureStream !== 'function')) return false;
  let stream, context, processor;
  const close = () => {
    processor?.disconnect();
    if (processor) processor.port.onmessage = null;
    stream?.getTracks().forEach(track => track.stop());
    if (context) context.close().catch(()=>{});
  };
  try {
    if (spotify) {
      const devices = navigator.mediaDevices;
      devices.setCaptureHandleConfig({handle:request.lease, exposeOrigin:true,
        permittedOrigins:[location.origin]});
      stream = await devices.getDisplayMedia({
        video:{frameRate:1,width:16,height:16},
        audio:{suppressLocalAudioPlayback:true,echoCancellation:false,noiseSuppression:false,autoGainControl:false},
        preferCurrentTab:true,selfBrowserSurface:'include',systemAudio:'exclude',surfaceSwitching:'exclude'
      });
      const video = stream.getVideoTracks()[0];
      const handle = video?.getCaptureHandle?.();
      if (video?.getSettings().displaySurface !== 'browser' ||
          handle?.origin !== location.origin || handle?.handle !== request.lease ||
          stream.getAudioTracks()[0]?.getSettings().suppressLocalAudioPlayback !== true) {
        close();
        return false;
      }
    } else {
      stream = element.captureStream();
      element.muted = true;
    }
    const audio = stream.getAudioTracks()[0];
    if (!audio || audio.readyState !== 'live') { close(); return false; }
    context = new AudioContext({sampleRate:48000});
    const code = `class Voice extends AudioWorkletProcessor {
      constructor(){super();this.data=new Int16Array(4096);this.offset=0;}
      process(inputs){
        const left=inputs[0]?.[0],right=inputs[0]?.[1]||left;
        if(!left)return true;
        const sample=x=>Math.round(Math.max(-1,Math.min(1,x))*32767);
        for(let i=0;i<left.length;i++){
          this.data[this.offset++]=sample(left[i]);
          this.data[this.offset++]=sample(right[i]);
          if(this.offset===4096){
            this.port.postMessage(this.data.buffer,[this.data.buffer]);
            this.data=new Int16Array(4096);this.offset=0;
          }
        }
        return true;
      }
    } registerProcessor('astra-voice',Voice);`;
    const module = URL.createObjectURL(new Blob([code],{type:'text/javascript'}));
    try { await context.audioWorklet.addModule(module); } finally { URL.revokeObjectURL(module); }
    processor = new AudioWorkletNode(context,'astra-voice');
    const source = context.createMediaStreamSource(stream);
    const sink = context.createGain();
    sink.gain.value = 0;
    source.connect(processor).connect(sink).connect(context.destination);
    processor.port.onmessage = event => {
      const frame = JSON.stringify({lease:request.lease,pcm:btoa(String.fromCharCode(...new Uint8Array(event.data)))});
      if (spotify) window.astraVoiceFrame(frame);
      else window.ipc.postMessage(frame);
    };
    window.astraVoiceAudio = {close,element,lease:request.lease};
    await context.resume();
    return true;
  } catch {
    close();
    return false;
  }
}
