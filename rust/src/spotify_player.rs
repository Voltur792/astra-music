use crate::{
    Playback, Player, State, Track,
    spotify::{Sample, Signal, Tracker},
    spotify_edge::{CATALOG, Edge, PAGE},
};
use astra_plugin_sdk::anyhow::{self, Context, bail};
use astra_plugin_sdk::prelude::*;
use serde_json::{Value, json};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

const HOME: &str = "https://open.spotify.com/";

#[astra::args]
pub struct OpenSpotify {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub query: String,
}

pub(crate) fn hidden() -> bool {
    crate::settings::get("spotify_hidden") != false
}

pub(crate) enum Action {
    Warm(u64),
    Open(String),
    Activate(u64),
    Browse(u64, String, String),
    Play(u64, String, String, Option<f64>),
    Control(u64, String, f64),
    Capture(
        std::sync::Weak<crate::voice_audio::Live>,
        tokio::sync::oneshot::Sender<Result<(), String>>,
    ),
    Peek(tokio::sync::oneshot::Sender<Value>),
}

fn open_target(args: &OpenSpotify) -> Result<String, ToolError> {
    let query = args.query.trim();
    if !query.is_empty() {
        let query = query.chars().take(300).collect::<String>();
        let encoded: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
        return Ok(format!("{HOME}search/{encoded}"));
    }
    if args.url.trim().is_empty() {
        return Ok(HOME.into());
    }
    let invalid = || ToolError::BadArguments("Используйте ссылку на open.spotify.com".into());
    let url = url::Url::parse(args.url.trim()).map_err(|_| invalid())?;
    if url.origin().ascii_serialization() != "https://open.spotify.com"
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid());
    }
    let path = url.path().trim_end_matches('/');
    let parts: Vec<_> = path.trim_start_matches('/').split('/').collect();
    match parts.as_slice() {
        [""] | ["collection", "tracks" | "playlists"] | ["search"] => {}
        ["search", query] | ["search", query, "tracks"] if !query.is_empty() => {}
        ["track" | "album" | "playlist" | "artist", id]
            if !id.is_empty()
                && id.len() <= 100
                && id.bytes().all(|b| b.is_ascii_alphanumeric()) => {}
        _ => return Err(invalid()),
    }
    Ok(if path.is_empty() {
        HOME.to_string()
    } else {
        format!("https://open.spotify.com{path}")
    })
}

fn forget_profile(root: &std::path::Path) -> Result<(), String> {
    let _profile = crate::spotify_edge::lock_profile(root).map_err(|e| e.to_string())?;
    let path = root.join("spotify-browser-profile");
    if !crate::credentials::check_profile(&path)? {
        return Ok(());
    }
    std::fs::remove_dir_all(path).map_err(|_| "Не удалось удалить сохранённый вход Spotify".into())
}

fn target(kind: &str, id: &str) -> anyhow::Result<String> {
    if kind == "search" {
        let q: String = url::form_urlencoded::byte_serialize(id.trim().as_bytes()).collect();
        return Ok(format!("{HOME}search/{}/tracks", q.replace('+', "%20")));
    }
    if kind == "playlist" && id == "liked" {
        return Ok(format!("{HOME}collection/tracks"));
    }
    if !matches!(kind, "track" | "playlist")
        || id.is_empty()
        || id.len() > 100
        || !id.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        bail!("Неверная ссылка Spotify")
    }
    Ok(format!("{HOME}{kind}/{id}"))
}

