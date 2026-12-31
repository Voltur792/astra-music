use crate::{
    Service, Track,
    yandex::{Playlist, data_dir, text},
};
use reqwest::{
    blocking::Client,
    header::{COOKIE, HeaderValue},
};
use serde_json::{Value, json};
use std::{collections::HashSet, time::Duration};

type Result<T> = std::result::Result<T, String>;
const SIGN_IN: &str = "Войдите через VK, чтобы открыть музыку.";
const UNAVAILABLE: &str = "Не удалось получить ответ VK Музыки.";

pub(crate) fn site_url(kind: &str, id: &str, tracks: &[Track]) -> Result<String> {
    match kind {
        "mine" => Ok("https://vk.com/music?section=all".into()),
        "playlist" => {
            let mut fields = id.splitn(3, ':');
            let owner = fields
                .next()
                .and_then(|s| s.parse::<i64>().ok())
                .ok_or("Некорректный плейлист VK")?;
            let list = fields
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .ok_or("Некорректный плейлист VK")?;
            let mut url = format!("https://vk.com/music/playlist/{owner}_{list}");
            if let Some(hash) = fields.next().filter(|v| !v.is_empty()) {
                if !hash
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
                {
                    return Err("Некорректная ссылка VK".into());
                }
                url.push('_');
                url.push_str(hash);
            }
            Ok(url)
        }
        "track" => {
            let track = tracks
                .iter()
                .find(|t| t.service == Service::Vk && t.item().item_ref == id)
                .ok_or("Обновите список треков VK")?;
            if track.context_id == "mine" {
                return site_url("mine", "", tracks);
            }
            if let Some(playlist) = track.context_id.strip_prefix("playlist:") {
                return site_url("playlist", playlist, tracks);
            }
            Ok(search_url(track))
        }
        _ => Err("Неизвестный раздел VK".into()),
    }
}

pub(crate) fn search_url(track: &Track) -> String {
    let mut url = url::Url::parse("https://vk.com/music").unwrap();
    url.query_pairs_mut()
        .append_pair("section", "search")
        .append_pair("q", &format!("{} {}", track.artist, track.title));
    url.into()
}

#[derive(Clone)]
pub(crate) struct Vk {
    client: Client,
    host: &'static str,
    cookies: HeaderValue,
    owner: String,
}

fn cookie_header(jar: &Value, domain: &str) -> Option<HeaderValue> {
    let rows = jar[domain]["/"].as_object()?;
    let mut pairs = Vec::new();
    for (name, entry) in rows {
        let value = entry["value"].as_str()?;
        if !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
            || value.contains([';', '\r', '\n'])
            || value.is_empty()
        {
            continue;
        }
        pairs.push(format!("{name}={value}"));
    }
    if !pairs.iter().any(|pair| pair.starts_with("remixsid")) {
        return None;
    }
    let mut header = HeaderValue::from_str(&pairs.join("; ")).ok()?;
    header.set_sensitive(true);
    Some(header)
}

fn track(row: &Value) -> Option<Track> {
    let array = row.is_array();
    let id = text(if array { &row[0] } else { &row["id"] });
    let owner = text(if array { &row[1] } else { &row["owner_id"] });
    if id.parse::<u64>().is_err() || owner.parse::<i64>().is_err() {
        return None;
    }
    let label = |field: &Value| {
        html_escape::decode_html_entities(field.as_str().unwrap_or_default()).to_string()
    };
    let title = label(if array { &row[3] } else { &row["title"] });
    let artist = label(if array { &row[4] } else { &row["artist"] });
    let cover = label(if array { &row[14] } else { &row["coverUrl"] });
    let duration = if array { &row[5] } else { &row["duration"] };
    Some(Track {
        service: Service::Vk,
        track_id: id.clone(),
        title,
        artist,
        album: label(&row[19]["title"]),
        url: format!("https://vk.com/audio{owner}_{id}"),
        context_id: String::new(),
        extra: json!({"owner_id":owner}),
        cover_url: cover
            .split(',')
            .find(|s| !s.is_empty())
            .unwrap_or_default()
            .into(),
        duration_seconds: text(duration).parse::<f64>().unwrap_or_default().max(0.0),
    })
}

