use crate::remote::{Prepared, Selection};
use crate::yandex::Yandex;
use crate::{Command, Playback, Player, Service, State, Track};
use astra_plugin_sdk::prelude::*;
use rodio::{Decoder, Sink, Source};
#[cfg(not(windows))]
use rodio::{OutputStream, OutputStreamBuilder};
#[cfg(windows)]
#[path = "windows_output.rs"]
mod windows_output;
#[cfg(windows)]
use windows_output::OutputStream;
use std::{fs::File, path::PathBuf, time::Duration};
use tokio::sync::mpsc;

#[cfg(windows)]
pub(crate) fn choose_files() -> Result<Vec<PathBuf>, ToolError> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows::Win32::UI::Controls::Dialogs::*;
    use windows::core::PWSTR;
    let mut buffer = vec![0u16; 65536];
    let filter: Vec<u16> = "Аудиофайлы\0*.wav;*.mp3;*.m4a;*.ogg;*.flac;*.aac\0\0"
        .encode_utf16()
        .collect();
    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        lpstrFile: PWSTR(buffer.as_mut_ptr()),
        nMaxFile: buffer.len() as u32,
        lpstrFilter: windows::core::PCWSTR(filter.as_ptr()),
        Flags: OFN_FILEMUSTEXIST
            | OFN_PATHMUSTEXIST
            | OFN_EXPLORER
            | OFN_ALLOWMULTISELECT
            | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    // Both UTF-16 buffers outlive this synchronous call and nMaxFile counts code units.
    if !unsafe { GetOpenFileNameW(&mut dialog) }.as_bool() {
        if unsafe { CommDlgExtendedError() }.0 != 0 {
            return Err(ToolError::Unavailable(
                "Не удалось открыть выбор файлов".into(),
            ));
        }
        return Ok(Vec::new());
    }
    let mut parts = buffer
        .split(|c| *c == 0)
        .take_while(|part| !part.is_empty())
        .map(|part| PathBuf::from(OsString::from_wide(part)));
    let Some(first) = parts.next() else {
        return Ok(Vec::new());
    };
    let files: Vec<_> = parts.map(|part| first.join(part)).collect();
    Ok(if files.is_empty() { vec![first] } else { files })
}

#[cfg(windows)]
pub(crate) fn choose_folder() -> Result<Vec<PathBuf>, ToolError> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows::Win32::{Foundation::ERROR_CANCELLED, System::Com::*, UI::Shell::*};

    let dialog_error = |_| ToolError::Unavailable("Не удалось открыть выбор папки".into());
    // The blocking worker owns this COM apartment. Release the dialog and its
    // selection before balancing every successful initialization.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok() }.map_err(dialog_error)?;
    let selection = (|| unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_DONTADDTORECENT,
        )?;
        dialog.SetTitle(windows::core::w!("Выберите папку с музыкой"))?;
        if let Err(error) = dialog.Show(None) {
            if error.code() == ERROR_CANCELLED.to_hresult() {
                return Ok(None);
            }
            return Err(error);
        }
        let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let directory = PathBuf::from(OsString::from_wide(path.as_wide()));
        CoTaskMemFree(Some(path.0.cast()));
        Ok(Some(directory))
    })();
    unsafe { CoUninitialize() };
    let Some(directory) = selection.map_err(dialog_error)? else {
        return Ok(Vec::new());
    };
    crate::local::scan(directory)
}

#[cfg(unix)]
pub(crate) fn choose_files() -> Result<Vec<PathBuf>, ToolError> {
    choose("--choose-files")
}

#[cfg(unix)]
pub(crate) fn choose_folder() -> Result<Vec<PathBuf>, ToolError> {
    match choose("--choose-folder")?.pop() {
        Some(path) => crate::local::scan(path),
        None => Ok(Vec::new()),
    }
}

#[cfg(unix)]
fn choose(mode: &str) -> Result<Vec<PathBuf>, ToolError> {
    // GTK and AppKit own the main thread in the helper. The plugin worker can
    // wait for the user's selection without blocking the Astra SDK.
    let error = || ToolError::Unavailable("Не удалось открыть выбор музыки".into());
    let output = std::process::Command::new(std::env::current_exe().map_err(|_| error())?)
        .arg(mode)
        .output()
        .map_err(|_| error())?;
    if !output.status.success() {
        return Err(error());
    }
    serde_json::from_slice(&output.stdout).map_err(|_| error())
}

