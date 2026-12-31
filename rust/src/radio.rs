use crate::{Service, Track, yandex::data_dir};
use reqwest::blocking::{Client, Response};
use serde_json::{Value, json};
use std::{
    io::{self, Read, Seek, SeekFrom},
    net::{IpAddr, ToSocketAddrs},
    time::Duration,
};
use url::Url;

type Result<T> = std::result::Result<T, String>;

#[astra_plugin_sdk::astra::args]
pub struct RadioSearch {
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub country: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub offset: usize,
}

#[astra_plugin_sdk::astra::args]
pub struct Station {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub station_id: String,
    #[serde(default)]
    pub hls: bool,
}

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            !v.is_private()
                && !v.is_loopback()
                && !v.is_link_local()
                && !v.is_multicast()
                && !v.is_broadcast()
                && !v.is_documentation()
                && v.octets()[0] != 0
                && v.octets()[0] < 224
                && !(v.octets()[0] == 100 && (64..128).contains(&v.octets()[1]))
                && !(v.octets()[0] == 198 && (18..=19).contains(&v.octets()[1]))
        }
        IpAddr::V6(v) => v
            .to_ipv4_mapped()
            .map_or_else(|| v.segments()[0] & 0xe000 == 0x2000, |v| public(v.into())),
    }
}

fn url(input: &str) -> Result<Url> {
    let parsed = Url::parse(input).map_err(|_| "Неверная ссылка на радиостанцию")?;
    if input.len() > 4096
        || !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.fragment().is_some()
        || parsed
            .host_str()
            .is_none_or(|h| h == "localhost" || h.ends_with(".local") || h.ends_with(".localhost"))
    {
        return Err("Нужна публичная HTTP(S)-ссылка на радиостанцию".into());
    }
    if let Some(url::Host::Ipv4(ip)) = parsed.host()
        && !public(ip.into())
    {
        return Err("Локальные адреса недоступны".into());
    }
    if let Some(url::Host::Ipv6(ip)) = parsed.host()
        && !public(ip.into())
    {
        return Err("Локальные адреса недоступны".into());
    }
    Ok(parsed)
}

fn client() -> reqwest::blocking::ClientBuilder {
    Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("AstraMusic/3.0 (github.com/Voltur792/astra-music)")
}

fn station(raw: &Value) -> Result<Value> {
    let link = raw["url_resolved"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| raw["url"].as_str())
        .ok_or("Нет ссылки")?;
    let link = url(link)?;
    let id = raw["stationuuid"]
        .as_str()
        .or_else(|| raw["station_id"].as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("custom-{:x}", md5::compute(link.as_str())));
    let name = raw["name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("Радиостанция");
    Ok(
        json!({"station_id":id,"id":id,"name":name,"title":name,"url":link.as_str(),"country":raw["countrycode"].as_str().or_else(||raw["country"].as_str()).unwrap_or_default(),"tags":raw["tags"],"codec":raw["codec"],"bitrate":raw["bitrate"],"hls":raw["hls"]==true || link.path().to_lowercase().ends_with(".m3u8")}),
    )
}

pub fn search(args: RadioSearch) -> Result<Value> {
    let http = client()
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|_| "Ошибка подключения")?;
    for host in ["de1", "fi1", "nl1"] {
        let result = http
            .get(format!(
                "https://{host}.api.radio-browser.info/json/stations/search"
            ))
            .query(&[
                ("name", args.query.trim()),
                ("countrycode", &args.country.to_uppercase()),
                ("tag", args.tag.trim()),
                ("offset", &args.offset.min(100000).to_string()),
                ("limit", "50"),
                ("hidebroken", "true"),
                ("order", "votes"),
                ("reverse", "true"),
            ])
            .send()
            .and_then(|r| r.error_for_status())
            .and_then(|r| r.json::<Vec<Value>>());
        if let Ok(rows) = result {
            let mut seen = std::collections::HashSet::new();
            let stations = rows
                .iter()
                .filter_map(|row| station(row).ok())
                .filter(|s| seen.insert(s["url"].to_string()))
                .collect::<Vec<_>>();
            return Ok(json!({"stations":stations,"has_more":rows.len()==50,"offset":args.offset}));
        }
    }
    Err("Каталог радио недоступен. Можно открыть избранное или прямую ссылку.".into())
}

