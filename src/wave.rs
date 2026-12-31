//! "Wave": an endless recommendation feed based on what you listen to.
//!
//! Pipeline:
//!   1. Taste profile + sparse text/artist embeddings (cosine similarity);
//!   2. Bounded parallel candidate fetch (max 4 workers) with TTL cache & consensus counting;
//!   3. Learned pairwise ranking (online SGD weights) + UCB1 bandit exploration + Bayesian smoothing;
//!   4. Soft recency decay (allows occasional replays) + strict canonical dedupe;
//!   5. MMR (Maximal Marginal Relevance) batch selection penalizing repeated artist/genre/uploader;
//!   6. Built-in A/B stats tracking (variant A = baseline, variant B = learned+MMR).

use chrono::Timelike;
use crate::api::{Client, Track};
use crate::library::Library;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum WaveKind {
    /// from recent plays, more new artists
    Day,
    /// from likes and favorite artists, more familiar music
    Taste,
    /// "Track radio": everything around one chosen track
    Radio,
}

impl WaveKind {
    pub fn title(self) -> &'static str {
        match self {
            WaveKind::Day => crate::i18n::t("Волна дня"),
            WaveKind::Taste => crate::i18n::t("Волна твоего вкуса"),
            WaveKind::Radio => crate::i18n::t("Радио по треку"),
        }
    }
}

/// Wave mood (like the "My Wave" modes): changes what gets picked and how it's ranked.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WaveMode {
    /// a bit of everything: the regular wave
    Mix,
    /// unfamiliar: new artists
    Discover,
    /// favorites: your artists and their features
    Favorite,
    /// popular
    Popular,
    Calm,
    Energetic,
    /// no words: instrumentals, lo-fi, ambient
    NoWords,
}

impl WaveMode {
    pub const ALL: [WaveMode; 7] = [
        WaveMode::Mix,
        WaveMode::Discover,
        WaveMode::Favorite,
        WaveMode::Popular,
        WaveMode::Calm,
        WaveMode::Energetic,
        WaveMode::NoWords,
    ];

    pub fn title(self) -> &'static str {
        crate::i18n::t(match self {
            WaveMode::Mix => "Всё вперемешку",
            WaveMode::Discover => "Незнакомое",
            WaveMode::Favorite => "Любимое",
            WaveMode::Popular => "Популярное",
            WaveMode::Calm => "Спокойное",
            WaveMode::Energetic => "Бодрое",
            WaveMode::NoWords => "100% музыки, 0% слов",
        })
    }

    /// Which kind of wave the mode is based on.
    pub fn kind(self) -> WaveKind {
        match self {
            WaveMode::Discover => WaveKind::Day,
            _ => WaveKind::Taste,
        }
    }

    /// Genre/title keywords for the mood modes.
    fn keywords(self) -> &'static [&'static str] {
        match self {
            WaveMode::Calm => &[
                "ambient", "chill", "lofi", "lo-fi", "acoustic", "acústico", "acustico", "piano",
                "soul", "r&b", "rnb", "jazz", "sad", "slowed", "dream", "indie", "classical",
                "calmo", "violão", "violao", "mpb", "bossa", "лирика",
            ],
            WaveMode::Energetic => &[
                "phonk", "drill", "trap", "edm", "dance", "house", "techno", "drum", "dnb",
                "hardstyle", "rock", "metal", "hyperpop", "sped up", "speed up", "club", "rage",
                "workout", "funk", "mandelão", "mandelao", "mtg", "eletrônica", "eletronica",
                "baile", "bass", "dubstep", "riddim", "tearout", "briddim", "brostep", "halftime",
            ],
            WaveMode::NoWords => &[
                "instrumental", "instrumentals", "ambient", "lofi", "lo-fi", "beat", "beats",
                "classical", "piano", "soundtrack", "score", "minus", "минус", "инструментал",
                "orchestral", "sem letra", "type beat", "synthwave",
            ],
            _ => &[],
        }
    }

    /// Search queries so the wave surely has tracks of the right mood.
    fn queries(self) -> &'static [&'static str] {
        match self {
            WaveMode::Calm => &[
                "chill lofi", "ambient chill", "sad slowed", "acoustic chill",
                "night drive chill", "acustico chill",
            ],
            WaveMode::Energetic => &[
                "phonk", "drill", "edm festival", "rage trap", "drum and bass",
                "hardstyle", "funk mandelao", "dubstep riddim", "tearout dubstep",
            ],
            WaveMode::NoWords => &[
                "lofi beats instrumental", "ambient instrumental", "piano instrumental",
                "phonk instrumental", "chillhop", "synthwave instrumental",
            ],
            _ => &[],
        }
    }

    fn matches(self, t: &Track) -> bool {
        let hay = format!(
            "{} {}",
            t.genre.as_deref().unwrap_or("").to_lowercase(),
            t.title().to_lowercase()
        );
        self.keywords().iter().any(|k| has_word(&hay, k))
    }
}

/// Everything the generator needs (a snapshot, so it can run on a background thread).
pub struct Profile {
    kind: WaveKind,
    mode: WaveMode,
    seeds: Vec<Track>,
    /// artist → taste weight
    artists: HashMap<String, f32>,
    /// artists found in the features of your tracks
    feats: HashMap<String, f32>,
    /// ids of uploaders you listen to → weight
    uploaders: HashMap<u64, f32>,
    /// hard exclusions (disliked, in_queue, very last 3 played)
    exclude: HashSet<u64>,
    /// soft recency penalties (track_id → penalty in 0.0..=0.5)
    soft_recent: HashMap<u64, f32>,
    /// artists that just played: don't repeat them back to back
    recent_artists: HashSet<String>,
    /// blended sparse taste embedding vector (short-term + long-term)
    taste_vec: HashMap<String, f32>,
    /// artist co-occurrence / PPMI-like bridge weights built from playlists & history windows
    cooc_artists: HashMap<String, f32>,
    /// dominant Unicode script in user's library (latin/cyrillic/cjk/arabic)
    dominant_script: &'static str,
    /// track IDs that appear alongside liked/played tracks in user playlists
    playlist_tracks: HashSet<u64>,
    /// last played track (for transition sequence bonus)
    last_track_key: Option<String>,
    /// artist -> number of liked tracks (protects loved artists from single-track skips)
    artist_like_counts: HashMap<String, u32>,
}

/// True if `k` occurs in `hay` as a whole word ("live" does not match "alive").
fn has_word(hay: &str, k: &str) -> bool {
    hay.match_indices(k).any(|(i, _)| {
        let before = hay[..i].chars().next_back();
        let after = hay[i + k.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

fn norm(s: &str) -> String {
    s.trim()
        .trim_matches(|c: char| !c.is_alphanumeric() && c != '$')
        .to_lowercase()
}

fn re_parens() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"[\(\[]([^\)\]]*)[\)\]]").unwrap())
}

fn re_feat() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"(?i)\b(?:feat\.?|ft\.?|featuring|prod\.?\s*by|prod\.?|при\s+уч\.?|w/)\s*(.+)$").unwrap()
    })
}

fn re_split() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"(?i)\s*(?:,|&|\+|\band\b|\bи\b|\bx\b|\bх\b|\bfeat\.?|\bft\.?|\bwith\b|\bw/|\bvs\.?)\s*")
            .unwrap()
    })
}

/// Names in their original case; duplicates are dropped by their normalized form.
fn split_names(s: &str, out: &mut Vec<String>) {
    for part in re_split().split(s) {
        let display = part
            .trim()
            .trim_matches(|c: char| !c.is_alphanumeric() && c != '$')
            .to_string();
        let n = norm(&display);
        let len = n.chars().count();
        if (2..=40).contains(&len) && !out.iter().any(|x| norm(x) == n) {
            out.push(display);
        }
    }
}

/// Words that describe a version of a song, not the song itself.
fn is_version_word(w: &str) -> bool {
    let w = w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    w.is_empty()
        || w == "version"
        || w == "official"
        || w == "audio"
        || VERSION_TAGS.iter().any(|(word, _)| *word == w)
}

/// Splits "Artist - Song". In "Song - Slowed" the right side is only a version marker,
/// so there is no artist part.
fn split_title(title: &str) -> (Option<&str>, &str) {
    for sep in [" - ", " – ", " — "] {
        if let Some((l, r)) = title.split_once(sep) {
            let only_version = r.split(|c: char| c.is_whitespace() || c == '+').all(is_version_word);
            let numbered = l.trim().chars().all(|c| c.is_ascii_digit()); // "01 - Song"
            return if only_version {
                (None, l)
            } else if numbered {
                (None, r)
            } else {
                (Some(l), r)
            };
        }
    }
    (None, title)
}

/// The artist credited in the title when there is one (reposts share it), otherwise the uploader.
fn primary_artist(t: &Track) -> String {
    let title = t.title();
    if let (Some(left), _) = split_title(&title) {
        let mut names = Vec::new();
        split_names(left, &mut names);
        if let Some(first) = names.first() {
            return norm(first);
        }
    }
    track_artists(t).into_iter().next().unwrap_or_else(|| norm(&t.artist()))
}

/// All of the track's artists, normalized (for comparison).
pub fn track_artists(t: &Track) -> Vec<String> {
    track_artist_names(t).iter().map(|a| norm(a)).collect()
}

/// All of the track's artists as written: the uploader + features and producers from the title.
pub fn track_artist_names(t: &Track) -> Vec<String> {
    let mut out = Vec::new();
    split_names(&t.artist(), &mut out);
    let title = t.title();

    // "Artists - Title"
    let (left, song) = split_title(&title);
    if let Some(left) = left {
        split_names(left, &mut out);
    }
    // (feat. X), [prod. by Y]
    for cap in re_parens().captures_iter(&title) {
        if let Some(f) = re_feat().captures(&cap[1]) {
            split_names(&f[1], &mut out);
        }
    }
    // "Title feat. X" without brackets
    let song_no_parens = re_parens().replace_all(song, "");
    if let Some(f) = re_feat().captures(&song_no_parens) {
        split_names(&f[1], &mut out);
    }
    out
}

