use std::collections::HashSet;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use reqwest::{Client, Url};
use serde::Deserialize;
use serde_json::Deserializer;

use crate::Track;

const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/120.0.0.0 Safari/537.36";
const MAX_TRACKS: usize = 5000;

#[derive(Deserialize)]
struct NeteaseTrack {
    id: i64,
    name: Option<String>,
    #[serde(default)]
    al: Option<NeteaseAlbum>,
    #[serde(default)]
    ar: Option<Vec<NeteaseArtist>>,
    dt: Option<u64>,
    duration: Option<u64>,
}
#[derive(Deserialize)]
struct NeteaseAlbum {
    name: Option<String>,
}
#[derive(Deserialize)]
struct NeteaseArtist {
    name: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExternalTrack {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: Option<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct ExternalPlaylist {
    pub name: String,
    pub tracks: Vec<ExternalTrack>,
}

pub async fn resolve(input: &str) -> Result<ExternalPlaylist> {
    let input = input.trim();
    if input.is_empty() {
        bail!("empty playlist input");
    }
    if !input.contains("http://") && !input.contains("https://") {
        let playlist = text_playlist(input);
        if playlist.tracks.is_empty() {
            bail!("no tracks found in text");
        }
        if playlist.tracks.len() > MAX_TRACKS {
            bail!("playlist exceeds the {MAX_TRACKS} track import limit");
        }
        return Ok(playlist);
    }
    let client = Client::builder()
        .user_agent(USER_AGENT)
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()?;
    let url = playlist_url(input)?;
    let host = url.host_str().context("playlist URL has no host")?;
    let playlist =
        if host == "music.163.com" || host.ends_with(".music.163.com") || host == "163cn.tv" {
            netease(&client, &url).await?
        } else if host == "y.qq.com"
            || host.ends_with(".y.qq.com")
            || host == "qq.com"
            || host.ends_with(".qq.com")
        {
            qq_music(&client, &url).await?
        } else if host == "kugou.com" || host.ends_with(".kugou.com") {
            kugou(&client, &url).await?
        } else {
            bail!("unsupported playlist link");
        };
    if playlist.tracks.is_empty() {
        bail!("playlist has no readable tracks");
    }
    if playlist.tracks.len() > MAX_TRACKS {
        bail!("playlist exceeds the {MAX_TRACKS} track import limit");
    }
    Ok(playlist)
}

fn playlist_url(input: &str) -> Result<Url> {
    let start = input
        .find("https://")
        .or_else(|| input.find("http://"))
        .context("playlist URL not found")?;
    let candidate = input[start..].split_whitespace().next().unwrap_or("");
    let candidate = candidate
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '>' | '）' | ')' | '，' | ',' | '。'));
    let mut url = Url::parse(candidate).context("invalid playlist URL")?;
    if url.scheme() == "http" {
        url.set_scheme("https")
            .map_err(|_| anyhow::anyhow!("cannot secure playlist URL"))?;
    }
    Ok(url)
}

fn text_playlist(input: &str) -> ExternalPlaylist {
    let tracks = input
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let line = line.trim_start_matches(|c: char| {
                c.is_ascii_digit() || matches!(c, '.' | '、' | ')' | '）')
            });
            let (line, album) = line
                .rsplit_once(['[', '【'])
                .and_then(|(line, album)| {
                    album
                        .strip_suffix([']', '】'])
                        .map(|album| (line, album.trim()))
                })
                .unwrap_or((line, ""));
            let (first, second) = [" - ", " — ", " – "]
                .iter()
                .find_map(|separator| {
                    line.split_once(separator)
                        .map(|(first, second)| (first.trim(), second.trim()))
                })
                .unwrap_or((line, ""));
            let (title, artist) = if second.is_empty() {
                (first, "")
            } else if first.chars().count() < 30 {
                (second, first)
            } else {
                (first, second)
            };
            (!title.is_empty()).then(|| ExternalTrack {
                title: title.to_owned(),
                artist: artist.to_owned(),
                album: album.to_owned(),
                duration: None,
            })
        })
        .collect();
    ExternalPlaylist {
        name: String::new(),
        tracks,
    }
}