pub fn favorites() -> Result<Vec<Value>> {
    let path = data_dir()?.join("internet-radio.json");
    if !path.exists() {
        return Ok(vec![]);
    }
    let rows: Vec<Value> =
        serde_json::from_slice(&std::fs::read(path).map_err(|_| "Ошибка чтения избранного")?)
            .map_err(|_| "Ошибка чтения избранного")?;
    Ok(rows.iter().filter_map(|row| station(row).ok()).collect())
}

pub fn save(raw: &Value, remove: bool) -> Result<Vec<Value>> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap();
    let item = station(raw)?;
    let mut list = favorites()?;
    list.retain(|row| row["station_id"] != item["station_id"]);
    if !remove {
        if list.len() >= 500 {
            return Err("В избранном уже 500 станций".into());
        }
        list.push(item);
    }
    let path = data_dir()?.join("internet-radio.json");
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, json!(list).to_string())
        .and_then(|_| std::fs::rename(temp, path))
        .map_err(|_| "Не удалось сохранить избранное")?;
    Ok(list)
}

pub fn track(raw: &Value) -> Result<Track> {
    let item = station(raw)?;
    Ok(Track {
        service: Service::InternetRadio,
        track_id: item["station_id"].as_str().unwrap().into(),
        title: item["name"].as_str().unwrap().into(),
        artist: "Интернет-радио".into(),
        url: item["url"].as_str().unwrap().into(),
        extra: item,
        album: String::new(),
        context_id: String::new(),
        cover_url: String::new(),
        duration_seconds: 0.0,
    })
}

fn fetch(uri: &str) -> Result<Response> {
    let mut link = url(uri)?;
    for _ in 0..5 {
        let host = link.host_str().unwrap();
        let port = link.port_or_known_default().unwrap();
        let addresses = (host.trim_matches(['[', ']']), port)
            .to_socket_addrs()
            .map_err(|_| "Станция недоступна")?
            .collect::<Vec<_>>();
        if addresses.is_empty() || addresses.iter().any(|a| !public(a.ip())) {
            return Err("Нужен публичный адрес радиостанции".into());
        }
        let http = client()
            .resolve_to_addrs(host, &addresses)
            .build()
            .map_err(|_| "Ошибка подключения")?;
        let response = http
            .get(link.clone())
            .send()
            .map_err(|_| "Станция недоступна")?;
        if response.status().is_redirection() {
            let location = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or("Некорректная ссылка")?;
            link = url(link
                .join(location)
                .map_err(|_| "Некорректная ссылка")?
                .as_str())?;
        } else {
            return response
                .error_for_status()
                .map_err(|_| "Станция недоступна".into());
        }
    }
    Err("Слишком много перенаправлений".into())
}

pub struct Stream {
    response: Box<dyn Read + Send + Sync>,
    prefix: Vec<u8>,
    position: usize,
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.position < self.prefix.len() {
            let count = (&self.prefix[self.position..]).read(buf)?;
            self.position += count;
            return Ok(count);
        }
        let count = self.response.read(buf)?;
        if self.prefix.len() < 65536 && self.position == self.prefix.len() {
            self.prefix.extend_from_slice(&buf[..count]);
        }
        self.position += count;
        Ok(count)
    }
}

impl Seek for Stream {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let target = match from {
            SeekFrom::Start(n) => usize::try_from(n).ok(),
            SeekFrom::Current(n) => self.position.checked_add_signed(n as isize),
            SeekFrom::End(_) => None,
        };
        if let Some(pos) = target
            && (pos == self.position
                || (pos <= self.prefix.len() && self.position <= self.prefix.len()))
        {
            self.position = pos;
            return Ok(pos as u64);
        }
        Err(io::ErrorKind::Unsupported.into())
    }
}

