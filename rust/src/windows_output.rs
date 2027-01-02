use crate::spectrum::OutputEndpoint;
use cpal::traits::HostTrait;
use rodio::{OutputStreamBuilder, Sink, Source, queue::SourcesQueueOutput};
use std::sync::{Arc, Mutex};
use std::time::Duration;

// Keep one decoder and queue across device changes. Drop the old stream before
// attaching the queue to the new mixer so only one device consumes samples.
#[derive(Clone)]
struct Queue(Arc<Mutex<SourcesQueueOutput>>);

impl Iterator for Queue {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        self.0.lock().unwrap().next()
    }
}

impl Source for Queue {
    fn current_span_len(&self) -> Option<usize> {
        self.0.lock().unwrap().current_span_len()
    }

    fn channels(&self) -> u16 {
        self.0.lock().unwrap().channels()
    }

    fn sample_rate(&self) -> u32 {
        self.0.lock().unwrap().sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

pub(super) struct OutputStream {
    stream: rodio::OutputStream,
    endpoint: OutputEndpoint,
    queue: Queue,
}

impl OutputStream {
    fn connect(device: cpal::Device) -> Result<(rodio::OutputStream, OutputEndpoint), String> {
        let endpoint = OutputEndpoint::new(&device)?;
        let failed = endpoint.failed.clone();
        let mut stream = OutputStreamBuilder::from_device(device)
            .map_err(|e| e.to_string())?
            .with_error_callback(move |_| failed.store(true, std::sync::atomic::Ordering::Relaxed))
            .open_stream_or_fallback()
            .map_err(|e| e.to_string())?;
        stream.log_on_drop(false);
        Ok((stream, endpoint))
    }

    pub(super) fn open() -> Result<(Self, Sink), String> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or("Нет устройства вывода")?;
        let (stream, endpoint) = Self::connect(device)?;
        let (sink, source) = Sink::new();
        let queue = Queue(Arc::new(Mutex::new(source)));
        stream.mixer().add(queue.clone());
        Ok((Self { stream, endpoint, queue }, sink))
    }

    pub(super) fn refresh(&mut self) {
        if !self.endpoint.needs_reconnect() {
            return;
        }
        let Some(device) = cpal::default_host().default_output_device() else {
            return;
        };
        if let Ok((stream, endpoint)) = Self::connect(device) {
            self.stream = stream;
            self.endpoint = endpoint;
            self.stream.mixer().add(self.queue.after_switch());
        }
    }
}

impl Queue {
    fn after_switch(&self) -> impl Source + Send + 'static {
        self.clone().fade_in(Duration::from_millis(120))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn six_switches_preserve_volume_and_ramp_up_without_overshoot() {
        let (sink, source) = Sink::new();
        let queue = Queue(Arc::new(Mutex::new(source)));
        sink.set_volume(0.32);
        sink.append(rodio::buffer::SamplesBuffer::new(2, 44100, vec![1.0; 176400]));
        let mut previous = Duration::ZERO;
        for _ in 0..6 {
            let mut output = queue.after_switch();
            assert_eq!(output.next(), Some(0.0));
            let peak = output.take(2 * 44100 / 4).fold(0.0f32, f32::max);
            assert!((peak - 0.32).abs() < 0.0001);
            assert_eq!(sink.volume(), 0.32);
            assert!(sink.get_pos() > previous);
            previous = sink.get_pos();
        }
    }
}