#[cfg(target_os = "linux")]
pub fn pick_music(folder: bool) -> astra_plugin_sdk::anyhow::Result<Vec<PathBuf>> {
    use gtk::{FileChooserAction, FileChooserNative, FileFilter, ResponseType, prelude::*};
    gtk::init()?;
    let action = if folder {
        FileChooserAction::SelectFolder
    } else {
        FileChooserAction::Open
    };
    let dialog = FileChooserNative::new(
        Some(if folder {
            "Выберите папку с музыкой"
        } else {
            "Выберите музыку"
        }),
        None::<&gtk::Window>,
        action,
        Some("Добавить"),
        Some("Отмена"),
    );
    if !folder {
        dialog.set_select_multiple(true);
        let filter = FileFilter::new();
        filter.set_name(Some("Аудиофайлы"));
        for ext in ["wav", "mp3", "m4a", "ogg", "flac", "aac"] {
            filter.add_pattern(&format!("*.{ext}"));
            filter.add_pattern(&format!("*.{}", ext.to_ascii_uppercase()));
        }
        dialog.add_filter(filter);
    }
    Ok(if dialog.run() == ResponseType::Accept {
        dialog.filenames()
    } else {
        Vec::new()
    })
}

#[cfg(target_os = "macos")]
pub fn pick_music(folder: bool) -> astra_plugin_sdk::anyhow::Result<Vec<PathBuf>> {
    let dialog = rfd::FileDialog::new();
    Ok(if folder {
        dialog
            .set_title("Выберите папку с музыкой")
            .pick_folder()
            .into_iter()
            .collect()
    } else {
        dialog
            .set_title("Выберите музыку")
            .add_filter("Аудиофайлы", &["wav", "mp3", "m4a", "ogg", "flac", "aac"])
            .pick_files()
            .unwrap_or_default()
    })
}

pub(crate) struct Startup {
    pub player: Player,
    pub receiver: mpsc::Receiver<Command>,
    pub files: Vec<PathBuf>,
    pub tracks: Vec<Track>,
    pub autoplay: bool,
}

