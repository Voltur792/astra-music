//! Independent Discord queues. Only Spotify shares the player's session.
use crate::{Player, Service, Track, vk::Vk, voice_audio::Live, yandex::Yandex};
use astra_plugin_sdk::prelude::*;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Write},
    net::TcpStream,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, ToolError>;
fn unavailable(message: impl Into<String>) -> ToolError {
    ToolError::Unavailable(message.into())
}

enum Asset {
    File(File),
    Audio(Vec<u8>),
    Voice(Arc<Live>),
}

struct Browser {
    player: Player,
    spotify: bool,
}

impl Drop for Browser {
    fn drop(&mut self) {
        let mut state = self.player.remote.lock().unwrap();
        if self.spotify {
            if let Some(session) = self.player.spotify_current()
                && let Some(sender) = &state.spotify
                && let Some(revision) = session
                    .session_key
                    .strip_prefix("music-")
                    .and_then(|v| v.parse().ok())
            {
                let _ = sender.send(crate::spotify_player::Action::Control(
                    revision,
                    "pause".into(),
                    0.0,
                ));
            }
        } else {
            state.close_vk();
        }
    }
}

struct Queue {
    session: String,
    tracks: Vec<Track>,
    index: usize,
    revision: u64,
    token: String,
    asset: Arc<Asset>,
    browser: Option<Browser>,
    wave: bool,
    last_used: Instant,
}

impl Queue {
    fn live(&self) -> bool {
        self.last_used.elapsed() <= Duration::from_secs(120)
    }

    fn result(&self, port: u16, want_next: bool) -> Value {
        let mut state = json!({
            "status":"ready","stream_format":"file","bridge_version":6,
            "revision":self.revision,"queue_index":self.index,"queue_count":self.tracks.len(),
            "stream_url":format!("http://127.0.0.1:{port}/{}/discord-stream/{}/0",self.token,self.revision)
        });
        if let Some(browser) = self.browser.as_ref().filter(|b| b.spotify) {
            let Some(song) = browser.player.spotify_current() else {
                return json!({"status":"stopped"});
            };
            state["service"] = json!("spotify");
            state["codec"] = json!("pcm_s16le");
            state["shared_player"] = json!(true);
            state["spotify_status"] = json!(song.status);
            state["title"] = json!(song.title);
            state["artist"] = json!(song.artist);
            state["track_id"] = json!(song.track_ref);
            state["position_seconds"] = json!(song.position_seconds);
            state["duration_seconds"] = json!(song.duration_seconds);
            state["queue_index"] = json!(-1);
        } else {
            let track = &self.tracks[self.index];
            state["service"] = json!(track.service.id());
            state["title"] = json!(track.title);
            state["artist"] = json!(track.artist);
            state["track_id"] = json!(track.track_id);
            state["duration_seconds"] = json!(track.duration_seconds);
            if want_next && let Some(next) = self.tracks.get(self.index + 1) {
                state["next_track"] = json!({"title":next.title,"artist":next.artist});
            }
        }
        state
    }
}

#[derive(Default)]
struct State {
    queue: Option<Queue>,
    pending: Option<String>,
    cancelled: VecDeque<String>,
    revision: u64,
}

pub(crate) struct Discord {
    port: u16,
    state: Mutex<State>,
    operations: tokio::sync::Mutex<()>,
}

fn field<'a>(args: &'a Value, key: &str) -> &'a str {
    args[key].as_str().unwrap_or_default()
}

fn validate(session: &str) -> Result<()> {
    if session.len() != 32
        || !session
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return Err(ToolError::BadArguments("Неверный сеанс VC-Discord".into()));
    }
    Ok(())
}

fn spotify_id(raw: &str) -> Result<String> {
    let invalid = || ToolError::BadArguments("Неверный плейлист Spotify".into());
    let id = if raw.starts_with("https://") {
        let url = url::Url::parse(raw).map_err(|_| invalid())?;
        if url.origin().ascii_serialization() != "https://open.spotify.com"
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(invalid());
        }
        url.path()
            .trim_end_matches('/')
            .strip_prefix("/playlist/")
            .ok_or_else(invalid)?
            .to_owned()
    } else {
        raw.to_owned()
    };
    if id.is_empty() || id.len() > 100 || !id.bytes().all(|c| c.is_ascii_alphanumeric()) {
        return Err(invalid());
    }
    Ok(id)
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> std::result::Result<T, String> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| unavailable("Ошибка подготовки эфира"))?
        .map_err(unavailable)
}

