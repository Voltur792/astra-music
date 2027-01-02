use crate::{Player, Track, yandex::Yandex};
use astra_plugin_sdk::prelude::*;
use serde_json::Value;
use std::sync::{Arc, Mutex};

pub(crate) struct Prepared {
    pub tracks: Vec<Track>,
    pub index: usize,
    pub wave: bool,
    pub audio: Audio,
    pub ticket: u64,
}

pub(crate) enum Audio {
    File(Vec<u8>),
    Radio(Box<rodio::Decoder<crate::radio::Stream>>),
}

pub(crate) enum Selection {
    Radio(Track),
    Track(String),
    Playlist(String),
    Wave,
    Queue {
        tracks: Vec<Track>,
        index: usize,
        wave: bool,
    },
}

impl Selection {
    fn prepare(self, ticket: u64, pending: Option<Prefetch>) -> Result<Prepared, String> {
        if let Self::Radio(track) = self {
            let audio = Audio::Radio(Box::new(crate::radio::stream(&track)?));
            return Ok(Prepared {
                tracks: vec![track],
                index: 0,
                wave: false,
                audio,
                ticket,
            });
        }
        let client = Yandex::connect()?;
        let (mut tracks, index, wave) = match self {
            Self::Radio(_) => unreachable!(),
            Self::Track(id) => (vec![client.single(&id)?], 0, false),
            Self::Playlist(id) => (client.playlist(&id)?, 0, false),
            Self::Wave => (client.wave("")?, 0, true),
            Self::Queue {
                tracks,
                index,
                wave,
            } => (tracks, index, wave),
        };
        if wave
            && index == tracks.len()
            && let Some(previous) = tracks.last()
        {
            let batch = client.wave(&previous.track_id)?;
            tracks.extend(batch);
        }
        let track = tracks.get(index).ok_or("В очереди нет доступных треков")?;
        let bytes = if let Some(prefetch) = pending.filter(|p| {
            p.id == track.track_id && p.time.elapsed() < std::time::Duration::from_secs(120)
        }) {
            match prefetch
                .data
                .recv_timeout(std::time::Duration::from_secs(8))
            {
                Ok(bytes) => bytes,
                Err(_) => client.audio(&track.track_id)?,
            }
        } else {
            client.audio(&track.track_id)?
        };
        Ok(Prepared {
            tracks,
            index,
            wave,
            audio: Audio::File(bytes),
            ticket,
        })
    }
}

struct Prefetch {
    id: String,
    time: std::time::Instant,
    data: std::sync::mpsc::Receiver<Vec<u8>>,
}

#[derive(Default)]
pub(crate) struct RemoteState {
    pub closed: bool,
    pub connections: crate::connections::Connections,
    pub spotify_playing: bool,
    pub spotify_worker: Option<std::thread::JoinHandle<()>>,
    pub spotify_visible: bool,
    pub spotify_closing: bool,
    pub vk_forgetting: bool,
    pub vk_voice: Option<std::sync::Weak<crate::voice_audio::Live>>,
    pending: Option<Prefetch>,
    pub spotify: Option<std::sync::mpsc::Sender<crate::spotify_player::Action>>,
    pub spotify_id: u64,
    pub spotify_browse_id: Option<u64>,
    pub spotify_login: bool,
    pub spotify_status: String,
    vk_window: Option<Box<dyn std::io::Write + Send>>,
    vk_process: u64,
    vk_playback: Option<VkPlayback>,
    vk_generation: u64,
    vk_switch_from: Option<u64>,
    pub vk_catalog: Vec<Track>,
    pub vk_preview: Vec<Track>,
    pub vk_login: bool,
    pub vk_status: String,
    pub ticket: u64,
    pub loading: bool,
    pub error: Option<String>,
    pub browse_id: u64,
    pub results: Value,
    pub browsing: bool,
    pub browse_error: Option<String>,
}

struct VkPlayback {
    tracks: Vec<Track>,
    index: usize,
    // A selection in Astra's queue fixes the order even when VK has its own mix.
    ordered: bool,
    revision: Option<u64>,
    last_position: Option<f64>,
    playing: bool,
    volume: Option<i32>,
    last_update: std::time::Instant,
    pending_seek: Option<std::time::Instant>,
    pending_volume: Option<std::time::Instant>,
}

