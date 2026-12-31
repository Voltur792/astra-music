use crate::{Service, Track};
use reqwest::blocking::{Client, RequestBuilder};
use reqwest::header::{AUTHORIZATION, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::Read,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use url::Url;

const API: &str = "https://api.music.yandex.net";
const WAVE: &str = "/rotor/station/user:onyourwave";
const MAX_BYTES: u64 = 64 * 1024 * 1024;
type Result<T> = std::result::Result<T, String>;

#[derive(Deserialize)]
struct StreamInfo {
    host: String,
    path: String,
    ts: String,
    s: String,
}

#[derive(Clone)]
pub(crate) struct Yandex {
    http: Client,
    auth: HeaderValue,
}

#[derive(Serialize)]
pub(crate) struct Playlist {
    pub id: String,
    pub title: String,
    pub count: u64,
}

pub(crate) fn text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn track(row: &Value) -> Option<Track> {
    let id = text(&row["id"]);
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) || row["available"] == false {
        return None;
    }
    let title = match row["title"].as_array() {
        Some(names) => names
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", "),
        None => text(&row["title"]),
    };
    if title.is_empty() {
        return None;
    }
    let album = &row["albums"][0];
    let artist = row["artists"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a["name"].as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let cover = [
        &row["coverUri"],
        &row["cover_uri"],
        &album["coverUri"],
        &album["cover_uri"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .find(|s| !s.is_empty())
    .unwrap_or_default();
    Some(Track {
        service: Service::Yandex,
        title,
        track_id: id.clone(),
        artist: if artist.is_empty() {
            "Неизвестный исполнитель".into()
        } else {
            artist
        },
        album: text(&album["title"]),
        url: format!("https://music.yandex.ru/track/{id}"),
        context_id: String::new(),
        extra: json!({"album_id":text(&album["id"])}),
        cover_url: cover.into(),
        duration_seconds: row["durationMs"]
            .as_f64()
            .or_else(|| row["duration_ms"].as_f64())
            .unwrap_or_default()
            .max(0.0)
            / 1000.0,
    })
}

fn playlist_path(input: &str) -> Result<String> {
    let input = input.trim();
    let invalid = || "Неверная ссылка на плейлист Яндекс Музыки".to_owned();
    let url = Url::parse(input).ok();
    let mut path = input;
    if let Some(url) = &url
        && url.scheme() != "owner"
    {
        if url.scheme() != "https"
            || !matches!(url.host_str(), Some("music.yandex.ru" | "music.yandex.com"))
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(invalid());
        }
        path = url.path().trim_end_matches('/');
    }
    let fields = path.split('/').collect::<Vec<_>>();
    let (owner, id) = match fields.as_slice() {
        ["", "playlists", id] => ("", *id),
        ["", "users", owner, "playlists", id] => (*owner, *id),
        [id] if id.starts_with("owner:") => id[6..].split_once(':').ok_or_else(invalid)?,
        [id] => ("me", *id),
        _ => return Err(invalid()),
    };
    if id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
    {
        return Ok(format!("/playlist/{}", id.to_ascii_lowercase()));
    }
    if owner.is_empty()
        || owner.len() > 100
        || matches!(owner, "." | "..")
        || !owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.@-".contains(&b))
        || id.is_empty()
        || id.len() > 20
        || !id.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(invalid());
    }
    Ok(format!("/users/{owner}/playlists/{id}"))
}

fn failure() -> String {
    "Яндекс Музыка не ответила. Повторите попытку.".into()
}

pub(crate) fn user_data() -> Option<PathBuf> {
    let path = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    #[cfg(windows)]
    return path("APPDATA").or_else(|| path("USERPROFILE").map(|p| p.join("AppData/Roaming")));
    #[cfg(target_os = "linux")]
    return path("XDG_DATA_HOME").or_else(|| path("HOME").map(|p| p.join(".local/share")));
    #[cfg(target_os = "macos")]
    return path("HOME").map(|p| p.join("Library/Application Support"));
}