fn parse_rows(data: &Value, html: &str) -> Vec<Track> {
    let mut rows = Vec::new();
    if html.contains("data-audio=") {
        let document = scraper::Html::parse_fragment(html);
        let selector =
            scraper::Selector::parse(".CatalogBlock__itemsContainer [data-audio]").unwrap();
        for node in document.select(&selector) {
            if let Some(raw) = node.value().attr("data-audio")
                && let Ok(row) = serde_json::from_str(raw)
                && let Some(item) = track(&row)
            {
                rows.push(item);
            }
        }
    }
    for key in ["playlist", "playlistData"] {
        if let Some(items) = data[key]["list"].as_array() {
            rows.extend(items.iter().filter_map(track));
        }
    }
    let mut seen = HashSet::new();
    rows.retain(|t| seen.insert(t.item().item_ref));
    rows
}

impl Vk {
    pub(crate) fn has_session() -> bool {
        data_dir().is_ok_and(|dir| {
            dir.join("vk-session-v3.json").is_file() || dir.join("vk-cookies.json").is_file()
        })
    }

    pub fn connect() -> Result<Self> {
        static SESSION: std::sync::Mutex<Option<(std::time::Instant, Vk)>> =
            std::sync::Mutex::new(None);
        let dir = data_dir()?;
        let read = |file: &str| -> Result<Value> {
            let bytes = std::fs::read(dir.join(file)).map_err(|_| SIGN_IN)?;
            serde_json::from_slice(&bytes).map_err(|_| SIGN_IN.into())
        };
        let (jar, owner) = if dir.join("vk-session-v3.json").is_file() {
            let session = read("vk-session-v3.json")?;
            (session["cookies"].clone(), text(&session["owner"]))
        } else {
            (
                read("vk-cookies.json")?,
                text(&read("settings.json")?["vk"]["user_id"]),
            )
        };
        if let Some((started, session)) = SESSION.lock().unwrap().as_ref()
            && started.elapsed() < Duration::from_secs(300)
            && session.owner == owner
            && cookie_header(&jar, session.host).as_ref() == Some(&session.cookies)
        {
            return Ok(session.clone());
        }
        let session = Self::session(&jar, owner)?;
        *SESSION.lock().unwrap() = Some((std::time::Instant::now(), session.clone()));
        Ok(session)
    }

