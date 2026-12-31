use crate::Player;
use astra_plugin_sdk::prelude::*;
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    time::Duration,
};
use tokio::sync::oneshot;

pub struct Bridge {
    discord: std::sync::Arc<crate::discord::Discord>,
    stop: oneshot::Sender<()>,
    path: PathBuf,
    token: String,
}

impl Bridge {
    pub fn start(player: Player, ctx: PluginContext) -> Result<Self, String> {
        let dir = std::env::var_os("SPT_INTEGRATION_DIR")
            .map(PathBuf::from)
            .or_else(|| {
                #[cfg(unix)]
                if let Some(legacy) = std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                    .map(|p| p.join("sleep-pause-timer/integrations"))
                    .filter(|p| p.is_dir())
                {
                    return Some(legacy);
                }
                crate::yandex::user_data().map(|p| p.join("sleep-pause-timer/integrations"))
            })
            .ok_or("Недоступна папка интеграций")?;
        let path = dir.join("music.json");
        let listener =
            TcpListener::bind("127.0.0.1:0").map_err(|_| "Не удалось запустить интеграции")?;
        let port = listener.local_addr().map_err(|_| "Ошибка адреса")?.port();
        listener
            .set_nonblocking(true)
            .map_err(|_| "Ошибка сокета")?;
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|_| "Ошибка создания ключа")?;
        let token = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        std::fs::create_dir_all(&dir).map_err(|_| "Ошибка каталога интеграций")?;
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&tmp, json!({"port":port,"token":token}).to_string())
            .and_then(|_| std::fs::rename(tmp, &path))
            .map_err(|_| "Не удалось зарегистрировать плеер")?;
        let (stop, mut shutdown) = oneshot::channel();
        let secret = format!("Bearer {token}");
        let discord = std::sync::Arc::new(crate::discord::Discord::new(port));
        let relay = discord.clone();
        let runtime = tokio::runtime::Handle::current();
        std::thread::spawn(move || {
            let limit = std::sync::Arc::new(tokio::sync::Semaphore::new(8));
            while matches!(
                shutdown.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ) {
                match listener.accept() {
                    Ok((socket, _)) => {
                        let Ok(permit) = limit.clone().try_acquire_owned() else {
                            continue;
                        };
                        let player = player.clone();
                        let ctx = ctx.clone();
                        let secret = secret.clone();
                        let runtime = runtime.clone();
                        let relay = relay.clone();
                        std::thread::spawn(move || {
                            let _permit = permit;
                            let _ = serve(socket, &secret, &player, &ctx, &runtime, &relay);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(40))
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            stop,
            path,
            token,
            discord,
        })
    }

    pub fn close(self) {
        self.discord.clear();
        let _ = self.stop.send(());
        if let Ok(data) = std::fs::read(&self.path)
            && let Ok(value) = serde_json::from_slice::<Value>(&data)
            && value["token"] == self.token
        {
            let _ = std::fs::remove_file(self.path);
        }
    }
}

fn serve(
    mut stream: TcpStream,
    secret: &str,
    player: &Player,
    ctx: &PluginContext,
    rt: &tokio::runtime::Handle,
    discord: &crate::discord::Discord,
) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(8)))?;
    stream.set_write_timeout(Some(Duration::from_secs(8)))?;
    let mut buffer = Vec::new();
    let mut chunk = [0; 4096];
    let (offset, size) = loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 || buffer.len() > 16384 {
            return Ok(());
        }
        buffer.extend_from_slice(&chunk[..n]);
        let mut headers = [httparse::EMPTY_HEADER; 32];
        let mut req = httparse::Request::new(&mut headers);
        let Ok(parsed) = req.parse(&buffer) else {
            return Ok(());
        };
        let httparse::Status::Complete(offset) = parsed else {
            continue;
        };
        let header = |name: &str| {
            req.headers
                .iter()
                .find(|h| h.name.eq_ignore_ascii_case(name))
                .map(|h| h.value)
                .unwrap_or_default()
        };
        let auth = header("authorization");
        if req.method == Some("GET")
            && let Some(path) = req.path.filter(|p| p.contains("/discord-stream/"))
        {
            return discord.serve(&mut stream, path, header("range"));
        }
        if req.method != Some("POST")
            || req.path != Some("/api")
            || auth.len() != secret.len()
            || auth
                .iter()
                .zip(secret.bytes())
                .fold(0, |acc, (a, b)| acc | (a ^ b))
                != 0
        {
            return stream.write_all(
                b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
            );
        }
        let size = std::str::from_utf8(header("content-length"))
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or_default();
        if !(1..=65536).contains(&size) {
            return Ok(());
        }
        break (offset, size);
    };
    let present = buffer.len() - offset;
    buffer.resize(offset + size, 0);
    if present < size {
        stream.read_exact(&mut buffer[offset + present..])?;
    }
    let data: Value = serde_json::from_slice(&buffer[offset..]).unwrap_or_default();
    let result = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(90), async {
            match data["method"].as_str() {
                Some(
                    "discord_play" | "discord_state" | "discord_refresh" | "discord_next"
                    | "discord_stop" | "discord_like",
                ) => discord.call(player, ctx, &data).await,
                _ => player.integration_call(ctx, &data).await,
            }
        })
        .await
    });
    let result = match result {
        Ok(Ok(value)) => value,
        Ok(Err(error)) => json!({"error":error.to_string()}),
        Err(_) => json!({"error":"Плеер не ответил вовремя"}),
    }
    .to_string();
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
        result.len(),
        result
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use astra_plugin_sdk::testing::Harness;

    #[tokio::test]
    async fn timer_bridge_rejects_wrong_keys_and_reports_current_state() {
        let (player, _) = Player::new();
        let host = Harness::new(player.clone()).start().await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let ctx = host.ctx().clone();
        let runtime = tokio::runtime::Handle::current();
        let worker = std::thread::spawn(move || {
            let discord = crate::discord::Discord::new(address.port());
            for _ in 0..2 {
                let (stream, _) = listener.accept().unwrap();
                serve(stream, "Bearer test", &player, &ctx, &runtime, &discord).unwrap();
            }
        });
        let request = |token: &str| {
            let mut socket = TcpStream::connect(address).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let body = r#"{"method":"current"}"#;
            write!(socket, "POST /api HTTP/1.1\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            use std::io::{BufRead, BufReader};
            let mut reader = BufReader::new(socket);
            let mut headers = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                headers.push_str(&line);
                if let Some(value) = line.strip_prefix("Content-Length: ") {
                    length = value.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            headers + std::str::from_utf8(&body).unwrap()
        };
        assert!(request("fail").starts_with("HTTP/1.1 403"));
        let result = request("test");
        assert!(result.starts_with("HTTP/1.1 200"));
        let json: Value = serde_json::from_str(result.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(json["status"], "stopped");
        worker.join().unwrap();
        host.shutdown().await;
    }
}