pub(crate) fn data_dir() -> Result<PathBuf> {
    std::env::var_os("ASTRA_MUSIC_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| user_data().map(|dir| dir.join("music-controller")))
        .ok_or_else(|| "Не найдена папка настроек Astra Music".into())
}

impl Yandex {
    pub fn connect() -> Result<Self> {
        let dir = data_dir()?;
        let settings = std::fs::read(dir.join("settings.json"))
            .map_err(|_| "Нет сохранённого подключения Яндекс Музыки")?;
        let settings: Value =
            serde_json::from_slice(&settings).map_err(|_| "Ошибка чтения настроек Astra Music")?;
        Self::from_token(settings["yandex"]["token"].as_str().unwrap_or_default())
    }

    pub(crate) fn from_token(token: &str) -> Result<Self> {
        let token = token.trim().trim_matches(['"', '\'']);
        let token = token
            .split_once(' ')
            .filter(|(p, _)| p.eq_ignore_ascii_case("oauth") || p.eq_ignore_ascii_case("bearer"))
            .map_or(token, |(_, t)| t.trim());
        if token.is_empty() {
            return Err("Подключите Яндекс Музыку в настройках Astra Music".into());
        }
        let mut auth = HeaderValue::from_str(&format!("OAuth {token}"))
            .map_err(|_| "Неверный формат токена")?;
        auth.set_sensitive(true);
        static HTTP: std::sync::OnceLock<Client> = std::sync::OnceLock::new();
        if let Some(http) = HTTP.get() {
            return Ok(Self {
                http: http.clone(),
                auth,
            });
        }
        let http = Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(4))
            .timeout(Duration::from_secs(12))
            .build()
            .map_err(|_| failure())?;
        let _ = HTTP.set(http.clone());
        Ok(Self { http, auth })
    }

    pub(crate) fn verify(&self) -> Result<()> {
        self.account_id().map(|_| ())
    }

    fn get(&self, path: &str) -> RequestBuilder {
        self.http
            .get(format!("{API}{path}"))
            .header(AUTHORIZATION, self.auth.clone())
            .header("X-Yandex-Music-Client", "AstraMusic/1")
    }

    fn result(request: RequestBuilder) -> Result<Value> {
        let response = request.send().map_err(|_| failure())?;
        match response.status().as_u16() {
            401 | 403 => {
                return Err(
                    "Яндекс Музыка отклонила подключение. Проверьте аккаунт и подписку.".into(),
                );
            }
            429 => return Err("Яндекс временно ограничил запросы. Повторите позже.".into()),
            200..=299 => {}
            code => return Err(format!("Яндекс Музыка ответила HTTP {code}")),
        }
        let mut body: Value = response.json().map_err(|_| failure())?;
        body.get_mut("result").map(Value::take).ok_or_else(failure)
    }

    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Track>> {
        if query.trim().is_empty() {
            return Err("Введите название или исполнителя".into());
        }
        let result = Self::result(self.get("/search").query(&[
            ("text", query),
            ("type", "track"),
            ("page", "0"),
            ("nocorrect", "false"),
        ]))?;
        Ok(result["tracks"]["results"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(track)
            .take(limit)
            .collect())
    }

    pub fn artist(&self, name: &str, limit: usize) -> Result<Value> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 200 {
            return Err("Укажите исполнителя".into());
        }
        let result = Self::result(self.get("/search").query(&[
            ("text", name),
            ("type", "artist"),
            ("page", "0"),
        ]))?;
        let rows = result["artists"]["results"]
            .as_array()
            .ok_or("Исполнитель не найден")?;
        let normalized = |s: &str| {
            s.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase()
        };
        let exact = rows
            .iter()
            .filter(|row| normalized(&text(&row["name"])) == normalized(name))
            .collect::<Vec<_>>();
        if exact.len() != 1 {
            return Ok(
                json!({"needs_artist_choice":true,"candidates":rows.iter().take(10).map(|row|json!({"artist_id":text(&row["id"]),"name":row["name"]})).collect::<Vec<_>>() }),
            );
        }
        let id = text(&exact[0]["id"]);
        if id.parse::<u64>().is_err() {
            return Err("Неверный ID исполнителя".into());
        }
        let info = Self::result(self.get(&format!("/artists/{id}/brief-info")))?;
        let mut seen = std::collections::HashSet::new();
        let tracks = info["popularTracks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| {
                row["artists"]
                    .as_array()
                    .is_some_and(|artists| artists.iter().any(|a| text(&a["id"]) == id))
            })
            .filter_map(track)
            .filter(|t| seen.insert(t.track_id.clone()))
            .take(limit)
            .collect::<Vec<_>>();
        Ok(
            json!({"service":"yandex","artist":name,"artist_id":id,"count":tracks.len(),"tracks":tracks}),
        )
    }

    pub fn selection(&self, ids: &str) -> Result<Vec<Track>> {
        let rows: Vec<Value> = serde_json::from_str(ids).map_err(|_| "Нужен список ID треков")?;
        if rows.is_empty() || rows.len() > 100 {
            return Err("Нужно от 1 до 100 треков".into());
        }
        let mut seen = std::collections::HashSet::new();
        let mut ids = Vec::new();
        for row in rows {
            let raw = text(&row);
            let mut fields = raw.split(':');
            let valid =
                |s: &str| !s.is_empty() && s.len() <= 24 && s.bytes().all(|b| b.is_ascii_digit());
            let id = fields.next().unwrap();
            if !valid(id) || fields.next().is_some_and(|s| !valid(s)) || fields.next().is_some() {
                return Err("Неверный ID трека".into());
            }
            if seen.insert(id.to_owned()) {
                ids.push(id.to_owned());
            }
        }
        let mut items = std::collections::HashMap::new();
        for batch in ids.chunks(50) {
            let rows = Self::result(self.get("/tracks").query(&[("trackIds", batch.join(","))]))?;
            for item in rows.as_array().into_iter().flatten().filter_map(track) {
                items.insert(item.track_id.clone(), item);
            }
        }
        ids.iter()
            .map(|id| {
                items
                    .remove(id)
                    .ok_or_else(|| "Не удалось проверить все треки".into())
            })
            .collect()
    }

    pub fn create_playlist(&self, title: &str, ids: &str) -> Result<Value> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let title = title.trim();
        if !(1..=100).contains(&title.chars().count()) {
            return Err("Укажите название плейлиста".into());
        }
        let uid = self.account_id()?;
        let items = self.selection(ids)?;
        let entries = items
            .iter()
            .map(|item| {
                let album = text(&item.extra["album_id"]);
                if album.parse::<u64>().is_err() {
                    return Err("Не удалось проверить альбом".to_string());
                }
                Ok(json!({"id":item.track_id,"albumId":album}))
            })
            .collect::<Result<Vec<_>>>()?;
        let key = format!(
            "{:x}",
            md5::compute(
                json!([
                    uid,
                    title,
                    items.iter().map(|t| &t.track_id).collect::<Vec<_>>()
                ])
                .to_string()
            )
        );
        let _lock = LOCK.lock().unwrap();
        let path = data_dir()?.join("playlist-creation-v3.json");
        let mut saved: Value = if path.exists() {
            serde_json::from_slice(&std::fs::read(&path).map_err(|_| failure())?)
                .map_err(|_| failure())?
        } else {
            json!({})
        };
        if let Some(old) = saved.get(&key) {
            return Ok(old.clone());
        }
        let mut save = |result: Value| -> Result<Value> {
            saved[&key] = result.clone();
            let pending = path.with_extension("tmp");
            std::fs::write(&pending, saved.to_string()).map_err(|_| failure())?;
            std::fs::rename(pending, &path).map_err(|_| failure())?;
            Ok(result)
        };
        let unknown = save(
            json!({"success":false,"status":"unknown","message":"Проверьте плейлист перед повторным запросом"}),
        )?;
        let base = format!("{API}/users/{uid}/playlists");
        let post = |path: &str| {
            self.http
                .post(format!("{base}/{path}"))
                .header(AUTHORIZATION, self.auth.clone())
        };
        let created =
            Self::result(post("create").form(&[("title", title), ("visibility", "private")]))?;
        let kind = text(&created["kind"]);
        if kind.parse::<u64>().is_err() {
            return Ok(unknown);
        }
        let mut partial = save(
            json!({"success":false,"created":true,"status":"partial","playlist_id":kind,"url":format!("https://music.yandex.ru/users/{uid}/playlists/{kind}")}),
        )?;
        let diff = json!([{"op":"insert","at":0,"tracks":entries}]).to_string();
        let revision = text(&created["revision"]);
        let changed = Self::result(post(&format!("{kind}/change")).form(&[
            (
                "revision",
                if revision.is_empty() { "1" } else { &revision },
            ),
            ("diff", &diff),
        ]));
        if changed.is_ok()
            && let Ok(rows) = self.playlist(&format!("owner:{uid}:{kind}"))
            && rows
                .iter()
                .map(|t| &t.track_id)
                .eq(items.iter().map(|t| &t.track_id))
        {
            partial["success"] = json!(true);
            partial["status"] = json!("created");
            partial["track_count"] = json!(items.len());
            return save(partial);
        }
        Ok(partial)
    }

    pub fn single(&self, id: &str) -> Result<Track> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Err("Неверный ID трека".into());
        }
        let rows = Self::result(
            self.get("/tracks")
                .query(&[("trackIds", id), ("format", "json")]),
        )?;
        track(&rows[0]).ok_or_else(|| "Трек недоступен".into())
    }

    pub(crate) fn account_id(&self) -> Result<String> {
        let account = Self::result(self.get("/account/status"))?;
        let uid = text(&account["account"]["uid"]);
        if uid.is_empty() || !uid.bytes().all(|b| b.is_ascii_digit()) {
            return Err("Яндекс не распознал сохранённый аккаунт".into());
        }
        Ok(uid)
    }

    pub fn like(&self, id: &str) -> Result<()> {
        let uid = self.account_id()?;
        let path = format!("{API}/users/{uid}/likes/tracks/add-multiple");
        let request = self
            .http
            .post(path)
            .header(AUTHORIZATION, self.auth.clone())
            .header("X-Yandex-Music-Client", "AstraMusic/1")
            .form(&[("track-ids", id)]);
        Self::result(request)?;
        Ok(())
    }

    pub fn playlists(&self) -> Result<Vec<Playlist>> {
        let uid = self.account_id()?;
        let rows = Self::result(self.get(&format!("/users/{uid}/playlists/list")))?;
        Ok(rows
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| {
                let id = text(&row["kind"]);
                if id.is_empty() {
                    return None;
                }
                Some(Playlist {
                    id: format!("owner:{uid}:{id}"),
                    title: text(&row["title"]),
                    count: row["trackCount"]
                        .as_u64()
                        .or_else(|| row["track_count"].as_u64())
                        .unwrap_or_default(),
                })
            })
            .collect())
    }

    pub fn playlist(&self, id: &str) -> Result<Vec<Track>> {
        let result = Self::result(self.get(&playlist_path(id)?))?;
        let entries = result["list"]
            .as_array()
            .filter(|v| !v.is_empty())
            .or_else(|| result["tracks"].as_array())
            .ok_or("Плейлист пуст")?;
        let rows: Vec<_> = entries
            .iter()
            .take(5000)
            .map(|row| row.get("track").unwrap_or(row))
            .collect();
        let mut ids = rows
            .iter()
            .filter(|row| row["title"].is_null())
            .map(|row| text(&row["id"]))
            .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids.dedup();
        let mut resolved = std::collections::HashMap::new();
        for batch in ids.chunks(50) {
            let full = Self::result(
                self.get("/tracks")
                    .query(&[("trackIds", batch.join(",")), ("format", "json".into())]),
            )?;
            for item in full.as_array().into_iter().flatten().filter_map(track) {
                resolved.insert(item.track_id.clone(), item);
            }
        }
        Ok(rows
            .into_iter()
            .filter(|r| r["available"] != false)
            .filter_map(|row| track(row).or_else(|| resolved.get(&text(&row["id"])).cloned()))
            .collect())
    }

    pub fn wave(&self, previous: &str) -> Result<Vec<Track>> {
        let mut request = self.get(&format!("{WAVE}/tracks"));
        if !previous.is_empty() {
            request = request.query(&[("queue", previous)]);
        }
        let result = Self::result(request)?;
        let batch = text(&result["batchId"]);
        let tracks: Vec<_> = result["sequence"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| {
                let mut item = track(&row["track"])?;
                item.context_id.clone_from(&batch);
                Some(item)
            })
            .collect();
        if tracks.is_empty() {
            return Err("Моя волна пока не вернула треки".into());
        }
        Ok(tracks)
    }

    fn stream_info(&self, id: &str) -> Result<StreamInfo> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Err("Неверный ID трека".into());
        }
        let info = Self::result(self.get(&format!("/tracks/{id}/download-info")))?;
        let option = info
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| row["preview"] != true && row["codec"] == "mp3")
            .max_by_key(|row| row["bitrateInKbps"].as_u64().unwrap_or_default())
            .ok_or("Яндекс не предоставил полный MP3-поток для этого трека")?;
        let link = Url::parse(option["downloadInfoUrl"].as_str().ok_or_else(failure)?)
            .map_err(|_| failure())?;
        if link.scheme() != "https"
            || link.host_str() != Some("api.music.yandex.net")
            || link.port().is_some()
        {
            return Err(failure());
        }
        let response = self
            .http
            .get(link)
            .header(AUTHORIZATION, self.auth.clone())
            .header("X-Yandex-Music-Client", "AstraMusic/1")
            .send()
            .map_err(|_| failure())?;
        if !response.status().is_success() {
            return Err(format!(
                "Яндекс Музыка: информация о потоке HTTP {}",
                response.status().as_u16()
            ));
        }
        quick_xml::de::from_reader(std::io::BufReader::new(response.take(64 * 1024)))
            .map_err(|_| failure())
    }

    /// Keep the service's short-lived playback address and decoder input out of UI responses.
    pub fn audio(&self, id: &str) -> Result<Vec<u8>> {
        let info = self.stream_info(id)?;
        let path = info.path.strip_prefix('/').ok_or_else(failure)?;
        if !info.host.ends_with(".yandex.net")
            || !info
                .host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-".contains(&c))
            || !info
                .ts
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
            || info.ts.is_empty()
        {
            return Err(failure());
        }
        let signature = md5::compute(format!("XGRlBW9FXlekgbPrRHuSiA{path}{}", info.s));
        let url = format!(
            "https://{}/get-mp3/{signature:x}/{}/{path}",
            info.host, info.ts
        );
        let media = Client::builder()
            .https_only(true)
            .connect_timeout(Duration::from_secs(4))
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() < 5
                    && attempt
                        .url()
                        .host_str()
                        .is_some_and(|host| host.ends_with(".yandex.net"))
                {
                    attempt.follow()
                } else {
                    attempt.stop()
                }
            }))
            .build()
            .map_err(|_| failure())?;
        let response = media
            .get(url)
            .timeout(Duration::from_secs(30))
            .send()
            .map_err(|_| failure())?;
        if !response.status().is_success() {
            return Err(format!(
                "Яндекс Музыка: поток HTTP {}",
                response.status().as_u16()
            ));
        }
        let mut bytes = Vec::new();
        response
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| failure())?;
        if bytes.is_empty() || bytes.len() as u64 > MAX_BYTES {
            return Err("Недоступный или слишком большой поток".into());
        }
        Ok(bytes)
    }

    pub fn feedback(&self, item: &Track, event: &str, seconds: f64) {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64();
        let mut data = json!({"type":event,"timestamp":timestamp});
        if event == "radioStarted" {
            data["from"] = json!("web-radio");
        } else {
            data["trackId"] = json!(item.track_id);
        }
        if matches!(event, "skip" | "trackFinished") {
            data["totalPlayedSeconds"] = json!(seconds.max(0.001));
        }
        let _ = self
            .http
            .post(format!("{API}{WAVE}/feedback"))
            .header(AUTHORIZATION, self.auth.clone())
            .header("X-Yandex-Music-Client", "AstraMusic/1")
            .query(&[("batch-id", &item.context_id)])
            .json(&data)
            .send();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn playlist_links_and_metadata() {
        assert_eq!(
            playlist_path("https://music.yandex.ru/users/test/playlists/8?x=1").unwrap(),
            "/users/test/playlists/8"
        );
        assert!(playlist_path("https://music.yandex.ru.evil.org/users/test/playlists/8").is_err());
        assert!(playlist_path("owner:..:9").is_err());
        let row = json!({"id":7,"title":["A","B"],"artists":[{"name":"C"}],"albums":[{"coverUri":"avatars.yandex.net/a/%%"}],"durationMs":1234});
        let item = track(&row).unwrap().item();
        assert_eq!(item.artwork_url, "https://avatars.yandex.net/a/200x200");
        assert_eq!(item.duration_seconds, 1.234);
    }

    #[test]
    #[ignore = "requires an authenticated account"]
    fn live_catalog() {
        let client = Yandex::connect().unwrap();
        let hits = client.search("Династия", 10).unwrap();
        let playlists = client.playlists().unwrap();
        let wave = client.wave("").unwrap();
        println!(
            "search={} playlists={} wave={} covers={}",
            hits.len(),
            playlists.len(),
            wave.len(),
            wave.iter()
                .filter(|track| !track.item().artwork_url.is_empty())
                .count()
        );
        for list in playlists.iter().filter(|p| p.count > 0) {
            println!(
                "playlist_tracks={:?}",
                client.playlist(&list.id).map(|p| p.len())
            );
        }
        let info = client.stream_info(&wave[0].track_id).unwrap();
        assert!(info.host.ends_with(".yandex.net"));
    }
}