impl VkPlayback {
    // Returns true when the site started a different song and Astra must
    // select the next queued item explicitly.
    fn follow_site(&mut self, value: &Value) -> bool {
        let Some(title) = value["title"].as_str().filter(|s| !s.trim().is_empty()) else {
            return false;
        };
        let artist = value["artist"].as_str().unwrap_or_default();
        let normalize = |s: &str| {
            s.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase()
        };
        let title_key = normalize(title);
        let artist_key = normalize(artist);
        let matches = |track: &Track| {
            normalize(&track.title) == title_key
                && (artist_key.is_empty() || normalize(&track.artist) == artist_key)
        };
        if matches(&self.tracks[self.index]) {
            return false;
        }
        if self.ordered && !self.tracks.get(self.index + 1).is_some_and(matches) {
            return true;
        }
        let index = (self.index + 1..self.tracks.len())
            .chain(0..self.index)
            .find(|&index| matches(&self.tracks[index]));
        self.index = if let Some(index) = index {
            index
        } else {
            let index = self.index + 1;
            self.tracks.insert(
                index,
                Track {
                    service: crate::Service::Vk,
                    track_id: format!("vk-web-{}", index),
                    title: title.into(),
                    artist: artist.into(),
                    album: String::new(),
                    url: String::new(),
                    context_id: String::new(),
                    extra: Value::Null,
                    cover_url: value["art"].as_str().unwrap_or_default().into(),
                    duration_seconds: value["duration"].as_f64().unwrap_or_default(),
                },
            );
            index
        };
        self.revision = None;
        self.pending_seek = None;
        self.pending_volume = None;
        self.last_position = None;
        self.last_update = std::time::Instant::now();
        false
    }

    // The WebView reports on a separate timer. A sample already in flight
    // must not roll a slider back after the user has moved it. Reconcile
    // each control independently, including while the track is paused.
    fn reconcile(&mut self, mut position: f64, mut volume: Option<i32>) -> (f64, Option<i32>) {
        const ACK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
        if let Some(sent) = self.pending_seek {
            let target = self.last_position.unwrap_or(position);
            let advance = if self.playing {
                sent.elapsed().as_secs_f64()
            } else {
                0.0
            };
            if sent.elapsed() < ACK_TIMEOUT
                && (position < target - 0.5 || position > target + advance + 0.5)
            {
                position = target;
            } else {
                self.pending_seek = None;
            }
        }
        if let Some(sent) = self.pending_volume {
            if sent.elapsed() < ACK_TIMEOUT && volume != self.volume {
                volume = self.volume;
            } else {
                self.pending_volume = None;
            }
        }
        (position, volume)
    }

    fn control_sent(&mut self, player: &Player, revision: u64, action: &str, value: &Value) {
        match action {
            "seek" => {
                self.last_position = value.as_f64();
                self.pending_seek = Some(std::time::Instant::now());
            }
            "volume" => {
                self.volume = value.as_i64().map(|n| n as i32);
                self.pending_volume = Some(std::time::Instant::now());
            }
            _ => return,
        }
        let status = if self.playing {
            crate::State::Playing
        } else {
            crate::State::Paused
        };
        player.report_media(
            revision,
            status,
            self.last_position.unwrap_or_default(),
            self.volume,
        );
    }
}

impl RemoteState {
    pub(crate) fn invalidate_catalog(&mut self) {
        self.browse_id += 1;
        self.browsing = false;
        self.browse_error = None;
        self.results = Value::Null;
        self.pending = None;
    }

    pub(crate) fn stop_spotify_playback(&mut self) {
        if self.spotify_playing {
            if self.browsing && self.spotify_browse_id == Some(self.browse_id) {
                self.browsing = false;
                self.browse_error = Some("Поиск Spotify прерван".into());
            }
            self.spotify_browse_id = None;
            self.spotify = None;
            self.spotify_id += 1;
            self.spotify_playing = false;
        }
    }
    pub(crate) fn vk_active(&self) -> bool {
        self.vk_playback.is_some()
    }

    pub(crate) fn close_vk(&mut self) {
        self.vk_switch_from = None;
        self.vk_window = None;
        self.vk_playback = None;
        self.vk_process += 1;
        self.vk_status = "VK подключён".into();
    }
}

impl Player {
    pub(crate) async fn play_remote(&self, selection: Selection) -> anyhow::Result<MusicPlayed> {
        let ticket = self.load_remote(selection);
        self.wait_remote(ticket).await
    }

