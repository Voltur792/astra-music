use astra_plugin_sdk::prelude::tokio;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// A bounded, single-reader handoff from an owned browser tab. Dropping
/// the lease invalidates the stream even if its HTTP consumer is still alive.
pub(crate) struct Live {
    pub id: String,
    tx: mpsc::SyncSender<Vec<u8>>,
    pub rx: Mutex<mpsc::Receiver<Vec<u8>>>,
    last_frame: Mutex<Option<Instant>>,
}

impl Live {
    pub fn new() -> Result<Arc<Self>, String> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|_| "Ошибка создания сеанса")?;
        let (tx, rx) = mpsc::sync_channel(48);
        Ok(Arc::new(Self {
            id: bytes.iter().map(|b| format!("{b:02x}")).collect(),
            tx,
            rx: Mutex::new(rx),
            last_frame: Mutex::new(None),
        }))
    }
    pub fn feed(&self, frame: &serde_json::Value) {
        if frame["lease"] != self.id {
            return;
        }
        let Some(pcm) = frame["pcm"].as_str().filter(|s| s.len() <= 11000) else {
            return;
        };
        let Ok(data) = STANDARD.decode(pcm) else {
            return;
        };
        if data.len() != 8192 {
            return;
        }
        *self.last_frame.lock().unwrap() = Some(Instant::now());
        let _ = self.tx.try_send(data);
    }
    pub fn ready(&self) -> bool {
        self.last_frame
            .lock()
            .unwrap()
            .is_some_and(|t| t.elapsed() < Duration::from_secs(8))
    }
    pub async fn wait(&self) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !self.ready() {
            if Instant::now() >= deadline {
                return Err("Браузер не передал звук в VC-Discord. Проверьте разрешение на передачу звука вкладки.".into());
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        Ok(())
    }
}

pub fn wav_header() -> [u8; 44] {
    let mut header = [0u8; 44];
    header[0..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    header[8..16].copy_from_slice(b"WAVEfmt ");
    header[16..20].copy_from_slice(&16u32.to_le_bytes());
    header[20..22].copy_from_slice(&1u16.to_le_bytes());
    header[22..24].copy_from_slice(&2u16.to_le_bytes());
    header[24..28].copy_from_slice(&48000u32.to_le_bytes());
    header[28..32].copy_from_slice(&192000u32.to_le_bytes());
    header[32..34].copy_from_slice(&4u16.to_le_bytes());
    header[34..36].copy_from_slice(&16u16.to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
    header
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_complete_frames_from_the_current_lease_are_accepted() {
        let lease = Live::new().unwrap();
        let data = STANDARD.encode(vec![0; 8192]);
        lease.feed(&serde_json::json!({"lease":"old","pcm":data}));
        lease.feed(&serde_json::json!({"lease":lease.id,"pcm":"AA=="}));
        assert!(!lease.ready());
        lease.feed(&serde_json::json!({"lease":lease.id,"pcm":data}));
        assert!(lease.ready());
        assert_eq!(lease.rx.lock().unwrap().try_recv().unwrap().len(), 8192);
    }
}