async fn get(client: &Client, url: Url, referer: &str) -> Result<reqwest::Response> {
    let response = client.get(url).header("Referer", referer).send().await?;
    if !response.status().is_success() {
        bail!("playlist server returned {}", response.status());
    }
    Ok(response)
}

async fn get_text(client: &Client, url: Url, referer: &str) -> Result<String> {
    Ok(get(client, url, referer).await?.text().await?)
}

async fn get_json<T: serde::de::DeserializeOwned>(
    client: &Client,
    url: Url,
    referer: &str,
) -> Result<T> {
    Ok(get(client, url, referer).await?.json().await?)
}

async fn netease(client: &Client, url: &Url) -> Result<ExternalPlaylist> {
    if url.host_str() == Some("163cn.tv") {
        let response = get(client, url.clone(), "https://music.163.com/").await?;
        let resolved = response.url().clone();
        if resolved.host_str() != Some("163cn.tv") {
            return Box::pin(netease(client, &resolved)).await;
        }
        let html = response.text().await?;
        let start = html
            .find("https://")
            .context("cannot resolve NetEase short link")?;
        let target = html[start..].split(['"', '\'']).next().unwrap_or("");
        let resolved = Url::parse(target).context("invalid NetEase short-link target")?;
        if resolved.host_str() == Some("163cn.tv") {
            bail!("cannot resolve NetEase short link");
        }
        return Box::pin(netease(client, &resolved)).await;
    }
    #[derive(Deserialize)]
    struct Response {
        playlist: Playlist,
    }
    #[derive(Deserialize)]
    struct Playlist {
        name: Option<String>,
        track_ids: Option<Vec<Id>>,
        tracks: Option<Vec<NeteaseTrack>>,
    }
    #[derive(Deserialize)]
    struct Id {
        id: i64,
    }

    let id = query(url, "id")
        .or_else(|| {
            url.path_segments()?
                .position(|part| part == "playlist")
                .and_then(|index| url.path_segments()?.nth(index + 1))
                .map(str::to_owned)
        })
        .and_then(numeric_id)
        .context("cannot find NetEase playlist ID")?;
    let mut api = Url::parse("https://music.163.com/api/v6/playlist/detail")?;
    api.query_pairs_mut()
        .append_pair("id", &id)
        .append_pair("n", "100000");
    let body: Response = get_json(client, api, "https://music.163.com/")
        .await
        .context("cannot read NetEase playlist")?;
    let playlist = body.playlist;
    let mut tracks = Vec::new();
    let mut seen = HashSet::new();
    for track in playlist.tracks.unwrap_or_default() {
        if seen.insert(track.id) {
            tracks.push(netease_track(track));
        }
    }
    let ids: Vec<String> = playlist
        .track_ids
        .unwrap_or_default()
        .into_iter()
        .map(|id| id.id.to_string())
        .collect();
    let missing: Vec<i64> = ids
        .iter()
        .filter(|id| !seen.contains(&id.parse::<i64>().unwrap_or(0)))
        .filter_map(|id| id.parse().ok())
        .collect();
    for batch in missing.chunks(500) {
        #[derive(Deserialize)]
        struct Details {
            songs: Vec<NeteaseTrack>,
        }
        let form = [(
            "c",
            serde_json::to_string(
                &batch
                    .iter()
                    .map(|id| serde_json::json!({ "id": id }))
                    .collect::<Vec<_>>(),
            )?,
        )];
        let response = client
            .post("https://music.163.com/api/v3/song/detail")
            .header("Referer", "https://music.163.com/")
            .form(&form)
            .send()
            .await?;
        if !response.status().is_success() {
            continue;
        }
        if let Ok(details) = response.json::<Details>().await {
            for track in details.songs {
                if seen.insert(track.id) {
                    tracks.push(netease_track(track));
                }
            }
        }
    }
    let tracks = if ids.is_empty() {
        tracks.into_iter().map(|track| track.track).collect()
    } else {
        let mut by_id = std::collections::HashMap::new();
        for track in tracks {
            by_id.insert(track.external_id.clone().unwrap_or_default(), track.track);
        }
        let mut ordered: Vec<ExternalTrack> =
            ids.iter().filter_map(|id| by_id.remove(id)).collect();
        ordered.extend(by_id.into_values());
        ordered
    };
    Ok(ExternalPlaylist {
        name: playlist.name.unwrap_or_default(),
        tracks,
    })
}