    pub(crate) async fn wait_remote(&self, ticket: u64) -> anyhow::Result<MusicPlayed> {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(25);
        loop {
            let ready = {
                let state = self.remote.lock().unwrap();
                if ticket != state.ticket {
                    return Err(
                        MusicRefusal::new(MusicErrorCode::Unavailable, "Запуск отменён").into(),
                    );
                }
                if let Some(error) = &state.error {
                    return Err(
                        MusicRefusal::new(MusicErrorCode::Unavailable, error.clone()).into(),
                    );
                }
                !state.loading
            };
            if ready && let Some(played) = self.confirmed_remote() {
                return Ok(played);
            }
            if tokio::time::Instant::now() >= deadline {
                self.cancel_remote();
                return Err(MusicRefusal::new(
                    MusicErrorCode::Unavailable,
                    "Не удалось подтвердить воспроизведение",
                )
                .into());
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }

    pub(crate) fn cancel_remote(&self) {
        let mut state = self.remote.lock().unwrap();
        state.ticket += 1;
        state.pending = None;
        state.loading = false;
        state.error = None;
    }

    pub(crate) fn prepare_next(&self, track: &Track) {
        let id = track.track_id.clone();
        let (sender, data) = std::sync::mpsc::channel();
        self.remote.lock().unwrap().pending = Some(Prefetch {
            id: id.clone(),
            time: std::time::Instant::now(),
            data,
        });
        std::thread::spawn(move || {
            if let Ok(bytes) = Yandex::connect().and_then(|client| client.audio(&id)) {
                let _ = sender.send(bytes);
            }
        });
    }

    pub(crate) fn load_remote(&self, selection: Selection) -> u64 {
        let (ticket, pending) = {
            let mut state = self.remote.lock().unwrap();
            state.stop_spotify_playback();
            state.ticket += 1;
            state.error = None;
            state.loading = true;
            (state.ticket, state.pending.take())
        };
        let player = self.clone();
        std::thread::spawn(move || {
            let result = selection.prepare(ticket, pending).and_then(|prepared| {
                if player.remote.lock().unwrap().ticket != ticket {
                    return Ok(());
                }
                let (reply, result) = tokio::sync::oneshot::channel();
                player
                    .commands
                    .try_send(crate::Command {
                        files: None,
                        remote: Some(prepared),
                        revision: 0,
                        request: Default::default(),
                        reply,
                    })
                    .map_err(|_| "Плеер занят".to_owned())?;
                result
                    .blocking_recv()
                    .map_err(|_| "Плеер остановлен".to_owned())?
                    .map_err(|e| e.message)
            });
            let mut state = player.remote.lock().unwrap();
            if state.ticket == ticket {
                state.error = result.err();
                state.loading = false;
            }
        });
        ticket
    }

    pub(crate) fn open_vk(&self, kind: &str, id: &str) -> Result<u64, String> {
        let mut state = self.remote.lock().unwrap();
        if state.vk_login {
            return Err("Завершите вход в VK".into());
        }
        let tracks = state.vk_catalog.clone();
        let index = if kind == "track" {
            tracks
                .iter()
                .position(|t| t.item().item_ref == id)
                .ok_or("Обновите список треков VK")?
        } else {
            0
        };
        self.start_vk(&mut state, tracks, index, kind, id)
    }

    pub(crate) fn start_vk(
        &self,
        state: &mut RemoteState,
        tracks: Vec<Track>,
        index: usize,
        kind: &str,
        id: &str,
    ) -> Result<u64, String> {
        let url = crate::vk::site_url(kind, id, &tracks)?;
        self.launch_vk(state, tracks, index, url, false)
    }

    fn play_vk_item(
        &self,
        state: &mut RemoteState,
        index: usize,
        ordered: bool,
    ) -> Result<u64, String> {
        let tracks = state
            .vk_playback
            .as_ref()
            .ok_or("Сеанс VK завершён")?
            .tracks
            .clone();
        let id = tracks.get(index).ok_or("Трек не найден")?.item().item_ref;
        let url = crate::vk::site_url("track", &id, &tracks)?;
        self.launch_vk(state, tracks, index, url, ordered)
    }

    fn launch_vk(
        &self,
        state: &mut RemoteState,
        tracks: Vec<Track>,
        index: usize,
        url: String,
        ordered: bool,
    ) -> Result<u64, String> {
        let track = tracks.get(index).ok_or("Нет треков VK")?;
        let search = crate::vk::search_url(track);
        let mut fallback = Vec::new();
        if search != url {
            fallback.push(search);
        }
        if track.url == format!("https://vk.com/audio{}", track.item().item_ref) {
            fallback.push(track.url.clone());
        }
        let generation = state.vk_generation + 1;
        let volume = state.vk_playback.as_ref().and_then(|p| p.volume);
        let direction = state.vk_playback.as_ref().and_then(|p| {
            if ordered
                || p.revision.is_none()
                || p.tracks.get(index)?.item().item_ref != track.item().item_ref
            {
                return None;
            }
            match index.cmp(&p.index) {
                std::cmp::Ordering::Greater if index == p.index + 1 => Some("nexttrack"),
                std::cmp::Ordering::Less if index + 1 == p.index => Some("previoustrack"),
                _ => None,
            }
        });
        let request = json!({
            "url":url, "fallback":fallback, "direction":direction, "track":track.item().item_ref, "title":track.title, "artist":track.artist,
            "generation":generation, "volume":volume, "duration":track.duration_seconds, "ordered":ordered,
            "voice":state.vk_voice.as_ref().and_then(|weak| weak.upgrade()).map(|lease|lease.id.clone())
        });
        self.send_vk(state, &request)?;
        state.stop_spotify_playback();
        if let Some(revision) = state.vk_playback.as_ref().and_then(|p| p.revision) {
            state.vk_switch_from = Some(revision);
        }
        state.ticket += 1;
        state.loading = true;
        state.error = None;
        state.vk_generation = generation;
        state.vk_status = "Запускаю VK Музыку…".into();
        state.vk_playback = Some(VkPlayback {
            tracks,
            index,
            ordered,
            revision: None,
            last_position: None,
            playing: false,
            volume: None,
            last_update: std::time::Instant::now(),
            pending_seek: None,
            pending_volume: None,
        });
        Ok(generation)
    }

    pub(crate) fn warm_vk_window(&self, state: &mut RemoteState) -> Result<(), String> {
        if state.vk_window.is_none() && !state.vk_login {
            self.send_vk(state, &json!({"url":"https://vk.com/music","warm":true}))?;
        }
        Ok(())
    }

    fn send_vk(&self, state: &mut RemoteState, request: &Value) -> Result<(), String> {
        if state.vk_forgetting {
            return Err("Удаляется сохранённый вход VK".into());
        }
        use std::io::Write;
        if !state
            .vk_window
            .as_mut()
            .is_some_and(|input| writeln!(input, "{request}").is_ok())
        {
            let mut child =
                std::process::Command::new(std::env::current_exe().map_err(|_| "Не найден плеер")?)
                    .arg("--vk-site")
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .map_err(|_| "Не удалось запустить VK Музыку")?;
            let mut input = child.stdin.take().ok_or("Не удалось запустить VK Музыку")?;
            writeln!(input, "{request}").map_err(|_| "Не удалось запустить VK Музыку")?;
            state.vk_window = Some(Box::new(input));
            state.vk_process += 1;
            let process = state.vk_process;
            let player = self.clone();
            std::thread::spawn(move || {
                use std::io::BufRead;
                let output = child.stdout.take().unwrap();
                for line in std::io::BufReader::new(output)
                    .lines()
                    .map_while(Result::ok)
                {
                    if let Ok(value) = serde_json::from_str::<Value>(&line) {
                        if value.get("pcm").is_some() {
                            let state = player.remote.lock().unwrap();
                            if state.vk_process == process
                                && let Some(voice) =
                                    state.vk_voice.as_ref().and_then(|w| w.upgrade())
                            {
                                voice.feed(&value);
                            }
                            continue;
                        }
                        player.vk_update(process, &value);
                    }
                }
                let _ = child.wait();
                let mut state = player.remote.lock().unwrap();
                if state.vk_process == process && state.vk_active() {
                    player.end_vk(&mut state, "Плеер VK завершил работу");
                } else if state.vk_process == process {
                    state.vk_window = None;
                }
            });
        }
        Ok(())
    }

    pub(crate) fn end_vk(&self, state: &mut RemoteState, status: &str) {
        if state.vk_active() {
            state.loading = false;
        }
        if let Some(revision) = state
            .vk_playback
            .as_ref()
            .and_then(|p| p.revision)
            .or(state.vk_switch_from)
        {
            self.stop(revision);
        }
        state.close_vk();
        state.vk_status = status.into();
        if status != "VK подключён" && status != "Войдите через VK" {
            state.error = Some(status.into());
        }
    }

    fn vk_update(&self, process: u64, value: &Value) {
        let mut state = self.remote.lock().unwrap();
        if process != state.vk_process || value["generation"].as_u64() != Some(state.vk_generation)
        {
            return;
        }
        let RemoteState {
            vk_playback,
            vk_switch_from,
            ..
        } = &mut *state;
        let Some(playback) = vk_playback.as_mut() else {
            return;
        };
        let playing = value["playing"] == true;
        let previous = playback.revision;
        let advance = previous.is_some()
            && (value["ended"] == true || (playing && playback.follow_site(value)));
        if advance {
            let index = playback.index + 1;
            let ordered = playback.ordered;
            if index >= playback.tracks.len() {
                self.end_vk(&mut state, "VK подключён");
            } else if let Err(error) = self.play_vk_item(&mut state, index, ordered) {
                self.end_vk(&mut state, &error);
            }
            return;
        }
        if previous.is_some() && playback.revision.is_none() {
            *vk_switch_from = previous;
        }
        let position = value["position"]
            .as_f64()
            .filter(|v| v.is_finite() && *v >= 0.0);
        let advanced = position
            .zip(playback.last_position)
            .is_some_and(|(new, old)| new > old);
        if (playing && advanced) || (!playing && playback.revision.is_some() && position.is_some())
        {
            playback.last_update = std::time::Instant::now();
        }
        if playback.last_update.elapsed() > std::time::Duration::from_secs(20) {
            let message = match value["phase"].as_str() {
                Some("missing") => {
                    "VK не показал выбранный трек. Обновите список и попробуйте ещё раз."
                }
                Some("button") => "VK не показал кнопку воспроизведения.",
                Some("metadata") => "VK не подтвердил название выбранного трека.",
                _ => "VK не подтвердил воспроизведение. Проверьте вход и попробуйте ещё раз.",
            };
            self.end_vk(&mut state, message);
            return;
        }
        let Some(position) = position else {
            return;
        };
        let volume = value["volume"]
            .as_i64()
            .filter(|n| (0..=100).contains(n))
            .map(|n| n as i32);
        let (position, volume) = playback.reconcile(position, volume);
        if playback.last_position == Some(position)
            && playback.playing == playing
            && volume == playback.volume
        {
            return;
        }
        playback.last_position = Some(position);
        playback.playing = playing;
        playback.volume = volume;
        if playback.revision.is_none() && playing && advanced {
            let mut track = playback.tracks[playback.index].clone();
            if track.item().artwork_url.is_empty() {
                track.cover_url = value["art"].as_str().unwrap_or_default().into();
            }
            playback.tracks[playback.index] = track.clone();
            let mut controls = vec!["play".into(), "pause".into()];
            if volume.is_some() {
                controls.push("volume".into());
                if track.duration_seconds > 0.0 {
                    controls.push("seek".into());
                }
            }
            if playback.index > 0 {
                controls.push("previous".into());
            }
            if playback.index + 1 < playback.tracks.len() {
                controls.push("next".into());
            }
            let queue = MusicQueue {
                items: playback.tracks.iter().map(Track::item).collect(),
                current_index: playback.index as i32,
            };
            playback.revision = Some(self.start(
                crate::Playback {
                    track,
                    controls,
                    volume_percent: volume.unwrap_or(-1),
                    liked: false,
                    shuffle: false,
                    repeat: "off".into(),
                },
                Some(queue),
            ));
        }
        if let Some(revision) = playback.revision {
            let status = if playing {
                crate::State::Playing
            } else {
                crate::State::Paused
            };
            self.report_media(revision, status, position, volume);
            state.vk_switch_from = None;
            state.vk_status = "VK подключён".into();
            state.loading = false;
        }
    }

    pub(crate) async fn wait_vk(&self, generation: u64) -> anyhow::Result<MusicPlayed> {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(22);
        loop {
            {
                let mut state = self.remote.lock().unwrap();
                if generation != state.vk_generation {
                    return Err(
                        MusicRefusal::new(MusicErrorCode::Unavailable, "Запуск отменён").into(),
                    );
                }
                if state.vk_active() && tokio::time::Instant::now() >= deadline {
                    self.end_vk(&mut state, "Превышено время ожидания VK");
                }
                if !state.vk_active() {
                    return Err(MusicRefusal::new(
                        MusicErrorCode::Unavailable,
                        state.vk_status.clone(),
                    )
                    .into());
                }
                if state
                    .vk_playback
                    .as_ref()
                    .is_some_and(|p| p.revision.is_some())
                    && let Some(played) = self.confirmed_remote()
                    && played
                        .item
                        .as_ref()
                        .is_some_and(|item| item.service_id == "vk")
                {
                    return Ok(played);
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }

    pub(crate) fn vk_jump(&self, revision: u64, index: usize) -> Result<(), String> {
        let mut state = self.remote.lock().unwrap();
        state
            .vk_playback
            .as_ref()
            .filter(|p| p.revision == Some(revision))
            .ok_or("Сеанс VK завершён")?;
        self.play_vk_item(&mut state, index, true)?;
        Ok(())
    }

    pub(crate) fn control_vk(
        &self,
        revision: u64,
        request: &MusicControlRequest,
    ) -> Result<(), MusicRefusal> {
        let action = request.action.as_str();
        let unavailable = |message: &str| MusicRefusal::new(MusicErrorCode::Unavailable, message);
        use std::io::Write;
        let mut state = self.remote.lock().unwrap();
        let playback = state
            .vk_playback
            .as_ref()
            .filter(|p| p.revision == Some(revision))
            .ok_or_else(|| unavailable("Сеанс VK завершён"))?;
        if matches!(action, "next" | "previous") {
            let index = if action == "next" {
                playback.index + 1
            } else {
                playback.index.saturating_sub(1)
            };
            let ordered = playback.ordered;
            self.play_vk_item(&mut state, index, ordered)
                .map_err(|e| unavailable(&e))?;
        } else {
            let value = match action {
                "seek" => json!(
                    crate::engine::seek_seconds(&request.value)?
                        .min(playback.tracks[playback.index].duration_seconds)
                ),
                "volume" => json!(crate::engine::volume_percent(&request.value)?),
                _ => Value::Null,
            };
            let input = state
                .vk_window
                .as_mut()
                .ok_or_else(|| unavailable("Плеер VK остановлен"))?;
            writeln!(input, "{}", json!({"action":action, "value":value}))
                .map_err(|_| unavailable("Плеер VK остановлен"))?;
            if let Some(playback) = state.vk_playback.as_mut() {
                playback.control_sent(self, revision, action, &value);
            }
        }
        Ok(())
    }

    pub(crate) fn login_vk(&self) {
        let mut state = self.remote.lock().unwrap();
        if state.vk_login || state.vk_forgetting {
            return;
        }
        if state.vk_window.is_some() {
            self.end_vk(&mut state, "VK подключён");
        }
        state.connections.login("vk");
        state.vk_login = true;
        state.vk_status = "Завершите вход в окне VK".into();
        let player = self.clone();
        std::thread::spawn(move || {
            let status = std::env::current_exe()
                .and_then(|path| std::process::Command::new(path).arg("--vk-login").status());
            let mut state = player.remote.lock().unwrap();
            state.vk_login = false;
            state.vk_status = match status {
                Ok(status) if status.success() => "VK подключён",
                Ok(status) if status.code() == Some(2) => "Вход отменён",
                _ => "Не удалось открыть окно VK",
            }
            .into();
            state.vk_catalog.clear();
            state.vk_preview.clear();

            state.browse_id += 1;
            state.browsing = false;
            state.browse_error = None;
            state.results = Value::Null;
            drop(state);
            player.refresh_connection("vk");
        });
    }

    pub(crate) fn browse(&self, method: &str, query: String, vk: bool) {
        let player = self.clone();
        let remote = self.remote.clone();
        let method = method.to_owned();
        let id = {
            let mut state = remote.lock().unwrap();
            state.browse_id += 1;
            state.browsing = true;
            state.browse_error = None;
            state.results = Value::Null;
            if vk && method == "music_my_tracks" && !state.vk_preview.is_empty() {
                state.vk_catalog = state.vk_preview.clone();
                state.results = track_rows(&state.vk_catalog, true, "");
            }
            state.browse_id
        };
        std::thread::spawn(move || {
            let data = (|| -> Result<(Value, Vec<Track>), String> {
                if method == "radio_search" {
                    let args =
                        serde_json::from_str(&query).map_err(|_| "Неверные параметры поиска")?;
                    let data = crate::radio::search(args)?;
                    return Ok((data, Vec::new()));
                }
                let tracks = if vk {
                    let client = crate::vk::Vk::connect()?;
                    match method.as_str() {
                        "music_playlists" => {
                            return Ok((json!({"playlists":client.playlists()?}), Vec::new()));
                        }
                        "music_playlist" => client.playlist(&query)?,
                        "music_my_tracks" => client.mine_pages(|tracks, first| {
                            let mut state = remote.lock().unwrap();
                            if state.browse_id != id || state.closed {
                                return false;
                            }
                            if first {
                                state.vk_catalog = tracks.to_vec();
                                state.results = track_rows(tracks, true, "");
                            }
                            true
                        })?,
                        _ => client.search(&query, 30)?,
                    }
                } else {
                    let client = Yandex::connect()?;
                    if method == "music_playlists" {
                        return Ok((json!({"playlists":client.playlists()?}), Vec::new()));
                    }
                    if method == "music_playlist" {
                        client.playlist(&query)?
                    } else {
                        client.search(&query, 30)?
                    }
                };
                let playlist = if method == "music_playlist" {
                    &query
                } else {
                    ""
                };
                Ok((
                    track_rows(&tracks, method == "music_my_tracks", playlist),
                    tracks,
                ))
            })();
            let mut state = remote.lock().unwrap();
            if id == state.browse_id {
                state.browsing = false;
                match data {
                    Ok((rows, tracks)) => {
                        state.results = rows;
                        if vk {
                            if method == "music_my_tracks" {
                                state.vk_preview = tracks.iter().take(50).cloned().collect();
                                if let Some(active) = state.vk_playback.as_mut()
                                    && active.tracks.len() < tracks.len()
                                    && active
                                        .tracks
                                        .iter()
                                        .zip(&tracks)
                                        .all(|(a, b)| a.item().item_ref == b.item().item_ref)
                                {
                                    active.tracks = tracks.clone();
                                    if let Some(revision) = active.revision {
                                        player.extend_queue(revision, &tracks);
                                    }
                                }
                            }
                            state.vk_catalog = tracks;
                            if !state.vk_active() {
                                state.vk_status = "VK подключён".into();
                            }
                        }
                    }
                    Err(error) => state.browse_error = Some(error),
                }
            }
        });
    }
}

fn track_rows(tracks: &[Track], mine: bool, playlist: &str) -> Value {
    let rows = tracks.iter().map(|track| {
        let item = track.item();
        json!({"id":item.item_ref,"title":track.title,"artist":track.artist,"art":item.artwork_url})
    }).collect::<Vec<_>>();
    json!({"tracks":rows, "mine":mine, "playlist":playlist})
}

pub(crate) type SharedRemote = Arc<Mutex<RemoteState>>;

#[cfg(test)]
mod tests {
    use super::*;
    use astra_plugin_sdk::testing::Harness;

    #[tokio::test]
    async fn vk_queue_selection_keeps_astras_order_when_the_site_plays_another_song() {
        let (player, _) = Player::new();
        let host = Harness::new(player.clone()).start().await.unwrap();
        let tracks: Vec<Track> = ["First", "Second", "Third", "Fourth"]
            .iter()
            .enumerate()
            .map(|(index, title)| {
                serde_json::from_value(json!({
                    "service":"vk","track_id":index.to_string(),"title":title,
                    "artist":"Artist","duration_seconds":120.0,"context_id":"mine"
                }))
                .unwrap()
            })
            .collect();
        {
            let mut state = player.remote.lock().unwrap();
            state.vk_window = Some(Box::new(std::io::sink()));
            player.start_vk(&mut state, tracks, 0, "mine", "").unwrap();
        }
        let sample = |generation, title, position| {
            player.vk_update(
                0,
                &json!({
                    "generation":generation,"title":title,"artist":"Artist",
                    "position":position,"playing":true,"volume":34
                }),
            );
        };
        let confirm = |generation, title| {
            sample(generation, title, 0.1);
            sample(generation, title, 0.6);
            host.music_snapshot().unwrap().sessions.remove(0)
        };
        let first = confirm(1, "First");
        host.ui_call(
            "music_queue_play",
            json!({"session_key":first.session_key,"index":1}),
        )
        .await
        .unwrap();
        let second = confirm(2, "Second");
        assert_eq!(second.title, "Second");
        sample(2, "Second", 119.7);
        sample(2, "First", 0.1);
        sample(2, "Outside the queue", 0.5);
        let third = confirm(3, "Third");
        assert_eq!(third.title, "Third");
        let queue: Value =
            serde_json::from_str(&host.ui_call("music_queue", json!({})).await.unwrap()).unwrap();
        assert_eq!(queue["index"], 2);
        assert_eq!(queue["items"].as_array().unwrap().len(), 4);
        host.ui_call(
            "music_playback_control",
            json!({"session_key":third.session_key,"action":"next"}),
        )
        .await
        .unwrap();
        let fourth = confirm(4, "Fourth");
        assert_eq!(fourth.title, "Fourth");
        host.ui_call(
            "music_playback_control",
            json!({"session_key":fourth.session_key,"action":"previous"}),
        )
        .await
        .unwrap();
        assert_eq!(confirm(5, "Third").title, "Third");
        sample(5, "Fourth", 0.1);
        sample(5, "Fourth", 0.6);
        assert_eq!(host.music_snapshot().unwrap().sessions[0].title, "Fourth");
        player.vk_update(0, &json!({"generation":5,"ended":true}));
        assert!(host.music_snapshot().unwrap().sessions.is_empty());
        host.shutdown().await;
    }

    #[tokio::test]
    async fn vk_controls_publish_confirmed_changes_while_paused() {
        let (player, _) = Player::new();
        let host = Harness::new(player.clone()).start().await.unwrap();
        let track = serde_json::from_value(json!({
            "service":"vk", "track_id":"1", "title":"Test", "duration_seconds":120.0
        }))
        .unwrap();
        player.remote.lock().unwrap().vk_playback = Some(VkPlayback {
            tracks: vec![track],
            index: 0,
            ordered: false,
            revision: None,
            last_position: None,
            playing: false,
            volume: None,
            last_update: std::time::Instant::now(),
            pending_seek: None,
            pending_volume: None,
        });
        for position in [0.0, 1.0] {
            player.vk_update(
                0,
                &json!({"generation":0,"position":position,"playing":true,"volume":48}),
            );
        }
        let snapshot = || host.music_snapshot().unwrap().sessions.remove(0);
        let session = snapshot();
        assert!(session.controls.iter().any(|a| a == "seek"));
        assert!(session.controls.iter().any(|a| a == "volume"));
        assert_eq!(session.volume_percent, 48);
        let command = |action: &str, value: &str| MusicControlRequest {
            session_key: session.session_key.clone(),
            action: action.into(),
            value: value.into(),
            ..Default::default()
        };
        for (action, value) in [("seek", "NaN"), ("seek", "-1"), ("volume", "101")] {
            let error = host
                .music_control(command(action, value))
                .await
                .unwrap_err();
            assert!(error.to_string().contains(if action == "seek" {
                "позиция"
            } else {
                "Громкость"
            }));
        }
        player.vk_update(
            0,
            &json!({"generation":0,"position":1.0,"playing":false,"volume":0}),
        );
        assert_eq!(snapshot().volume_percent, 0);
        player.vk_update(
            0,
            &json!({"generation":0,"position":60.0,"playing":false,"volume":0}),
        );
        player.vk_update(
            0,
            &json!({"generation":1,"position":5.0,"playing":true,"volume":100}),
        );
        let paused = snapshot();
        assert_eq!(paused.status, "paused");
        assert_eq!(paused.position_seconds, 60.0);
        assert_eq!(paused.volume_percent, 0);
        {
            let mut remote = player.remote.lock().unwrap();
            let playback = remote.vk_playback.as_mut().unwrap();
            let revision = playback.revision.unwrap();
            playback.control_sent(&player, revision, "seek", &json!(17.0));
            playback.control_sent(&player, revision, "volume", &json!(52));
        }
        assert_eq!(snapshot().position_seconds, 17.0);
        assert_eq!(snapshot().volume_percent, 52);
        for (position, volume) in [(60.0, 0), (17.0, 0), (17.0, 52)] {
            player.vk_update(
                0,
                &json!({"generation":0,"position":position,"playing":false,"volume":volume}),
            );
            assert_eq!(snapshot().position_seconds, 17.0);
            assert_eq!(snapshot().volume_percent, 52);
        }
        player.vk_update(
            0,
            &json!({"generation":0,"position":17.4,"playing":true,"volume":52}),
        );
        assert_eq!(snapshot().position_seconds, 17.4);
        assert_eq!(snapshot().status, "playing");
        let next: Track = serde_json::from_value(json!({
            "service":"vk","track_id":"2","title":"Следующий","artist":"Автор",
            "duration_seconds":196.0,"cover_url":"https://img.userapi.com/cover"
        }))
        .unwrap();
        player
            .remote
            .lock()
            .unwrap()
            .vk_playback
            .as_mut()
            .unwrap()
            .tracks
            .push(next);
        for position in [0.1, 0.6] {
            player.vk_update(
                0,
                &json!({"generation":0,"position":position,"playing":true,
                "volume":52,"title":"Следующий","artist":"Автор"}),
            );
        }
        let changed = snapshot();
        assert_eq!(changed.title, "Следующий");
        assert_eq!(changed.artwork_url, "https://img.userapi.com/cover");
        assert_eq!(changed.position_seconds, 0.6);
        assert_ne!(changed.session_key, session.session_key);
        assert!(changed.controls.iter().any(|a| a == "previous"));
        host.shutdown().await;
    }
}