fn browse(edge: &mut Edge, kind: &str, id: &str) -> anyhow::Result<Value> {
    let tab = edge.library.clone();
    let mut url = if matches!(kind, "mixes" | "playlists") {
        HOME.into()
    } else {
        target(kind, id)?
    };
    edge.navigate(&tab, &url)?;
    let mut clicked = false;
    let mut hub = false;
    for n in 0..60 {
        std::thread::sleep(Duration::from_millis(250));
        let result = edge.read(&tab, CATALOG, json!({"kind":kind,"limit":50}))?;
        if !clicked
            && let Some(point) = ["clear_filter", "music_filter"]
                .into_iter()
                .map(|key| &result[key])
                .find(|p| p["x"].is_number())
        {
            edge.click(&tab, point)?;
            clicked = true;
            continue;
        }
        let rows = result["playlists"]
            .as_array()
            .or_else(|| result["tracks"].as_array());
        if kind == "mixes"
            && !hub
            && rows.is_none_or(Vec::is_empty)
            && let Some(link) = result["hub_url"]
                .as_str()
                .filter(|s| s.starts_with("https://open.spotify.com/genre/"))
        {
            url = link.to_string();
            edge.navigate(&tab, &url)?;
            hub = true;
            continue;
        }
        if result["ready"] == true && (n >= 25 || rows.is_some_and(|r| !r.is_empty()))
            || result["empty"] == true && n >= 25
        {
            let mut data = result;
            for (list, key) in [("playlists", "playlist_id"), ("tracks", "track_id")] {
                if let Some(items) = data[list].as_array_mut() {
                    for item in items {
                        item["id"] = item[key].clone();
                        item["art"] = item["cover_url"].clone();
                    }
                }
            }
            if kind == "playlist" {
                data["playlist"] = json!(id);
            }
            return Ok(data);
        }
    }
    bail!("Не удалось загрузить Spotify. Проверьте вход в аккаунт.")
}

struct Playing {
    id: String,
    title: String,
    tracker: Tracker,
    revision: Option<u64>,
    current: String,
    since: Instant,
    ticket: u64,
    attach: bool,
    pending_volume: Option<(i32, Instant, bool)>,
}

impl Playing {
    fn sample(&mut self, player: &Player, edge: &mut Edge) -> anyhow::Result<()> {
        let tab = edge.page.clone();
        let mut data = edge.read(&tab, PAGE, json!({}))?;
        let now = Instant::now();
        if let Some((target, sent, retried)) = self.pending_volume {
            let actual = data["volume"].as_f64().map(|value| (value * 100.0).round() as i32);
            let elapsed = now.saturating_duration_since(sent);
            if actual.is_some_and(|level| (level - target).abs() <= 1)
                || elapsed >= Duration::from_secs(2)
            {
                self.pending_volume = None;
            } else {
                // A stale sample from the web player must not become the next
                // speech restore level. Retry a missed click once after rendering.
                data["volume"] = json!(target as f64 / 100.0);
                if !retried && elapsed >= Duration::from_millis(450) {
                    self.pending_volume = Some((target, sent, true));
                    let point = edge.read(&tab, PAGE, json!({"action":"volume","value":data["volume"]}))?;
                    if let Err(error) = edge.click(&tab, &point) {
                        player.remote.lock().unwrap().spotify_status = error.to_string();
                    }
                }
            }
        }
        self.update(player, &data, now)
    }