    pub(crate) fn session(jar: &Value, owner: String) -> Result<Self> {
        let client = Client::builder().https_only(true).redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5)).timeout(Duration::from_secs(12))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/132 Safari/537.36")
            .build().map_err(|_|UNAVAILABLE)?;
        let mut failure = SIGN_IN.to_string();
        for host in ["vk.com", "vk.ru"] {
            let Some(cookies) = cookie_header(jar, host) else {
                continue;
            };
            let response = client
                .get(format!("https://{host}/feed"))
                .header(COOKIE, cookies.clone())
                .send();
            let Ok(response) = response else {
                failure = UNAVAILABLE.into();
                continue;
            };
            if response.status().is_redirection() {
                continue;
            }
            if !response.status().is_success() {
                failure = format!("VK ответил HTTP {}", response.status().as_u16());
                continue;
            }
            let page = response.text().map_err(|_| UNAVAILABLE)?;
            if page.contains("login.vk.com/?act=login") && !page.contains("window.vk") {
                continue;
            }
            if owner.parse::<u64>().unwrap_or_default() == 0 {
                return Err(SIGN_IN.into());
            }
            return Ok(Self {
                client,
                host,
                cookies,
                owner,
            });
        }
        Err(failure)
    }

    fn request(&self, params: &[(&str, &str)]) -> Result<Value> {
        let base = format!("https://{}", self.host);
        let response = self
            .client
            .post(format!("{base}/al_audio.php"))
            .header(COOKIE, self.cookies.clone())
            .header("Referer", format!("{base}/music"))
            .header("X-Requested-With", "XMLHttpRequest")
            .form(params)
            .send()
            .map_err(|_| UNAVAILABLE)?;
        if !response.status().is_success() {
            return Err(format!("VK Музыка: HTTP {}", response.status().as_u16()));
        }
        let bytes = response.bytes().map_err(|_| UNAVAILABLE)?;
        let body = String::from_utf8_lossy(&bytes);
        let data = if body.contains('\u{fffd}') {
            encoding_rs::WINDOWS_1251.decode(&bytes).0
        } else {
            body
        };
        let body = data.trim_start().trim_start_matches("<!--");
        let mut value: Value = serde_json::from_str(body)
            .map_err(|_| "VK вернул страницу вместо каталога. Проверьте вход.")?;
        if value["payload"][0] != 0 && value["payload"][0] != "0" {
            return Err("VK не предоставил доступ к этому разделу музыки.".into());
        }
        Ok(value["payload"][1].take())
    }

    fn section(&self, section: &str, query: &str) -> Result<Value> {
        self.request(&[
            ("act", "section"),
            ("al", "1"),
            ("claim", "0"),
            ("is_layer", "0"),
            ("owner_id", &self.owner),
            ("section", section),
            ("q", query),
        ])
    }

    pub(crate) fn verify_music(&self) -> Result<()> {
        self.mine_preview().map(|_| ())
    }

    pub(crate) fn mine_preview(&self) -> Result<Vec<Track>> {
        let response = self.section("all", "")?;
        Ok(mine_rows(&response[1]))
    }

    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Track>> {
        if query.trim().is_empty() {
            return Err("Введите название или исполнителя".into());
        }
        let response = self.section("search", query)?;
        let mut items = parse_rows(&response[1], response[0].as_str().unwrap_or_default());
        items.truncate(limit);
        Ok(items)
    }

    pub fn mine(&self) -> Result<Vec<Track>> {
        self.mine_pages(|_, _| true)
    }

    pub fn mine_pages(
        &self,
        mut publish: impl FnMut(&[Track], bool) -> bool,
    ) -> Result<Vec<Track>> {
        let response = self.section("all", "")?;
        let mut page = &response[1];
        let mut more;
        let mut result = Vec::new();
        let mut seen = HashSet::new();
        let mut cursors = HashSet::new();
        for page_number in 0..100 {
            let items = mine_rows(page);
            result.extend(items.into_iter().filter(|t| seen.insert(t.item().item_ref)));
            let cursor = ["next_from", "nextFrom", "nextOffset"]
                .iter()
                .map(|k| text(&page[*k]))
                .find(|s| !s.is_empty());
            let Some(cursor) = cursor else { break };
            if !publish(&result, page_number == 0) {
                break;
            }
            let section = text(page.get("section_id").unwrap_or(&page["sectionId"]));
            if section.is_empty() || !cursors.insert(cursor.clone()) {
                return Err("VK не прислал следующую страницу. Попробуйте ещё раз.".into());
            }
            more = self.request(&[
                ("act", "load_catalog_section"),
                ("al", "1"),
                ("section_id", &section),
                ("start_from", &cursor),
            ])?;
            page = &more[1];
        }
        Ok(result)
    }

    pub fn playlists(&self) -> Result<Vec<Playlist>> {
        let response = self.request(&[
            ("act", "owner_playlists"),
            ("al", "1"),
            ("is_attach", "0"),
            ("offset", "0"),
            ("owner_id", &self.owner),
            ("isPlaylist", "true"),
        ])?;
        let rows = response[0].as_array().ok_or("VK не вернул плейлисты")?;
        Ok(rows
            .iter()
            .filter_map(|row| {
                let owner = text(row.get("owner_id").unwrap_or(&row["ownerId"]));
                let id = text(&row["id"]);
                if id.is_empty() || owner.is_empty() {
                    return None;
                }
                Some(Playlist {
                    id: format!(
                        "{owner}:{id}:{}",
                        text(row.get("access_hash").unwrap_or(&row["accessHash"]))
                    ),
                    title: html_escape::decode_html_entities(
                        row["title"].as_str().unwrap_or("Плейлист VK"),
                    )
                    .into_owned(),
                    count: row["size"]
                        .as_u64()
                        .or_else(|| row["totalCount"].as_u64())
                        .unwrap_or_default(),
                })
            })
            .collect())
    }

    pub fn playlist(&self, reference: &str) -> Result<Vec<Track>> {
        let mut parts = reference.splitn(3, ':');
        let owner = parts.next().unwrap_or_default();
        let id = parts.next().unwrap_or_default();
        let hash = parts.next().unwrap_or_default();
        if owner.parse::<i64>().is_err() || id.parse::<u64>().is_err() {
            return Err("Неверный ID плейлиста VK".into());
        }
        let context = if owner == self.owner {
            "my"
        } else if owner.starts_with('-') {
            "group_list"
        } else {
            "user_playlists"
        };
        let response = self.request(&[
            ("act", "load_section"),
            ("access_hash", hash),
            ("al", "1"),
            ("claim", "0"),
            ("context", context),
            ("from_id", owner),
            ("is_loading_all", "1"),
            ("is_preload", "0"),
            ("offset", "0"),
            ("owner_id", owner),
            ("playlist_id", id),
            ("type", "playlist"),
        ])?;
        Ok(response[0]["list"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(track)
            .map(|mut track| {
                track.context_id = format!("playlist:{reference}");
                track
            })
            .collect())
    }
}

