use crate::{vk::Vk, yandex::data_dir};
use astra_plugin_sdk::anyhow;
use serde_json::{Value, json};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};
use tao::{
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoop},
};
use url::Url;
use wry::{WebContext, WebView, WebViewBuilder};

fn allowed(url: &str) -> bool {
    Url::parse(url).is_ok_and(|url| {
        url.scheme() == "https"
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && matches!(
                url.host_str(),
                Some(
                    "vk.com" | "vk.ru" | "login.vk.com" | "login.vk.ru" | "id.vk.com" | "id.vk.ru"
                )
            )
    })
}

fn first_party(view: &WebView) -> Value {
    let mut jar = json!({});
    for domain in ["vk.com", "vk.ru"] {
        let Ok(rows) = view.cookies_for_url(&format!("https://{domain}/")) else {
            continue;
        };
        for row in rows {
            if row.path().unwrap_or("/") == "/"
                && row
                    .domain()
                    .is_none_or(|d| d.trim_start_matches('.') == domain)
            {
                jar[domain]["/"][row.name()] = json!({"value":row.value()});
            }
        }
    }
    jar
}

fn save(owner: &str, jar: Value) -> Result<(), String> {
    Vk::session(&jar, owner.to_string())?.verify_music()?;
    let dir = data_dir()?;
    let path = dir.join("vk-session-v3.json");
    let temp = dir.join("vk-session-v3.new");
    let content = serde_json::to_vec(&json!({"owner":owner,"cookies":jar}))
        .map_err(|_| "Ошибка сохранения VK")?;
    std::fs::write(&temp, content).map_err(|_| "Ошибка сохранения VK")?;
    std::fs::rename(&temp, &path).map_err(|_| "Ошибка сохранения VK".into())
}

// A profile must not be removed while WebView is flushing its cookies.
pub(crate) fn lock_profile() -> Result<std::fs::File, String> {
    profile_lock(false)
}

fn profile_lock(shared: bool) -> Result<std::fs::File, String> {
    let dir = data_dir()?;
    std::fs::create_dir_all(&dir).map_err(|_| "Недоступен каталог VK")?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("vk-profile.lock"))
        .map_err(|_| "Не удалось открыть блокировку профиля VK")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match if shared {
            file.try_lock_shared()
        } else {
            file.try_lock()
        } {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => return Err("Профиль VK занят. Закройте окно входа и повторите.".into()),
        }
    }
}

#[cfg(target_os = "macos")]
fn store_id() -> anyhow::Result<[u8; 16]> {
    // WKWebView uses a per-app data store rather than WebContext's directory.
    let version = std::process::Command::new("/usr/bin/sw_vers")
        .arg("-productVersion")
        .output()?;
    let major = String::from_utf8(version.stdout)?
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .parse::<u32>()?;
    anyhow::ensure!(
        major >= 14,
        "Для отдельного профиля VK нужна macOS 14 или новее"
    );
    let dir = data_dir()
        .map_err(|e| anyhow::anyhow!(e))?
        .join("vk-browser-profile");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("webkit-store-id");
    if path.exists() {
        return std::fs::read(path)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("Ошибка профиля VK"));
    }
    let mut id = [0; 16];
    getrandom::fill(&mut id).map_err(|_| anyhow::anyhow!("Ошибка профиля VK"))?;
    id[6] = (id[6] & 15) | 0x40;
    id[8] = (id[8] & 63) | 0x80;
    std::fs::write(path, id)?;
    Ok(id)
}

#[cfg(target_os = "macos")]
pub(crate) fn clear_browser_profile() -> Result<(), String> {
    let path = data_dir()?.join("vk-browser-profile/webkit-store-id");
    if !path.is_file() {
        return Ok(());
    }
    match std::process::Command::new(std::env::current_exe().map_err(|_| "Не найден плеер")?)
        .arg("--vk-clear-store")
        .status()
    {
        Ok(status) if status.success() => Ok(()),
        _ => Err("Не удалось удалить профиль VK в WebKit".into()),
    }
}

