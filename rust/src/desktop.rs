use astra_plugin_sdk::anyhow;
use serde_json::{Value, json};
use std::{
    io::BufRead,
    sync::mpsc,
    time::{Duration, Instant},
};
use tao::{
    dpi::{LogicalSize, PhysicalPosition},
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoop},
};
use wry::WebViewBuilder;

const HTML: &str = r#"<!doctype html><html lang="ru"><meta charset="utf-8"><style>
*{box-sizing:border-box}body{margin:0;color:white;background:transparent;font:14px system-ui}
main{background:linear-gradient(125deg,#222135,#47336e 65%,#733755);border-radius:20px;padding:14px;cursor:move;height:100vh}
header,footer,section{display:flex;align-items:center;gap:8px}header{height:48px}img{width:44px;border-radius:12px}
strong,small{display:block;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}header div{flex:1;min-width:0}
button{color:white;background:#ffffff20;border:none;border-radius:20px;font:inherit;width:34px;height:34px;cursor:pointer}
button:disabled{opacity:.35}input{min-width:0;accent-color:#ffc4e9}section{margin:12px 0}section input{flex:1}footer input{margin-left:auto;width:90px}
</style><main><header><img id="art" hidden><div><strong id="title">Astra Music</strong><small id="artist"></small></div>
<button id="close" aria-label="Закрыть">×</button></header>
<section><span id="time">0:00</span><input id="seek" type="range" min="0" step=".1" aria-label="Позиция"><span id="duration">0:00</span></section>
<footer><button id="previous" aria-label="Предыдущий">⏮</button><button id="play" aria-label="Воспроизвести">▶</button><button id="next" aria-label="Следующий">⏭</button><button id="stop" aria-label="Остановить">■</button><input id="volume" type="range" min="0" max="100" aria-label="Громкость"></footer></main>
<script>
const el=id=>document.getElementById(id);
const send=(action,value='')=>window.ipc.postMessage(JSON.stringify({action,value}));
let state={};
const clock=n=>Math.floor((n||0)/60)+':'+String(Math.floor((n||0)%60)).padStart(2,'0');
const sliders=new PlayerSliders(send);
window.update=data=>{
 state=data;
 const theme=data.widget_theme;
 const custom=theme?.mode==='custom';
 const main=document.querySelector('main');
 main.style.background=custom?theme.background:'';
 const rgb=custom?theme.background?.match(/[a-f0-9]{2}/gi):null;
 const light=rgb?.reduce((sum,v,i)=>sum+parseInt(v,16)*[0.299,0.587,0.114][i],0)>145;
 main.style.color=light?'#17151f':'white';
 for(const button of document.querySelectorAll('button')){
   button.style.color='inherit';
   button.style.background=light?'#00000012':'#ffffff20';
 }
 if(custom && /^#[0-9a-f]{6}$/i.test(theme.accent)){
   const channels=theme.accent.match(/[a-f0-9]{2}/gi).map(value=>{
     const c=parseInt(value,16)/255;
     return c<=.04045?c/12.92:((c+.055)/1.055)**2.4;
   });
   const brightness=channels[0]*.2126+channels[1]*.7152+channels[2]*.0722;
   el('play').style.background=theme.accent;
   el('play').style.color=brightness>.179?'#000':'#fff';
 }
 for(const input of document.querySelectorAll('input'))input.style.accentColor=custom?theme.accent:'';
 el('title').textContent=data.title||'Astra Music';
 el('artist').textContent=data.artist||'';
 el('art').hidden=!data.art;
 if(data.art && el('art').getAttribute('src')!==data.art)el('art').src=data.art;
 el('duration').textContent=data.duration ? clock(data.duration) : '';
 el('seek').hidden=!data.duration;
 el('play').textContent=data.playing?'Ⅱ':'▶';
 el('play').ariaLabel=data.playing?'Пауза':'Воспроизвести';
 el('play').disabled=el('stop').disabled=!data.title;
 for(const id of ['previous','next','volume','seek'])el(id).disabled=!data.controls?.includes(id);
 sliders.update(data);
 document.querySelector('main').style.opacity=1-(data.transparency||0)/100;
};
for(const id of ['previous','next','stop','close'])el(id).onclick=()=>send(id);
el('play').onclick=()=>send(state.playing?'pause':'play');
document.onmousedown=e=>{if(!e.target.closest('button,input'))send('drag')};
</script></html>"#;

const QUEUE: &str = r#"<!doctype html><html lang="ru"><meta charset="utf-8"><style>
*{box-sizing:border-box}body{margin:0;color:white;background:#211e30;font:14px system-ui}
main{background:#211e30;padding:14px;height:100vh;display:flex;flex-direction:column}
header{display:flex;align-items:center;justify-content:space-between;cursor:move;margin-bottom:8px}
button{font:inherit;color:inherit;background:transparent;border:0;border-radius:9px;padding:10px;cursor:pointer}
button:hover{background:#88888830}#list{overflow:auto;scrollbar-width:thin;scrollbar-color:#887b9d transparent}
#list button{width:100%;text-align:left;display:flex;align-items:center;gap:10px}
#list img{width:38px;height:38px;object-fit:cover;border-radius:8px;flex:none}
#list div{min-width:0;overflow-wrap:anywhere}
#list span{min-width:20px;text-align:right;font-variant-numeric:tabular-nums}
small{display:block;opacity:.85;margin-top:3px}
[aria-current=true]{box-shadow:inset 3px 0 var(--accent,#ffb6d2);background:#88888825}
</style><main><header><strong>Очередь</strong><button aria-label="Закрыть">×</button></header>
<div role="status"></div><div id="list"></div></main><script>
const send=data=>ipc.postMessage(JSON.stringify(data));
document.querySelector('header').onmousedown=e=>{if(!e.target.closest('button'))send({action:'drag'})};
document.querySelector('button').onclick=()=>send({action:'close'});
const list=document.getElementById('list');
window.update=data=>{
 const main=document.querySelector('main');
 const theme=data.widget_theme;
 const custom=theme?.mode==='custom';
 main.style.background=custom?theme.background:'';
 main.style.setProperty('--accent',custom?theme.accent:'');
 const rgb=custom?theme.background?.match(/[a-f0-9]{2}/gi):null;
 main.style.color=rgb?.reduce((sum,v,i)=>sum+parseInt(v,16)*[0.299,0.587,0.114][i],0)>145?'#17151f':'white';
 document.querySelector('[role=status]').textContent=data.error;
 list.replaceChildren();
 data.items.forEach((item,index)=>{
   const row=document.createElement('button');
   const number=document.createElement('span');
   number.textContent=index+1;
   row.append(number);
   if(item.art){
     const cover=document.createElement('img');
     cover.alt='';
     cover.loading='lazy';
     cover.onerror=()=>cover.remove();
     cover.src=item.art;
     row.append(cover);
   }
   const details=document.createElement('div');
   details.textContent=item.title;
   const artist=document.createElement('small');
   artist.textContent=item.artist;
   details.append(artist);
   row.append(details);
   row.setAttribute('aria-current',String(index===data.index));
   row.onclick=()=>send({action:'jump',index,session_key:data.session_key});
   list.append(row);
 });
 list.children[data.index]?.scrollIntoView({block:'nearest'});
};
</script></html>"#;

pub fn run() -> anyhow::Result<()> {
    let (writer, reader) = mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if let Ok(value) = serde_json::from_str(&line)
                && writer.send(value).is_err()
            {
                break;
            }
        }
    });
    let config = reader.recv_timeout(Duration::from_secs(5))?;
    let queue = config["queue"] == true;
    let events = EventLoop::new();
    #[cfg(target_os = "linux")]
    crate::wake_gtk(Duration::from_millis(50));
    let mut builder = crate::music_window()
        .with_title(if queue {
            "Astra Music · Очередь"
        } else {
            "Astra Music"
        })
        .with_decorations(false)
        .with_transparent(!queue)
        .with_resizable(false)
        .with_inner_size(LogicalSize::new(360, if queue { 480 } else { 165 }))
        .with_always_on_top(config["on_top"] == true);
    if let (Some(x), Some(y)) = (config["x"].as_i64(), config["y"].as_i64()) {
        let pos = PhysicalPosition::new(x as i32, y as i32);
        if events.available_monitors().any(|m| {
            let p = m.position();
            let size = m.size();
            pos.x >= p.x
                && pos.y >= p.y
                && pos.x < p.x + size.width as i32 - 50
                && pos.y < p.y + size.height as i32 - 50
        }) {
            builder = builder.with_position(pos);
        }
    }
    let window = builder.build(&events)?;
    let (commands, actions) = mpsc::channel();
    let builder = WebViewBuilder::new()
        .with_initialization_script(&format!(
            "{}\naddEventListener('DOMContentLoaded',()=>window.update?.({config}))",
            include_str!("../ui/sliders.js")
        ))
        .with_html(if queue { QUEUE } else { HTML })
        .with_transparent(!queue)
        .with_navigation_handler(|url| {
            url.is_empty() || url == "about:blank" || url.starts_with("data:text/html;")
        })
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
        .with_ipc_handler(move |req| {
            let _ = commands.send(req.body().clone());
        });
    let view = crate::build_webview(builder, &window)?;
    events.run(move |event, _, control| {
        *control = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(50));
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                println!("{}", json!({"action":"close"}));
                *control = ControlFlow::Exit;
            }
            Event::WindowEvent {
                event: WindowEvent::Moved(pos),
                ..
            } if !queue => println!("{}", json!({"action":"move","x":pos.x,"y":pos.y})),
            Event::MainEventsCleared => {
                while let Ok(command) = actions.try_recv() {
                    match serde_json::from_str::<Value>(&command)
                        .ok()
                        .and_then(|v| v["action"].as_str().map(str::to_owned))
                        .as_deref()
                    {
                        Some("drag") => {
                            let _ = window.drag_window();
                        }
                        Some("close") => {
                            println!("{command}");
                            *control = ControlFlow::Exit;
                        }
                        Some(_) => println!("{command}"),
                        _ => {}
                    }
                }
                loop {
                    match reader.try_recv() {
                        Ok(data) => {
                            if !queue
                                && data["reset_position"] == true
                                && let Some(monitor) = window
                                    .primary_monitor()
                                    .or_else(|| window.current_monitor())
                            {
                                let origin = monitor.position();
                                let screen = monitor.size();
                                let size = window.outer_size();
                                window.set_outer_position(PhysicalPosition::new(
                                    origin.x + (screen.width.saturating_sub(size.width) / 2) as i32,
                                    origin.y
                                        + (screen.height.saturating_sub(size.height) / 2) as i32,
                                ));
                            }
                            window.set_always_on_top(data["on_top"] == true);
                            let _ = view.evaluate_script(&format!("window.update?.({data})"));
                        }
                        Err(mpsc::TryRecvError::Disconnected) => {
                            *control = ControlFlow::Exit;
                            break;
                        }
                        Err(mpsc::TryRecvError::Empty) => break,
                    }
                }
            }
            _ => {}
        }
    })
}