pub(crate) struct Engine {
    player: Player,
    receiver: mpsc::Receiver<Command>,
    files: Vec<PathBuf>,
    pub(crate) tracks: Vec<Track>,
    autoplay: bool,
    output: Option<OutputStream>,
    sink: Option<Sink>,
    revision: u64,
    index: usize,
    volume: i32,
    duration: f64,
    wave: bool,
    feedback: std::sync::mpsc::Sender<(Track, &'static str, f64)>,
}

fn unavailable(message: impl Into<String>) -> MusicRefusal {
    MusicRefusal::new(MusicErrorCode::Unavailable, message)
}

fn decode_remote(bytes: Vec<u8>) -> Result<Decoder<std::io::Cursor<Vec<u8>>>, MusicRefusal> {
    // The full MP3 is already in memory. A bare Cursor does not tell Rodio
    // the stream length, so tracks without a duration header can lose seeking.
    let length = bytes.len() as u64;
    Decoder::builder()
        .with_data(std::io::Cursor::new(bytes))
        .with_byte_len(length)
        .with_seekable(true)
        .build()
        .map_err(|_| unavailable("Не удалось декодировать аудиопоток"))
}

fn playback_duration(track: &Track, source: &impl Source) -> f64 {
    if track.service == Service::InternetRadio {
        return 0.0;
    }
    let decoded = source.total_duration().map_or(0.0, |d| d.as_secs_f64());
    if decoded > 0.0 {
        return decoded;
    }
    // Yandex also supplies durationMs in the catalog for MP3s without a
    // duration header. Keep the seek bar available for those tracks.
    if track.service == Service::Yandex && track.duration_seconds.is_finite() {
        return track.duration_seconds.max(0.0);
    }
    0.0
}

pub(crate) fn seek_seconds(value: &str) -> Result<f64, MusicRefusal> {
    value
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .ok_or_else(|| unavailable("Некорректная позиция"))
}

pub(crate) fn volume_percent(value: &str) -> Result<i32, MusicRefusal> {
    value
        .parse::<i32>()
        .ok()
        .filter(|v| (0..=100).contains(v))
        .ok_or_else(|| unavailable("Громкость должна быть от 0 до 100"))
}

impl Startup {
    pub(crate) fn run(self, lifetime: std::sync::Weak<std::sync::Mutex<Option<Startup>>>) {
        // CoreAudio streams must stay on the playback thread.
        Engine::new(self).run(lifetime);
    }
}

impl Engine {
    fn new(startup: Startup) -> Self {
        let Startup { player, receiver, files, tracks, autoplay } = startup;
        let (feedback, events) = std::sync::mpsc::channel::<(Track, &'static str, f64)>();
        std::thread::spawn(move || {
            while let Ok((track, kind, seconds)) = events.recv() {
                if let Ok(client) = Yandex::connect() {
                    client.feedback(&track, kind, seconds);
                }
            }
        });
        Self {
            player,
            receiver,
            files,
            tracks,
            autoplay,
            output: None,
            sink: None,
            revision: 0,
            index: 0,
            volume: crate::settings::get("playback_volume")
                .as_f64()
                .filter(|v| (0.0..=1.0).contains(v))
                .map(|v| (v * 100.0).round() as i32)
                .unwrap_or(15),
            duration: 0.0,
            wave: false,
            feedback,
        }
    }

    pub(crate) fn tracks(files: &[PathBuf]) -> Vec<Track> {
        files
            .iter()
            .enumerate()
            .map(|(index, file)| Track {
                service: Service::Local,
                track_id: index.to_string(),
                title: file
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                artist: "Astra Music".into(),
                album: String::new(),
                url: String::new(),
                context_id: String::new(),
                extra: serde_json::Value::Null,
                cover_url: String::new(),
                duration_seconds: 0.0,
            })
            .collect()
    }

    fn play(&mut self, index: usize) -> Result<(), MusicRefusal> {
        if self
            .tracks
            .first()
            .is_some_and(|t| t.service == Service::Yandex)
        {
            self.player.load_remote(Selection::Queue {
                tracks: self.tracks.clone(),
                index,
                wave: self.wave,
            });
            return Ok(());
        }
        let path = self
            .files
            .get(index)
            .ok_or_else(|| unavailable("Нет следующего трека"))?;
        let file = File::open(path).map_err(|e| unavailable(e.to_string()))?;
        let source = Decoder::try_from(file).map_err(|e| unavailable(e.to_string()))?;
        self.activate(index, source)
    }

    fn remote(&mut self, prepared: Prepared) -> Result<(), MusicRefusal> {
        let source: Box<dyn Source<Item = f32> + Send> = match prepared.audio {
            crate::remote::Audio::File(bytes) => Box::new(decode_remote(bytes)?),
            crate::remote::Audio::Radio(stream) => stream,
        };
        if self.player.remote.lock().unwrap().ticket != prepared.ticket {
            return Err(unavailable("Выбран другой трек"));
        }
        let old_tracks = std::mem::replace(&mut self.tracks, prepared.tracks);
        let old_wave = std::mem::replace(&mut self.wave, prepared.wave);
        if let Err(error) = self.activate(prepared.index, source) {
            self.tracks = old_tracks;
            self.wave = old_wave;
            return Err(error);
        }
        if let Some(next) = self
            .tracks
            .get(self.index + 1)
            .filter(|t| t.service == Service::Yandex)
        {
            self.player.prepare_next(next);
        }
        if self.wave {
            let track = &self.tracks[self.index];
            if self.index == 0 {
                let _ = self.feedback.send((track.clone(), "radioStarted", 0.0));
            }
            let _ = self.feedback.send((track.clone(), "trackStarted", 0.0));
        }
        Ok(())
    }

    fn activate(
        &mut self,
        index: usize,
        source: impl Source + Send + 'static,
    ) -> Result<(), MusicRefusal> {
        let duration = playback_duration(&self.tracks[index], &source);
        #[cfg(windows)]
        let (output, sink) = OutputStream::open().map_err(unavailable)?;
        #[cfg(not(windows))]
        if self.output.is_none() {
            self.output = Some(
                OutputStreamBuilder::open_default_stream()
                    .map_err(|e| unavailable(e.to_string()))?,
            );
        }
        #[cfg(not(windows))]
        let sink = Sink::connect_new(self.output.as_ref().unwrap().mixer());
        sink.pause();
        sink.set_volume(self.volume as f32 / 100.0);
        sink.append(crate::spectrum::Meter::new(
            source,
            self.player.bands.clone(),
        ));
        let mut controls = vec!["play".into(), "pause".into(), "volume".into()];
        if self.tracks[index].service == Service::Yandex {
            controls.push("like".into());
        }
        if duration > 0.0 {
            controls.push("seek".into());
        }
        if index + 1 < self.tracks.len() || self.wave {
            controls.push("next".into());
        }
        if index > 0 {
            controls.push("previous".into());
        }
        if duration > 0.0 {
            self.tracks[index].duration_seconds = duration;
        }
        let queue = MusicQueue {
            items: self.tracks.iter().map(Track::item).collect(),
            current_index: index as i32,
        };
        let mut state = self.player.remote.lock().unwrap();
        state.stop_spotify_playback();
        if state.vk_active() {
            state.close_vk();
        }
        self.revision = self.player.start(
            Playback {
                track: self.tracks[index].clone(),
                controls,
                volume_percent: self.volume,
                liked: false,
                shuffle: false,
                repeat: "off".into(),
            },
            (self.tracks[index].service != Service::InternetRadio).then_some(queue),
        );
        self.index = index;
        self.duration = duration;
        #[cfg(windows)]
        {
            self.output = Some(output);
        }
        self.sink = Some(sink);
        self.sink.as_ref().unwrap().play();
        Ok(())
    }

    fn update_catalog(&self, tracks: Vec<Track>) -> Result<(), MusicRefusal> {
        let persisted = crate::local::save(&self.files);
        let mut catalog = self.player.catalog.lock().unwrap();
        *catalog = tracks;
        *self.player.discord_files.lock().unwrap() = self.files.clone();
        self.player
            .local_revision
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        persisted.map_err(unavailable)
    }

    fn play_local(&mut self, tracks: Vec<Track>, index: usize) -> Result<(), MusicRefusal> {
        if index >= tracks.len() {
            return Err(unavailable("Трек отсутствует в списке"));
        }
        let old_wave = std::mem::take(&mut self.wave);
        let old_tracks = std::mem::replace(&mut self.tracks, tracks);
        if let Err(error) = self.play(index) {
            self.tracks = old_tracks;
            self.wave = old_wave;
            return Err(error);
        }
        self.player.cancel_remote();
        Ok(())
    }

    fn add_files(&mut self, files: Vec<PathBuf>, action: &str) -> Result<(), MusicRefusal> {
        if action == "replace_play" {
            let tracks = Self::tracks(&files);
            let old_files = std::mem::replace(&mut self.files, files);
            if let Err(error) = self.play_local(tracks, 0) {
                self.files = old_files;
                return Err(error);
            }
            return self.update_catalog(self.tracks.clone());
        }
        let mut known = self
            .files
            .iter()
            .cloned()
            .collect::<std::collections::HashSet<_>>();
        let start = self.files.len();
        self.files
            .extend(files.into_iter().filter(|path| known.insert(path.clone())));
        if self.files.len() == start {
            return Ok(());
        }
        let mut tracks = self.player.catalog.lock().unwrap().clone();
        tracks.extend(
            Self::tracks(&self.files[start..])
                .into_iter()
                .enumerate()
                .map(|(i, mut track)| {
                    track.track_id = (start + i).to_string();
                    track
                }),
        );
        if action == "append_play" {
            if let Err(error) = self.play_local(tracks.clone(), start) {
                self.files.truncate(start);
                return Err(error);
            }
        } else if self
            .tracks
            .first()
            .is_some_and(|track| track.service == Service::Local)
        {
            self.tracks = tracks.clone();
            if self.sink.is_some() {
                self.player.extend_queue(self.revision, &self.tracks);
            }
        }
        self.update_catalog(tracks)
    }

    fn control(&mut self, command: &mut Command) -> Result<(), MusicRefusal> {
        if command.reply.is_closed() {
            return Err(unavailable("Команда устарела"));
        }
        if let Some(prepared) = command.remote.take() {
            return self.remote(prepared);
        }
        if let Some(files) = command.files.take() {
            return self.add_files(files, &command.request.action);
        }
        if matches!(
            command.request.action.as_str(),
            "open_local" | "clear_local"
        ) && command.revision
            != self
                .player
                .local_revision
                .load(std::sync::atomic::Ordering::Relaxed)
        {
            return Err(unavailable("Список файлов изменился. Обновите его."));
        }
        if command.request.action == "clear_local" {
            if self
                .tracks
                .first()
                .is_some_and(|track| track.service == Service::Local)
            {
                self.stop();
                self.tracks.clear();
            }
            self.files.clear();
            return self.update_catalog(Vec::new());
        }
        if matches!(command.request.action.as_str(), "open" | "open_local") {
            let index = command
                .request
                .value
                .parse()
                .map_err(|_| unavailable("Неизвестный трек"))?;
            let tracks = self.player.catalog.lock().unwrap().clone();
            return self.play_local(tracks, index);
        }
        if command.revision != self.revision {
            return Err(unavailable("Команда устарела"));
        }
        if command.request.action == "stop" {
            self.stop();
            return Ok(());
        }
        if command.request.action == "jump" {
            let index = command
                .request
                .value
                .parse()
                .map_err(|_| unavailable("Неверный номер трека"))?;
            return self.play(index);
        }
        let sink = self
            .sink
            .as_ref()
            .ok_or_else(|| unavailable("Плеер остановлен"))?;
        let value = &command.request.value;
        match command.request.action.as_str() {
            "pause" => sink.pause(),
            "play" => sink.play(),
            "next" => {
                if self.wave {
                    let _ = self.feedback.send((
                        self.tracks[self.index].clone(),
                        "skip",
                        sink.get_pos().as_secs_f64(),
                    ));
                }
                return self.play(self.index + 1);
            }
            "previous" => return self.play(self.index.saturating_sub(1)),
            "seek" => {
                let position = seek_seconds(value)?;
                sink.try_seek(Duration::from_secs_f64(position.min(self.duration)))
                    .map_err(|e| unavailable(e.to_string()))?;
            }
            "volume" => {
                let effective = volume_percent(value)?;
                sink.set_volume(effective as f32 / 100.0);
                self.volume = self.player.update_volume(self.revision, effective);
            }
            _ => return Err(unavailable("Команда недоступна")),
        }
        self.report();
        Ok(())
    }

    fn report(&self) {
        if let Some(sink) = &self.sink {
            let position = sink.get_pos().as_secs_f64();
            let state = if sink.is_paused() {
                State::Paused
            } else if position > 0.0 {
                State::Playing
            } else {
                State::Buffering
            };
            self.player.report(self.revision, state, position);
        }
    }

    fn stop(&mut self) {
        self.sink = None;
        self.output = None;
        self.player.stop(self.revision);
    }

    fn run(mut self, lifetime: std::sync::Weak<std::sync::Mutex<Option<Startup>>>) {
        if self.autoplay
            && let Err(error) = self.play(0)
        {
            eprintln!("Astra Music: {error}");
        }
        while lifetime.strong_count() > 0 {
            match self.receiver.try_recv() {
                Ok(mut command) => {
                    let result = self.control(&mut command);
                    let _ = command.reply.send(result);
                }
                Err(mpsc::error::TryRecvError::Disconnected) => break,
                Err(mpsc::error::TryRecvError::Empty) => {
                    #[cfg(windows)]
                    if let Some(output) = self.output.as_mut() {
                        output.refresh();
                    }
                    if self.sink.is_some() && {
                        let state = self.player.remote.lock().unwrap();
                        state.vk_active() || state.spotify_playing
                    } {
                        self.stop();
                    } else if self.sink.as_ref().is_some_and(Sink::empty) {
                        let position = self.sink.as_ref().unwrap().get_pos().as_secs_f64();
                        self.stop();
                        if self.wave {
                            let _ = self.feedback.send((
                                self.tracks[self.index].clone(),
                                "trackFinished",
                                position,
                            ));
                        }
                        if !self.player.remote.lock().unwrap().loading
                            && (self.wave || self.index + 1 < self.tracks.len())
                        {
                            let _ = self.play(self.index + 1);
                        }
                    } else if self.sink.as_ref().is_some_and(|sink| !sink.is_paused()) {
                        self.report();
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_mp3_without_duration_header_can_seek_in_both_directions() {
        // Silent MPEG-1 Layer III frames at 128 kbps, 44.1 kHz.
        let mut bytes = vec![0; 417 * 120];
        for frame in bytes.chunks_exact_mut(417) {
            frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x00]);
        }
        let mut source = decode_remote(bytes).unwrap();
        let track: Track = serde_json::from_value(serde_json::json!({
            "service":"yandex", "track_id":"1", "title":"Test", "duration_seconds":3.13
        }))
        .unwrap();
        assert!(playback_duration(&track, &source) > 3.0);
        for seconds in [2, 1] {
            source.try_seek(Duration::from_secs(seconds)).unwrap();
            assert!(source.next().is_some());
        }
        let unknown = rodio::source::Zero::new(2, 44100);
        assert_eq!(playback_duration(&track, &unknown), 3.13);
    }
}
