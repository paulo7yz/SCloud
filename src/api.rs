//! Client for the unofficial SoundCloud API (api-v2.soundcloud.com).
//!
//! client_id is taken from the site's JS bundle (yt-dlp and other clients do the same),
//! cached on disk and refreshed automatically when the API answers 401/403.

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

const API: &str = "https://api-v2.soundcloud.com";
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                  (KHTML, like Gecko) Chrome/131.0 Safari/537.36";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    #[serde(default)]
    pub id: Option<u64>,
    #[serde(default)]
    pub username: String,
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Format {
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub mime_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Transcoding {
    pub url: String,
    #[serde(default)]
    pub snipped: bool,
    pub format: Format,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Media {
    #[serde(default)]
    pub transcodings: Vec<Transcoding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrewLiker {
    pub username: String,
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CrewLikeItem {
    pub track: Track,
    pub likers: Vec<CrewLiker>,
}

#[derive(Debug, Clone)]
pub struct FeedItem {
    pub track: Track,
    pub is_repost: bool,
    pub actor: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SduiSection {
    pub title: String,
    pub items: Vec<CrewLikeItem>,
}

#[derive(Debug, Clone, Default)]
pub struct HomeSdui {
    pub crew_likes: Vec<CrewLikeItem>,
    pub extra_sections: Vec<SduiSection>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub id: u64,
    pub title: Option<String>,
    pub user: Option<User>,
    #[serde(default)]
    pub duration: u64,
    pub full_duration: Option<u64>,
    pub artwork_url: Option<String>,
    /// track waveform (JSON with amplitudes), drawn instead of a plain progress bar
    pub waveform_url: Option<String>,
    pub permalink_url: Option<String>,
    pub policy: Option<String>,
    #[serde(default)]
    pub media: Media,
    pub track_authorization: Option<String>,
    pub playback_count: Option<u64>,
    pub likes_count: Option<u64>,
    pub reposts_count: Option<u64>,
    pub comment_count: Option<u64>,
    pub genre: Option<String>,
}

impl Track {
    /// False for stub track objects (`{ "id": ... }`) returned in stations and playlists.
    pub fn is_hydrated(&self) -> bool {
        self.title.is_some()
    }

    pub fn title(&self) -> String {
        fix_text(self.title.as_deref().unwrap_or("Sem título"))
    }

    pub fn artist(&self) -> String {
        fix_text(self.user.as_ref().map(|u| u.username.as_str()).unwrap_or(""))
    }

    /// Go+ track: without a subscription only a 30-second preview is available.
    pub fn is_preview(&self) -> bool {
        self.policy.as_deref() == Some("SNIP")
            || (!self.media.transcodings.is_empty() && self.media.transcodings.iter().all(|t| t.snipped))
    }

    /// Whether the track has a DRM-free stream that can be played.
    pub fn is_playable(&self) -> bool {
        self.media
            .transcodings
            .iter()
            .any(|t| t.format.protocol == "progressive" || t.format.protocol == "hls")
    }

    /// Artwork of the requested size ("t67x67", "t300x300", "t500x500"), otherwise the uploader's avatar.
    pub fn artwork(&self, size: &str) -> Option<String> {
        self.artwork_url
            .clone()
            .or_else(|| self.user.as_ref().and_then(|u| u.avatar_url.clone()))
            .map(|u| u.replace("-large.", &format!("-{size}.")))
    }
}

/// Merge "и + breve" → "й", "е + diaeresis" → "ё": egui's font does not render combining marks.
fn fix_text(s: &str) -> String {
    s.replace("\u{438}\u{306}", "й")
        .replace("\u{418}\u{306}", "Й")
        .replace("\u{435}\u{308}", "ё")
        .replace("\u{415}\u{308}", "Ё")
        .replace('\u{306}', "")
        .replace('\u{308}', "")
}

pub struct SearchPage {
    pub tracks: Vec<Track>,
    pub next_offset: Option<u32>,
}

const DEFAULT_APP_VERSION: &str = "1797597402";

pub struct Client {
    http: reqwest::blocking::Client,
    client_id: Mutex<Option<String>>,
    app_version: Mutex<Option<String>>,
    /// SoundCloud account token (after sign-in)
    oauth: Mutex<Option<String>>,
}

fn null_as_zero<'de, D>(d: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<u64>::deserialize(d)?.unwrap_or(0))
}

fn null_as_empty<'de, D>(d: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

/// Public profile summary of any SoundCloud user.
#[derive(Debug, Clone, Deserialize)]
pub struct UserProfile {
    pub id: u64,
    #[serde(default, deserialize_with = "null_as_empty")]
    pub username: String,
    pub full_name: Option<String>,
    pub avatar_url: Option<String>,
    pub description: Option<String>,
    pub city: Option<String>,
    pub country_code: Option<String>,
    #[serde(default, deserialize_with = "null_as_zero")]
    pub followers_count: u64,
    #[serde(default, deserialize_with = "null_as_zero")]
    pub followings_count: u64,
    #[serde(default, deserialize_with = "null_as_zero")]
    pub track_count: u64,
    #[serde(default, deserialize_with = "null_as_zero")]
    pub playlist_count: u64,
    #[serde(default, deserialize_with = "null_as_zero")]
    pub likes_count: u64,
    #[serde(default, deserialize_with = "null_as_zero")]
    pub reposts_count: u64,
}

/// Playlist, Album, or Station summary item.
#[derive(Debug, Clone)]
pub struct CollectionItem {
    pub id: u64,
    pub urn: String,
    pub title: String,
    pub artwork_url: Option<String>,
    pub creator: String,
    pub creator_id: Option<u64>,
    pub track_count: usize,
    pub is_album: bool,
    pub is_station: bool,
    pub tracks: Vec<Track>,
}

/// Profile of the signed-in user.
#[derive(Debug, Clone, Deserialize)]
pub struct Me {
    pub id: u64,
    #[serde(default)]
    pub username: String,
    pub avatar_url: Option<String>,
}

fn cache_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("scloud").join("client_id.txt"))
}

fn app_version_cache_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("scloud").join("app_version.txt"))
}

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