/// Only "guest" artists (not the uploader).
fn feat_artists(t: &Track) -> Vec<String> {
    let owner = norm(&t.artist());
    track_artists(t).into_iter().filter(|a| *a != owner).collect()
}

fn rand_f32() -> f32 {
    // xorshift seeded by the time: no external crates, good enough for us
    static SEED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut x = SEED.load(std::sync::atomic::Ordering::Relaxed);
    if x == 0 {
        x = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(42)
            | 1;
    }
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    SEED.store(x, std::sync::atomic::Ordering::Relaxed);
    (x % 1_000_000) as f32 / 1_000_000.0
}

/// Version words that must NOT be collapsed by `canonical_key`: (word in title, tag).
const VERSION_TAGS: &[(&str, &str)] = &[
    ("remix", "remix"),
    ("remixed", "remix"),
    ("live", "live"),
    ("slowed", "slowed"),
    ("reverb", "reverb"),
    ("reverbed", "reverb"),
    ("sped", "sped"),
    ("speed", "sped"),
    ("nightcore", "nightcore"),
    ("instrumental", "instrumental"),
    ("acoustic", "acoustic"),
    ("acústico", "acoustic"),
    ("acustico", "acoustic"),
    ("cover", "cover"),
    ("mashup", "mashup"),
    ("edit", "edit"),
    ("vip", "vip"),
    ("flip", "flip"),
    ("extended", "extended"),
    ("demo", "demo"),
];

fn clean_title_tokens(t: &Track) -> (String, Vec<String>, Vec<String>) {
    let raw_title = t.title();
    let lower_full = raw_title.to_lowercase();
    let mut tags: Vec<String> = VERSION_TAGS
        .iter()
        .filter(|(word, _)| has_word(&lower_full, word))
        .map(|(_, tag)| tag.to_string())
        .collect();
    tags.sort();
    tags.dedup();

    let stripped = re_parens().replace_all(&raw_title, "");
    let (_, song) = split_title(&stripped);
    let norm_title: String = song
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == ' ')
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let tokens: Vec<String> = norm_title.split_whitespace().map(str::to_string).collect();
    (norm_title, tokens, tags)
}

/// Everything about a track that is expensive to parse, computed once per candidate.
struct TrackInfo {
    arts: Vec<String>,
    primary: String,
    title: String,
    tokens: Vec<String>,
    tags: Vec<String>,
    genre: String,
    uploader: Option<u64>,
}

impl TrackInfo {
    fn new(t: &Track) -> Self {
        let mut arts = track_artists(t);
        if arts.is_empty() {
            arts.push(norm(&t.artist()));
        }
        let (title, tokens, tags) = clean_title_tokens(t);
        Self {
            primary: primary_artist(t),
            arts,
            title,
            tokens,
            tags,
            genre: t.genre.as_deref().unwrap_or("").trim().to_lowercase(),
            uploader: t.user.as_ref().and_then(|u| u.id),
        }
    }

    /// Strict canonical key: primary artist + exact clean title + version markers.
    /// `None` if the title is too short to dedupe safely.
    fn canonical_key(&self) -> Option<String> {
        if self.title.chars().count() < 3 || self.primary.is_empty() {
            return None;
        }
        Some(format!("{}|{}|{}", self.primary, self.title, self.tags.join(",")))
    }

    fn is_near_duplicate(&self, o: &TrackInfo) -> bool {
        if self.primary.is_empty() || self.primary != o.primary {
            return false;
        }
        if self.title.chars().count() < 3 || o.title.chars().count() < 3 || self.tags != o.tags {
            return false;
        }
        if self.title == o.title {
            return true;
        }
        if self.tokens.len().abs_diff(o.tokens.len()) > 2 {
            return false;
        }
        let a: HashSet<&str> = self.tokens.iter().map(String::as_str).collect();
        let b: HashSet<&str> = o.tokens.iter().map(String::as_str).collect();
        let inter = a.intersection(&b).count() as f32;
        let union = a.union(&b).count() as f32;
        union > 0.0 && (inter / union) >= 0.85
    }

    fn embedding(&self) -> HashMap<String, f32> {
        let mut vec: HashMap<String, f32> = HashMap::new();
        for a in &self.arts {
            *vec.entry(format!("a:{a}")).or_default() += 2.0;
        }
        if !self.genre.is_empty() {
            *vec.entry(format!("g:{}", self.genre)).or_default() += 1.6;
        }
        for tok in &self.tokens {
            if tok.chars().count() >= 3 {
                *vec.entry(format!("t:{tok}")).or_default() += 0.6;
            }
        }
        for tag in &self.tags {
            *vec.entry(format!("v:{tag}")).or_default() += 1.2;
        }
        normalize(&mut vec);
        vec
    }
}

fn normalize(m: &mut HashMap<String, f32>) {
    let n: f32 = m.values().map(|v| v * v).sum::<f32>().sqrt();
    if n > 0.0 {
        for v in m.values_mut() {
            *v /= n;
        }
    }
}

/// Duration sanity bounds (ms): filter out tiny teasers/skits and huge DJ mixes in normal waves.
const MIN_TRACK_MS: u64 = 45_000;
const MAX_TRACK_MS: u64 = 12 * 60_000;

/// Bayesian-smoothed engagement score: `(likes + α) / (plays + β)` avoids `1/2 = 50%` bias.
fn engagement_bonus(t: &Track, mode: WaveMode) -> f32 {
    const ALPHA: f32 = 2.0;
    const BETA: f32 = 80.0;
    let plays = t.playback_count.unwrap_or(0) as f32;
    let likes = t.likes_count.unwrap_or(0) as f32;
    let pop = if mode == WaveMode::Discover {
        (plays.max(1.0).log10() / 10.0).min(0.25)
    } else {
        (plays.max(1.0).log10() / 7.0).min(0.45)
    };
    let smoothed_ratio = (likes + ALPHA) / (plays + BETA);
    // Subtract prior (2/80 = 0.025) so average tracks score ~0 and strong tracks score positive
    let ratio_bonus = ((smoothed_ratio - (ALPHA / BETA)) * 5.0).clamp(-0.15, 0.35);
    pop + ratio_bonus
}

// =====================================================================
// Sparse text + artist co-occurrence embeddings (zero external crates)
// =====================================================================

fn track_embedding(t: &Track) -> HashMap<String, f32> {
    TrackInfo::new(t).embedding()
}

fn cosine_sim(a: &HashMap<String, f32>, b: &HashMap<String, f32>) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let (small, big) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    small
        .iter()
        .map(|(k, v)| v * big.get(k).copied().unwrap_or(0.0))
        .sum::<f32>()
        .clamp(0.0, 1.0)
}

/// Multi-timescale taste embedding: blends short-term (recent plays) & long-term (likes/playlists).
fn build_taste_embedding(lib: &Library, history: &[&Track], kind: WaveKind) -> HashMap<String, f32> {
    let mut short_acc: HashMap<String, f32> = HashMap::new();
    let mut long_acc: HashMap<String, f32> = HashMap::new();

    for (i, t) in history.iter().take(20).enumerate() {
        let w = 1.0 - (i as f32 / 25.0).min(0.75);
        for (k, v) in track_embedding(t) {
            *short_acc.entry(k).or_default() += v * w;
        }
    }
    for (i, t) in lib.likes.iter().take(200).enumerate() {
        let w = 1.5 * (1.0 - (i as f32 / 300.0)).max(0.3);
        for (k, v) in track_embedding(t) {
            *long_acc.entry(k).or_default() += v * w;
        }
    }
    for pl in &lib.playlists {
        for t in pl.tracks.iter().take(100) {
            for (k, v) in track_embedding(t) {
                *long_acc.entry(k).or_default() += v * 1.1;
            }
        }
    }
    for (i, t) in history.iter().skip(20).take(100).enumerate() {
        let w = 0.7 * (1.0 - (i as f32 / 150.0)).max(0.2);
        for (k, v) in track_embedding(t) {
            *long_acc.entry(k).or_default() += v * w;
        }
    }

    // Blend ratio depends on WaveKind
    let (sw, lw) = match kind {
        WaveKind::Day => (0.65f32, 0.35f32),
        WaveKind::Taste => (0.25, 0.75),
        WaveKind::Radio => (0.50, 0.50),
    };
    normalize(&mut short_acc);
    normalize(&mut long_acc);

    let mut acc: HashMap<String, f32> = HashMap::new();
    for (k, v) in short_acc {
        *acc.entry(k).or_default() += v * sw;
    }
    for (k, v) in long_acc {
        *acc.entry(k).or_default() += v * lw;
    }
    // Fold in any manual play anchor from current session
    if let Ok(s) = session_state().lock() {
        if let Some(anchor) = &s.manual_anchor {
            for (k, v) in track_embedding(anchor) {
                *acc.entry(k).or_default() += v * 0.45;
            }
        }
    }
    normalize(&mut acc);
    acc
}

/// Lightweight Item2Vec-style artist co-occurrence (PPMI-inspired) from playlists & session history windows.
fn build_artist_cooc(lib: &Library, history: &[&Track]) -> HashMap<String, f32> {
    let mut freq: HashMap<String, f32> = HashMap::new();
    let mut total = 0.0f32;
    let seed_set: HashSet<String> = history
        .iter()
        .copied()
        .take(15)
        .chain(lib.likes.iter().take(30))
        .flat_map(track_artists)
        .collect();

    // Playlist co-occurrence: strong semantic link
    for pl in &lib.playlists {
        let arts: HashSet<String> = pl.tracks.iter().flat_map(track_artists).collect();
        let has_seed = arts.iter().any(|a| seed_set.contains(a));
        if has_seed {
            for a in arts {
                if !seed_set.contains(&a) {
                    *freq.entry(a).or_default() += 1.2;
                    total += 1.2;
                }
            }
        }
    }
    // Sliding history windows (size 4)
    for win in history.windows(4).take(120) {
        let arts: HashSet<String> = win.iter().copied().flat_map(track_artists).collect();
        if arts.iter().any(|a| seed_set.contains(a)) {
            for a in arts {
                if !seed_set.contains(&a) {
                    *freq.entry(a).or_default() += 0.4;
                    total += 0.4;
                }
            }
        }
    }
    if total > 0.0 {
        for v in freq.values_mut() {
            // Smooth log weight capped to [0, 1]
            *v = (1.0 + *v).ln().min(1.0);
        }
    }
    freq
}