    fn update(&mut self, player: &Player, data: &Value, now: Instant) -> anyhow::Result<()> {
        if self.attach && data["logged_in"] != true {
            return Ok(());
        }
        let text = |field: &str| data[field].as_str().unwrap_or_default().to_owned();
        let sample = Sample {
            track_id: text("track_id"),
            title: text("title"),
            artist: text("artist"),
            position: data["position_seconds"].as_f64().unwrap_or_default(),
            signal: match text("status").as_str() {
                "paused" => Signal::Paused,
                "attempting" => Signal::PlayRequested,
                _ => Signal::Unknown,
            },
        };
        let matched = sample.matches_request(&self.id, &self.title);
        let mut track: Track = serde_json::from_value(
            json!({"service":"spotify","track_id":sample.track_ref(),"title":sample.title,"artist":sample.artist,"cover_url":text("cover_url"),"duration_seconds":data["duration_seconds"].as_f64().unwrap_or_default()}),
        )?;
        if !track.track_id.starts_with("spotify-web-") {
            track.url = target("track", &track.track_id).unwrap_or_default();
        }
        let pos = sample.position;
        let status = self.tracker.observe(sample, now);
        let Some(status) = status else { return Ok(()) };
        let volume = data["volume"]
            .as_f64()
            .filter(|v| (0.0..=1.0).contains(v))
            .map(|v| (100. * v).round() as i32);
        let mut remote = player.remote.lock().unwrap();
        if remote.ticket != self.ticket || remote.spotify.is_none() {
            bail!("Запуск отменён");
        }
        if self.revision.is_none() && (!matched || status != State::Playing) {
            return Ok(());
        }
        if self.revision.is_none() && remote.vk_active() {
            remote.close_vk();
        }
        remote.spotify_playing = true;
        remote.connections.spotify_confirmed();
        remote.spotify_status.clear();
        remote.error = None;
        remote.loading = false;
        if self.revision.is_none() || self.current != track.track_id {
            let mut controls = vec!["play".into(), "pause".into()];
            for action in ["next", "previous", "seek"] {
                if data[format!("can_{action}")] == true {
                    controls.push(action.into());
                }
            }
            if volume.is_some() {
                controls.push("volume".into());
            }
            self.current = track.track_id.clone();
            let queue = MusicQueue {
                items: vec![track.item()],
                current_index: 0,
            };
            self.revision = Some(player.start(
                Playback {
                    track,
                    controls,
                    volume_percent: volume.unwrap_or(-1),
                    liked: false,
                    shuffle: false,
                    repeat: "off".into(),
                },
                Some(queue),
            ));
        } else {
            player.report_with_details(
                self.revision.unwrap(),
                status,
                pos,
                volume,
                Some(track.item()),
            );
            return Ok(());
        }
        player.report_media(self.revision.unwrap(), status, pos, volume);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use astra_plugin_sdk::testing::Harness;

    #[test]
    fn open_spotify_accepts_only_public_spotify_routes() {
        let target = |url: &str| {
            open_target(&OpenSpotify {
                url: url.into(),
                query: String::new(),
            })
        };
        for path in [
            "track/X",
            "artist/Abc",
            "album/42",
            "playlist/1",
            "collection/tracks",
            "search/music/tracks",
        ] {
            assert_eq!(
                target(&format!("{HOME}{path}?si=tracking#fragment")).unwrap(),
                format!("{HOME}{path}")
            );
        }
        assert_eq!(target(HOME).unwrap(), HOME);
        for invalid in [
            "http://open.spotify.com/track/id",
            "https://open.spotify.com.example.org/track/Song",
            "https://login@open.spotify.com/track/Song",
            "https://open.spotify.com:8888/track/Song",
            "https://open.spotify.com/track/1/other",
            "https://open.spotify.com/settings",
        ] {
            assert!(target(invalid).is_err());
        }
        assert_eq!(
            open_target(&OpenSpotify {
                url: String::new(),
                query: "A/B & C".into()
            })
            .unwrap(),
            "https://open.spotify.com/search/A%2FB+%26+C"
        );
    }

    #[test]
    fn forget_only_removes_the_dedicated_spotify_profile() {
        let root = std::env::temp_dir().join(format!("music-spotify-check-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let spotify = root.join("spotify-browser-profile");
        let vk = root.join("vk-browser-profile");
        std::fs::create_dir(&vk).unwrap();
        std::fs::create_dir(&spotify).unwrap();
        std::fs::write(spotify.join("test"), b"fixture").unwrap();
        let lock = crate::spotify_edge::lock_profile(&root).unwrap();
        assert!(forget_profile(&root).is_err());
        drop(lock);
        forget_profile(&root).unwrap();
        assert!(!spotify.exists());
        assert!(vk.is_dir());
        forget_profile(&root).unwrap();
        std::fs::remove_dir(&vk).unwrap();
        std::fs::remove_file(root.join("spotify-profile.lock")).unwrap();
        std::fs::remove_dir(&root).unwrap();
    }

    #[tokio::test]
    async fn manual_activation_requires_a_signed_in_player_and_measured_progress() {
        let (player, _) = Player::new();
        let host = Harness::new(player.clone()).start().await.unwrap();
        let (tx, _rx) = mpsc::channel();
        player.remote.lock().unwrap().spotify = Some(tx);
        let start = Instant::now();
        let mut playing = Playing {
            id: String::new(),
            title: String::new(),
            tracker: Default::default(),
            revision: None,
            current: String::new(),
            since: start,
            ticket: 0,
            attach: true,
            pending_volume: None,
        };
        let mut row = json!({"track_id":"Song1","artist":"Artist","title":"First",
            "status":"attempting","position_seconds":0.0,"duration_seconds":180.0});
        playing.update(&player, &row, start).unwrap();
        row["logged_in"] = json!(true);
        row["position_seconds"] = json!(0.5);
        playing
            .update(&player, &row, start + Duration::from_millis(500))
            .unwrap();
        assert!(host.music_snapshot().unwrap().sessions.is_empty());
        row["position_seconds"] = json!(1.0);
        playing
            .update(&player, &row, start + Duration::from_secs(1))
            .unwrap();
        assert_eq!(host.music_snapshot().unwrap().sessions[0].status, "playing");
        host.shutdown().await;
    }

    #[tokio::test]
    async fn spotify_switch_and_late_artwork_update_the_same_session_as_the_queue() {
        let (player, _) = Player::new();
        let host = Harness::new(player.clone()).start().await.unwrap();
        let (tx, _rx) = mpsc::channel();
        {
            let mut remote = player.remote.lock().unwrap();
            remote.spotify = Some(tx);
            remote
                .connections
                .spotify_lost("Не удалось подтвердить воспроизведение Spotify".into());
            remote.error = Some("Таймаут".into());
        }
        let start = Instant::now();
        let mut playing = Playing {
            id: String::new(),
            title: String::new(),
            tracker: Default::default(),
            revision: None,
            current: String::new(),
            since: start,
            ticket: 0,
            attach: false,
            pending_volume: None,
        };
        let mut row = json!({"track_id":"spotify-web","artist":"Artist","title":"First",
            "status":"attempting","position_seconds":0.0,"duration_seconds":180.0,
            "cover_url":"https://i.scdn.co/image/first"});
        playing.update(&player, &row, start).unwrap();
        row["position_seconds"] = json!(0.5);
        playing
            .update(&player, &row, start + Duration::from_millis(500))
            .unwrap();
        let first = host.music_snapshot().unwrap().sessions.remove(0);
        assert_eq!(
            player.remote.lock().unwrap().connections.snapshot()["spotify"]["ready"],
            true
        );
        assert!(player.remote.lock().unwrap().error.is_none());
        row["title"] = json!("Second");
        row["position_seconds"] = json!(0.0);
        row["cover_url"] = json!("");
        row["duration_seconds"] = json!(200.0);
        playing
            .update(&player, &row, start + Duration::from_secs(1))
            .unwrap();
        let second = host.music_snapshot().unwrap().sessions.remove(0);
        assert_ne!(first.session_key, second.session_key);
        assert_eq!(second.title, "Second");
        assert!(second.artwork_url.is_empty());
        row["cover_url"] = json!("https://i.scdn.co/image/second");
        row["position_seconds"] = json!(0.5);
        playing
            .update(&player, &row, start + Duration::from_millis(1500))
            .unwrap();
        let updated = host.music_snapshot().unwrap().sessions.remove(0);
        assert_eq!(updated.session_key, second.session_key);
        assert_eq!(updated.artwork_url, "https://i.scdn.co/image/second");
        let queue = host
            .music_get_queue(MusicQueueRequest {
                session_key: updated.session_key,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(queue.items[0].artwork_url, updated.artwork_url);
        assert_eq!(queue.items[0].title, "Second");
    }
}

fn play(edge: &mut Edge, kind: &str, id: &str, ticket: u64) -> anyhow::Result<Playing> {
    let id = if kind == "mix" {
        let data = browse(edge, "mixes", "")?;
        data["playlists"][0]["id"]
            .as_str()
            .context("Spotify пока не предложил персональный микс")?
            .to_owned()
    } else {
        id.into()
    };
    let tab = edge.page.clone();
    let is_track = kind == "track";
    edge.navigate(
        &tab,
        &target(if is_track { "track" } else { "playlist" }, &id)?,
    )?;
    for _ in 0..48 {
        std::thread::sleep(Duration::from_millis(250));
        let button = edge.read(&tab, CATALOG, json!({"action":"start"}))?;
        if button["x"].is_number() {
            if button["done"] != true {
                edge.click(&tab, &button)?;
            }
            return Ok(Playing {
                id: if is_track { id } else { String::new() },
                title: button["expected_title"].as_str().unwrap_or_default().into(),
                tracker: Default::default(),
                revision: None,
                current: String::new(),
                since: Instant::now(),
                ticket,
                attach: false,
                pending_volume: None,
            });
        }
    }
    bail!("Spotify не показал кнопку воспроизведения. Проверьте вход.")
}

impl Player {
    pub(crate) async fn spotify_open(&self, args: OpenSpotify) -> Result<String, ToolError> {
        let target = open_target(&args)?;
        {
            let state = self.remote.lock().unwrap();
            if state.spotify_closing || state.spotify_login || state.closed {
                return Err(ToolError::Unavailable(
                    "Завершите вход или закрытие Spotify".into(),
                ));
            }
        }
        self.spotify_send(Action::Open(target.clone()));
        Ok(
            json!({"success":true,"playing":false,"url":target,"hidden":hidden(),
            "message":"Открываю Spotify"})
            .to_string(),
        )
    }

    pub(crate) async fn spotify_activate(&self) -> Result<String, ToolError> {
        let ticket = {
            let mut state = self.remote.lock().unwrap();
            if state.spotify_closing || state.spotify_login || state.closed {
                return Err(ToolError::Unavailable(
                    "Завершите вход или закрытие Spotify".into(),
                ));
            }
            crate::settings::put("spotify_auto_connect", json!(true))
                .map_err(ToolError::Unavailable)?;
            if state.spotify_playing && state.spotify.is_some() {
                return Ok(json!({"success":true,"playing":self.spotify_current().is_some_and(|s| s.status == "playing"),
                    "message":"Управление Spotify подключено"}).to_string());
            }
            state.ticket += 1;
            state.spotify_status = "Подключаю управление Spotify…".into();
            state.error = None;
            state.loading = false;
            state.ticket
        };
        self.spotify_send(Action::Activate(ticket));
        Ok(
            json!({"success":true,"playing":false,"message":"Подключаю управление Spotify…"})
                .to_string(),
        )
    }

    pub(crate) async fn spotify_close(&self, forget: bool) -> Result<String, ToolError> {
        let worker = {
            let mut state = self.remote.lock().unwrap();
            if state.spotify_login || state.spotify_closing {
                return Err(ToolError::Unavailable(
                    "Сначала закройте окно входа Spotify".into(),
                ));
            }
            state.spotify_closing = true;
            if state.spotify_playing {
                state.ticket += 1;
                state.loading = false;
                state.error = None;
            }
            state.spotify_id += 1;
            state.spotify = None;
            state.spotify_playing = false;
            state.spotify_status.clear();
            if state.spotify_browse_id.take() == Some(state.browse_id) {
                state.browsing = false;
                state.browse_error = Some("Поиск Spotify прерван".into());
                state.results = Value::Null;
            } else if forget
                && state.results["tracks"]
                    .as_array()
                    .is_some_and(|items| items.iter().any(|item| item["service"] == "spotify"))
            {
                state.results = Value::Null;
            }
            state.spotify_worker.take()
        };
        let player = self.clone();
        tokio::task::spawn_blocking(move || {
            let result = (|| -> Result<(), String> {
                if let Some(worker) = worker {
                    worker
                        .join()
                        .map_err(|_| "Ошибка закрытия Spotify".to_string())?;
                }
                crate::settings::put("spotify_auto_connect", json!(false))?;
                if forget {
                    forget_profile(&crate::yandex::data_dir()?)?;
                }
                Ok(())
            })();
            let mut state = player.remote.lock().unwrap();
            state.spotify_closing = false;
            if forget && result.is_ok() {
                state.connections.disconnect_spotify();
            } else {
                state.connections.close_spotify();
            }
            result.map_err(ToolError::Unavailable)?;
            Ok(json!({"success":true,"playing":false,"message":if forget {
                "Сохранённый вход Spotify удалён"
            } else {"Spotify закрыт"}})
            .to_string())
        })
        .await
        .map_err(|e| ToolError::Internal(e.to_string()))?
    }

    pub(crate) async fn spotify_presentation(&self, hidden: bool) -> Result<String, ToolError> {
        let (running, active) = {
            let state = self.remote.lock().unwrap();
            (state.spotify.is_some(), state.spotify_playing)
        };
        if hidden != self::hidden() {
            let session = self.spotify_current();
            if running {
                self.spotify_close(false).await?;
            }
            crate::settings::put("spotify_hidden", json!(hidden))
                .map_err(ToolError::Unavailable)?;
            if let Some(track) = session
                .filter(|s| s.status == "playing" && !s.track_ref.starts_with("spotify-web-"))
            {
                let position = track
                    .controls
                    .iter()
                    .any(|a| a == "seek")
                    .then_some(track.position_seconds);
                self.spotify_start("track", &track.track_ref, position);
            } else if active {
                self.spotify_activate().await?;
            } else if running {
                crate::settings::put("spotify_auto_connect", json!(true))
                    .map_err(ToolError::Unavailable)?;
                self.spotify_send(Action::Open(HOME.to_owned()));
            }
        }
        Ok(json!({"success":true,"hidden":hidden}).to_string())
    }

    pub(crate) fn spotify_send(&self, action: Action) {
        let mut remote = self.remote.lock().unwrap();
        if remote.closed || remote.spotify_login || remote.spotify_closing {
            if matches!(action, Action::Browse(..)) {
                remote.browsing = false;
                remote.browse_error = Some("Завершите вход или закрытие Spotify".into());
            } else if matches!(action, Action::Play(..)) {
                remote.loading = false;
                remote.spotify_playing = false;
                remote.error = Some("Завершите вход или закрытие Spotify".into());
            }
            return;
        }
        let action = if let Some(tx) = &remote.spotify {
            match tx.send(action) {
                Ok(()) => return,
                Err(error) => error.0,
            }
        } else {
            action
        };
        let (tx, rx) = mpsc::channel();
        let _ = tx.send(action);
        remote.spotify = Some(tx);
        remote.spotify_id += 1;
        let id = remote.spotify_id;
        let player = self.clone();
        let prior = remote.spotify_worker.take();
        remote.spotify_visible = !hidden();
        let hidden = !remote.spotify_visible;
        remote.spotify_worker = Some(std::thread::spawn(move || {
            if let Some(worker) = prior {
                let _ = worker.join();
            }
            if player.remote.lock().unwrap().spotify_id != id {
                return;
            }
            let result = player.spotify_loop(rx, id, hidden);
            let mut state = player.remote.lock().unwrap();
            if state.spotify_id != id {
                return;
            }
            state.spotify = None;
            let browsing = state.spotify_browse_id.take() == Some(state.browse_id);
            if let Err(e) = result {
                let error = e.to_string();
                if browsing && state.browsing {
                    state.browse_error = Some(error.clone());
                    state.browsing = false;
                }
                if state.spotify_playing && state.loading {
                    state.error = Some(error.clone());
                    state.loading = false;
                }
                state.connections.spotify_lost(error.clone());
                state.spotify_status = error;
            }
            state.spotify_playing = false;
        }));
    }

    fn spotify_loop(
        &self,
        rx: mpsc::Receiver<Action>,
        process: u64,
        hidden: bool,
    ) -> anyhow::Result<()> {
        let mut edge = Edge::open(hidden)?;
        let mut playing: Option<Playing> = None;
        let mut resume = None;
        let mut warm: Option<(u64, Instant)> = None;
        loop {
            if self.remote.lock().unwrap().spotify_id != process {
                break;
            }
            let action = rx.recv_timeout(Duration::from_millis(400));
            if let Ok(action) = action {
                match action {
                    Action::Capture(voice, reply) => {
                        let result =
                            if hidden && playing.as_ref().is_some_and(|p| p.revision.is_some()) {
                                edge.set_voice(Some(voice)).map_err(|e| e.to_string())
                            } else {
                                Err("Для трансляции запустите Spotify в фоновом режиме".into())
                            };
                        let _ = reply.send(result);
                    }
                    Action::Peek(reply) => {
                        let tab = edge.page.clone();
                        let result = (|| -> anyhow::Result<Value> {
                            let point = edge.read(&tab, PAGE, json!({"action":"queue-open"}))?;
                            if point["done"] != true {
                                edge.click(&tab, &point)?;
                                std::thread::sleep(Duration::from_millis(250));
                            }
                            Ok(edge.read(&tab, PAGE, json!({"action":"queue-read"}))?["next_track"].clone())
                        })();
                        let _ = reply.send(result.unwrap_or_default());
                    }
                    Action::Open(target) => {
                        if target != HOME || playing.is_none() {
                            edge.navigate(&edge.page.clone(), &target)?;
                        }
                    }
                    Action::Activate(ticket) => {
                        playing = Some(Playing {
                            id: String::new(),
                            title: String::new(),
                            tracker: Default::default(),
                            revision: None,
                            current: String::new(),
                            since: Instant::now(),
                            ticket,
                            attach: true,
                            pending_volume: None,
                        });
                    }
                    Action::Warm(id) => {
                        if playing.is_none() {
                            edge.navigate(&edge.page.clone(), HOME)?;
                        }
                        warm = Some((id, Instant::now()));
                    }
                    Action::Browse(id, kind, query) => {
                        let result = browse(&mut edge, &kind, &query);
                        let mut state = self.remote.lock().unwrap();
                        if process != state.spotify_id {
                            break;
                        }
                        if state.spotify_browse_id == Some(id) {
                            state.spotify_browse_id = None;
                        }
                        if state.browse_id == id {
                            state.browsing = false;
                            match result {
                                Ok(rows) => {
                                    state.results = rows;
                                    state.connections.spotify_confirmed();
                                    state.spotify_status = "Spotify подключён".into();
                                }
                                Err(error) => {
                                    state.browse_error = Some(error.to_string());
                                    state.spotify_status.clear();
                                }
                            }
                        }
                    }
                    Action::Play(ticket, kind, id, position) => {
                        if self.remote.lock().unwrap().ticket != ticket {
                            continue;
                        }
                        if let Some(old) = playing.take().and_then(|p| p.revision) {
                            self.stop(old);
                        }
                        resume = position;
                        match play(&mut edge, &kind, &id, ticket) {
                            Ok(active) => playing = Some(active),
                            Err(error) => {
                                let mut state = self.remote.lock().unwrap();
                                if state.spotify_id == process && state.ticket == ticket {
                                    state.loading = false;
                                    state.spotify_playing = false;
                                    state.error = Some(error.to_string());
                                }
                            }
                        }
                    }
                    Action::Control(revision, action, value) => {
                        if let Some(active) = playing.as_mut().filter(|p| p.revision == Some(revision)) {
                            if action == "volume" {
                                active.pending_volume = Some(((value * 100.0).round() as i32, Instant::now(), false));
                            }
                            let tab = edge.page.clone();
                            let point =
                                edge.read(&tab, PAGE, json!({"action":action,"value":value}))?;
                            if point["done"] != true {
                                if let Err(error) = edge.click(&tab, &point) {
                                    self.remote.lock().unwrap().spotify_status = error.to_string();
                                }
                            }
                        }
                    }
                }
            } else if matches!(action, Err(mpsc::RecvTimeoutError::Disconnected)) {
                break;
            }
            if edge.voice.as_ref().is_some_and(|w| w.upgrade().is_none()) {
                edge.set_voice(None)?;
            }
            if let Some((generation, since)) = warm {
                let page = edge.read(&edge.page.clone(), PAGE, json!({}))?;
                let signed = page["logged_in"] == true;
                if signed || since.elapsed() > Duration::from_secs(12) {
                    let mut state = self.remote.lock().unwrap();
                    if process != state.spotify_id {
                        break;
                    }
                    let result = if signed {
                        Ok(())
                    } else {
                        Err("Войдите в Spotify".to_string())
                    };
                    state.connections.spotify_result(generation, result);
                    state.spotify_status = if signed {
                        "Spotify подключён".into()
                    } else {
                        "Войдите в Spotify".into()
                    };
                    warm = None;
                }
            }
            if let Some(active) = playing.as_mut() {
                if let Err(error) = active.sample(self, &mut edge) {
                    if let Some(revision) = active.revision {
                        self.stop(revision);
                    }
                    return Err(error);
                }
                if active.revision.is_some()
                    && let Some(value) = resume.take()
                {
                    let tab = edge.page.clone();
                    let point = edge.read(&tab, PAGE, json!({"action":"seek","value":value}))?;
                    if let Err(error) = edge.click(&tab, &point) {
                        self.remote.lock().unwrap().spotify_status = error.to_string();
                    }
                }
                if active.attach && active.revision.is_none() {
                    let mut state = self.remote.lock().unwrap();
                    if state.ticket == active.ticket && state.spotify_id == process {
                        state.spotify_status =
                            if active.since.elapsed() > Duration::from_secs(15) {
                                "Выберите трек в Spotify или запустите его из Astra"
                            } else {
                                "Подключаю управление Spotify…"
                            }
                            .into();
                    }
                } else if active.revision.is_none()
                    && active.since.elapsed() > Duration::from_secs(15)
                {
                    // A slow player can still start. Keep listening for the first
                    // confirmed sample and don't classify this as a login failure.
                    let mut state = self.remote.lock().unwrap();
                    if state.ticket == active.ticket && state.loading {
                        state.loading = false;
                        state.error = Some("Spotify пока не подтвердил запуск трека".into());
                    }
                }
            }
        }
        if let Some(revision) = playing.and_then(|p| p.revision) {
            self.stop(revision);
        }
        Ok(())
    }

    pub(crate) fn spotify_browse(&self, method: &str, query: String) -> u64 {
        let mut state = self.remote.lock().unwrap();
        state.browse_id += 1;
        let id = state.browse_id;
        state.spotify_browse_id = Some(id);
        state.browsing = true;
        state.results = Value::Null;
        state.browse_error = None;
        drop(state);
        let kind = match method {
            "music_playlists" => "playlists",
            "music_playlist" => "playlist",
            _ => "search",
        };
        self.spotify_send(Action::Browse(id, kind.into(), query));
        id
    }

    pub(crate) fn spotify_play(&self, kind: &str, id: &str) -> u64 {
        self.spotify_start(kind, id, None)
    }

    fn spotify_start(&self, kind: &str, id: &str, position: Option<f64>) -> u64 {
        let mut state = self.remote.lock().unwrap();
        state.spotify_playing = true;
        if state.vk_active() {
            state.close_vk();
        }
        state.ticket += 1;
        let ticket = state.ticket;
        state.loading = true;
        state.error = None;
        drop(state);
        self.spotify_send(Action::Play(ticket, kind.into(), id.into(), position));
        ticket
    }

    pub(crate) fn spotify_login(&self) {
        let mut state = self.remote.lock().unwrap();
        if state.spotify_login || state.spotify_closing || state.closed {
            return;
        }
        let prior = state.spotify_worker.take();
        if state.spotify_browse_id.take() == Some(state.browse_id) {
            state.browsing = false;
            state.browse_error = Some("Поиск Spotify прерван".into());
        }
        if state.spotify_playing {
            state.ticket += 1;
            state.loading = false;
        }
        state.spotify = None;
        state.spotify_id += 1;
        state.spotify_playing = false;
        state.connections.login("spotify");
        state.spotify_login = true;
        state.spotify_status = "Войдите в Spotify и закройте окно".into();
        drop(state);
        let player = self.clone();
        std::thread::spawn(move || {
            if let Some(worker) = prior {
                let _ = worker.join();
            }
            let result = crate::spotify_edge::login();
            let mut state = player.remote.lock().unwrap();
            state.spotify_login = false;
            if let Err(error) = result {
                state.connections.spotify_lost(error.to_string());
                state.spotify_status.clear();
                return;
            }
            drop(state);
            let _ = crate::settings::put("spotify_auto_connect", json!(true));
            player.refresh_connection("spotify");
        });
    }
}