async fn catalog(player: &Player, args: &Value) -> Result<(Vec<Track>, bool, usize)> {
    let mode = field(args, "mode");
    let source = field(args, "service");
    let id = field(args, "track_id");
    let selected = if id.is_empty() && matches!(mode, "track" | "") {
        player.discord_selection()
    } else {
        None
    };
    if source == "local"
        || selected
            .as_ref()
            .is_some_and(|t| t.service == Service::Local)
    {
        if !matches!(mode, "track" | "") {
            return Err(unavailable("Выберите локальный трек"));
        }
        let index = selected
            .as_ref()
            .map(|t| t.track_id.as_str())
            .unwrap_or(id)
            .parse::<usize>()
            .map_err(|_| unavailable("Выберите локальную запись в Astra Music"))?;
        let tracks = player.catalog.lock().unwrap().clone();
        if index >= tracks.len() {
            return Err(unavailable("Локальная запись недоступна"));
        }
        return Ok((tracks, false, index));
    }
    let source = selected
        .as_ref()
        .map(|t| t.service.id())
        .unwrap_or(source)
        .to_owned();
    let id = selected
        .as_ref()
        .map(|t| t.track_id.clone())
        .unwrap_or_else(|| id.to_owned());
    let title = selected
        .as_ref()
        .map(|t| t.title.clone())
        .unwrap_or_else(|| field(args, "title").to_owned());
    let artist = selected
        .as_ref()
        .map(|t| t.artist.clone())
        .unwrap_or_else(|| field(args, "artist").to_owned());
    let owner = crate::yandex::text(&args["extra"]["owner_id"]);
    let playlist = field(args, "playlist_id").to_owned();
    let wave = mode == "wave";
    let mode = mode.to_owned();
    let mut tracks = blocking(move || match (source.as_str(), mode.as_str()) {
        ("yandex", "wave") => Yandex::connect()?.wave(""),
        ("yandex", "playlist") => Yandex::connect()?.playlist(&playlist),
        ("yandex", "track" | "") => Ok(vec![Yandex::connect()?.single(&id)?]),
        ("vk", "library") => Vk::connect()?.mine(),
        ("vk", "playlist") => Vk::connect()?.playlist(&playlist),
        ("vk", "track" | "") => {
            let id = if !owner.is_empty() && !id.contains('_') {
                format!("{owner}_{id}")
            } else {
                id
            };
            let client = Vk::connect()?;
            let rows = if title.is_empty() {
                client.mine_preview()?
            } else {
                client.search(&format!("{artist} {title}"), 50)?
            };
            let mut matches = rows
                .into_iter()
                .filter(|t| t.item().item_ref == id || (!id.contains('_') && t.track_id == id));
            let track = matches.next().ok_or("VK не нашёл выбранный трек")?;
            if matches.next().is_some() {
                return Err("Уточните владельца трека VK".into());
            }
            Ok(vec![track])
        }
        _ => Err("Неизвестный источник или режим VC-Discord".into()),
    })
    .await?;
    tracks.truncate(500);
    if tracks.is_empty() {
        return Err(unavailable("Очередь пуста"));
    }
    Ok((tracks, wave, 0))
}

async fn spotify(player: &Player, ctx: &PluginContext, args: &Value) -> Result<(Asset, Browser)> {
    use crate::spotify_player::Action;
    if !crate::spotify_player::hidden() {
        return Err(unavailable("Включите фоновый режим Spotify"));
    }
    let mode = field(args, "mode");
    let track = field(args, "track_id");
    let target = match mode {
        "wave" => Some(("mix", String::new())),
        "playlist" => Some(("playlist", spotify_id(field(args, "playlist_id"))?)),
        "track" | "" if !track.is_empty() => Some(("track", spotify_id(track)?)),
        "track" | "" => None,
        _ => return Err(unavailable("Неизвестный режим Spotify")),
    };
    if let Some((kind, id)) = target {
        let ticket = player.spotify_play(kind, &id);
        player
            .wait_remote(ticket)
            .await
            .map_err(|e| unavailable(e.to_string()))?;
    } else {
        if !player.has_spotify_session() {
            return Err(unavailable("Сначала включите Spotify в Astra Music"));
        }
        player.shortcut(ctx, "play", 0.0).await?;
    }
    let browser = Browser {
        player: player.clone(),
        spotify: true,
    };
    let voice = Live::new().map_err(unavailable)?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    player.spotify_send(Action::Capture(Arc::downgrade(&voice), tx));
    tokio::time::timeout(Duration::from_secs(8), rx)
        .await
        .map_err(|_| unavailable("Spotify не подтвердил передачу звука"))?
        .map_err(|_| unavailable("Плеер Spotify остановлен"))?
        .map_err(unavailable)?;
    voice.wait().await.map_err(unavailable)?;
    Ok((Asset::Voice(voice), browser))
}