struct MappedTrack {
    external_id: Option<String>,
    track: ExternalTrack,
}

fn netease_track(track: NeteaseTrack) -> MappedTrack {
    let title = track.name.unwrap_or_default();
    MappedTrack {
        external_id: Some(track.id.to_string()),
        track: ExternalTrack {
            title,
            artist: track
                .ar
                .unwrap_or_default()
                .into_iter()
                .filter_map(|artist| artist.name)
                .filter(|name| !name.is_empty())
                .collect::<Vec<_>>()
                .join(" / "),
            album: track.al.and_then(|album| album.name).unwrap_or_default(),
            duration: track
                .dt
                .or(track.duration)
                .filter(|ms| *ms > 0)
                .map(|ms| (ms / 1000) as u32),
        },
    }
}

async fn qq_music(client: &Client, url: &Url) -> Result<ExternalPlaylist> {
    #[derive(Deserialize)]
    struct Response {
        cdlist: Vec<Cd>,
    }
    #[derive(Deserialize)]
    struct Cd {
        dissname: Option<String>,
        songlist: Option<Vec<Song>>,
    }
    #[derive(Deserialize)]
    struct Song {
        songmid: Option<String>,
        songid: Option<i64>,
        songname: Option<String>,
        title: Option<String>,
        #[serde(default)]
        singer: Option<Vec<Artist>>,
        albumname: Option<String>,
        interval: Option<u32>,
    }
    #[derive(Deserialize)]
    struct Artist {
        name: Option<String>,
    }
    let id = query(url, "id")
        .or_else(|| query(url, "disstid"))
        .or_else(|| {
            url.path_segments()?
                .position(|part| part == "playlist")
                .and_then(|index| url.path_segments()?.nth(index + 1))
                .map(str::to_owned)
        })
        .and_then(numeric_id)
        .context("cannot find QQ Music playlist ID")?;
    let mut api = Url::parse("https://c.y.qq.com/qzone/fcg-bin/fcg_ucc_getcdinfo_byids_cp.fcg")?;
    api.query_pairs_mut()
        .append_pair("type", "1")
        .append_pair("disstid", &id)
        .append_pair("format", "json")
        .append_pair("utf8", "1")
        .append_pair("outCharset", "utf-8");
    let body: Response = get_json(client, api, "https://y.qq.com/")
        .await
        .context("cannot read QQ Music playlist")?;
    let cd = body
        .cdlist
        .into_iter()
        .next()
        .context("QQ Music playlist is unavailable or private")?;
    let tracks = cd
        .songlist
        .unwrap_or_default()
        .into_iter()
        .filter_map(|song| {
            let title = song.songname.or(song.title).unwrap_or_default();
            (!title.trim().is_empty()).then(|| ExternalTrack {
                title,
                artist: song
                    .singer
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|artist| artist.name)
                    .filter(|name| !name.is_empty())
                    .collect::<Vec<_>>()
                    .join(" / "),
                album: song.albumname.unwrap_or_default(),
                duration: song.interval.filter(|seconds| *seconds > 0),
            })
        })
        .collect();
    Ok(ExternalPlaylist {
        name: cd.dissname.unwrap_or_default(),
        tracks,
    })
}

async fn kugou(client: &Client, url: &Url) -> Result<ExternalPlaylist> {
    let mut mobile = url.clone();
    if mobile.host_str() == Some("m.kugou.com") {
        mobile.set_host(Some("m3ws.kugou.com"))?;
    }
    let html = get_text(client, mobile, "https://www.kugou.com/")
        .await
        .context("cannot read Kugou playlist page")?;
    if let Some((name, tracks)) = parse_kugou_mobile(&html)? {
        return Ok(ExternalPlaylist { name, tracks });
    }
    if let Some((name, tracks)) = parse_kugou_embedded(&html) {
        return Ok(ExternalPlaylist { name, tracks });
    }
    let tracks = parse_kugou_share(&html)?;
    if tracks.is_empty() {
        bail!("cannot read tracks from this Kugou share page");
    }
    Ok(ExternalPlaylist {
        name: String::new(),
        tracks,
    })
}