#[cfg(target_os = "macos")]
pub fn clear_store() -> anyhow::Result<()> {
    use wry::WebViewExtDarwin;
    let id = store_id()?;
    let events = EventLoop::new();
    let deadline = Instant::now() + Duration::from_secs(8);
    let (writer, reader) = mpsc::channel();
    WebView::remove_data_store(&id, move |result| {
        let _ = writer.send(result.is_ok());
    });
    events.run(move |_, _, control| {
        *control = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(50));
        if let Ok(success) = reader.try_recv() {
            std::process::exit(if success { 0 } else { 1 });
        }
        if Instant::now() >= deadline {
            std::process::exit(1);
        }
    })
}

pub fn open() -> anyhow::Result<()> {
    let _profile = lock_profile().map_err(|e| anyhow::anyhow!(e))?;
    let dir = data_dir().map_err(|e| anyhow::anyhow!(e))?;
    std::fs::create_dir_all(&dir)?;
    let events = EventLoop::new();
    #[cfg(target_os = "linux")]
    crate::wake_gtk(Duration::from_secs(1));
    let window = crate::music_window()
        .with_title("Войти через VK")
        .with_inner_size(tao::dpi::LogicalSize::new(520, 730))
        .build(&events)?;
    let mut context = WebContext::new(Some(dir.join("vk-browser-profile")));
    let builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_url("https://vk.com/")
        .with_navigation_handler(|url| allowed(&url))
        .with_new_window_req_handler(|url, _| {
            if allowed(&url) {
                wry::NewWindowResponse::Allow
            } else {
                wry::NewWindowResponse::Deny
            }
        });
    #[cfg(target_os = "macos")]
    let builder = wry::WebViewBuilderExtDarwin::with_data_store_identifier(builder, store_id()?);
    let view = crate::build_webview(builder, &window)?;
    let (ids, read_id) = mpsc::channel::<String>();
    let (outcome, result) = mpsc::channel::<bool>();
    let mut verifying = false;
    let mut last_attempt = Instant::now() - Duration::from_secs(10);
    events.run(move |event, _, control| {
        *control = ControlFlow::WaitUntil(Instant::now() + Duration::from_secs(1));
        if matches!(event, Event::WindowEvent {event:WindowEvent::CloseRequested,..}) {
            std::process::exit(2);
        }
        if !matches!(event,Event::MainEventsCleared) {return;}
        if let Ok(success) = result.try_recv() {
            if success { *control = ControlFlow::Exit; return; }
            verifying = false;
        }
        if verifying || last_attempt.elapsed() < Duration::from_secs(5) {return;}
        let Some(url) = view.url().ok().and_then(|s|Url::parse(&s).ok()) else {return};
        if !matches!(url.host_str(), Some("vk.ru" | "vk.com")) {return;}
        if let Ok(owner) = read_id.try_recv() {
            let jar = first_party(&view);
            let outcome = outcome.clone();
            verifying = true;
            last_attempt = Instant::now();
            std::thread::spawn(move || {
                let _ = outcome.send(save(&owner,jar).is_ok());
            });
        } else {
            let ids = ids.clone();
            let _ = view.evaluate_script_with_callback(
                "String(window.vk?.id || window.vk?.user_id || window.vk?.userId || window.cur?.user_id || window.viewerId || window.currentUser?.id || '')",
                move |value| {
                    if let Ok(id) = serde_json::from_str::<String>(&value) && id.parse::<u64>().is_ok_and(|n| n > 0) {
                        let _ = ids.send(id);
                    }
                });
        }
    })
}

