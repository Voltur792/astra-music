use rodio::Source;
use rustfft::{Fft, FftPlanner, num_complex::Complex32};
use std::sync::{Arc, Mutex};

pub type Bands = Arc<Mutex<Vec<f32>>>;
const SIZE: usize = 2048;
pub struct Meter<S> {
    source: S,
    fft_data: Analyzer,
}

struct Analyzer {
    bands: Bands,
    fft: Arc<dyn Fft<f32>>,
    data: Vec<Complex32>,
    scratch: Vec<Complex32>,
    window: Vec<f32>,
    channel: u16,
    index: usize,
    sum: f32,
}

impl<S: Source> Meter<S> {
    pub fn new(source: S, bands: Bands) -> Self {
        Self {
            source,
            fft_data: Analyzer::new(bands),
        }
    }
}
impl Analyzer {
    fn new(bands: Bands) -> Self {
        let fft = FftPlanner::new().plan_fft_forward(SIZE);
        let scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
        Self {
            bands,
            fft,
            scratch,
            data: vec![Complex32::default(); SIZE],
            window: (0..SIZE)
                .map(|i| 0.5 - 0.5 * (i as f32 * std::f32::consts::TAU / SIZE as f32).cos())
                .collect(),
            channel: 0,
            index: 0,
            sum: 0.0,
        }
    }
}
impl Analyzer {
    fn sample(&mut self, value: f32, channels: u16) {
        self.sum += value;
        self.channel += 1;
        if self.channel >= channels {
            self.data[self.index] = Complex32::new(
                self.sum / self.channel as f32 * self.window[self.index],
                0.0,
            );
            self.index += 1;
            self.sum = 0.0;
            self.channel = 0;
            if self.index == SIZE {
                self.fft
                    .process_with_scratch(&mut self.data, &mut self.scratch);
                self.index = 0;
                if let Ok(mut bands) = self.bands.try_lock() {
                    bands.clear();
                    bands.extend(
                        self.data[..SIZE / 2]
                            .iter()
                            .map(|z| (z.norm() / SIZE as f32 * 8.0).sqrt().min(1.0)),
                    );
                }
            }
        }
    }
}
impl<S: Source> Iterator for Meter<S> {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        let value = self.source.next()?;
        self.fft_data.sample(value, self.source.channels());
        Some(value)
    }
}
impl<S: Source> Source for Meter<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.source.current_span_len()
    }
    fn channels(&self) -> u16 {
        self.source.channels()
    }
    fn sample_rate(&self) -> u32 {
        self.source.sample_rate()
    }
    fn total_duration(&self) -> Option<std::time::Duration> {
        self.source.total_duration()
    }
    fn try_seek(&mut self, pos: std::time::Duration) -> Result<(), rodio::source::SeekError> {
        self.fft_data.index = 0;
        self.fft_data.channel = 0;
        self.fft_data.sum = 0.0;
        self.source.try_seek(pos)
    }
}

#[cfg(windows)]
pub type SystemAudio = cpal::Stream;

#[cfg(target_os = "macos")]
pub struct SystemAudio {
    // Dropping the sender stops the worker and releases CoreAudio on its own thread.
    _stop: std::sync::mpsc::Sender<()>,
}

#[cfg(windows)]
pub fn output(bands: Bands) -> Result<SystemAudio, String> {
    use cpal::traits::{DeviceTrait, HostTrait};
    let device = cpal::default_host()
        .default_output_device()
        .ok_or("Нет устройства вывода")?;
    let config = device
        .default_output_config()
        .map_err(|_| "Недоступен системный звук")?;
    capture(device, config, bands)
}

#[cfg(any(target_os = "macos", test))]
fn is_loopback(name: &str) -> bool {
    matches!(
        name,
        "BlackHole 2ch"
            | "BlackHole 16ch"
            | "BlackHole 64ch"
            | "Soundflower (2ch)"
            | "Soundflower (64ch)"
    )
}

#[cfg(target_os = "macos")]
pub fn output(bands: Bands) -> Result<SystemAudio, String> {
    let (stop, stopped) = std::sync::mpsc::channel();
    let (ready, result) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("astra-music-loopback".into())
        .spawn(move || match macos_loopback(bands) {
            Ok(stream) => {
                if ready.send(Ok(())).is_ok() {
                    let _ = stopped.recv();
                }
                drop(stream);
            }
            Err(error) => {
                let _ = ready.send(Err(error));
            }
        })
        .map_err(|error| error.to_string())?;
    result.recv().map_err(|error| error.to_string())??;
    Ok(SystemAudio { _stop: stop })
}

#[cfg(target_os = "macos")]
fn macos_loopback(bands: Bands) -> Result<cpal::Stream, String> {
    use cpal::traits::{DeviceTrait, HostTrait};
    let configured = std::env::var("ASTRA_MUSIC_LOOPBACK").ok();
    let device = cpal::default_host()
        .input_devices()
        .map_err(|_| "Не удалось получить список устройств")?
        .find(|device| {
            device.name().is_ok_and(|name| {
                is_loopback(&name) && configured.as_ref().is_none_or(|selected| selected == &name)
            })
        })
        .ok_or("Настройте виртуальный выход BlackHole или Soundflower")?;
    let config = device
        .default_input_config()
        .map_err(|_| "Недоступен системный звук")?;
    capture(device, config, bands)
}