async fn prepare(player: &Player, track: &Track) -> Result<(Asset, Option<Browser>)> {
    match track.service {
        Service::Local => {
            let path = player
                .discord_files
                .lock()
                .unwrap()
                .get(track.track_id.parse::<usize>().unwrap_or(usize::MAX))
                .cloned()
                .ok_or_else(|| unavailable("Выберите локальный файл в Astra Music"))?;
            let file = File::open(path).map_err(|_| unavailable("Локальная запись недоступна"))?;
            if !file.metadata().is_ok_and(|m| m.is_file() && m.len() > 0) {
                return Err(unavailable("Пустой файл"));
            }
            Ok((Asset::File(file), None))
        }
        Service::Yandex => {
            let id = track.track_id.clone();
            let bytes = blocking(move || Yandex::connect()?.audio(&id)).await?;
            Ok((Asset::Audio(bytes), None))
        }
        Service::Vk => {
            let voice = Live::new().map_err(unavailable)?;
            let browser = Browser {
                player: Player::new().0,
                spotify: false,
            };
            let generation = {
                let mut state = browser.player.remote.lock().unwrap();
                state.vk_voice = Some(Arc::downgrade(&voice));
                browser
                    .player
                    .start_vk(
                        &mut state,
                        vec![track.clone()],
                        0,
                        "track",
                        &track.item().item_ref,
                    )
                    .map_err(unavailable)?
            };
            browser
                .player
                .wait_vk(generation)
                .await
                .map_err(|e| unavailable(e.to_string()))?;
            voice.wait().await.map_err(unavailable)?;
            Ok((Asset::Voice(voice), Some(browser)))
        }
        _ => Err(unavailable("Источник не поддерживает отдельный эфир")),
    }
}

fn feedback(item: Track, event: &'static str, seconds: f64) {
    tokio::task::spawn_blocking(move || {
        if let Ok(client) = Yandex::connect() {
            client.feedback(&item, event, seconds);
        }
    });
}

impl Discord {
    pub fn new(port: u16) -> Self {
        Self {
            port,
            state: Default::default(),
            operations: Default::default(),
        }
    }

    pub fn clear(&self) {
        let mut state = self.state.lock().unwrap();
        state.queue = None;
        state.pending = None;
    }