pub fn site() -> anyhow::Result<()> {
    use std::io::BufRead;
    #[cfg(windows)]
    use wry::WebViewBuilderExtWindows;
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if let Ok(message) = serde_json::from_str::<Value>(&line)
                && sender.send(message).is_err()
            {
                break;
            }
        }
    });
    let mut request = receiver.recv_timeout(Duration::from_secs(5))?;
    let _profile = profile_lock(true).map_err(|e| anyhow::anyhow!(e))?;
    let voice = request["voice"].as_str().map(str::to_owned);
    let target = request["url"]
        .as_str()
        .filter(|url| allowed(url))
        .ok_or_else(|| anyhow::anyhow!("VK"))?;
    let dir = data_dir().map_err(|e| anyhow::anyhow!(e))?;
    let events = EventLoop::new();
    #[cfg(target_os = "linux")]
    crate::wake_gtk(Duration::from_millis(350));
    let window = crate::music_window()
        .with_title("VK Музыка")
        .with_visible(false)
        .with_inner_size(tao::dpi::LogicalSize::new(1050, 740))
        .build(&events)?;
    let mut context = WebContext::new(Some(dir.join("vk-browser-profile")));
    let builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_url(target)
        .with_autoplay(true)
        .with_initialization_script(include_str!("vk_session.js"));
    let builder = if let Some(lease) = voice {
        builder
            .with_initialization_script(&format!("window.astraVoiceLease = {};", json!(lease)))
            .with_initialization_script(include_str!("voice_audio.js"))
            .with_ipc_handler(move |message| {
                if message.body().len() <= 12000
                    && let Ok(data) = serde_json::from_str::<Value>(message.body())
                    && data["lease"] == lease
                    && data["pcm"].is_string()
                {
                    println!("{data}");
                }
            })
    } else {
        builder
    };
    #[cfg(target_os = "macos")]
    let builder = wry::WebViewBuilderExtDarwin::with_data_store_identifier(builder, store_id()?);
    #[cfg(windows)]
    let builder = builder.with_additional_browser_args(
        "--autoplay-policy=no-user-gesture-required --disable-background-timer-throttling",
    );
    let builder = builder
        .with_navigation_handler(|url| allowed(&url))
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny);
    let view = crate::build_webview(builder, &window)?;
    let mut actions = std::collections::VecDeque::new();
    let mut busy = false;
    let mut last_response = Instant::now();
    let mut navigation = Instant::now();
    let (sender, results) = mpsc::channel::<String>();
    events.run(move |event, _, control| {
        *control = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(350));
        if !matches!(event, Event::MainEventsCleared) {
            return;
        }
        loop {
            match receiver.try_recv() {
                Ok(message) => {
                    if message["url"].as_str().is_some_and(allowed) {
                        request = message;
                        request["reuse"] = json!(true);
                        navigation = Instant::now();
                        actions.clear();
                    } else {
                        // A replacement media element must inherit the latest level,
                        // including after a page reload or a change of audio device.
                        if message["action"] == "volume" {
                            request["volume"] = message["value"].clone();
                        }
                        actions.push_back(message);
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    *control = ControlFlow::Exit;
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        if let Ok(result) = results.try_recv() {
            busy = false;
            last_response = Instant::now();
            if let Ok(value) = serde_json::from_str::<Value>(&result)
                && value["generation"] == request["generation"]
                && value["navigate"] == true
                && let Some(url) = request["url"].as_str()
            {
                let _ = view.load_url(url);
                request["reuse"] = json!(false);
                navigation = Instant::now();
            } else if let Ok(value) = serde_json::from_str::<Value>(&result)
                && value["generation"] == request["generation"]
                && value["phase"] == "missing"
                && navigation.elapsed() > Duration::from_secs(5)
                && let Some(urls) = request["fallback"].as_array_mut()
                && !urls.is_empty()
            {
                if let Some(url) = urls.remove(0).as_str().filter(|url| allowed(url)) {
                    let _ = view.load_url(url);
                }
                navigation = Instant::now();
                request["reuse"] = json!(false);
            } else {
                println!("{result}");
            }
        }
        if last_response.elapsed() > Duration::from_secs(20) {
            *control = ControlFlow::Exit;
            return;
        }
        if busy {
            return;
        }
        let Some(url) = view.url().ok().and_then(|u| Url::parse(&u).ok()) else {
            return;
        };
        if !matches!(url.host_str(), Some("vk.com" | "vk.ru")) {
            return;
        }
        let script = if request["warm"] == true {
            // Warm the signed-in page, deliberately leaving the player idle.
            "(()=>{const audio=window.astraMedia?.audio?.deref();if(audio&&!audio.paused)audio.pause();return null;})()".to_owned()
        }else{
            include_str!("vk_play.js")
                .replace("VK_INPUT", &json!([request, actions.front()]).to_string())
        };
        let reply = sender.clone();
        busy = view
            .evaluate_script_with_callback(&script, move |result| {
                let _ = reply.send(result);
            })
            .is_ok();
        if busy {
            actions.pop_front();
        }
    })
}