fn detect_script(s: &str) -> &'static str {
    let (mut latin, mut cyr, mut cjk, mut arab) = (0u32, 0u32, 0u32, 0u32);
    for ch in s.chars() {
        let c = ch as u32;
        if ('a'..='z').contains(&ch.to_ascii_lowercase()) {
            latin += 1;
        } else if (0x0400..=0x04FF).contains(&c) {
            cyr += 1;
        } else if (0x3040..=0x9FFF).contains(&c) || (0xAC00..=0xD7AF).contains(&c) {
            cjk += 1;
        } else if (0x0600..=0x06FF).contains(&c) {
            arab += 1;
        }
    }
    let m = latin.max(cyr).max(cjk).max(arab);
    if m == 0 {
        "latin"
    } else if m == latin {
        "latin"
    } else if m == cyr {
        "cyrillic"
    } else if m == cjk {
        "cjk"
    } else {
        "arabic"
    }
}

fn dominant_library_script(lib: &Library) -> &'static str {
    let mut counts: HashMap<&'static str, u32> = HashMap::new();
    for t in lib.likes.iter().take(60).chain(lib.history.iter().take(40)) {
        *counts.entry(detect_script(&t.title())).or_default() += 1;
    }
    counts
        .into_iter()
        .max_by_key(|(_, c)| *c)
        .map(|(k, _)| k)
        .unwrap_or("latin")
}

/// Extract acoustic energy features from SoundCloud's ~1800-point waveform JSON (no extra API call).
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct WaveformStats {
    pub rms_energy: f32,
    pub intro_frac: f32,
    pub dynamic_range: f32,
}

pub fn analyze_waveform(samples: &[f32]) -> WaveformStats {
    if samples.is_empty() {
        return WaveformStats::default();
    }
    let n = samples.len() as f32;
    let sum_sq: f32 = samples.iter().map(|v| v * v).sum();
    let rms = (sum_sq / n).sqrt().clamp(0.0, 1.0);
    let mean: f32 = samples.iter().sum::<f32>() / n;
    let var: f32 = samples.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / n;
    let dyn_range = var.sqrt().clamp(0.0, 1.0);
    let threshold = (rms * 0.55).max(0.05);
    let intro_idx = samples
        .iter()
        .position(|v| *v >= threshold)
        .unwrap_or(samples.len());
    let intro_frac = (intro_idx as f32 / n).clamp(0.0, 1.0);
    WaveformStats {
        rms_energy: rms,
        intro_frac,
        dynamic_range: dyn_range,
    }
}

/// Persist analyzed waveform stats for a track when `Msg::Waveform` finishes loading in `app.rs`.
pub fn record_waveform(track_id: u64, samples: &[f32]) {
    if samples.len() < 10 {
        return;
    }
    let stats = analyze_waveform(samples);
    update_model(|model| {
        if model.track_energy.len() >= 1000 && !model.track_energy.contains_key(&track_id) {
            // Keep bounded size on disk
            if let Some(k) = model.track_energy.keys().next().copied() {
                model.track_energy.remove(&k);
            }
        }
        model.track_energy.insert(track_id, stats);
    });
}

/// Record explicit manual click (stronger intent than autoplay).
pub fn record_manual_play(t: &Track) {
    if let Ok(mut s) = session_state().lock() {
        s.last_active_unix = now_unix();
        s.manual_anchor = Some(t.clone());
    }
}

/// Genre-aware early-skip thresholds (strong_sec, light_sec).
/// Electronic/ambient/house/phonk intros are longer than trap/pop.
fn genre_skip_thresholds(genre: Option<&str>) -> (f64, f64) {
    let g = genre.unwrap_or("").trim().to_lowercase();
    if [
        "house",
        "techno",
        "ambient",
        "trance",
        "electronic",
        "edm",
        "dubstep",
        "deep",
        "minimal",
        "dnb",
        "drum",
        "phonk",
        "classical",
        "jazz",
    ]
    .iter()
    .any(|k| g.contains(k))
    {
        (14.0, 32.0)
    } else {
        (8.0, 25.0)
    }
}

/// Detect low-quality SoundCloud uploads (crowd recordings, snippets, leaks, full albums).
fn is_junk_upload(t: &Track) -> bool {
    const JUNK: &[&str] = &[
        "live at",
        "snippet",
        "leak",
        "leaked",
        "concert",
        "full album",
        "full set",
        "teaser",
        "preview",
        "recorded at",
        "crowd",
        "fancam",
        "radio rip",
        "bootleg rip",
    ];
    let lower = t.title().to_lowercase();
    JUNK.iter().any(|p| has_word(&lower, p))
}

fn current_time_slot() -> &'static str {
    let h = chrono::Local::now().hour();
    if (6..19).contains(&h) {
        "day"
    } else {
        "night"
    }
}

fn transition_key(t: &Track) -> String {
    let g = t.genre.as_deref().unwrap_or("").trim().to_lowercase();
    if !g.is_empty() {
        format!("g:{g}")
    } else {
        let a = track_artists(t)
            .into_iter()
            .next()
            .unwrap_or_else(|| norm(&t.artist()));
        format!("a:{a}")
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

type Features = [f32; N_FEATURES];

#[derive(Clone, Copy)]
struct Playing {
    id: u64,
    feats: Features,
    src: u8,
    variant: char,
    liked: bool,
}

/// In-memory session state for live skip-streak reaction & stale-queue detection.
#[derive(Default)]
struct SessionState {
    skip_streak: u8,
    avoid_genres: HashSet<String>,
    avoid_artists: HashSet<String>,
    last_track: Option<Track>,
    manual_anchor: Option<Track>,
    last_active_unix: u64,
    /// Wave tracks that started playing and still wait for their outcome.
    playing: VecDeque<Playing>,
}

fn session_state() -> &'static Mutex<SessionState> {
    static S: OnceLock<Mutex<SessionState>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(SessionState::default()))
}

/// Clear temporary skip-streak avoidances when user starts liking/finishing tracks.
pub fn reset_skip_streak() {
    if let Ok(mut s) = session_state().lock() {
        s.skip_streak = 0;
        s.avoid_genres.clear();
        s.avoid_artists.clear();
        s.last_active_unix = now_unix();
    }
}

/// Restart the streak count after a pivot, keeping the avoid lists for the next `generate`.
pub fn acknowledge_skip_pivot() {
    if let Ok(mut s) = session_state().lock() {
        s.skip_streak = 0;
    }
}

/// History without the tracks that were skipped early and never liked: a skip is not taste.
fn taste_history<'a>(lib: &'a Library, skipped: &HashMap<u64, u8>) -> Vec<&'a Track> {
    let liked: HashSet<u64> = lib.likes.iter().map(|t| t.id).collect();
    lib.history
        .iter()
        .filter(|t| !skipped.contains_key(&t.id) || liked.contains(&t.id))
        .collect()
}

/// True if the user skipped 2+ tracks in a row and the queue should adapt immediately.
pub fn should_refresh_for_skip_streak() -> bool {
    session_state()
        .lock()
        .map(|s| s.skip_streak >= 2)
        .unwrap_or(false)
}

/// True if idle for >= 2 hours so the Wave queue should refresh gently.
pub fn is_session_stale() -> bool {
    let now = now_unix();
    session_state()
        .lock()
        .map(|s| s.last_active_unix > 0 && now.saturating_sub(s.last_active_unix) >= 2 * 3600)
        .unwrap_or(false)
}

/// Single source of truth for the skip curve: (model_target, artist_delta, is_early_skip, is_strong_skip).
fn classify(pos_sec: f64, dur_sec: f64, finished: bool, strong: f64, light: f64) -> (f32, f32, bool, bool) {
    if finished {
        return (0.8, 0.45, false, false);
    }
    let frac = listen_fraction(pos_sec, dur_sec);
    if pos_sec < strong && frac < 0.8 {
        (-1.0, -0.25, true, true)
    } else if pos_sec < light && frac < 0.25 {
        (-0.4, -0.12, true, false)
    } else if frac >= 0.80 {
        (0.75, 0.40, false, false)
    } else {
        (0.0, 0.0, false, false)
    }
}