fn parse_kugou_mobile(html: &str) -> Result<Option<(String, Vec<ExternalTrack>)>> {
    let Some(start) = html.find("window.$output") else {
        return Ok(None);
    };
    let Some(start) = html[start..].find('{').map(|offset| start + offset) else {
        return Ok(None);
    };
    let mut stream = Deserializer::from_str(&html[start..]).into_iter::<serde_json::Value>();
    let value = match stream.next() {
        Some(Ok(value)) => value,
        _ => return Ok(None),
    };
    let Some(info) = value.get("info") else {
        return Ok(None);
    };
    let Some(listinfo) = info.get("listinfo") else {
        return Ok(None);
    };
    let Some(songs) = info.get("songs").and_then(serde_json::Value::as_array) else {
        return Ok(None);
    };
    let tracks = songs
        .iter()
        .filter_map(|song| {
            let raw = song
                .get("name")
                .or_else(|| song.get("audio_name"))?
                .as_str()?
                .trim();
            let (artist, title) = raw.split_once(" - ").unwrap_or(("", raw));
            Some(ExternalTrack {
                title: title.to_owned(),
                artist: artist.to_owned(),
                album: String::new(),
                duration: song
                    .get("timelen")
                    .and_then(serde_json::Value::as_u64)
                    .filter(|ms| *ms > 0)
                    .map(|ms| (ms / 1000) as u32),
            })
        })
        .collect();
    let name = listinfo
        .get("name")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("酷狗歌单")
        .to_owned();
    Ok(Some((name, tracks)))
}

