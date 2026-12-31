use astra_plugin_sdk::anyhow::{self, Context, bail};
use serde_json::{Value, json};
use std::{
    net::TcpStream,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use tungstenite::{Message, WebSocket};

const HOME: &str = "https://open.spotify.com/";

pub(crate) const PAGE: &str = include_str!("spotify-page.js");
pub(crate) const CATALOG: &str = include_str!("spotify-catalog.js");
pub(crate) struct Edge {
    _profile: std::fs::File,
    child: Child,
    socket: WebSocket<TcpStream>,
    id: u64,
    pub page: String,
    pub library: String,
    pub voice: Option<std::sync::Weak<crate::voice_audio::Live>>,
}

#[cfg(windows)]
fn browser_path() -> Option<PathBuf> {
    ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|dir| std::path::PathBuf::from(dir).join("Microsoft/Edge/Application/msedge.exe"))
        .chain([std::path::PathBuf::from(
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        )])
        .find(|path| path.is_file())
}

#[cfg(target_os = "linux")]
fn browser_path() -> Option<PathBuf> {
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .filter(|dir| dir.is_absolute())
        .chain([
            PathBuf::from("/usr/bin"),
            PathBuf::from("/opt/microsoft/msedge"),
        ])
        .flat_map(|dir| {
            [
                "microsoft-edge-stable",
                "microsoft-edge",
                "msedge",
                "google-chrome-stable",
                "google-chrome",
                "chromium",
                "chromium-browser",
            ]
            .map(|name| dir.join(name))
        })
        .find(|path| path.is_file())
}

#[cfg(target_os = "macos")]
fn browser_path() -> Option<PathBuf> {
    [PathBuf::from("/")]
        .into_iter()
        .chain(std::env::var_os("HOME").map(PathBuf::from))
        .flat_map(|base| {
            ["Microsoft Edge", "Google Chrome", "Chromium"]
                .map(|name| base.join(format!("Applications/{name}.app/Contents/MacOS/{name}")))
        })
        .find(|path| path.is_file())
}

pub(crate) fn lock_profile(root: &std::path::Path) -> anyhow::Result<std::fs::File> {
    std::fs::create_dir_all(root)?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("spotify-profile.lock"))?;
    file.try_lock()
        .context("Профиль Spotify занят. Закройте окно входа и повторите.")?;
    Ok(file)
}