impl Client {
    pub fn new() -> Self {
        let http = reqwest::blocking::Client::builder()
            .user_agent(UA)
            .timeout(Duration::from_secs(20))
            .build()
            .expect("não foi possível criar o cliente HTTP");
        let cached = cache_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| s.len() == 32);
        let cached_av = app_version_cache_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()));
        Self {
            http,
            client_id: Mutex::new(cached),
            app_version: Mutex::new(cached_av),
            oauth: Mutex::new(None),
        }
    }

    fn app_version(&self) -> String {
        if let Some(av) = self.app_version.lock().unwrap().clone() {
            return av;
        }
        if let Ok(html) = self
            .http
            .get("https://soundcloud.com/")
            .send()
            .and_then(|r| r.text())
        {
            if let Ok(re) = Regex::new(r#"__sc_version\s*=\s*"(\d+)""#) {
                if let Some(c) = re.captures(&html) {
                    let av = c[1].to_string();
                    if let Some(p) = app_version_cache_path() {
                        let _ = std::fs::create_dir_all(p.parent().unwrap());
                        let _ = std::fs::write(p, &av);
                    }
                    *self.app_version.lock().unwrap() = Some(av.clone());
                    return av;
                }
            }
        }
        DEFAULT_APP_VERSION.to_string()
    }

    fn client_id(&self) -> Result<String, String> {
        let cached = self.client_id.lock().unwrap().clone();
        match cached {
            Some(id) => Ok(id),
            None => self.refresh_client_id(),
        }
    }

    /// Extract client_id from the JS scripts of the soundcloud.com home page.
    fn refresh_client_id(&self) -> Result<String, String> {
        let html = self
            .http
            .get("https://soundcloud.com/")
            .send()
            .and_then(|r| r.text())
            .map_err(err)?;

        let script_re =
            Regex::new(r#"<script[^>]+src="(https://a-v2\.sndcdn\.com/assets/[^"]+\.js)""#).unwrap();
        let id_re = Regex::new(r#"client_id\s*[:=]\s*"?([a-zA-Z0-9]{32})"#).unwrap();

        let scripts: Vec<String> = script_re.captures_iter(&html).map(|c| c[1].to_string()).collect();

        // client_id usually sits in one of the last bundles
        for url in scripts.iter().rev() {
            let Ok(js) = self.http.get(url).send().and_then(|r| r.text()) else {
                continue;
            };
            if let Some(c) = id_re.captures(&js) {
                let id = c[1].to_string();
                if let Some(p) = cache_path() {
                    let _ = std::fs::create_dir_all(p.parent().unwrap());
                    let _ = std::fs::write(p, &id);
                }
                *self.client_id.lock().unwrap() = Some(id.clone());
                return Ok(id);
            }
        }
        Err("Não foi possível obter o client_id do soundcloud.com".into())
    }

    pub fn set_token(&self, token: Option<String>) {
        *self.oauth.lock().unwrap() = token;
    }

    fn get_json(&self, url: &str, query: &[(&str, String)]) -> Result<serde_json::Value, String> {
        self.request(reqwest::Method::GET, url, query, None)
    }

    /// Any api-v2 request: client_id in the query, the account token (if signed in) in a header.
    fn request(
        &self,
        method: reqwest::Method,
        url: &str,
        query: &[(&str, String)],
        body: Option<serde_json::Value>,
    ) -> Result<serde_json::Value, String> {
        for attempt in 0..2 {
            let id = self.client_id()?;
            let mut req = self
                .http
                .request(method.clone(), url)
                .query(query)
                .query(&[("client_id", id.as_str())]);
            let token = self.oauth.lock().unwrap().clone();
            if let Some(tok) = token {
                req = req.header("Authorization", format!("OAuth {tok}"));
            }
            let write = method != reqwest::Method::GET;
            if write {
                // SoundCloud only accepts write requests that look like they come from the site
                req = req
                    .header("Origin", "https://soundcloud.com")
                    .header("Referer", "https://soundcloud.com/")
                    .header("Accept", "application/json, text/javascript, */*; q=0.01");
            }
            match &body {
                Some(b) => req = req.json(b),
                None if write => req = req.header("Content-Type", "application/json").body(Vec::new()),
                None => {}
            }
            let resp = req.send().map_err(err)?;
            let status = resp.status();
            // for reads, 401/403 usually means "client_id expired": fetch a new one and retry
            if (status.as_u16() == 401 || status.as_u16() == 403) && attempt == 0 && !write {
                // client_id may have expired: fetch a new one and retry
                *self.client_id.lock().unwrap() = None;
                continue;
            }
            if status.as_u16() == 401 {
                return Err("401: sua sessão do SoundCloud expirou — entre novamente".into());
            }
            if !status.is_success() {
                let body = resp.text().unwrap_or_default();
                let hint = if body.contains("datadome") || body.contains("captcha") {
                    " (proteção anti-bot do SoundCloud)"
                } else {
                    ""
                };
                return Err(format!("SoundCloud respondeu {status}{hint}"));
            }
            let text = resp.text().map_err(err)?;
            if text.trim().is_empty() {
                return Ok(serde_json::Value::Null);
            }
            return serde_json::from_str(&text).map_err(err);
        }
        Err("Erro de autorização na API do SoundCloud".into())
    }

    // ---------- account ----------

    pub fn me(&self) -> Result<Me, String> {
        let v = self.get_json(&format!("{API}/me"), &[])?;
        serde_json::from_value(v).map_err(err)
    }

    /// User playlists: (id, title, tracks). For long playlists SoundCloud only returns
    /// the first tracks in full; the rest are fetched by id in batches.
    pub fn my_playlists(&self, user_id: u64) -> Result<Vec<(u64, String, Vec<Track>)>, String> {
        let v = self.get_json(
            &format!("{API}/users/{user_id}/playlists"),
            &[("limit", "50".to_string()), ("linked_partitioning", "1".to_string())],
        )?;
        let mut out = Vec::new();
        for p in v["collection"].as_array().cloned().unwrap_or_default() {
            let Some(id) = p["id"].as_u64() else { continue };
            let title = p["title"].as_str().unwrap_or("Playlist").to_string();
            let items = p["tracks"].as_array().cloned().unwrap_or_default();
            let ids: Vec<u64> = items.iter().filter_map(|t| t["id"].as_u64()).collect();
            let mut full: std::collections::HashMap<u64, Track> = items
                .iter()
                .filter(|t| t["title"].is_string())
                .filter_map(|t| serde_json::from_value::<Track>(t.clone()).ok())
                .map(|t| (t.id, t))
                .collect();
            let missing: Vec<u64> = ids.iter().copied().filter(|i| !full.contains_key(i)).collect();
            for chunk in missing.chunks(50) {
                let list = chunk.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
                if let Ok(v) = self.get_json(&format!("{API}/tracks"), &[("ids", list)]) {
                    for t in parse_tracks(&v) {
                        full.insert(t.id, t);
                    }
                }
            }
            let tracks = ids.iter().filter_map(|i| full.remove(i)).collect();
            out.push((id, title, tracks));
        }
        Ok(out)
    }

    /// All liked tracks (paged, up to `max`).
    pub fn my_likes(&self, user_id: u64, max: usize) -> Result<Vec<Track>, String> {
        let mut out = Vec::new();
        let mut url = format!("{API}/users/{user_id}/track_likes");
        let mut query = vec![
            ("limit", "200".to_string()),
            ("linked_partitioning", "1".to_string()),
        ];
        loop {
            let v = self.get_json(&url, &query)?;
            if let Some(a) = v["collection"].as_array() {
                out.extend(
                    a.iter()
                        .filter_map(|x| serde_json::from_value::<Track>(x["track"].clone()).ok()),
                );
            }
            match v["next_href"].as_str() {
                Some(next) if out.len() < max => {
                    url = next.to_string();
                    query.clear();
                }
                _ => break,
            }
        }
        out.truncate(max);
        Ok(out)
    }

    /// Like/unlike. Goes through the hidden browser (see login::browser_fetch):
    /// direct requests get blocked by SoundCloud's bot protection.
    pub fn set_like(&self, user_id: u64, track_id: u64, liked: bool) -> Result<(), String> {
        let method = if liked { "PUT" } else { "DELETE" };
        self.browser_write(
            method,
            &format!("{API}/users/{user_id}/track_likes/{track_id}"),
            None,
        )
    }

    fn browser_write(&self, method: &str, url: &str, body: Option<serde_json::Value>) -> Result<(), String> {
        let cid = self.client_id()?;
        let av = self.app_version();
        let token = self
            .oauth
            .lock()
            .unwrap()
            .clone()
            .ok_or("Você não está logado no SoundCloud")?;
        let sep = if url.contains('?') { '&' } else { '?' };
        let full = format!("{url}{sep}client_id={cid}&app_version={av}&app_locale=en");
        let status = crate::login::browser_fetch(method, &full, &token, body)?;
        match status {
            200..=299 => Ok(()),
            401 => {
                crate::login::log_bridge_error(&format!("{method} {url} -> HTTP 401 (sessao expirada)"));
                Err("401: sua sessão expirou — entre novamente".into())
            }
            403 => {
                crate::login::log_bridge_error(&format!("{method} {url} -> HTTP 403 (bloqueado/DataDome)"));
                Err("403: SoundCloud bloqueou o envio (DataDome/permissão)".into())
            }
            s => {
                crate::login::log_bridge_error(&format!("{method} {url} -> HTTP {s}"));
                Err(format!("SoundCloud respondeu HTTP {s}"))
            }
        }
    }

    /// Chronological Feed (reposts & uploads from people you follow) via /activities.
    pub fn feed(&self, limit: usize) -> Result<Vec<FeedItem>, String> {
        let v = self.get_json(
            &format!("{API}/activities"),
            &[("limit", limit.to_string())],
        )?;
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        if let Some(arr) = v["collection"].as_array() {
            for entry in arr {
                let kind = entry["type"].as_str().unwrap_or("");
                let is_repost = kind.contains("repost");
                let actor = entry["user"]["username"]
                    .as_str()
                    .map(|s| s.to_string());
                let track_val = if !entry["track"].is_null() {
                    &entry["track"]
                } else {
                    continue;
                };
                if let Ok(track) = serde_json::from_value::<Track>(track_val.clone()) {
                    if seen.insert(track.id) {
                        out.push(FeedItem {
                            track,
                            is_repost,
                            actor,
                        });
                    }
                }
            }
        }
        Ok(out)
    }

    /// Loads "Curtido por pessoas que você segue" plus extra playable sections from home-sdui.
    pub fn home_sdui_sections(&self) -> Result<HomeSdui, String> {
        let token = self
            .oauth
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| "Você não está logado no SoundCloud".to_string())?;
        let resp = self
            .http
            .get("https://soundcloud.com/n/embeds/home-sdui")
            .query(&[
                ("crossfade", "true"),
                ("embedded", "module"),
                ("theme", "dark"),
            ])
            .header("Authorization", format!("OAuth {token}"))
            .header("Cookie", format!("oauth_token={token}"))
            .header("Accept", "text/html,application/xhtml+xml")
            .header("Referer", "https://soundcloud.com/discover")
            .send()
            .map_err(err)?;
        let status = resp.status();
        if !status.is_success() {
            return Err(format!("home-sdui HTTP {}", status.as_u16()));
        }
        let html = resp.text().map_err(err)?;
        let crew_likes = parse_home_sdui_crew_likes(&html);
        let extra_sections = parse_home_sdui_extra_sections(&html);
        Ok(HomeSdui {
            crew_likes,
            extra_sections,
        })
    }

    /// "Curtido por pessoas que você segue" straight from SoundCloud's home-sdui embed.
    pub fn liked_by_your_crew(&self) -> Result<Vec<CrewLikeItem>, String> {
        let token = self
            .oauth
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| "Você não está logado no SoundCloud".to_string())?;
        let resp = self
            .http
            .get("https://soundcloud.com/n/embeds/home-sdui")
            .query(&[
                ("crossfade", "true"),
                ("embedded", "module"),
                ("theme", "dark"),
            ])
            .header("Authorization", format!("OAuth {token}"))
            .header("Cookie", format!("oauth_token={token}"))
            .header("Accept", "text/html,application/xhtml+xml")
            .header("Referer", "https://soundcloud.com/discover")
            .send()
            .map_err(err)?;
        let status = resp.status();
        if !status.is_success() {
            return Err(format!("home-sdui HTTP {}", status.as_u16()));
        }
        let html = resp.text().map_err(err)?;
        Ok(parse_home_sdui_crew_likes(&html))
    }

    /// The account's listening history (the same as on the site).
    pub fn play_history(&self) -> Result<Vec<Track>, String> {
        let v = self.get_json(
            &format!("{API}/me/play-history/tracks"),
            &[("limit", "100".into()), ("linked_partitioning", "1".into())],
        )?;
        Ok(v["collection"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| serde_json::from_value::<Track>(x["track"].clone()).ok())
                    .collect()
            })
            .unwrap_or_default())
    }

    /// The whole history SoundCloud returns: (start time in ms, track), newest first.
    /// `progress` is called after every page with the number of records fetched so far.
    pub fn play_history_full(
        &self,
        max_pages: usize,
        progress: &dyn Fn(usize),
    ) -> Result<Vec<(i64, Track)>, String> {
        let mut out = Vec::new();
        let mut url = format!("{API}/me/play-history/tracks");
        let mut query = vec![
            ("limit", "200".to_string()),
            ("linked_partitioning", "1".to_string()),
        ];
        for _ in 0..max_pages {
            let v = self.get_json(&url, &query)?;
            let items = v["collection"].as_array().cloned().unwrap_or_default();
            if items.is_empty() {
                break;
            }
            for x in &items {
                let at = x["played_at"].as_i64().unwrap_or(0);
                if let Ok(t) = serde_json::from_value::<Track>(x["track"].clone()) {
                    out.push((at, t));
                }
            }
            progress(out.len());
            match v["next_href"].as_str() {
                Some(next) => {
                    url = next.to_string();
                    query.clear();
                }
                None => break,
            }
        }
        Ok(out)
    }

    /// Record a play in the SoundCloud history (also through the browser).
    pub fn record_play(&self, track_id: u64) -> Result<(), String> {
        let body = serde_json::json!({ "track_urn": format!("soundcloud:tracks:{track_id}") });
        self.browser_write("POST", &format!("{API}/me/play-history"), Some(body))
    }

    /// Track search: the same endpoint the site uses.
    pub fn search_tracks(&self, q: &str, offset: u32) -> Result<SearchPage, String> {
        let v = self.get_json(
            &format!("{API}/search/tracks"),
            &[
                ("q", q.to_string()),
                ("limit", "30".into()),
                ("offset", offset.to_string()),
                ("linked_partitioning", "1".into()),
            ],
        )?;
        let raw = v["collection"].as_array().cloned().unwrap_or_default();
        let count = raw.len() as u32;
        let tracks = raw
            .into_iter()
            .filter_map(|t| serde_json::from_value::<Track>(t).ok())
            .collect();
        let has_next = v["next_href"].as_str().is_some();
        Ok(SearchPage {
            tracks,
            next_offset: (has_next && count > 0).then_some(offset + count),
        })
    }

    /// Search suggestions (like the dropdown on the site).
    pub fn suggestions(&self, q: &str) -> Result<Vec<String>, String> {
        let v = self.get_json(
            &format!("{API}/search/queries"),
            &[("q", q.to_string()), ("limit", "8".into())],
        )?;
        Ok(v["collection"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x["output"].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Direct audio stream URL. Only DRM-free formats are used:
    /// progressive MP3 → HLS MP3 → any other unencrypted HLS.
    pub fn stream_url(&self, t: &Track) -> Result<String, String> {
        // Since November 2025 SoundCloud disabled MP3 (progressive / HLS MP3) and moved to HLS AAC.
        // Old formats can still show up in the list but return 404, so try them one by one.
        let rank = |x: &&Transcoding| -> u8 {
            let (p, m) = (x.format.protocol.as_str(), x.format.mime_type.as_str());
            match (p, m) {
                ("hls", m) if m.contains("mp4") => 0,  // AAC 160k
                ("hls", m) if m.contains("mpeg") => 1, // old MP3 HLS
                ("progressive", _) => 2,               // old MP3
                ("hls", _) => 3,                       // opus and the rest
                _ => 9,                                // encrypted (DRM): skip
            }
        };
        let mut candidates: Vec<&Transcoding> = t.media.transcodings.iter().filter(|x| rank(x) < 9).collect();
        candidates.sort_by_key(|x| rank(x));
        if candidates.is_empty() {
            return Err("A faixa não tem stream sem DRM (ou está indisponível na região)".into());
        }

        let mut q = Vec::new();
        if let Some(a) = &t.track_authorization {
            q.push(("track_authorization", a.clone()));
        }
        let mut last_err = String::new();
        for tc in candidates {
            match self.get_json(&tc.url, &q) {
                Ok(v) => {
                    if let Some(u) = v["url"].as_str() {
                        return Ok(u.to_string());
                    }
                    last_err = "O SoundCloud não retornou o link do stream".into();
                }
                Err(e) => last_err = e,
            }
        }
        Err(last_err)
    }

    /// Trending by genre. If the charts endpoint fails, fall back to a plain search for the genre name.
    pub fn charts(&self, genre: &str, fallback: &str) -> Result<Vec<Track>, String> {
        if let Ok(v) = self.get_json(
            &format!("{API}/charts"),
            &[
                ("kind", "trending".into()),
                ("genre", format!("soundcloud:genres:{genre}")),
                ("limit", "30".into()),
            ],
        ) {
            let tracks: Vec<Track> = v["collection"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| serde_json::from_value(x["track"].clone()).ok())
                        .collect()
                })
                .unwrap_or_default();
            if !tracks.is_empty() {
                return Ok(tracks);
            }
        }
        Ok(self.search_tracks(fallback, 0)?.tracks)
    }

    /// Waveform amplitudes 0..1 (SoundCloud returns ~1800 points).
    pub fn waveform(&self, url: &str) -> Result<Vec<f32>, String> {
        let url = if url.ends_with(".png") {
            url.replace("w1.sndcdn.com", "wave.sndcdn.com")
                .replace(".png", ".json")
        } else {
            url.to_string()
        };
        let v: serde_json::Value = self.http.get(&url).send().map_err(err)?.json().map_err(err)?;
        let h = v["height"].as_f64().unwrap_or(140.0).max(1.0);
        Ok(v["samples"]
            .as_array()
            .map(|a| a.iter().map(|x| (x.as_f64().unwrap_or(0.0) / h) as f32).collect())
            .unwrap_or_default())
    }

    /// Tracks by an uploader (for the wave: other tracks by artists you listen to).
    pub fn user_tracks(&self, user_id: u64, limit: u32) -> Result<Vec<Track>, String> {
        let v = self.get_json(
            &format!("{API}/users/{user_id}/tracks"),
            &[("limit", limit.to_string()), ("linked_partitioning", "1".into())],
        )?;
        Ok(parse_tracks(&v["collection"]))
    }

    /// Related tracks (like "Related tracks" on the site).
    pub fn related(&self, id: u64) -> Result<Vec<Track>, String> {
        let v = self.get_json(&format!("{API}/tracks/{id}/related"), &[("limit", "20".into())])?;
        Ok(parse_tracks(&v["collection"]))
    }

    pub fn track(&self, id: u64) -> Result<Track, String> {
        let v = self.get_json(&format!("{API}/tracks/{id}"), &[])?;
        serde_json::from_value(v).map_err(err)
    }

    /// Like stream_url, but if the stored track data is stale (likes, history),
    /// re-fetch the track and try again.
    pub fn stream_url_fresh(&self, t: &Track) -> Result<String, String> {
        match self.stream_url(t) {
            Ok(u) => Ok(u),
            Err(e) => match self.track(t.id) {
                Ok(fresh) => self.stream_url(&fresh),
                Err(_) => Err(e),
            },
        }
    }

    pub fn fetch_bytes(&self, url: &str) -> Result<Vec<u8>, String> {
        let r = self.http.get(url).send().map_err(err)?;
        if !r.status().is_success() {
            return Err(format!("HTTP {}", r.status()));
        }
        r.bytes().map(|b| b.to_vec()).map_err(err)
    }

    // ---- Verified endpoints from Firefox capture ----

    /// Fast sync of liked track IDs (GET /me/track_likes/ids).
    pub fn me_like_ids(&self, max: usize) -> Result<std::collections::HashSet<u64>, String> {
        let mut out = std::collections::HashSet::new();
        let mut offset = 0usize;
        let page = 200usize;
        while out.len() < max {
            let v = self.get_json(
                &format!("{API}/me/track_likes/ids"),
                &[("limit", page.to_string()), ("offset", offset.to_string())],
            )?;
            let arr = v["collection"].as_array();
            let Some(items) = arr else { break };
            if items.is_empty() {
                break;
            }
            for x in items {
                if let Some(id) = x.as_u64() {
                    out.insert(id);
                }
            }
            offset += items.len();
            if v["next_href"].is_null() {
                break;
            }
        }
        Ok(out)
    }

    /// Like/unlike a station (system playlist) via verified endpoint.
    pub fn set_system_playlist_like(&self, user_id: u64, urn: &str, liked: bool) -> Result<(), String> {
        let method = if liked { "PUT" } else { "DELETE" };
        self.browser_write(
            method,
            &format!("{API}/users/{user_id}/system_playlist_likes/{urn}"),
            None,
        )
    }

    /// Full profile metadata (GET /users/{id}).
    pub fn user_profile(&self, user_id: u64) -> Result<UserProfile, String> {
        let v = self.get_json(&format!("{API}/users/{user_id}"), &[])?;
        serde_json::from_value(v).map_err(err)
    }

    /// Albums published by a user (GET /users/{id}/albums).
    pub fn user_albums(&self, user_id: u64, limit: u32) -> Result<Vec<CollectionItem>, String> {
        let v = self.get_json(
            &format!("{API}/users/{user_id}/albums"),
            &[("limit", limit.to_string()), ("linked_partitioning", "1".into())],
        )?;
        Ok(parse_collections(&v["collection"], true))
    }

    /// Playlists (without albums) created by a user (GET /users/{id}/playlists_without_albums).
    pub fn user_playlists(&self, user_id: u64, limit: u32) -> Result<Vec<CollectionItem>, String> {
        let v = self.get_json(
            &format!("{API}/users/{user_id}/playlists_without_albums"),
            &[("limit", limit.to_string()), ("linked_partitioning", "1".into())],
        )?;
        Ok(parse_collections(&v["collection"], false))
    }

    /// User reposts stream (GET /stream/users/{id}/reposts).
    pub fn user_reposts(&self, user_id: u64, limit: u32) -> Result<Vec<Track>, String> {
        let v = self.get_json(
            &format!("{API}/stream/users/{user_id}/reposts"),
            &[("limit", limit.to_string()), ("linked_partitioning", "1".into())],
        )?;
        let mut out = Vec::new();
        if let Some(arr) = v["collection"].as_array() {
            for e in arr {
                if let Ok(t) = serde_json::from_value::<Track>(e["track"].clone()) {
                    out.push(t);
                }
            }
        }
        Ok(out)
    }

    /// Liked tracks of a user profile (GET /users/{id}/likes).
    pub fn user_likes(&self, user_id: u64, limit: u32) -> Result<Vec<Track>, String> {
        let v = self.get_json(
            &format!("{API}/users/{user_id}/likes"),
            &[("limit", limit.to_string()), ("linked_partitioning", "1".into())],
        )?;
        let mut out = Vec::new();
        if let Some(arr) = v["collection"].as_array() {
            for e in arr {
                if let Ok(t) = serde_json::from_value::<Track>(e["track"].clone()) {
                    out.push(t);
                }
            }
        }
        Ok(out)
    }

    /// Signed-in user's full library (playlists, albums, stations) via GET /me/library/all.
    pub fn library_all(&self, limit: u32) -> Result<Vec<CollectionItem>, String> {
        let v = self.get_json(
            &format!("{API}/me/library/all"),
            &[("limit", limit.to_string()), ("linked_partitioning", "1".into())],
        )?;
        let mut out = Vec::new();
        if let Some(arr) = v["collection"].as_array() {
            for e in arr {
                if !e["playlist"].is_null() {
                    if let Some(c) = parse_one_collection(&e["playlist"], false, false) {
                        out.push(c);
                    }
                } else if !e["system_playlist"].is_null() {
                    if let Some(c) = parse_one_collection(&e["system_playlist"], false, true) {
                        out.push(c);
                    }
                }
            }
        }
        Ok(out)
    }

    /// Open a station (system playlist) and inspect all its tracks (GET /system-playlists/{urn}).
    pub fn system_playlist(&self, urn: &str) -> Result<CollectionItem, String> {
        let v = self.get_json(&format!("{API}/system-playlists/{urn}"), &[])?;
        let mut item = parse_one_collection(&v, false, true)
            .ok_or_else(|| "Não foi possível carregar a estação".to_string())?;
        self.hydrate_collection(&v, &mut item);
        Ok(item)
    }

    /// Open any album or playlist by ID (GET /playlists/{id}).
    pub fn playlist_by_id(&self, id: u64) -> Result<CollectionItem, String> {
        let v = self.get_json(&format!("{API}/playlists/{id}"), &[])?;
        let is_album = v["is_album"].as_bool().unwrap_or(false);
        let mut item = parse_one_collection(&v, is_album, false)
            .ok_or_else(|| "Não foi possível carregar a playlist/álbum".to_string())?;
        self.hydrate_collection(&v, &mut item);
        Ok(item)
    }

    /// Fetch missing track objects (SoundCloud returns only `{ id }` after the first 5 tracks)
    /// in parallel batches of 50, and backfill collection artwork if missing.
    fn hydrate_collection(&self, raw: &serde_json::Value, item: &mut CollectionItem) {
        let Some(arr) = raw["tracks"].as_array() else {
            return;
        };
        let ids: Vec<u64> = arr.iter().filter_map(|t| t["id"].as_u64()).collect();
        let mut full: std::collections::HashMap<u64, Track> = item
            .tracks
            .drain(..)
            .filter(|t| t.is_hydrated())
            .map(|t| (t.id, t))
            .collect();
        let missing: Vec<u64> = ids
            .iter()
            .copied()
            .filter(|i| !full.contains_key(i))
            .collect();
        if !missing.is_empty() {
            let batches: Vec<Vec<Track>> = std::thread::scope(|s| {
                let hs: Vec<_> = missing
                    .chunks(50)
                    .map(|chunk| {
                        let list = chunk
                            .iter()
                            .map(|i| i.to_string())
                            .collect::<Vec<_>>()
                            .join(",");
                        s.spawn(move || {
                            self.get_json(&format!("{API}/tracks"), &[("ids", list)])
                                .map(|v| parse_tracks(&v))
                                .unwrap_or_default()
                        })
                    })
                    .collect();
                hs.into_iter()
                    .map(|h| h.join().unwrap_or_default())
                    .collect()
            });
            for batch in batches {
                for t in batch {
                    full.insert(t.id, t);
                }
            }
        }
        item.tracks = ids.iter().filter_map(|i| full.remove(i)).collect();
        item.track_count = item.track_count.max(item.tracks.len());
        if item.artwork_url.is_none() {
            item.artwork_url = item
                .tracks
                .iter()
                .find_map(|t| t.artwork("t500x500"))
                .or_else(|| {
                    raw["user"]["avatar_url"]
                        .as_str()
                        .map(|u| u.replace("-large.", "-t500x500."))
                });
        }
    }

    /// Search artists/users (GET /search/users).
    pub fn search_users(&self, q: &str, limit: u32) -> Result<Vec<UserProfile>, String> {
        let v = self.get_json(
            &format!("{API}/search/users"),
            &[
                ("q", q.to_string()),
                ("limit", limit.to_string()),
                ("linked_partitioning", "1".into()),
            ],
        )?;
        Ok(v["collection"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|u| serde_json::from_value(u.clone()).ok())
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Search albums (GET /search/albums).
    pub fn search_albums(&self, q: &str, limit: u32) -> Result<Vec<CollectionItem>, String> {
        let v = self.get_json(
            &format!("{API}/search/albums"),
            &[
                ("q", q.to_string()),
                ("limit", limit.to_string()),
                ("linked_partitioning", "1".into()),
            ],
        )?;
        Ok(parse_collections(&v["collection"], true))
    }

    /// Search playlists (without albums) (GET /search/playlists_without_albums).
    pub fn search_playlists(&self, q: &str, limit: u32) -> Result<Vec<CollectionItem>, String> {
        let v = self.get_json(
            &format!("{API}/search/playlists_without_albums"),
            &[
                ("q", q.to_string()),
                ("limit", limit.to_string()),
                ("linked_partitioning", "1".into()),
            ],
        )?;
        Ok(parse_collections(&v["collection"], false))
    }
}

fn parse_one_collection(
    v: &serde_json::Value,
    default_album: bool,
    is_station: bool,
) -> Option<CollectionItem> {
    let urn = v["urn"].as_str().unwrap_or("").to_string();
    let id = v["id"].as_u64().unwrap_or(0);
    let title = v["title"].as_str().unwrap_or("Sem título").to_string();
    let tracks = parse_tracks(&v["tracks"]);
    let artwork_url = v["artwork_url"]
        .as_str()
        .or_else(|| v["calculated_artwork_url"].as_str())
        .map(|s| s.replace("-large.", "-t300x300."))
        .or_else(|| tracks.iter().find_map(|t| t.artwork("t300x300")))
        .or_else(|| {
            v["user"]["avatar_url"]
                .as_str()
                .map(|u| u.replace("-large.", "-t300x300."))
        });
    let creator = v["user"]["username"].as_str().unwrap_or("").to_string();
    let creator_id = v["user"]["id"].as_u64();
    let is_album = v["is_album"].as_bool().unwrap_or(default_album);
    let track_count = v["track_count"].as_u64().map(|n| n as usize).unwrap_or(tracks.len());
    Some(CollectionItem {
        id,
        urn,
        title,
        artwork_url,
        creator,
        creator_id,
        track_count,
        is_album,
        is_station,
        tracks,
    })
}

fn parse_collections(v: &serde_json::Value, default_album: bool) -> Vec<CollectionItem> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|e| parse_one_collection(e, default_album, false))
                .collect()
        })
        .unwrap_or_default()
}