    fn reserve(&self, session: &str) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.cancelled.iter().any(|id| id == session) {
            return false;
        }
        state.queue = None;
        state.pending = Some(session.into());
        true
    }

    fn publish(&self, mut queue: Queue) -> Value {
        let mut state = self.state.lock().unwrap();
        if state.pending.as_deref() != Some(queue.session.as_str()) {
            return json!({"cancelled":true});
        }
        state.pending = None;
        state.revision += 1;
        queue.revision = state.revision;
        let result = queue.result(self.port, false);
        state.queue = Some(queue);
        result
    }

    fn stop(&self, session: &str) {
        let mut state = self.state.lock().unwrap();
        if state.queue.as_ref().is_some_and(|q| q.session == session) {
            state.queue = None;
        }
        if state.pending.as_deref() == Some(session) {
            state.pending = None;
        }
        if state.cancelled.len() >= 1024 {
            state.cancelled.pop_front();
        }
        state.cancelled.push_back(session.into());
    }

    async fn start(&self, player: &Player, ctx: &PluginContext, args: &Value) -> Result<Value> {
        let session = field(args, "session");
        let (tracks, wave, index, asset, browser) = if field(args, "service") == "spotify" {
            let (asset, browser) = spotify(player, ctx, args).await?;
            (vec![], false, 0, asset, Some(browser))
        } else {
            let (tracks, wave, index) = catalog(player, args).await?;
            let (asset, browser) = prepare(player, &tracks[index]).await?;
            (tracks, wave, index, asset, browser)
        };
        let queue = Queue {
            session: session.into(),
            tracks,
            index,
            revision: 0,
            token: Live::new().map_err(unavailable)?.id.clone(),
            asset: Arc::new(asset),
            browser,
            wave,
            last_used: Instant::now(),
        };
        let first = wave.then(|| queue.tracks[0].clone());
        let result = self.publish(queue);
        if result["status"] == "ready"
            && let Some(item) = first
        {
            feedback(item.clone(), "radioStarted", 0.0);
            feedback(item, "trackStarted", 0.0);
        }
        Ok(result)
    }

    async fn advance(
        &self,
        player: &Player,
        args: &Value,
        mut queue: Queue,
        refresh: bool,
    ) -> Result<Value> {
        let previous = queue.tracks[queue.index].clone();
        let finished = args["finished"] == true;
        let seconds = args["played_seconds"]
            .as_f64()
            .unwrap_or_default()
            .clamp(0.0, 86400.0);
        if !refresh {
            queue.index = if args["direction"].as_i64().unwrap_or(1) < 0 {
                queue.index.saturating_sub(1)
            } else {
                queue.index + 1
            };
            if queue.index >= queue.tracks.len() {
                if !queue.wave {
                    self.stop(&queue.session);
                    return Ok(json!({"status":"stopped"}));
                }
                let id = previous.track_id.clone();
                queue.tracks = blocking(move || Yandex::connect()?.wave(&id)).await?;
                queue.index = 0;
            }
        }
        drop(queue.browser.take());
        let (asset, browser) = prepare(player, &queue.tracks[queue.index]).await?;
        queue.asset = Arc::new(asset);
        queue.browser = browser;
        queue.last_used = Instant::now();
        let next = if queue.wave && !refresh {
            Some(queue.tracks[queue.index].clone())
        } else {
            None
        };
        let result = self.publish(queue);
        if result["status"] == "ready"
            && let Some(item) = next
        {
            feedback(
                previous,
                if finished { "trackFinished" } else { "skip" },
                seconds,
            );
            feedback(item, "trackStarted", 0.0);
        }
        Ok(result)
    }

    pub async fn call(
        &self,
        player: &Player,
        ctx: &PluginContext,
        request: &Value,
    ) -> Result<Value> {
        let method = field(request, "method");
        let args = &request["params"];
        let session = field(args, "session");
        validate(session)?;
        if method == "discord_stop" {
            self.stop(session);
            return Ok(json!({"ok":true}));
        }
        let _operation = self.operations.lock().await;
        if method == "discord_play" {
            if !self.reserve(session) {
                return Ok(json!({"cancelled":true}));
            }
            let result = self.start(player, ctx, args).await;
            if result.is_err() {
                self.stop(session);
            }
            return result;
        }
        let (queue, spotify, mut result, like) = {
            let mut state = self.state.lock().unwrap();
            if state.queue.as_ref().is_some_and(|q| !q.live()) {
                state.queue = None;
            }
            let Some(queue) = state.queue.as_mut().filter(|q| q.session == session) else {
                return Ok(if method == "discord_state" {
                    json!({"status":"stopped"})
                } else {
                    json!({"cancelled":true})
                });
            };
            if method != "discord_state" && args["revision"].as_u64() != Some(queue.revision) {
                return Ok(json!({"cancelled":true}));
            }
            queue.last_used = Instant::now();
            let spotify = queue.browser.as_ref().is_some_and(|b| b.spotify);
            let result = queue.result(self.port, args["want_next"] == true);
            let like = if method == "discord_like" {
                queue
                    .tracks
                    .get(queue.index)
                    .filter(|t| t.service == Service::Yandex)
                    .map(|t| t.track_id.clone())
            } else {
                None
            };
            let queue = if !spotify && matches!(method, "discord_next" | "discord_refresh") {
                state.pending = Some(session.into());
                state.queue.take()
            } else {
                None
            };
            (queue, spotify, result, like)
        };
        if let Some(queue) = queue {
            let result = self
                .advance(player, args, queue, method == "discord_refresh")
                .await;
            if result.is_err() {
                self.stop(session);
            }
            return result;
        }
        match method {
            "discord_state" if spotify && args["want_next"] == true => {
                let (tx, rx) = tokio::sync::oneshot::channel();
                player.spotify_send(crate::spotify_player::Action::Peek(tx));
                if let Ok(Ok(next)) = tokio::time::timeout(Duration::from_secs(3), rx).await
                    && player
                        .spotify_current()
                        .is_some_and(|s| s.track_ref == result["track_id"])
                {
                    result["next_track"] = next;
                }
            }
            "discord_state" | "discord_refresh" => {}
            "discord_like" => {
                let Some(id) = like else {
                    return Ok(json!({"unsupported":true}));
                };
                blocking(move || Yandex::connect()?.like(&id)).await?;
                return Ok(json!({"liked":true}));
            }
            "discord_next" if spotify => {
                if args["finished"] != true {
                    let action = if args["direction"].as_i64().unwrap_or(1) < 0 {
                        "previous"
                    } else {
                        "next"
                    };
                    player.shortcut(ctx, action, 0.0).await?;
                }
            }
            _ => {
                return Err(ToolError::NotFound(
                    "Команда VC-Discord не поддерживается".into(),
                ));
            }
        }
        Ok(result)
    }

    fn valid(&self, asset: &Arc<Asset>) -> bool {
        self.state
            .lock()
            .unwrap()
            .queue
            .as_ref()
            .is_some_and(|q| q.live() && Arc::ptr_eq(&q.asset, asset))
    }

    pub fn serve(&self, stream: &mut TcpStream, path: &str, range: &[u8]) -> io::Result<()> {
        let (asset, spotify) = {
            let state = self.state.lock().unwrap();
            let Some(queue) = state.queue.as_ref().filter(|q| {
                q.live() && path == format!("/{}/discord-stream/{}/0", q.token, q.revision)
            }) else {
                return stream.write_all(
                    b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                );
            };
            (
                queue.asset.clone(),
                queue.browser.as_ref().is_some_and(|b| b.spotify),
            )
        };
        let size = match asset.as_ref() {
            Asset::File(file) => file.metadata()?.len(),
            Asset::Audio(bytes) => bytes.len() as u64,
            Asset::Voice(voice) => {
                let Ok(reader) = voice.rx.try_lock() else {
                    return stream.write_all(
                        b"HTTP/1.1 409 Conflict\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                    );
                };
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n")?;
                if !spotify {
                    stream.write_all(&crate::voice_audio::wav_header())?;
                }
                while self.valid(&asset) {
                    if let Ok(data) = reader.recv_timeout(Duration::from_millis(300)) {
                        stream.write_all(&data)?;
                    } else if !voice.ready() {
                        break;
                    }
                }
                return Ok(());
            }
        };
        let Some((start, end)) = byte_range(size, range) else {
            return write!(
                stream,
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{size}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
            );
        };
        let status = if range.is_empty() {
            "200 OK"
        } else {
            "206 Partial Content"
        };
        let partial = if range.is_empty() {
            String::new()
        } else {
            format!("Content-Range: bytes {start}-{end}/{size}\r\n")
        };
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\nCache-Control: no-store\r\nConnection: close\r\n{partial}Content-Length: {}\r\n\r\n",
            end - start + 1
        )?;
        let mut offset = start;
        let mut buffer = [0; 32768];
        while offset <= end {
            if !self.valid(&asset) {
                break;
            }
            let amount = (end - offset + 1).min(buffer.len() as u64) as usize;
            let n = match asset.as_ref() {
                Asset::File(file) => {
                    #[cfg(windows)]
                    let n = std::os::windows::fs::FileExt::seek_read(
                        file,
                        &mut buffer[..amount],
                        offset,
                    )?;
                    #[cfg(unix)]
                    let n =
                        std::os::unix::fs::FileExt::read_at(file, &mut buffer[..amount], offset)?;
                    n
                }
                Asset::Audio(bytes) => {
                    buffer[..amount]
                        .copy_from_slice(&bytes[offset as usize..offset as usize + amount]);
                    amount
                }
                Asset::Voice(_) => unreachable!(),
            };
            if n == 0 {
                break;
            }
            stream.write_all(&buffer[..n])?;
            offset += n as u64;
        }
        Ok(())
    }
}