fn listen_fraction(pos_sec: f64, dur_sec: f64) -> f64 {
    if dur_sec > 1.0 {
        (pos_sec / dur_sec).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// What the ranking model learns from: 0.0 = rejected, 1.0 = loved.
fn learning_target(pos_sec: f64, dur_sec: f64, finished: bool, strong: f64, light: f64) -> f32 {
    let (_, _, early, very_early) = classify(pos_sec, dur_sec, finished, strong, light);
    let frac = listen_fraction(pos_sec, dur_sec) as f32;
    if finished || frac >= 0.8 {
        0.95
    } else if very_early {
        0.0
    } else if early {
        0.15
    } else {
        frac.max(0.2)
    }
}

/// Graduated skip/listen feedback curve with the default (non-electronic) thresholds.
pub fn classify_listen(pos_sec: f64, dur_sec: f64, finished: bool) -> (f32, f32, bool, bool) {
    classify(pos_sec, dur_sec, finished, 8.0, 25.0)
}

/// Negative feedback weighs less on artists the user has liked at least twice.
fn loved_damping(liked_count: u32) -> f32 {
    if liked_count >= 2 {
        0.35
    } else {
        1.0
    }
}

fn add_slot_genre(model: &mut WaveModel, t: &Track, delta: f32) {
    let g = t.genre.as_deref().unwrap_or("").trim().to_lowercase();
    if g.is_empty() || delta == 0.0 {
        return;
    }
    let v = model
        .slot_genres
        .entry(current_time_slot().to_string())
        .or_default()
        .entry(g)
        .or_insert(0.0);
    *v = (*v + delta).clamp(-2.0, 2.0);
}

fn add_transition(model: &mut WaveModel, from: &Track, to: &Track, delta: f32) {
    if from.id == to.id {
        return;
    }
    let v = model
        .transitions
        .entry(transition_key(from))
        .or_default()
        .entry(transition_key(to))
        .or_insert(0.0);
    *v = (*v + delta).min(3.0);
}

/// Takes the pending features of a Wave track. `None` for anything played outside the Wave,
/// which therefore never trains the model.
fn take_playing(track_id: u64) -> Option<Playing> {
    let mut s = session_state().lock().ok()?;
    let i = s.playing.iter().position(|p| p.id == track_id)?;
    s.playing.remove(i)
}

/// Record a track skip or partial listen from `app.rs` (returns artist delta to apply in `Library`).
pub fn record_skip_or_listen(t: &Track, pos_sec: f64, dur_sec: f64, liked_artist_count: u32) -> f32 {
    let (strong_thr, light_thr) = genre_skip_thresholds(t.genre.as_deref());
    let (target, raw_delta, is_early_skip, is_strong_skip) =
        classify(pos_sec, dur_sec, false, strong_thr, light_thr);
    let artist_delta = if raw_delta < 0.0 {
        raw_delta * loved_damping(liked_artist_count)
    } else {
        raw_delta
    };

    let now = now_unix();
    let prev_track = {
        let mut s = session_state().lock().unwrap_or_else(|e| e.into_inner());
        s.last_active_unix = now;
        let prev = s.last_track.clone();
        if is_early_skip {
            s.skip_streak = s.skip_streak.saturating_add(1);
            if let Some(g) = t.genre.as_deref() {
                let g = g.trim().to_lowercase();
                if !g.is_empty() {
                    s.avoid_genres.insert(g);
                }
            }
            for a in track_artists(t) {
                s.avoid_artists.insert(a);
            }
            if s.manual_anchor.as_ref().is_some_and(|a| a.id == t.id) {
                s.manual_anchor = None;
            }
        } else if pos_sec >= 25.0 || listen_fraction(pos_sec, dur_sec) >= 0.5 {
            s.skip_streak = 0;
            s.avoid_genres.clear();
            s.avoid_artists.clear();
            s.last_track = Some(t.clone());
        }
        prev
    };
    let playing = take_playing(t.id);

    update_model(|model| {
        if is_early_skip {
            let count = model.track_skip_counts.entry(t.id).or_insert(0);
            *count = count.saturating_add(1);
            let days = if is_strong_skip || *count >= 2 {
                14 + ((*count as u64).saturating_sub(1)).min(4) * 7 // 14..42 days cooldown
            } else {
                7 // 7-day cooldown even for light skips
            };
            model.track_cooldowns.insert(t.id, now + days * 86_400);
        }
        if target > 0.0 {
            model.track_skip_counts.remove(&t.id);
        }
        add_slot_genre(model, t, target * 0.2);
        if let Some(prev) = &prev_track {
            if !is_early_skip && target >= 0.0 {
                add_transition(model, prev, t, 0.25);
            }
        }
        if let Some(p) = playing {
            let y = if p.liked {
                1.0
            } else {
                learning_target(pos_sec, dur_sec, false, strong_thr, light_thr)
            };
            model.record_outcome(&p, y, is_early_skip, pos_sec);
        }
    });
    artist_delta
}

/// Record a full track finish (or Repeat::One loop).
pub fn record_finish(t: &Track, is_repeat: bool) -> f32 {
    let now = now_unix();
    let prev_track = {
        let mut s = session_state().lock().unwrap_or_else(|e| e.into_inner());
        s.last_active_unix = now;
        s.skip_streak = 0;
        s.avoid_genres.clear();
        s.avoid_artists.clear();
        s.last_track.replace(t.clone())
    };
    let playing = take_playing(t.id);
    let dur = (t.full_duration.unwrap_or(t.duration) as f64) / 1000.0;
    update_model(|model| {
        model.track_skip_counts.remove(&t.id);
        if is_repeat {
            *model.track_replays.entry(t.id).or_insert(0) += 1;
        }
        add_slot_genre(model, t, if is_repeat { 0.35 } else { 0.2 });
        if let Some(prev) = &prev_track {
            add_transition(model, prev, t, 0.4);
        }
        if let Some(p) = playing {
            let y = if p.liked || is_repeat { 1.0 } else { 0.95 };
            model.record_outcome(&p, y, false, dur);
        }
    });
    if is_repeat { 0.6 } else { 0.45 }
}

/// Record a backward seek / replay ("vício" signal).
pub fn record_replay(t: &Track) -> f32 {
    reset_skip_streak();
    update_model(|model| {
        *model.track_replays.entry(t.id).or_insert(0) += 1;
        model.track_cooldowns.remove(&t.id);
        model.track_skip_counts.remove(&t.id);
    });
    0.5
}

/// Record an explicit Like. The ranking model learns it once, when the playback ends.
pub fn record_like(t: &Track) {
    reset_skip_streak();
    if let Ok(mut s) = session_state().lock() {
        if let Some(p) = s.playing.iter_mut().find(|p| p.id == t.id) {
            p.liked = true;
        }
    }
    update_model(|model| {
        model.track_cooldowns.remove(&t.id);
        model.track_skip_counts.remove(&t.id);
        add_slot_genre(model, t, 0.35);
    });
}

/// Remember features of the currently playing Wave track for online SGD attribution.
pub fn mark_playing_track(track_id: u64) {
    let cached = cached_track_features()
        .lock()
        .ok()
        .and_then(|m| m.get(&track_id).copied());
    if let Ok(mut s) = session_state().lock() {
        s.last_active_unix = now_unix();
        if let Some((feats, src, variant)) = cached {
            s.playing.retain(|p| p.id != track_id);
            s.playing.push_back(Playing { id: track_id, feats, src, variant, liked: false });
            while s.playing.len() > 4 {
                s.playing.pop_front();
            }
        }
    }
}

fn cached_track_features() -> &'static Mutex<HashMap<u64, (Features, u8, char)>> {
    static F: OnceLock<Mutex<HashMap<u64, (Features, u8, char)>>> = OnceLock::new();
    F.get_or_init(|| Mutex::new(HashMap::new()))
}

// =====================================================================
// Learned pairwise ranking (online SGD) + UCB1 bandit + A/B telemetry
// =====================================================================

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AbStats {
    pub plays: u64,
    pub likes: u64,
    pub skips: u64,
    pub total_listen_sec: f64,
}

impl AbStats {
    pub fn like_rate(&self) -> f64 {
        if self.plays == 0 {
            0.0
        } else {
            self.likes as f64 / self.plays as f64
        }
    }
    pub fn skip_rate(&self) -> f64 {
        if self.plays == 0 {
            0.0
        } else {
            self.skips as f64 / self.plays as f64
        }
    }
    pub fn avg_listen_sec(&self) -> f64 {
        if self.plays == 0 {
            0.0
        } else {
            self.total_listen_sec / self.plays as f64
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WaveModel {
    /// File format; older files get their learned weights and stats reset.
    #[serde(default)]
    pub version: u32,
    /// Logistic regression weights, in the order of the `F_*` constants.
    pub weights: Vec<f32>,
    /// UCB1 bandit stats per source (0=related, 1=feat, 2=uploader, 3=search), with time decay
    pub src_pulls: [f32; 4],
    pub src_rewards: [f32; 4],
    /// A/B experiment stats ('A' = baseline fixed, 'B' = learned+MMR)
    pub ab_a: AbStats,
    pub ab_b: AbStats,
    pub batch_count: u64,
    /// Per-track temporary skip cooldown: track_id -> expire_unix_secs
    #[serde(default)]
    pub track_cooldowns: HashMap<u64, u64>,
    #[serde(default)]
    pub track_skip_counts: HashMap<u64, u8>,
    /// Obsession / replay counts (seek-back, Repeat::One)
    #[serde(default)]
    pub track_replays: HashMap<u64, u32>,
    /// Time-of-day genre weights: "day"/"night" -> (genre -> weight)
    #[serde(default)]
    pub slot_genres: HashMap<String, HashMap<String, f32>>,
    /// Transition sequence weights: from_key -> (to_key -> weight)
    #[serde(default)]
    pub transitions: HashMap<String, HashMap<String, f32>>,
    /// Cached waveform acoustic stats (RMS energy, intro length, dynamic range)
    #[serde(default)]
    pub track_energy: HashMap<u64, WaveformStats>,
    #[serde(default)]
    pub last_decay_unix: u64,
}

// Feature indexes of the ranking model
const F_BIAS: usize = 0;
const F_SRC: usize = 1;
const F_CONSENSUS: usize = 2;
const F_AFFINITY: usize = 3;
const F_ENGAGE: usize = 4;
const F_HAS_FEAT: usize = 5;
const F_EMBED: usize = 6;
const F_NOVELTY: usize = 7;
const F_MOOD: usize = 8;
const F_COOC: usize = 9;
const F_PLAYLIST: usize = 10;
const F_TRANSITION: usize = 11;
const F_SLOT: usize = 12;
const F_REPLAY: usize = 13;
const F_ENERGY: usize = 14;
const F_DEAD_INTRO: usize = 15;
const N_FEATURES: usize = 16;

/// Starting weights, in `F_*` order. Learning is softly pulled back towards them.
const PRIOR_WEIGHTS: Features = [
    -2.0, 1.0, 1.05, 0.7, 1.0, 0.4, 0.85, 0.35, 1.4, 0.45, 0.35, 0.45, 0.35, 0.6, 0.45, -0.3,
];
const MODEL_VERSION: u32 = 2;
const HALF_LIFE_DAYS: f32 = 30.0;

fn dot(w: &[f32], f: &Features) -> f32 {
    w.iter().zip(f.iter()).map(|(a, b)| a * b).sum()
}

fn model_lock() -> &'static Mutex<()> {
    static L: Mutex<()> = Mutex::new(());
    &L
}

/// Load, change and save the model as one step, so concurrent events don't overwrite each other.
fn update_model<R>(f: impl FnOnce(&mut WaveModel) -> R) -> R {
    let _guard = model_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut model = WaveModel::load();
    model.decay(now_unix());
    let out = f(&mut model);
    model.save();
    out
}

impl Default for WaveModel {
    fn default() -> Self {
        Self {
            version: MODEL_VERSION,
            weights: PRIOR_WEIGHTS.to_vec(),
            src_pulls: [1.0; 4],
            src_rewards: [0.6, 0.5, 0.45, 0.35],
            ab_a: AbStats::default(),
            ab_b: AbStats::default(),
            batch_count: 0,
            track_cooldowns: HashMap::new(),
            track_skip_counts: HashMap::new(),
            track_replays: HashMap::new(),
            slot_genres: HashMap::new(),
            transitions: HashMap::new(),
            track_energy: HashMap::new(),
            last_decay_unix: 0,
        }
    }
}

impl WaveModel {
    fn path() -> PathBuf {
        #[cfg(test)]
        let base = std::env::temp_dir().join(format!("wave-test-{}", std::process::id()));
        #[cfg(not(test))]
        let base = dirs::config_dir().unwrap_or_else(std::env::temp_dir);
        base.join("scloud").join("wave_model.json")
    }

    pub fn load() -> Self {
        let path = Self::path();
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        match serde_json::from_str::<Self>(&text) {
            Ok(mut m) => {
                m.migrate();
                m
            }
            Err(e) => {
                // Keep the broken file for inspection instead of silently overwriting it
                eprintln!("wave model unreadable: {e}");
                let _ = std::fs::rename(&path, path.with_extension("json.corrupt"));
                Self::default()
            }
        }
    }

    /// Files from before version 2 learned from wrong signals: reset what was learned,
    /// keep cooldowns, replays, transitions, genres and waveforms.
    fn migrate(&mut self) {
        if self.version == MODEL_VERSION && self.weights.len() == N_FEATURES {
            return;
        }
        let fresh = Self::default();
        self.version = fresh.version;
        self.weights = fresh.weights;
        self.src_pulls = fresh.src_pulls;
        self.src_rewards = fresh.src_rewards;
        self.ab_a = AbStats::default();
        self.ab_b = AbStats::default();
    }

    /// Writes a temporary file and renames it over the old one.
    pub fn save(&self) {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let Ok(json) = serde_json::to_string(self) else {
            return;
        };
        let tmp = path.with_extension("json.tmp");
        let res = std::fs::write(&tmp, json).and_then(|_| std::fs::rename(&tmp, &path));
        if let Err(e) = res {
            eprintln!("wave model not saved: {e}");
        }
    }

    /// Exponential forgetting (half-life of 30 days), applied at most once a day.
    fn decay(&mut self, now: u64) {
        if self.last_decay_unix == 0 {
            self.last_decay_unix = now;
            return;
        }
        let days = now.saturating_sub(self.last_decay_unix) / 86_400;
        if days == 0 {
            return;
        }
        self.last_decay_unix += days * 86_400;
        let k = 0.5f32.powf(days as f32 / HALF_LIFE_DAYS);
        for s in 0..4 {
            let mean = self.src_rewards[s] / self.src_pulls[s].max(1.0);
            self.src_pulls[s] = (self.src_pulls[s] * k).max(1.0);
            self.src_rewards[s] = mean * self.src_pulls[s];
        }
        for map in self.transitions.values_mut().chain(self.slot_genres.values_mut()) {
            for v in map.values_mut() {
                *v *= k;
            }
            map.retain(|_, v| v.abs() > 0.02);
        }
        self.transitions.retain(|_, m| !m.is_empty());
        self.track_cooldowns.retain(|_, until| *until > now);
        // Skip counts only matter while recent
        let cooling: HashSet<u64> = self.track_cooldowns.keys().copied().collect();
        if self.track_skip_counts.len() > 2000 {
            self.track_skip_counts.retain(|id, _| cooling.contains(id));
        }
    }

    /// One online logistic regression step for a finished Wave playback. `target` is in 0..=1.
    fn record_outcome(&mut self, p: &Playing, target: f32, skipped: bool, listen_sec: f64) {
        const LR: f32 = 0.05;
        const PULL: f32 = 0.002;
        let pred = 1.0 / (1.0 + (-dot(&self.weights, &p.feats)).exp());
        let err = target - pred;
        for (i, (w, f)) in self.weights.iter_mut().zip(p.feats.iter()).enumerate() {
            *w = (*w + LR * err * f + PULL * (PRIOR_WEIGHTS[i] - *w)).clamp(-4.0, 4.0);
        }
        let s = (p.src as usize).min(3);
        self.src_pulls[s] += 1.0;
        self.src_rewards[s] += target.clamp(0.0, 1.0);

        let ab = if p.variant == 'A' {
            &mut self.ab_a
        } else {
            &mut self.ab_b
        };
        ab.plays += 1;
        if p.liked {
            ab.likes += 1;
        }
        if skipped {
            ab.skips += 1;
        }
        ab.total_listen_sec += listen_sec.max(0.0);
    }

    /// UCB1 exploration bonus for a candidate source, calibrated by WaveMode temperature.
    fn ucb_bonus_for_mode(&self, src: u8, mode: WaveMode) -> f32 {
        let s = (src as usize).min(3);
        let total: f32 = self.src_pulls.iter().sum::<f32>().max(1.0);
        let pulls = self.src_pulls[s].max(1.0);
        let mean = self.src_rewards[s] / pulls;
        let c = match mode {
            WaveMode::Discover => 0.42,
            WaveMode::Favorite => 0.12,
            _ => 0.25,
        };
        let explore = c * ((total + 1.0).ln() / pulls).sqrt();
        (mean * 0.35 + explore).clamp(0.0, 0.85)
    }

    pub fn ab_summary(&self) -> String {
        format!(
            "A(fixo): {} plays | like {:.1}% | skip {:.1}% | {:.0}s médio || B(aprendido+MMR): {} plays | like {:.1}% | skip {:.1}% | {:.0}s médio",
            self.ab_a.plays,
            self.ab_a.like_rate() * 100.0,
            self.ab_a.skip_rate() * 100.0,
            self.ab_a.avg_listen_sec(),
            self.ab_b.plays,
            self.ab_b.like_rate() * 100.0,
            self.ab_b.skip_rate() * 100.0,
            self.ab_b.avg_listen_sec(),
        )
    }
}

pub fn ab_summary() -> String {
    WaveModel::load().ab_summary()
}

// =====================================================================
// In-memory TTL cache for Wave source calls
// =====================================================================

const CACHE_TTL: Duration = Duration::from_secs(180);
const CACHE_MAX_ENTRIES: usize = 128;

fn source_cache() -> &'static Mutex<HashMap<String, (Instant, Vec<Track>)>> {
    static C: OnceLock<Mutex<HashMap<String, (Instant, Vec<Track>)>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_fetch<F>(key: String, f: F) -> Vec<Track>
where
    F: FnOnce() -> Vec<Track>,
{
    if let Ok(cache) = source_cache().lock() {
        if let Some((ts, tracks)) = cache.get(&key) {
            if ts.elapsed() < CACHE_TTL {
                return tracks.clone();
            }
        }
    }
    let tracks = f();
    if !tracks.is_empty() {
        if let Ok(mut cache) = source_cache().lock() {
            if cache.len() >= CACHE_MAX_ENTRIES {
                // Evict expired or oldest entry
                cache.retain(|_, (ts, _)| ts.elapsed() < CACHE_TTL);
                if cache.len() >= CACHE_MAX_ENTRIES {
                    if let Some(oldest) = cache
                        .iter()
                        .min_by_key(|(_, (ts, _))| *ts)
                        .map(|(k, _)| k.clone())
                    {
                        cache.remove(&oldest);
                    }
                }
            }
            cache.insert(key, (Instant::now(), tracks.clone()));
        }
    }
    tracks
}

/// Pairwise similarity penalty (0.0..=1.0) for MMR batch diversification.
fn mmr_pair_sim(a: &TrackInfo, b: &TrackInfo) -> f32 {
    let mut sim = 0.0f32;
    if a.arts.iter().any(|x| b.arts.contains(x)) {
        sim += 0.65;
    }
    if a.uploader.is_some() && a.uploader == b.uploader {
        sim += 0.25;
    }
    if !a.genre.is_empty() && a.genre == b.genre {
        sim += 0.20;
    }
    sim.min(1.0)
}

struct Candidate {
    score: f32,
    track: Track,
    info: TrackInfo,
    src: u8,
    feats: Features,
}

/// Index of the best MMR candidate that respects the per-artist cap.
fn pick_mmr(
    pool: &[Candidate],
    chosen: &[Candidate],
    per_artist: &HashMap<String, u8>,
    cap: u8,
    discovery_only: bool,
) -> Option<usize> {
    const LAMBDA: f32 = 0.72;
    let mut best: Option<(usize, f32)> = None;
    for (i, c) in pool.iter().enumerate() {
        if (discovery_only && c.src == 0) || over_cap(&c.info, per_artist, cap) {
            continue;
        }
        let max_sim = chosen
            .iter()
            .map(|s| mmr_pair_sim(&c.info, &s.info))
            .fold(0.0f32, f32::max);
        let mmr = LAMBDA * c.score - (1.0 - LAMBDA) * max_sim * 2.2;
        if best.map_or(true, |(_, b)| mmr > b) {
            best = Some((i, mmr));
        }
    }
    best.map(|(i, _)| i)
}

fn over_cap(info: &TrackInfo, per_artist: &HashMap<String, u8>, cap: u8) -> bool {
    info.arts
        .iter()
        .any(|a| per_artist.get(a).copied().unwrap_or(0) >= cap)
}

fn count_artists(info: &TrackInfo, per_artist: &mut HashMap<String, u8>) {
    for a in &info.arts {
        *per_artist.entry(a.clone()).or_default() += 1;
    }
}

/// Pick up to `n` items with probability proportional to their weight.
fn weighted_pick<T: Clone>(items: &[(T, f32)], n: usize) -> Vec<T> {
    let mut pool: Vec<(T, f32)> = items.iter().filter(|x| x.1 > 0.0).cloned().collect();
    let mut out = Vec::new();
    while out.len() < n && !pool.is_empty() {
        let total: f32 = pool.iter().map(|x| x.1).sum();
        let mut r = rand_f32() * total;
        let mut idx = pool.len() - 1;
        for (i, x) in pool.iter().enumerate() {
            if r < x.1 {
                idx = i;
                break;
            }
            r -= x.1;
        }
        out.push(pool.remove(idx).0);
    }
    out
}

impl Profile {
    /// `in_queue`: tracks already in the wave queue (to avoid repeats).
    /// `fallback`: tracks to use if you haven't listened to anything yet (trending from the home page).
    /// `radio`: the track "Track radio" is built from.
    pub fn build(
        kind: WaveKind,
        lib: &Library,
        in_queue: &[Track],
        fallback: &[Track],
        radio: Option<&Track>,
    ) -> Self {
        let mut artists: HashMap<String, f32> = HashMap::new();
        let mut feats: HashMap<String, f32> = HashMap::new();
        let mut uploaders: HashMap<u64, f32> = HashMap::new();

        let (hist_w, like_w, hist_n) = match kind {
            WaveKind::Day | WaveKind::Radio => (1.0, 0.6, 30),
            WaveKind::Taste => (0.5, 1.5, 200),
        };
        let history = taste_history(lib, &WaveModel::load().track_skip_counts);
        for (i, t) in history.iter().take(hist_n).enumerate() {
            // recent plays weigh more
            let w = hist_w * (1.0 - i as f32 / (hist_n as f32 * 1.5));
            for a in track_artists(t) {
                *artists.entry(a).or_default() += w;
            }
            for a in feat_artists(t) {
                *feats.entry(a).or_default() += w;
            }
            if let Some(uid) = t.user.as_ref().and_then(|u| u.id) {
                *uploaders.entry(uid).or_default() += w;
            }
        }
        for t in lib.likes.iter().take(300) {
            for a in track_artists(t) {
                *artists.entry(a).or_default() += like_w;
            }
            for a in feat_artists(t) {
                *feats.entry(a).or_default() += like_w;
            }
            if let Some(uid) = t.user.as_ref().and_then(|u| u.id) {
                *uploaders.entry(uid).or_default() += like_w;
            }
        }
        for (a, fb) in &lib.artist_feedback {
            *artists.entry(a.clone()).or_default() += fb;
        }
        // smoothing: an artist you played 50 times in a row shouldn't take over the whole wave
        for v in artists.values_mut().chain(feats.values_mut()) {
            *v = v.signum() * v.abs().sqrt();
        }
        for v in uploaders.values_mut() {
            *v = v.sqrt();
        }

        let seeds: Vec<Track> = match kind {
            WaveKind::Day | WaveKind::Radio => history
                .iter()
                .copied()
                .take(60)
                .chain(lib.likes.iter().take(30))
                .cloned()
                .collect(),
            WaveKind::Taste => lib
                .likes
                .iter()
                .take(200)
                .chain(history.iter().copied().take(60))
                .cloned()
                .collect(),
        };

        // radio: start from one track; its artists and features matter most
        let seeds = match (kind, radio) {
            (WaveKind::Radio, Some(r)) => {
                for a in track_artists(r) {
                    *artists.entry(a).or_default() += 4.0;
                }
                for a in feat_artists(r) {
                    *feats.entry(a).or_default() += 4.0;
                }
                if let Some(uid) = r.user.as_ref().and_then(|u| u.id) {
                    *uploaders.entry(uid).or_default() += 4.0;
                }
                vec![r.clone()]
            }
            _ => seeds,
        };
        let seeds = if seeds.is_empty() {
            fallback.iter().take(15).cloned().collect()
        } else {
            seeds
        };

        // Hard-exclude disliked, already queued, and the last 25-40 played tracks
        // so the FY stops looping the same songs back into the queue.
        let mut exclude: HashSet<u64> = lib.disliked.iter().copied().collect();
        exclude.extend(in_queue.iter().map(|t| t.id));
        let hard_recent = if kind == WaveKind::Day { 40 } else { 25 };
        exclude.extend(lib.history.iter().take(hard_recent).map(|t| t.id));
        let soft_window = if kind == WaveKind::Day { 80 } else { 50 };
        let mut soft_recent: HashMap<u64, f32> = HashMap::new();
        for (i, t) in lib.history.iter().enumerate().skip(hard_recent).take(soft_window) {
            let decay = 1.0 - ((i - hard_recent) as f32 / (soft_window as f32 + 1.0));
            soft_recent.entry(t.id).or_insert(1.2 * decay.max(0.15));
        }
        let recent_artists: HashSet<String> = in_queue
            .iter()
            .rev()
            .take(12)
            .chain(lib.history.iter().take(6))
            .flat_map(track_artists)
            .collect();
        let taste_vec = build_taste_embedding(lib, &history, kind);
        let cooc_artists = build_artist_cooc(lib, &history);
        let dominant_script = dominant_library_script(lib);
        let playlist_tracks: HashSet<u64> = lib
            .playlists
            .iter()
            .flat_map(|pl| pl.tracks.iter().map(|t| t.id))
            .collect();
        let mut artist_like_counts: HashMap<String, u32> = HashMap::new();
        for t in &lib.likes {
            for a in track_artists(t) {
                *artist_like_counts.entry(a).or_default() += 1;
            }
        }
        let last_track_key = session_state()
            .lock()
            .ok()
            .and_then(|s| s.last_track.as_ref().map(transition_key))
            .or_else(|| lib.history.first().map(transition_key));

        Self {
            kind,
            mode: WaveMode::Mix,
            seeds,
            artists,
            feats,
            uploaders,
            exclude,
            soft_recent,
            recent_artists,
            taste_vec,
            cooc_artists,
            dominant_script,
            playlist_tracks,
            last_track_key,
            artist_like_counts,
        }
    }

    pub fn with_mode(mut self, mode: WaveMode) -> Self {
        self.mode = mode;
        self
    }
}

/// Generate a batch of tracks (blocking, call it in the background).
pub fn generate(api: &Client, p: &Profile, count: usize) -> Vec<Track> {
    // --- choose what to start from ---
    let is_mood = matches!(p.mode, WaveMode::Calm | WaveMode::Energetic | WaveMode::NoWords);
    let seed_items: Vec<(Track, f32)> = p
        .seeds
        .iter()
        .map(|t| {
            let w: f32 = track_artists(t)
                .iter()
                .map(|a| p.artists.get(a).copied().unwrap_or(0.0))
                .sum();
            let mood_mult = if is_mood {
                if p.mode.matches(t) { 2.5 } else { 0.4 }
            } else {
                1.0
            };
            (t.clone(), (w.max(0.2) * mood_mult).sqrt())
        })
        .collect();
    // seeds come from different artists: weights are smoothed, at most one seed track per artist
    let mut seeds: Vec<Track> = Vec::new();
    let mut seed_artists: HashSet<String> = HashSet::new();
    let radio = p.kind == WaveKind::Radio;
    for t in weighted_pick(&seed_items, seed_items.len().min(60)) {
        let arts = track_artists(&t);
        if !radio && arts.iter().any(|a| seed_artists.contains(a)) {
            continue;
        }
        seed_artists.extend(arts);
        seeds.push(t);
        if seeds.len() >= if radio { 1 } else { 6 } {
            break;
        }
    }

    let mut feat_items: Vec<(String, f32)> = p.feats.iter().map(|(k, v)| (k.clone(), *v)).collect();
    feat_items.retain(|x| p.artists.get(&x.0).copied().unwrap_or(0.0) > -1.0);
    let feat_names = weighted_pick(&feat_items, 4);

    let up_items: Vec<(u64, f32)> = p.uploaders.iter().map(|(k, v)| (*k, *v)).collect();
    let uploaders = weighted_pick(
        &up_items,
        match (p.kind, p.mode) {
            (_, WaveMode::Favorite) => 3,
            (WaveKind::Radio, _) => 2,
            _ => 1,
        },
    );

    // --- collect candidates with bounded concurrency (max 4 workers) + TTL cache ---
    enum Job {
        Related(u64),
        Feat(String),
        Uploader(u64),
        Query(String),
    }
    let mut jobs: VecDeque<Job> = VecDeque::new();
    for t in &seeds {
        jobs.push_back(Job::Related(t.id));
    }
    // Radio variety: also expand two of the closest neighbours of the chosen track
    if radio {
        if let Some(r) = seeds.first() {
            let near = cached_fetch(format!("rel:{}", r.id), || api.related(r.id).unwrap_or_default());
            let items: Vec<(u64, f32)> = near
                .iter()
                .take(10)
                .filter(|t| t.id != r.id && !p.exclude.contains(&t.id))
                .map(|t| (t.id, 1.0))
                .collect();
            for id in weighted_pick(&items, 2) {
                jobs.push_back(Job::Related(id));
            }
        }
    }
    for name in &feat_names {
        jobs.push_back(Job::Feat(name.clone()));
    }
    for uid in &uploaders {
        jobs.push_back(Job::Uploader(*uid));
    }
    let qs = p.mode.queries();
    if !qs.is_empty() {
        let start = (rand_f32() * qs.len() as f32) as usize;
        for k in 0..3.min(qs.len()) {
            jobs.push_back(Job::Query(qs[(start + k) % qs.len()].to_string()));
        }
    } else if !radio && matches!(p.mode, WaveMode::Mix | WaveMode::Discover) {
        // Pull fresh DJs/tracks from the user's own seed genres instead of looping related()
        let mut g_counts: HashMap<String, usize> = HashMap::new();
        for s in &p.seeds {
            if let Some(g) = s.genre.as_deref() {
                let g = g.trim().to_lowercase();
                if g.len() >= 3 && g != "other" && g != "music" {
                    *g_counts.entry(g).or_default() += 1;
                }
            }
        }
        let mut top_g: Vec<(String, usize)> = g_counts.into_iter().collect();
        top_g.sort_by(|a, b| b.1.cmp(&a.1));
        if !top_g.is_empty() {
            let pick_n = 3.min(top_g.len());
            let start = (rand_f32() * top_g.len() as f32) as usize;
            for k in 0..pick_n {
                jobs.push_back(Job::Query(top_g[(start + k) % top_g.len()].0.clone()));
            }
        }
    }
    let worker_count = jobs.len().clamp(1, 4);
    let jobs = Mutex::new(jobs);
    let results: Mutex<Vec<(Track, u8)>> = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..worker_count {
            s.spawn(|| loop {
                let job = {
                    let Ok(mut q) = jobs.lock() else { break };
                    q.pop_front()
                };
                let Some(job) = job else { break };
                let (tracks, src) = match job {
                    Job::Related(id) => (
                        cached_fetch(format!("rel:{id}"), || api.related(id).unwrap_or_default()),
                        0u8,
                    ),
                    Job::Feat(name) => {
                        let found = cached_fetch(format!("feat:{name}"), || {
                            api.search_tracks(&name, 0)
                                .map(|p| p.tracks)
                                .unwrap_or_default()
                        });
                        let filtered = found
                            .into_iter()
                            .filter(|t| track_artists(t).iter().any(|a| a == &name))
                            .collect();
                        (filtered, 1u8)
                    }
                    Job::Uploader(uid) => (
                        cached_fetch(format!("up:{uid}"), || {
                            api.user_tracks(uid, 20).unwrap_or_default()
                        }),
                        2u8,
                    ),
                    Job::Query(q) => {
                        let offset = ((rand_f32() * 3.0) as u32) * 20;
                        (
                            cached_fetch(format!("q:{q}:{offset}"), || {
                                api.search_tracks(&q, offset)
                                    .map(|p| p.tracks)
                                    .unwrap_or_default()
                            }),
                            3u8,
                        )
                    }
                };
                // A source repeating a track is not consensus
                let mut seen = HashSet::new();
                let tracks: Vec<Track> = tracks.into_iter().filter(|t| seen.insert(t.id)).collect();
                if let Ok(mut out) = results.lock() {
                    out.extend(tracks.into_iter().map(|t| (t, src)));
                }
            });
        }
    });
    let candidates = results.into_inner().unwrap_or_default();

    // --- load learned model & select A/B variant ---
    let model = update_model(|m| {
        m.batch_count = m.batch_count.wrapping_add(1);
        m.clone()
    });
    let use_learned_mmr = (model.batch_count % 2) == 1; // B = learned+MMR, A = baseline fixed

    // --- aggregate candidates (keep multi-source consensus count!) ---
    let max_aff = p.artists.values().copied().fold(1.0f32, f32::max);
    // id -> (track, best_src, hit_count)
    let mut agg: HashMap<u64, (Track, u8, u8)> = HashMap::new();
    for (t, src) in candidates {
        if p.exclude.contains(&t.id) || t.is_preview() || !t.is_playable() {
            continue;
        }
        let dur = t.full_duration.unwrap_or(t.duration);
        if dur > 0 && !(MIN_TRACK_MS..=MAX_TRACK_MS).contains(&dur) {
            continue;
        }
        agg.entry(t.id)
            .and_modify(|e| {
                e.1 = e.1.min(src);
                e.2 = e.2.saturating_add(1);
            })
            .or_insert((t, src, 1));
    }

    // --- ranking (learned pairwise weights + embedding cosine + UCB1 bandit + soft recency) ---
    let now = now_unix();
    let slot = current_time_slot();
    let (avoid_genres, avoid_artists) = session_state()
        .lock()
        .map(|s| (s.avoid_genres.clone(), s.avoid_artists.clone()))
        .unwrap_or_default();
    let variant_char = if use_learned_mmr { 'B' } else { 'A' };
    // Compute user's median RMS energy so Calm/Energetic adapts to heavily mastered genres (e.g. dubstep/riddim)
    let median_rms: f32 = {
        let mut vals: Vec<f32> = model.track_energy.values().map(|ws| ws.rms_energy).collect();
        if vals.len() >= 3 {
            vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            vals[vals.len() / 2]
        } else {
            0.50
        }
    };
    let is_mood = matches!(p.mode, WaveMode::Calm | WaveMode::Energetic | WaveMode::NoWords);
    let next_map = p.last_track_key.as_ref().and_then(|k| model.transitions.get(k));
    let mut scored: Vec<Candidate> = Vec::new();
    for (_, (t, src, hits)) in agg {
        // Respect active per-track skip cooldowns (auto-expires without burning the artist)
        if model.track_cooldowns.get(&t.id).is_some_and(|&until| now < until) {
            continue;
        }
        let info = TrackInfo::new(&t);
        let arts = &info.arts;
        let taste = |a: &String| p.artists.get(a).copied().unwrap_or(0.0);
        // 1.0 normally, smaller when the user has liked this artist more than once
        let damping = loved_damping(
            arts.iter()
                .filter_map(|a| p.artist_like_counts.get(a).copied())
                .max()
                .unwrap_or(0),
        );
        if damping == 1.0 && arts.iter().any(|a| taste(a) < -2.5) {
            continue; // you keep skipping this artist
        }
        let max_a = arts.iter().map(taste).fold(0.0f32, f32::max);
        let min_a = arts.iter().map(taste).fold(0.0f32, f32::min);
        let raw = if min_a < -0.5 { max_a + min_a * 0.85 * damping } else { max_a };
        let affinity = (raw.signum() * (1.0 + raw.abs()).ln() / (1.0 + max_aff).ln()).clamp(-1.0, 1.0);
        let known = arts.iter().any(|a| taste(a) > 0.3);
        let has_feat = arts.iter().any(|a| p.feats.contains_key(a));

        let mut f: Features = [0.0; N_FEATURES];
        f[F_BIAS] = 1.0;
        f[F_SRC] = match src {
            0 => 1.0,
            1 => 0.9,
            2 => 0.7,
            _ => 0.6,
        };
        f[F_CONSENSUS] = hits.saturating_sub(1).min(3) as f32 / 3.0;
        f[F_AFFINITY] = affinity;
        f[F_ENGAGE] = engagement_bonus(&t, p.mode);
        f[F_HAS_FEAT] = has_feat as u8 as f32;
        f[F_EMBED] = cosine_sim(&info.embedding(), &p.taste_vec);
        f[F_NOVELTY] = if known {
            0.0
        } else if p.kind == WaveKind::Day {
            1.0
        } else {
            0.2
        };
        f[F_MOOD] = if !is_mood {
            0.0
        } else if p.mode.matches(&t) {
            1.0
        } else {
            -0.65
        };
        f[F_COOC] = arts
            .iter()
            .filter_map(|a| p.cooc_artists.get(a).copied())
            .fold(0.0f32, f32::max);
        f[F_PLAYLIST] = p.playlist_tracks.contains(&t.id) as u8 as f32;
        f[F_TRANSITION] = next_map
            .and_then(|m| m.get(&transition_key(&t)))
            .map_or(0.0, |w| (w * 0.2 / 0.45).min(1.0));
        f[F_SLOT] = model
            .slot_genres
            .get(slot)
            .and_then(|m| m.get(&info.genre))
            .map_or(0.0, |w| (w * 0.25 / 0.35).clamp(-1.0, 1.0));
        f[F_REPLAY] = model.track_replays.get(&t.id).map_or(0.0, |r| (*r).min(4) as f32 / 4.0);
        if let Some(ws) = model.track_energy.get(&t.id) {
            let delta = ws.rms_energy - median_rms;
            f[F_ENERGY] = match p.mode {
                WaveMode::Calm if delta < -0.05 => 1.0,
                WaveMode::Calm if delta > 0.08 => -1.0,
                WaveMode::Energetic if delta > 0.03 => 1.0,
                WaveMode::Energetic if delta < -0.10 => -1.0,
                _ => 0.0,
            };
            f[F_DEAD_INTRO] = (ws.intro_frac > 0.25) as u8 as f32;
        }

        let mut score = if use_learned_mmr {
            dot(&model.weights, &f)
                + model.ucb_bonus_for_mode(src, p.mode)
                + rand_f32() * 0.55 // meaningful tie-breaker so queues stay fresh
        } else {
            // Baseline: fixed hand-tuned weights, without embeddings, UCB1 or learning
            let mut base = PRIOR_WEIGHTS;
            base[F_BIAS] = 0.0;
            base[F_AFFINITY] = if p.kind == WaveKind::Taste { 0.7 } else { 0.4 };
            base[F_EMBED] = 0.0;
            base[F_NOVELTY] = if p.kind == WaveKind::Day { 0.35 } else { 0.0 };
            dot(&base, &f) + rand_f32() * 0.75
        };

        // --- fixed rules: user intent and safety nets, deliberately not learned ---

        // Script / language consistency (gentle nudge, relaxed in Discover)
        if detect_script(&t.title()) == p.dominant_script {
            score += 0.12;
        } else if p.mode != WaveMode::Discover {
            score -= 0.20;
        }
        // Anti-junk SoundCloud upload filter (crowd rips, snippets, leaks, full albums)
        if is_junk_upload(&t) && !p.playlist_tracks.contains(&t.id) {
            score -= 1.2;
        }
        // Live skip-streak pivot
        if avoid_genres.contains(&info.genre) {
            score -= 0.9;
        }
        if arts.iter().any(|a| avoid_artists.contains(a)) {
            score -= 1.1 * damping;
        }
        let plays = t.playback_count.unwrap_or(0) as f32;
        match p.mode {
            WaveMode::Discover if known => score -= 1.2,
            WaveMode::Discover => score += 0.4,
            WaveMode::Favorite if known || has_feat => score += 1.0,
            WaveMode::Favorite => score -= 0.4,
            WaveMode::Popular => score += (plays.max(1.0).log10() - 4.0).clamp(-1.0, 2.0) * 0.6,
            _ => {}
        }
        // Soft recency decay (allows occasional replays)
        if let Some(pen) = p.soft_recent.get(&t.id) {
            score -= *pen;
        }
        if arts.iter().any(|a| p.recent_artists.contains(a)) {
            score -= 1.4;
        }
        scored.push(Candidate { score, track: t, info, src, feats: f });
    }
    scored.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));

    // --- strict canonical dedupe + MMR diversity selection ---
    let cap: u8 = if p.mode == WaveMode::Favorite || radio { 2 } else { 1 };
    let mut pool: Vec<Candidate> = Vec::with_capacity(scored.len());
    let mut seen_canon: HashSet<String> = HashSet::new();
    for c in scored {
        if let Some(ck) = c.info.canonical_key() {
            if !seen_canon.insert(ck) {
                continue;
            }
        }
        // Also guard against near-duplicate titles by the same primary artist
        if pool.iter().take(40).any(|prev| prev.info.is_near_duplicate(&c.info)) {
            continue;
        }
        pool.push(c);
    }

    let mut per_artist: HashMap<String, u8> = HashMap::new();
    let mut chosen: Vec<Candidate> = Vec::new();
    if use_learned_mmr {
        // Z-score normalize relevance before MMR so feature scales never swallow diversity penalty
        if pool.len() > 1 {
            let n = pool.len() as f32;
            let mean = pool.iter().map(|c| c.score).sum::<f32>() / n;
            let std = (pool.iter().map(|c| (c.score - mean).powi(2)).sum::<f32>() / n)
                .sqrt()
                .max(0.15);
            for c in &mut pool {
                c.score = (c.score - mean) / std;
            }
        }
        // MMR greedy selection reserving ~1/3 of slots for non-related discovery sources
        let max_discovery = (count / 3).max(4) as u8;
        let mut discovery_used = 0u8;
        while chosen.len() < count && !pool.is_empty() {
            let need_discovery = discovery_used < max_discovery && chosen.len() % 3 == 2;
            let mut best = pick_mmr(&pool, &chosen, &per_artist, cap, need_discovery);
            if best.is_none() && need_discovery {
                best = pick_mmr(&pool, &chosen, &per_artist, cap, false);
            }
            let idx = match best {
                Some(i) => i,
                None if chosen.len() < count / 2 => 0, // ignore the cap rather than return too little
                None => break,
            };
            let picked = pool.remove(idx);
            if picked.src != 0 {
                discovery_used += 1;
            }
            count_artists(&picked.info, &mut per_artist);
            chosen.push(picked);
        }
    } else {
        let mut rest: Vec<Candidate> = Vec::new();
        for c in pool {
            if chosen.len() >= count {
                break;
            }
            if over_cap(&c.info, &per_artist, cap) {
                rest.push(c);
                continue;
            }
            count_artists(&c.info, &mut per_artist);
            chosen.push(c);
        }
        if chosen.len() < count / 2 {
            let missing = count / 2 - chosen.len();
            chosen.extend(rest.into_iter().take(missing));
        }
    }

    // Only the tracks actually delivered can be played, so only their features are kept
    if let Ok(mut fm) = cached_track_features().lock() {
        if fm.len() > 512 {
            fm.clear();
        }
        for c in &chosen {
            fm.insert(c.track.id, (c.feats, c.src, variant_char));
        }
    }
    chosen.into_iter().map(|c| c.track).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Client;

    fn track(artist: &str, title: &str) -> Track {
        serde_json::from_value(serde_json::json!({
            "id": 1, "title": title, "user": { "username": artist }
        }))
        .unwrap()
    }

    #[test]
    fn parses_feats() {
        let t = track(
            "Платина",
            "Платина & OG Buda - Групи (feat. Big Baby Tape) [prod. by Heavy Keyzz]",
        );
        let a = track_artists(&t);
        for n in ["платина", "og buda", "big baby tape", "heavy keyzz"] {
            assert!(a.contains(&n.to_string()), "{n} not in {a:?}");
        }
        let t = track("LOVV66", "LOVV66 x cardinparis - Trap");
        let a = track_artists(&t);
        assert!(a.contains(&"cardinparis".to_string()), "{a:?}");
        let t = track("Aarne", "Не в тусе ft. Платина");
        assert!(track_artists(&t).contains(&"платина".to_string()));
    }

    #[test]
    fn canonical_key_dedupes_reposts_and_keeps_versions() {
        let a = track("Artist", "Artist - Night Drive (feat. Guest) [prod. X]");
        let b = track("Artist", "Night Drive (Official Audio)");
        let remix = track("Artist", "Night Drive (Remix)");
        let repost = track("Other Account", "Artist - Night Drive");
        let (a, b, remix, repost) = (TrackInfo::new(&a), TrackInfo::new(&b), TrackInfo::new(&remix), TrackInfo::new(&repost));
        assert_eq!(a.canonical_key(), b.canonical_key());
        assert_eq!(a.canonical_key(), repost.canonical_key());
        assert_ne!(a.canonical_key(), remix.canonical_key());
        assert!(a.is_near_duplicate(&b));
        assert!(!a.is_near_duplicate(&remix));
        let x = TrackInfo::new(&track("Artist", "Night Drive - Slowed"));
        let y = TrackInfo::new(&track("Artist", "Ocean - Slowed"));
        assert_ne!(x.canonical_key(), y.canonical_key());
    }

    #[test]
    fn bayesian_smoothing_beats_tiny_sample_bias() {
        let tiny: Track = serde_json::from_value(serde_json::json!({
            "id": 1, "title": "Tiny", "playback_count": 2, "likes_count": 1
        }))
        .unwrap();
        let proven: Track = serde_json::from_value(serde_json::json!({
            "id": 2, "title": "Proven", "playback_count": 5000, "likes_count": 400
        }))
        .unwrap();
        assert!(engagement_bonus(&proven, WaveMode::Mix) > engagement_bonus(&tiny, WaveMode::Mix));
    }

    #[test]
    fn graduated_skip_and_junk_filter_work() {
        let (t1, d1, early1, strong1) = classify_listen(4.0, 180.0, false);
        assert!(early1 && strong1 && t1 <= -0.9 && d1 < 0.0);
        let (t2, _, early2, strong2) = classify_listen(16.0, 180.0, false);
        assert!(early2 && !strong2 && t2 < 0.0 && t2 > t1);
        let (t3, d3, early3, _) = classify_listen(90.0, 180.0, false);
        assert!(!early3 && t3 == 0.0 && d3 == 0.0);
        let (t4, d4, early4, _) = classify_listen(160.0, 180.0, false);
        assert!(!early4 && t4 > 0.5 && d4 > 0.0);

        let junk = track("Artist", "Song (snippet leak live at venue)");
        let clean = track("Artist", "Song");
        assert!(is_junk_upload(&junk));
        assert!(!is_junk_upload(&clean));
    }

    #[test]
    fn waveform_and_script_and_thresholds_work() {
        let calm = vec![0.1f32; 200];
        let loud = vec![0.8f32; 200];
        assert!(analyze_waveform(&loud).rms_energy > analyze_waveform(&calm).rms_energy);
        assert_eq!(detect_script("Night Drive"), "latin");
        assert_eq!(detect_script("Ночной Драйв"), "cyrillic");
        assert!(genre_skip_thresholds(Some("Deep House")).0 > genre_skip_thresholds(Some("Trap")).0);
    }

    #[test]
    fn words_match_only_whole() {
        assert!(!is_junk_upload(&track("A", "Bleak Crowded Concerto")));
        assert!(!has_word("alive", "live"));
        assert!(!has_word("meditation", "edit"));
        assert!(has_word("song (live)", "live"));
        assert!(has_word("lo-fi beats", "lo-fi"));
    }

    #[test]
    fn partial_listen_is_not_a_positive_signal() {
        let y = learning_target(30.0, 300.0, false, 8.0, 25.0);
        assert!(y < 0.5, "{y}");
        assert!(learning_target(3.0, 300.0, false, 8.0, 25.0) == 0.0);
        assert!(learning_target(280.0, 300.0, false, 8.0, 25.0) > 0.9);
    }

    #[test]
    fn old_model_file_is_migrated_keeping_cooldowns() {
        let old = r#"{"weights":[1,1,1,1,1,1,1,1],"src_pulls":[9,9,9,9],"src_rewards":[1,1,1,1],
            "ab_a":{"plays":5,"likes":1,"skips":1,"total_listen_sec":3},
            "ab_b":{"plays":0,"likes":0,"skips":0,"total_listen_sec":0},
            "batch_count":7,"track_cooldowns":{"42":99}}"#;
        let mut m: WaveModel = serde_json::from_str(old).unwrap();
        m.migrate();
        assert_eq!(m.weights.len(), N_FEATURES);
        assert_eq!(m.ab_a.plays, 0);
        assert_eq!(m.track_cooldowns[&42], 99);
    }
}