#[cfg(any(windows, target_os = "macos"))]
fn capture(
    device: cpal::Device,
    config: cpal::SupportedStreamConfig,
    bands: Bands,
) -> Result<cpal::Stream, String> {
    use cpal::traits::{DeviceTrait, StreamTrait};
    let channels = config.channels();
    let mut meter = Analyzer::new(bands);
    let stream = device
        .build_input_stream(
            &config.into(),
            move |samples: &[f32], _| {
                for sample in samples {
                    meter.sample(*sample, channels);
                }
            },
            |_| {},
            None,
        )
        .map_err(|_| "Не удалось подключить системный звук")?;
    stream
        .play()
        .map_err(|_| "Не удалось запустить анализ звука")?;
    Ok(stream)
}

#[cfg(any(target_os = "linux", test))]
fn monitor_name(sink: &str) -> Option<String> {
    let name = sink.trim();
    if name.is_empty()
        || name.ends_with(".monitor")
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    {
        return None;
    }
    Some(format!("{name}.monitor"))
}

#[cfg(any(target_os = "linux", test))]
fn read_pcm(
    mut stream: impl std::io::Read,
    meter: &mut Analyzer,
    stopping: &std::sync::atomic::AtomicBool,
) {
    let mut buffer = [0; 4096];
    while stream.read_exact(&mut buffer).is_ok()
        && !stopping.load(std::sync::atomic::Ordering::Acquire)
    {
        for bytes in buffer.chunks_exact(4) {
            let sample = f32::from_le_bytes(bytes.try_into().unwrap());
            meter.sample(if sample.is_finite() { sample } else { 0.0 }, 2);
        }
    }
}

#[cfg(target_os = "linux")]
pub struct SystemAudio {
    process: Arc<Mutex<Option<std::process::Child>>>,
    worker: std::thread::Thread,
    stopping: Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(target_os = "linux")]
impl Drop for SystemAudio {
    fn drop(&mut self) {
        self.stopping
            .store(true, std::sync::atomic::Ordering::Release);
        if let Some(child) = self.process.lock().unwrap().as_mut() {
            let _ = child.kill();
        }
        self.worker.unpark();
    }
}

#[cfg(target_os = "linux")]
pub fn output(bands: Bands) -> Result<SystemAudio, String> {
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;
    let process = Arc::new(Mutex::new(None::<std::process::Child>));
    let stopping = Arc::new(AtomicBool::new(false));
    let active = process.clone();
    let stopped = stopping.clone();
    let worker = std::thread::Builder::new()
        .name("music-output-monitor".into())
        .spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                let sink = Command::new("pactl")
                    .arg("get-default-sink")
                    .stdin(Stdio::null())
                    .stderr(Stdio::null())
                    .output()
                    .ok()
                    .filter(|out| out.status.success())
                    .and_then(|out| monitor_name(std::str::from_utf8(&out.stdout).ok()?));
                if let Some(source) = sink {
                    let mut command = Command::new("parec");
                    command
                        .args([
                            "--raw",
                            "--rate=48000",
                            "--format=float32le",
                            "--channels=2",
                            "--latency-msec=40",
                        ])
                        .arg(format!("--device={source}"))
                        .stdin(Stdio::null())
                        .stderr(Stdio::null())
                        .stdout(Stdio::piped());
                    let mut slot = active.lock().unwrap();
                    if stopped.load(Ordering::Acquire) {
                        break;
                    }
                    if let Ok(mut child) = command.spawn() {
                        let stream = child.stdout.take().unwrap();
                        *slot = Some(child);
                        drop(slot);
                        read_pcm(stream, &mut Analyzer::new(bands.clone()), &stopped);
                        if let Some(mut child) = active.lock().unwrap().take() {
                            let _ = child.wait();
                        }
                        if !stopped.load(Ordering::Acquire) {
                            bands.lock().unwrap().clear();
                        }
                    }
                }
                std::thread::park_timeout(Duration::from_secs(5));
            }
        })
        .map_err(|_| "Не удалось запустить анализ звука")?;
    Ok(SystemAudio {
        process,
        worker: worker.thread().clone(),
        stopping,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_named_output_monitor_is_selected() {
        assert_eq!(
            monitor_name("alsa_output.pci-0000_00_1f.3.analog-stereo\n").as_deref(),
            Some("alsa_output.pci-0000_00_1f.3.analog-stereo.monitor")
        );
        for sink in ["", "@DEFAULT_SOURCE@", "source\nother", "sink.monitor"] {
            assert!(monitor_name(sink).is_none());
        }
        assert!(is_loopback("BlackHole 2ch"));
        assert!(is_loopback("Soundflower (64ch)"));
        assert!(!is_loopback("MacBook Microphone"));
        assert!(!is_loopback("BlackHole 2ch Microphone"));
    }

    #[test]
    fn monitor_stereo_pcm_reaches_the_meter() {
        let bands = Bands::default();
        let mut meter = Analyzer::new(bands.clone());
        let mut pcm = Vec::new();
        for i in 0..SIZE {
            let sample = (std::f32::consts::TAU * 32.0 * i as f32 / SIZE as f32).sin();
            pcm.extend(sample.to_le_bytes());
            pcm.extend(sample.to_le_bytes());
        }
        read_pcm(
            pcm.as_slice(),
            &mut meter,
            &std::sync::atomic::AtomicBool::new(false),
        );
        let data = bands.lock().unwrap();
        assert_eq!(data.len(), SIZE / 2);
        assert!(data[32] > 0.9 && data[128] < 0.1);
    }
}