fn edge_command() -> anyhow::Result<Command> {
    let path = browser_path().context(if cfg!(windows) {
        "Нужен Microsoft Edge"
    } else {
        "Установите Microsoft Edge или Google Chrome для Spotify"
    })?;
    let profile = crate::yandex::data_dir()
        .map_err(|e| anyhow::anyhow!(e))?
        .join("spotify-browser-profile");
    let mut command = Command::new(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command
        .arg(format!("--user-data-dir={}", profile.display()))
        .args([
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-mode",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(command)
}

pub(crate) fn login() -> anyhow::Result<()> {
    let root = crate::yandex::data_dir().map_err(|e| anyhow::anyhow!(e))?;
    let _profile = lock_profile(&root)?;
    let mut child = edge_command()?
        .arg("--app=https://open.spotify.com/")
        .spawn()?;
    child.wait()?;
    Ok(())
}

impl Edge {
    pub fn open(hidden: bool) -> anyhow::Result<Self> {
        let root = crate::yandex::data_dir().map_err(|e| anyhow::anyhow!(e))?;
        let profile = lock_profile(&root)?;
        let path = root.join("spotify-browser-profile/DevToolsActivePort");
        let prior = std::fs::read_to_string(&path).unwrap_or_default();
        let mut command = edge_command()?;
        if hidden {
            command.arg("--headless=new");
        } else {
            command.arg("--new-window");
        }
        let mut child = command
            .args([
                "--window-size=1280,900",
                "--remote-debugging-address=127.0.0.1",
                "--remote-debugging-port=0",
                "--disable-background-media-suspend",
                "--disable-background-timer-throttling",
                "--disable-renderer-backgrounding",
                "--autoplay-policy=no-user-gesture-required",
                HOME,
            ])
            .spawn()?;
        let started = Instant::now();
        let connection = (|| -> anyhow::Result<_> {
            loop {
                if child.try_wait()?.is_some() || started.elapsed() > Duration::from_secs(12) {
                    bail!("Закройте окно входа Spotify и повторите подключение");
                }
                std::thread::sleep(Duration::from_millis(100));
                let Ok(data) = std::fs::read_to_string(&path) else {
                    continue;
                };
                if data == prior {
                    continue;
                }
                let mut lines = data.lines();
                let Some(port) = lines.next().and_then(|s| s.parse::<u16>().ok()) else {
                    continue;
                };
                let Some(endpoint) = lines.next().filter(|s| s.starts_with("/devtools/browser/"))
                else {
                    continue;
                };
                let stream = TcpStream::connect_timeout(
                    &([127, 0, 0, 1], port).into(),
                    Duration::from_secs(2),
                )?;
                stream.set_read_timeout(Some(Duration::from_secs(5)))?;
                stream.set_write_timeout(Some(Duration::from_secs(5)))?;
                let (socket, _) =
                    tungstenite::client(format!("ws://127.0.0.1:{port}{endpoint}"), stream)?;
                return Ok(socket);
            }
        })();
        let socket = match connection {
            Ok(socket) => socket,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        let mut edge = Self {
            _profile: profile,
            child,
            socket,
            id: 0,
            page: String::new(),
            library: String::new(),
            voice: None,
        };
        let targets = edge.call("", "Target.getTargets", json!({}))?;
        let target = targets["targetInfos"]
            .as_array()
            .and_then(|items| {
                items.iter().find(|t| {
                    t["type"] == "page"
                        && t["url"]
                            .as_str()
                            .is_some_and(|s| s.starts_with(HOME) || s == "about:blank")
                })
            })
            .context("Spotify не открылся")?;
        edge.page = edge.attach(&target["targetId"])?;
        let tab = edge.call(
            "",
            "Target.createTarget",
            json!({"url":"about:blank","background":true}),
        )?;
        edge.library = edge.attach(&tab["targetId"])?;
        edge.call(
            &edge.library.clone(),
            "Emulation.setFocusEmulationEnabled",
            json!({"enabled":true}),
        )?;
        Ok(edge)
    }

    fn attach(&mut self, target: &Value) -> anyhow::Result<String> {
        let result = self.call(
            "",
            "Target.attachToTarget",
            json!({"targetId":target,"flatten":true}),
        )?;
        Ok(result["sessionId"]
            .as_str()
            .context("Нет вкладки Spotify")?
            .into())
    }

    fn call(&mut self, tab: &str, method: &str, params: Value) -> anyhow::Result<Value> {
        self.id += 1;
        let mut request = json!({"id":self.id,"method":method,"params":params});
        if !tab.is_empty() {
            request["sessionId"] = json!(tab);
        }
        self.socket.send(Message::text(request.to_string()))?;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            let frame = self.socket.read()?;
            if !frame.is_text() {
                continue;
            }
            let response: Value = serde_json::from_str(frame.to_text()?)?;
            if response["method"] == "Runtime.bindingCalled"
                && response["sessionId"] == self.page
                && response["params"]["name"] == "astraVoiceFrame"
                && let Some(live) = self.voice.as_ref().and_then(|w| w.upgrade())
                && let Some(frame) = response["params"]["payload"]
                    .as_str()
                    .filter(|s| s.len() <= 12000)
                && let Ok(data) = serde_json::from_str(frame)
            {
                live.feed(&data);
            }
            if response["id"] != self.id {
                continue;
            }
            if !response["error"].is_null() {
                bail!("Edge отклонил команду Spotify");
            }
            return Ok(response["result"].clone());
        }
        bail!("Spotify не ответил")
    }

    pub fn set_voice(
        &mut self,
        voice: Option<std::sync::Weak<crate::voice_audio::Live>>,
    ) -> anyhow::Result<()> {
        let tab = self.page.clone();
        let live = voice.as_ref().and_then(|w| w.upgrade());
        if live.is_some() {
            self.call(&tab, "Runtime.enable", json!({}))?;
            self.call(
                &tab,
                "Runtime.addBinding",
                json!({"name":"astraVoiceFrame"}),
            )?;
        }
        let args = json!({"stop":live.is_none(),"lease":live.as_ref().map(|l| &l.id)});
        let expression = format!(
            "(async()=>{{{}\nreturn voiceAudio({args});}})()",
            include_str!("voice_audio.js")
        );
        let result = self.call(
            &tab,
            "Runtime.evaluate",
            json!({
                "expression":expression, "awaitPromise":true, "returnByValue":true
            }),
        )?;
        if result["result"]["value"] != true {
            bail!("Spotify не подтвердил передачу звука вкладки");
        }
        self.voice = voice;
        Ok(())
    }

    pub fn navigate(&mut self, tab: &str, url: &str) -> anyhow::Result<()> {
        if !url.starts_with(HOME) {
            bail!("Неверная ссылка Spotify");
        }
        let response = self.call(tab, "Page.navigate", json!({"url":url}))?;
        if let Some(error) = response["errorText"]
            .as_str()
            .filter(|e| e.starts_with("net::ERR_"))
        {
            bail!("Spotify недоступен. Ошибка соединения Edge ({error})");
        }
        Ok(())
    }

    pub fn read(&mut self, tab: &str, script: &str, arguments: Value) -> anyhow::Result<Value> {
        let expression = format!(
            "(()=>{{{script}\nif(location.protocol==='chrome-error:') return {{connection_error:true}}; return {}({arguments});}})()",
            if script == PAGE {
                "spotifyPage"
            } else {
                "spotifyCatalog"
            }
        );
        let result = self.call(
            tab,
            "Runtime.evaluate",
            json!({"expression":expression,"returnByValue":true}),
        )?;
        let value = result["result"]["value"].clone();
        if value["connection_error"] == true {
            bail!("Spotify недоступен. Edge прервал соединение с open.spotify.com.");
        }
        Ok(value)
    }

    pub fn click(&mut self, tab: &str, point: &Value) -> anyhow::Result<()> {
        let x = point["x"].as_f64().context("Команда Spotify недоступна")?;
        let y = point["y"].as_f64().context("Команда Spotify недоступна")?;
        for kind in ["mousePressed", "mouseReleased"] {
            self.call(
                tab,
                "Input.dispatchMouseEvent",
                json!({"type":kind,"x":x,"y":y,"button":"left","clickCount":1}),
            )?;
        }
        Ok(())
    }
}

impl Drop for Edge {
    fn drop(&mut self) {
        let _ = self
            .socket
            .send(Message::text(r#"{"id":9999999,"method":"Browser.close"}"#));
        for _ in 0..30 {
            if self.child.try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