fn parse_tracks(v: &serde_json::Value) -> Vec<Track> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|t| serde_json::from_value(t.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

fn unescape_embedded_json(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('/') => out.push('/'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn find_json_array_end(s: &str, open_bracket: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.get(open_bracket) != Some(&b'[') {
        return None;
    }
    let mut depth = 0usize;
    let mut in_str = false;
    let mut esc = false;
    for (i, &b) in bytes.iter().enumerate().skip(open_bracket) {
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'[' => depth += 1,
            b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_urn_id(urn: &str) -> Option<u64> {
    urn.rsplit(':').next()?.parse::<u64>().ok()
}

fn find_crew_track_and_likers(v: &serde_json::Value) -> (Option<Track>, Vec<CrewLiker>) {
    fn walk_track<'a>(v: &'a serde_json::Value) -> Option<&'a serde_json::Value> {
        match v {
            serde_json::Value::Object(map) => {
                let is_track = map.get("__typename").and_then(|x| x.as_str()) == Some("Track")
                    || map
                        .get("urn")
                        .and_then(|x| x.as_str())
                        .map(|u| u.starts_with("soundcloud:tracks:"))
                        .unwrap_or(false);
                if is_track && map.contains_key("title") && map.contains_key("transcodings") {
                    return Some(v);
                }
                for val in map.values() {
                    if let Some(found) = walk_track(val) {
                        return Some(found);
                    }
                }
                None
            }
            serde_json::Value::Array(arr) => arr.iter().find_map(walk_track),
            _ => None,
        }
    }

    fn walk_likers(v: &serde_json::Value, out: &mut Vec<CrewLiker>) {
        match v {
            serde_json::Value::Object(map) => {
                if map.get("__typename").and_then(|x| x.as_str()) == Some("RelatedLikers") {
                    if let Some(users) = map.get("users").and_then(|u| u.as_array()) {
                        for u in users {
                            let username = u
                                .get("username")
                                .and_then(|x| x.as_str())
                                .unwrap_or("")
                                .to_string();
                            let avatar_url = u
                                .get("avatarUrl")
                                .and_then(|x| x.as_str())
                                .map(|s| s.replace("-large.", "-t67x67."));
                            if !username.is_empty() || avatar_url.is_some() {
                                out.push(CrewLiker {
                                    username,
                                    avatar_url,
                                });
                            }
                        }
                    }
                    return;
                }
                for val in map.values() {
                    walk_likers(val, out);
                }
            }
            serde_json::Value::Array(arr) => {
                for item in arr {
                    walk_likers(item, out);
                }
            }
            _ => {}
        }
    }

    let mut likers = Vec::new();
    walk_likers(v, &mut likers);

    let track = walk_track(v).and_then(|tv| {
        let id = tv
            .get("urn")
            .and_then(|x| x.as_str())
            .and_then(parse_urn_id)?;
        let title = tv
            .get("title")
            .and_then(|x| x.as_str())
            .map(|s| s.to_string());
        let user_obj = tv.get("user").or_else(|| tv.get("creator"));
        let user = user_obj.map(|u| User {
            id: u.get("urn").and_then(|x| x.as_str()).and_then(parse_urn_id),
            username: u
                .get("username")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string(),
            avatar_url: u
                .get("avatarUrl")
                .and_then(|x| x.as_str())
                .map(|s| s.to_string())
                .or_else(|| {
                    u.get("avatarUrlTemplate")
                        .and_then(|x| x.as_str())
                        .map(|s| s.replace("{size}", "large"))
                }),
        });
        let full_duration = tv.get("fullDuration").and_then(|x| x.as_u64());
        let duration = full_duration.unwrap_or(0);
        let artwork_url = tv
            .get("artworkUrl")
            .and_then(|x| x.as_str())
            .map(|s| s.to_string())
            .or_else(|| {
                tv.get("artworkUrlTemplate")
                    .and_then(|x| x.as_str())
                    .map(|s| s.replace("{size}", "large"))
            });
        let permalink_url = tv
            .get("permalinkUrl")
            .or_else(|| tv.get("trackPermalinkUrl"))
            .and_then(|x| x.as_str())
            .map(|s| s.to_string());
        let policy = tv
            .get("authorization")
            .and_then(|a| a.get("policy"))
            .and_then(|x| x.as_str())
            .map(|s| s.to_string());
        let transcodings = tv
            .get("transcodings")
            .and_then(|x| x.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| {
                        let url = t.get("url")?.as_str()?.to_string();
                        let snipped = t.get("snipped").and_then(|x| x.as_bool()).unwrap_or(false);
                        let fmt = t.get("format")?;
                        let protocol = fmt
                            .get("protocol")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string();
                        let mime_type = fmt
                            .get("mimeType")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string();
                        Some(Transcoding {
                            url,
                            snipped,
                            format: Format {
                                protocol,
                                mime_type,
                            },
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let likes_count = tv
            .get("counts")
            .and_then(|c| c.get("likes"))
            .and_then(|x| x.as_u64());
        let playback_count = tv
            .get("counts")
            .and_then(|c| c.get("plays"))
            .and_then(|x| x.as_u64());

        Some(Track {
            id,
            title,
            user,
            duration,
            full_duration,
            artwork_url,
            waveform_url: None,
            permalink_url,
            policy,
            media: Media { transcodings },
            track_authorization: None,
            playback_count,
            likes_count,
            reposts_count: None,
            comment_count: None,
            genre: None,
        })
    });

    (track, likers)
}

fn parse_home_sdui_crew_likes(html: &str) -> Vec<CrewLikeItem> {
    let needle = "soundcloud:sections:home-liked-by-your-crew";
    let Some(raw_pos) = html.find(needle) else {
        return Vec::new();
    };
    // Grab a generous window around the section (escaped JSON inside HTML script tag)
    let mut start = raw_pos.saturating_sub(250_000);
    while !html.is_char_boundary(start) {
        start += 1;
    }
    let mut end = (raw_pos + 1_000).min(html.len());
    while !html.is_char_boundary(end) {
        end -= 1;
    }
    let slice = &html[start..end];
    let unescaped = if slice.contains(r#"\"urn\""#) {
        unescape_embedded_json(slice)
    } else {
        slice.to_string()
    };

    let Some(sec_pos) = unescaped.find(needle) else {
        return Vec::new();
    };
    let before = &unescaped[..sec_pos];
    // Scan backwards for the section's `"items":[` array that actually holds ContentWallResultItem/RelatedLikers
    let mut items_val: Option<serde_json::Value> = None;
    let mut search_end = before.len();
    while let Some(items_key) = before[..search_end].rfind(r#""results":["#) {
        let open_bracket = items_key + r#""results":"#.len();
        if let Some(close_bracket) = find_json_array_end(&unescaped, open_bracket) {
            if close_bracket <= sec_pos {
                let slice_arr = &unescaped[open_bracket..close_bracket];
                if slice_arr.contains("ContentWallResultItem") || slice_arr.contains("RelatedLikers") {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(slice_arr) {
                        items_val = Some(v);
                        break;
                    }
                }
            }
        }
        search_end = items_key;
    }
    let Some(items_val) = items_val else {
        return Vec::new();
    };
    let Some(items_arr) = items_val.as_array() else {
        return Vec::new();
    };

    let mut out = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    for item in items_arr {
        let (Some(track), likers) = find_crew_track_and_likers(item) else {
            continue;
        };
        if seen_ids.insert(track.id) {
            out.push(CrewLikeItem { track, likers });
        }
    }
    out
}

fn parse_home_sdui_extra_sections(html: &str) -> Vec<SduiSection> {
    let mut out = Vec::new();
    let mut seen_titles = std::collections::HashSet::new();
    let mut seen_sigs = std::collections::HashSet::new();
    let mut search_from = 0usize;
    let marker = r#""results":["#;
    let marker_esc = r#"\"results\":["#;

    // Scan by section `"title":"..."` backwards to its own `"results":[` (same reliable method as crew likes).
    let targets = [
        ("Reposts by people you follow", "Reposts de quem você segue"),
        ("Play it back", "Ouça novamente"),
        ("New & hot", "Novidades em alta"),
        ("Mixed for you", "Mixes para você"),
        ("Trending by genre", "Em alta por gênero"),
    ];
    let _ = (marker, marker_esc);

    for (raw_title, pt_title) in targets {
        let Some(raw_pos) = html.find(raw_title) else {
            continue;
        };
        let mut start = raw_pos.saturating_sub(250_000);
        while !html.is_char_boundary(start) {
            start += 1;
        }
        let mut end = (raw_pos + 1_000).min(html.len());
        while !html.is_char_boundary(end) {
            end -= 1;
        }
        let slice = &html[start..end];
        let unescaped = if slice.contains(r#"\"urn\""#) || slice.contains(r#"\"results\""#) {
            unescape_embedded_json(slice)
        } else {
            slice.to_string()
        };
        let Some(sec_pos) = unescaped.find(raw_title) else {
            continue;
        };
        let before = &unescaped[..sec_pos];
        let mut items_val: Option<serde_json::Value> = None;
        let mut search_end = before.len();
        while let Some(items_key) = before[..search_end].rfind(r#""results":["#) {
            let open_bracket = items_key + r#""results":"#.len();
            if let Some(close_bracket) = find_json_array_end(&unescaped, open_bracket) {
                if close_bracket <= sec_pos {
                    let slice_arr = &unescaped[open_bracket..close_bracket];
                    if slice_arr.contains("ContentWallResultItem") || slice_arr.contains("RelatedLikers") {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(slice_arr) {
                            items_val = Some(v);
                            break;
                        }
                    }
                }
            }
            search_end = items_key;
        }
        let Some(items_arr) = items_val.as_ref().and_then(|v| v.as_array()) else {
            continue;
        };
        let mut items = Vec::new();
        let mut seen_ids = std::collections::HashSet::new();
        for item in items_arr {
            let (Some(track), likers) = find_crew_track_and_likers(item) else {
                continue;
            };
            if seen_ids.insert(track.id) {
                items.push(CrewLikeItem { track, likers });
            }
        }
        if !items.is_empty() {
            let sig: Vec<u64> = items.iter().take(6).map(|x| x.track.id).collect();
            if seen_sigs.insert(sig) && seen_titles.insert(pt_title.to_string()) {
                out.push(SduiSection {
                    title: pt_title.to_string(),
                    items,
                });
            }
        }
    }
    let _ = search_from;
    out
}