fn mine_rows(data: &Value) -> Vec<Track> {
    let mut tracks = parse_rows(data, "");
    for track in &mut tracks {
        track.context_id = "mine".into();
    }
    tracks
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vk_tracks_keep_owner_and_cover() {
        let row = json!([
            7,
            -12,
            "",
            "A &amp; B",
            "Artist",
            120,
            0,
            0,
            0,
            0,
            0,
            0,
            "",
            "a/b/c/d/e/f",
            "https://img.userapi.com/cover.jpg"
        ]);
        let item = track(&row).unwrap().item();
        assert_eq!(item.item_ref, "-12_7");
        assert_eq!(item.title, "A & B");
        assert_eq!(item.artwork_url, "https://img.userapi.com/cover.jpg");
        let other = json!([7, 14, "", "B", "Artist", 88]);
        let rows = parse_rows(&json!({"playlist":{"list":[row.clone(),other,row]}}), "");
        assert_eq!(rows.len(), 2);
        assert!(
            site_url("track", "-12_7", &rows)
                .unwrap()
                .starts_with("https://vk.com/music?section=search&q=")
        );
        assert!(site_url("track", "-12_8", &rows).is_err());
        let mut mine = rows.clone();
        mine[0].context_id = "mine".into();
        assert_eq!(
            site_url("track", "-12_7", &mine).unwrap(),
            "https://vk.com/music?section=all"
        );
        mine[0].context_id = "playlist:-10:7:abc".into();
        assert_eq!(
            site_url("track", "-12_7", &mine).unwrap(),
            "https://vk.com/music/playlist/-10_7_abc"
        );
        assert!(site_url("playlist", "-10:7:../abc", &[]).is_err());
        assert_eq!(
            site_url("playlist", "-10:7:abc", &[]).unwrap(),
            "https://vk.com/music/playlist/-10_7_abc"
        );
    }

    #[test]
    #[ignore = "requires a saved VK session"]
    fn live_catalog() {
        let client = Vk::connect().unwrap();
        let hits = client.search("Династия", 20).unwrap();
        let lists = client.playlists().unwrap();
        if let Some(first) = lists.first() {
            println!(
                "playlist_tracks={}",
                client.playlist(&first.id).unwrap().len()
            );
        }
        let mine = client.mine().unwrap();
        println!(
            "search={} mine={} lists={} covers={}",
            hits.len(),
            mine.len(),
            lists.len(),
            mine.iter()
                .filter(|t| !t.item().artwork_url.is_empty())
                .count()
        );
    }
}