fn byte_range(size: u64, header: &[u8]) -> Option<(u64, u64)> {
    let last = size.checked_sub(1)?;
    if header.is_empty() {
        return Some((0, last));
    }
    let (a, b) = std::str::from_utf8(header)
        .ok()?
        .strip_prefix("bytes=")?
        .split_once('-')?;
    let start = a.parse::<u64>().ok()?;
    let end = if b.is_empty() {
        last
    } else {
        b.parse::<u64>().ok()?.min(last)
    };
    (start <= end).then_some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decoder_ranges_are_bounded_by_file() {
        assert_eq!(byte_range(100, b"bytes=12-"), Some((12, 99)));
        assert_eq!(byte_range(100, b"bytes=2-10"), Some((2, 10)));
        assert_eq!(byte_range(100, b"bytes=999-"), None);
        assert_eq!(byte_range(0, b""), None);
    }

    #[test]
    fn playlist_links_accept_only_spotify_playlist_ids() {
        assert_eq!(
            spotify_id("https://open.spotify.com/playlist/Abc98?si=test").unwrap(),
            "Abc98"
        );
        assert!(spotify_id("https://open.spotify.com.example.com/playlist/Abc98").is_err());
        assert!(spotify_id("https://open.spotify.com/track/abc").is_err());
        assert!(spotify_id("../file").is_err());
    }

    #[tokio::test]
    async fn discord_queue_does_not_replace_local_playback_and_invalidates_old_urls() {
        use astra_plugin_sdk::testing::Harness;
        let folder = std::env::temp_dir().join(format!("music-voice-test-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
        let paths = vec![folder.join("one.wav"), folder.join("two.wav")];
        for path in &paths {
            std::fs::write(path, [0u8; 32]).unwrap();
        }
        let player = Player::with_files(paths, false);
        let (host_player, _) = Player::new();
        let host = Harness::new(host_player).start().await.unwrap();
        let bridge = Discord::new(14567);
        let session = "a".repeat(32);
        let request = |method: &str, revision: u64| {
            json!({"method":method,"params":{
                "service":"local","session":session,"track_id":"0","revision":revision,"want_next":true
            }})
        };
        let first = bridge
            .call(&player, host.ctx(), &request("discord_play", 0))
            .await
            .unwrap();
        assert_eq!(first["status"], "ready");
        let state = bridge
            .call(&player, host.ctx(), &request("discord_state", 0))
            .await
            .unwrap();
        assert_eq!(state["next_track"]["title"], "two");
        let revision = first["revision"].as_u64().unwrap();
        let old = bridge
            .state
            .lock()
            .unwrap()
            .queue
            .as_ref()
            .unwrap()
            .asset
            .clone();
        let next = bridge
            .call(&player, host.ctx(), &request("discord_next", revision))
            .await
            .unwrap();
        assert_eq!(next["title"], "two");
        assert!(!bridge.valid(&old));
        assert_ne!(first["stream_url"], next["stream_url"]);
        assert_eq!(
            bridge
                .call(&player, host.ctx(), &request("discord_next", revision))
                .await
                .unwrap()["cancelled"],
            true
        );
        let refreshed = bridge
            .call(
                &player,
                host.ctx(),
                &request("discord_refresh", next["revision"].as_u64().unwrap()),
            )
            .await
            .unwrap();
        assert_eq!(refreshed["title"], "two");
        assert_ne!(next["stream_url"], refreshed["stream_url"]);
        assert!(player.discord_selection().is_none());
        bridge
            .call(&player, host.ctx(), &request("discord_stop", 0))
            .await
            .unwrap();
        assert_eq!(
            bridge
                .call(&player, host.ctx(), &request("discord_play", 0))
                .await
                .unwrap()["cancelled"],
            true
        );
        host.shutdown().await;
        drop(old);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn cancelled_preparation_cannot_publish_after_stop() {
        let bridge = Discord::new(12345);
        let session = "a".repeat(32);
        assert!(bridge.reserve(&session));
        bridge.stop(&session);
        let queue = Queue {
            session,
            tracks: vec![],
            index: 0,
            revision: 0,
            token: String::new(),
            asset: Arc::new(Asset::Audio(vec![])),
            browser: None,
            wave: false,
            last_used: Instant::now(),
        };
        assert_eq!(bridge.publish(queue)["cancelled"], true);
        assert!(bridge.state.lock().unwrap().queue.is_none());
    }
}