pub fn stream(track: &Track) -> Result<rodio::Decoder<Stream>> {
    let response = fetch(&track.url)?;
    let hls = track.extra["hls"] == true
        || response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.to_lowercase().contains("mpegurl"));
    let response: Box<dyn Read + Send + Sync> = if hls {
        Box::new(Hls::new(response)?)
    } else {
        Box::new(response)
    };
    let input = Stream {
        response,
        position: 0,
        prefix: Vec::new(),
    };
    rodio::Decoder::builder()
        .with_data(input)
        .with_seekable(false)
        .build()
        .map_err(|_| "Не удалось распознать формат станции".into())
}

struct Hls {
    playlist: Url,
    segments: std::collections::VecDeque<Url>,
    current: Option<Response>,
    next: u64,
    ended: bool,
}

impl Hls {
    fn new(response: Response) -> Result<Self> {
        let mut hls = Self {
            playlist: response.url().clone(),
            segments: Default::default(),
            current: None,
            next: 0,
            ended: false,
        };
        hls.load(response)?;
        Ok(hls)
    }

    fn load(&mut self, mut response: Response) -> Result<()> {
        for _ in 0..3 {
            self.playlist = response.url().clone();
            let mut text = String::new();
            response
                .take(1024 * 1024 + 1)
                .read_to_string(&mut text)
                .map_err(|_| "Не удалось прочитать список HLS")?;
            if !text
                .trim_start_matches('\u{feff}')
                .trim_start()
                .starts_with("#EXTM3U")
                || text.len() > 1024 * 1024
            {
                return Err("Некорректный список HLS".into());
            }
            if text
                .lines()
                .any(|line| line.starts_with("#EXT-X-KEY:") && !line.contains("METHOD=NONE"))
            {
                return Err("Зашифрованные радиопотоки не поддерживаются".into());
            }
            let lines = text
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.starts_with('#'))
                .collect::<Vec<_>>();
            if lines.is_empty() {
                return Err("Список HLS пуст".into());
            }
            let resolve = |path: &str| -> Result<Url> {
                let link = self
                    .playlist
                    .join(path)
                    .map_err(|_| "Некорректная ссылка HLS")?;
                if link.origin() != self.playlist.origin() {
                    return Err("Сегмент HLS находится на другом сервере".into());
                }
                url(link.as_str())
            };
            if text.contains("#EXT-X-STREAM-INF:") {
                response = fetch(resolve(lines[0])?.as_str())?;
                continue;
            }
            self.ended = text.contains("#EXT-X-ENDLIST");
            let first = text
                .lines()
                .find_map(|s| {
                    s.strip_prefix("#EXT-X-MEDIA-SEQUENCE:")?
                        .trim()
                        .parse::<u64>()
                        .ok()
                })
                .unwrap_or_default();
            if self.next == 0 && !self.ended {
                self.next = first.saturating_add(lines.len().saturating_sub(3) as u64);
            }
            for (index, line) in lines.into_iter().enumerate() {
                let number = first.saturating_add(index as u64);
                if number >= self.next {
                    self.segments.push_back(resolve(line)?);
                    self.next = number.saturating_add(1);
                }
            }
            return Ok(());
        }
        Err("Слишком много вложенных списков HLS".into())
    }
}

impl Read for Hls {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let error = |s: String| io::Error::other(s);
        for _ in 0..15 {
            if let Some(response) = &mut self.current {
                let read = response.read(buf)?;
                if read > 0 {
                    return Ok(read);
                }
                self.current = None;
            }
            if let Some(segment) = self.segments.pop_front() {
                self.current = Some(fetch(segment.as_str()).map_err(error)?);
            } else if self.ended {
                return Ok(0);
            } else {
                std::thread::sleep(Duration::from_secs(1));
                self.load(fetch(self.playlist.as_str()).map_err(error)?)
                    .map_err(error)?;
            }
        }
        Err(io::ErrorKind::TimedOut.into())
    }
}