fn parse_kugou_embedded(html: &str) -> Option<(String, Vec<ExternalTrack>)> {
    let marker = html.find("var data")?;
    let start = html[marker..].find('[')? + marker;
    let mut stream = Deserializer::from_str(&html[start..]).into_iter::<serde_json::Value>();
    let Some(Ok(serde_json::Value::Array(items))) = stream.next() else {
        return None;
    };
    let tracks: Vec<ExternalTrack> = items
        .iter()
        .filter_map(|item| {
            let title = item
                .get("songname")
                .or_else(|| item.get("audio_name"))?
                .as_str()?
                .replace("&amp;", "&");
            Some(ExternalTrack {
                title,
                artist: item
                    .get("singername")
                    .or_else(|| item.get("author_name"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .replace("&amp;", "&"),
                album: String::new(),
                duration: item
                    .get("duration")
                    .and_then(serde_json::Value::as_u64)
                    .filter(|seconds| *seconds > 0)
                    .map(|seconds| seconds as u32),
            })
        })
        .collect();
    let name = html
        .find("var specialInfo")
        .and_then(|marker| {
            let start = html[marker..].find('{')? + marker;
            let mut stream =
                Deserializer::from_str(&html[start..]).into_iter::<serde_json::Value>();
            match stream.next() {
                Some(Ok(value)) => value.get("name")?.as_str().map(str::to_owned),
                _ => None,
            }
        })
        .unwrap_or_default();
    Some((name, tracks))
}

fn parse_kugou_share(html: &str) -> Result<Vec<ExternalTrack>> {
    let Some(marker) = html.find("dataFromSmarty") else {
        return Ok(Vec::new());
    };
    let Some(start) = html[marker..].find('[').map(|offset| marker + offset) else {
        return Ok(Vec::new());
    };
    let mut stream = Deserializer::from_str(&html[start..]).into_iter::<serde_json::Value>();
    let items = match stream.next() {
        Some(Ok(serde_json::Value::Array(items))) => items,
        _ => return Ok(Vec::new()),
    };
    Ok(items
        .into_iter()
        .filter_map(|item| {
            let title = item
                .get("song_name")
                .or_else(|| item.get("audio_name"))?
                .as_str()?
                .replace("&amp;", "&");
            Some(ExternalTrack {
                title,
                artist: item
                    .get("author_name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .replace("&amp;", "&"),
                album: String::new(),
                duration: item
                    .get("timelength")
                    .and_then(serde_json::Value::as_u64)
                    .filter(|ms| *ms > 0)
                    .map(|ms| (ms / 1000) as u32),
            })
        })
        .collect())
}

fn query(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
        .or_else(|| {
            let fragment = url.fragment()?;
            let (_, query) = fragment.split_once('?')?;
            let parsed = Url::parse(&format!("https://localhost/?{query}")).ok()?;
            parsed
                .query_pairs()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.into_owned())
        })
        .filter(|value| !value.is_empty())
}

fn numeric_id(value: String) -> Option<String> {
    let id: String = value.chars().take_while(|c| c.is_ascii_digit()).collect();
    (id.len() >= 6).then_some(id)
}

fn normalize(value: &str) -> String {
    deunicode::deunicode(value)
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

fn title_score(a: &str, b: &str) -> f32 {
    let a = normalize(a);
    let b = normalize(b);
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    if a.contains(&b) || b.contains(&a) {
        return 0.85;
    }
    let left: HashSet<char> = a.chars().collect();
    let right: HashSet<char> = b.chars().collect();
    let intersection = left.intersection(&right).count();
    intersection as f32 / (left.len() + right.len() - intersection) as f32
}

fn artist_score(a_raw: &str, b_raw: &str) -> f32 {
    if a_raw.trim().is_empty() {
        return 0.5;
    }
    let a = normalize(a_raw);
    let b = normalize(b_raw);
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    let left: Vec<String> = a_raw
        .split(['/', '&', ',', '、'])
        .map(normalize)
        .filter(|s| !s.is_empty())
        .collect();
    let right: Vec<String> = b_raw
        .split(['/', '&', ',', '、'])
        .map(normalize)
        .filter(|s| !s.is_empty())
        .collect();
    if left.iter().any(|a| {
        right
            .iter()
            .any(|b| a == b || a.contains(b) || b.contains(a))
    }) {
        0.9
    } else {
        0.0
    }
}

fn duration_score(a: Option<u32>, b: Duration) -> f32 {
    let Some(a) = a.filter(|seconds| *seconds > 0) else {
        return 0.5;
    };
    let difference = (a as f64 - b.as_secs_f64()).abs();
    if difference <= 5.0 {
        1.0
    } else if difference <= 15.0 {
        0.5
    } else {
        0.0
    }
}

pub struct Match {
    pub track: Track,
    pub score: f32,
}

pub fn best_match(external: &ExternalTrack, candidates: &[Track]) -> Option<Match> {
    let title = normalize(&external.title);
    candidates
        .iter()
        .filter(|track| track.id.is_some())
        .filter_map(|track| {
            let candidate_title = normalize(&track.name);
            let (title_score, extra_ratio) = if candidate_title == title {
                (1.0, 0.0)
            } else if candidate_title.contains(&title) || title.contains(&candidate_title) {
                (
                    0.85,
                    (candidate_title.len() as i32 - title.len() as i32).abs() as f32
                        / title.chars().count().max(1) as f32,
                )
            } else {
                (title_score(&external.title, &track.name), 0.0)
            };
            let artist = artist_score(&external.artist, &track.artists);
            let duration = duration_score(external.duration, track.duration);
            let score = 0.55 * title_score + 0.3 * artist + 0.15 * duration;
            ((score >= 0.4 && title_score >= 0.45 && extra_ratio <= 0.5).then_some(())).map(|_| {
                Match {
                    track: track.clone(),
                    score,
                }
            })
        })
        .max_by(|a, b| a.score.total_cmp(&b.score))
}

pub fn search_terms(track: &ExternalTrack) -> Vec<String> {
    let title = track.title.trim();
    let artist = track.artist.trim();
    let mut terms = Vec::new();
    for term in [
        format!("{title} {artist}"),
        title.to_owned(),
        format!("{artist} {title}"),
    ] {
        let term = term.trim().to_owned();
        if !term.is_empty() && !terms.contains(&term) {
            terms.push(term);
        }
    }
    terms.truncate(2);
    terms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_text_and_share_text() {
        let playlist = text_playlist("1. 周杰伦 - 晴天\n周杰伦 - 夜曲\n晴天");
        assert_eq!(playlist.tracks.len(), 3);
        assert_eq!(playlist.tracks[0].artist, "周杰伦");
        assert_eq!(playlist.tracks[0].title, "晴天");
        assert_eq!(playlist.tracks[1].title, "夜曲");
        assert_eq!(playlist.tracks[2].artist, "");
    }

    #[test]
    fn recognizes_supported_links() {
        for input in [
            "https://music.163.com/#/playlist?id=123456",
            "分享 https://y.qq.com/n/ryqq/playlist/123456 很好听",
            "https://www.kugou.com/yy/special/single/123456.html",
        ] {
            assert!(playlist_url(input).is_ok(), "{input}");
        }
        assert!(playlist_url("https://example.com/playlist/123456").is_ok());
        let url = playlist_url("https://music.163.com/#/playlist?id=3778678").unwrap();
        assert_eq!(query(&url, "id").as_deref(), Some("3778678"));
        assert_eq!(
            playlist_url("http://music.163.com/#/playlist?id=3778678")
                .unwrap()
                .scheme(),
            "https"
        );
    }

    #[test]
    fn scores_titles_artists_and_duration() {
        let external = ExternalTrack {
            title: "晴天".into(),
            artist: "周杰伦".into(),
            album: String::new(),
            duration: Some(269),
        };
        assert!(title_score("晴天 (Live)", "晴天") >= 0.85);
        assert_eq!(artist_score("周杰伦", "周杰伦"), 1.0);
        assert_eq!(artist_score("周杰伦 / 蔡依林", "蔡依林"), 0.9);
        assert_eq!(duration_score(Some(269), Duration::from_secs(270)), 1.0);
        assert_eq!(search_terms(&external).len(), 2);
    }

    #[test]
    fn rejects_an_unrelated_title() {
        let external = ExternalTrack {
            title: "晴天".into(),
            artist: "周杰伦".into(),
            album: String::new(),
            duration: None,
        };
        let candidate = Track {
            id: Some("1".into()),
            name: "告白气球".into(),
            artists: "周杰伦".into(),
            duration: Duration::from_secs(200),
            ..Default::default()
        };
        assert!(best_match(&external, &[candidate]).is_none());
    }

    #[test]
    fn parses_kugou_mobile_and_share_pages() {
        let mobile = r#"<script>window.$output = {"info":{"listinfo":{"name":"我的歌单"},"songs":[{"name":"周杰伦 - 晴天","timelen":269000}]}};</script>"#;
        let (name, tracks) = parse_kugou_mobile(mobile).unwrap().unwrap();
        assert_eq!(name, "我的歌单");
        assert_eq!(tracks[0].title, "晴天");
        assert_eq!(tracks[0].artist, "周杰伦");
        assert_eq!(tracks[0].duration, Some(269));
        let share = r#"var dataFromSmarty = [{"song_name":"晴天&amp;","author_name":"周杰伦","timelength":269000}];"#;
        let tracks = parse_kugou_share(share).unwrap();
        assert_eq!(tracks[0].title, "晴天&");
        let embedded = r#"var specialInfo = {"name":"当前歌单"}; var data=[{"songname":"晴天","singername":"周杰伦","duration":269}];"#;
        let (name, tracks) = parse_kugou_embedded(embedded).unwrap();
        assert_eq!(name, "当前歌单");
        assert_eq!(tracks[0].duration, Some(269));
    }

    #[test]
    fn maps_netease_metadata_and_units() {
        let track = netease_track(NeteaseTrack {
            id: 42,
            name: Some("晴天".into()),
            al: Some(NeteaseAlbum {
                name: Some("叶惠美".into()),
            }),
            ar: Some(vec![NeteaseArtist {
                name: Some("周杰伦".into()),
            }]),
            dt: Some(269_000),
            duration: None,
        });
        assert_eq!(track.external_id.as_deref(), Some("42"));
        assert_eq!(track.track.artist, "周杰伦");
        assert_eq!(track.track.album, "叶惠美");
        assert_eq!(track.track.duration, Some(269));
    }

    #[tokio::test]
    #[ignore = "requires network access"]
    async fn resolves_live_netease_playlist() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let playlist = resolve("https://music.163.com/#/playlist?id=3778678")
            .await
            .unwrap();
        assert_eq!(playlist.name, "热歌榜");
        assert!(!playlist.tracks.is_empty());
        assert!(!playlist.tracks[0].title.is_empty());
    }

    #[tokio::test]
    #[ignore = "requires network access"]
    async fn resolves_live_kugou_playlist() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let playlist = resolve("https://www.kugou.com/yy/special/single/123456.html")
            .await
            .unwrap();
        assert!(!playlist.name.is_empty());
        assert!(!playlist.tracks.is_empty());
    }
}
