//! On-demand public recording metadata for Song info.
//!
//! MusicBrainz is used as a reference catalogue, not as an authority for subjective song
//! meanings. Results are accepted only when title and artist both match the requested track.
//! Requests are serialized and spaced to respect MusicBrainz's public API rate limit.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

const CACHE_TTL: Duration = Duration::from_secs(6 * 60 * 60);
const CACHE_LIMIT: usize = 48;
const USER_AGENT: &str = "Aeri/0.5.0 (https://github.com/victormnavas/aeritresvistasmp3local)";

#[derive(Clone, Debug, Default)]
pub struct SongMetadata {
    pub release_date: Option<String>,
    pub release_title: Option<String>,
    pub label: Option<String>,
    pub language: Option<String>,
    pub genres: Vec<String>,
    pub isrcs: Vec<String>,
    pub disambiguation: Option<String>,
    pub credits: Vec<SongMetadataCredit>,
    pub source_url: String,
    work_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SongMetadataCredit {
    pub role: String,
    pub name: String,
}

static CACHE: LazyLock<Mutex<HashMap<String, (Instant, Option<Arc<SongMetadata>>)>>> =
    LazyLock::new(Default::default);
static API_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static LAST_API_REQUEST: Mutex<Option<Instant>> = Mutex::new(None);

async fn respect_rate_limit() {
    let wait = LAST_API_REQUEST.lock().unwrap_or_else(|e| e.into_inner())
        .map(|last| Duration::from_millis(1100).saturating_sub(last.elapsed()))
        .unwrap_or(Duration::ZERO);
    if !wait.is_zero() {
        tokio::time::sleep(wait).await;
    }
    *LAST_API_REQUEST.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
}

fn cache_key(title: &str, artist: &str) -> String {
    format!("{}|{}", normalize(title), normalize(artist))
}

fn normalize(value: &str) -> String {
    value.nfd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c) && c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn names(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(|item| {
        item["name"].as_str().or_else(|| item["artist"]["name"].as_str())
            .map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
    }).collect()
}

fn tags(value: &Value) -> Vec<String> {
    let source = value["genres"].as_array().or_else(|| value["tags"].as_array());
    let mut found = source.into_iter().flatten().filter_map(|item| {
        item["name"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
    }).collect::<Vec<_>>();
    found.sort_by_key(|s| s.to_lowercase());
    found.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    found.truncate(8);
    found
}

fn exact_match(recording: &Value, title: &str, artist: &str) -> bool {
    let wanted_title = normalize(title);
    let found_title = normalize(recording["title"].as_str().unwrap_or_default());
    if wanted_title.is_empty() || found_title != wanted_title {
        return false;
    }
    let wanted_artist = normalize(artist);
    let found_artist = normalize(&names(&recording["artist-credit"]).join(" "));
    !wanted_artist.is_empty()
        && !found_artist.is_empty()
        && (found_artist.contains(&wanted_artist) || wanted_artist.contains(&found_artist))
}

fn choose_recording<'a>(value: &'a Value, title: &str, artist: &str) -> Option<&'a Value> {
    value["recordings"].as_array()?.iter()
        .filter(|recording| exact_match(recording, title, artist))
        .filter(|recording| recording["score"].as_u64().unwrap_or(0) >= 90)
        .max_by_key(|recording| recording["score"].as_u64().unwrap_or(0))
}

fn push_credit(out: &mut Vec<SongMetadataCredit>, role: &str, name: Option<&str>) {
    let Some(name) = name.map(str::trim).filter(|s| !s.is_empty()) else { return };
    let role_lower = role.to_ascii_lowercase();
    let role = match role_lower.as_str() {
        "composer" => "Composer",
        "lyricist" => "Lyricist",
        "writer" => "Writer",
        "producer" => "Producer",
        "performer" => "Performer",
        "arranger" => "Arranger",
        "engineer" => "Engineer",
        "mix" | "mixed by" => "Mixing",
        "mastering" => "Mastering",
        "remixer" => "Remixer",
        other => other,
    }.to_owned();
    if !out.iter().any(|credit| credit.role == role && credit.name.eq_ignore_ascii_case(name)) {
        out.push(SongMetadataCredit { role, name: name.to_owned() });
    }
}

fn parse_recording(value: &Value) -> Option<SongMetadata> {
    let id = value["id"].as_str()?.to_owned();
    let mut credits = Vec::new();
    let mut work_id = None;
    for relation in value["relations"].as_array().into_iter().flatten() {
        if work_id.is_none() {
            work_id = relation["work"]["id"].as_str().map(str::to_owned);
        }
        let role = relation["type"].as_str().unwrap_or_default();
        let name = relation["artist"]["name"].as_str()
            .or_else(|| relation["target-credit"].as_str());
        push_credit(&mut credits, role, name);
    }

    let releases = value["releases"].as_array();
    let release = releases.and_then(|items| items.iter().min_by(|a, b| {
        a["date"].as_str().unwrap_or("9999").cmp(b["date"].as_str().unwrap_or("9999"))
    }));
    let label = release.and_then(|item| item["label-info"].as_array())
        .and_then(|items| items.iter().find_map(|item| item["label"]["name"].as_str()))
        .map(str::to_owned);
    let release_title = release.and_then(|item| item["title"].as_str()).map(str::to_owned);
    let release_date = value["first-release-date"].as_str()
        .or_else(|| release.and_then(|item| item["date"].as_str()))
        .map(str::to_owned);
    let language = release.and_then(|item| item["text-representation"]["language"].as_str())
        .map(str::to_owned);
    let mut isrcs = value["isrcs"].as_array().into_iter().flatten()
        .filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>();
    isrcs.sort();
    isrcs.dedup();

    Some(SongMetadata {
        release_date,
        release_title,
        label,
        language,
        genres: tags(value),
        isrcs,
        disambiguation: value["disambiguation"].as_str().filter(|s| !s.is_empty()).map(str::to_owned),
        credits,
        source_url: format!("https://musicbrainz.org/recording/{id}"),
        work_id,
    })
}

async fn get_json(url: &url::Url) -> anyhow::Result<Value> {
    let response = crate::proxy::http()
        .get(url.clone())
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(Duration::from_secs(10))
        .send().await?
        .error_for_status()?;
    Ok(response.json().await?)
}

/// Find catalogue data only when the user opens Song info. None means no safe match.
pub async fn lookup(title: &str, artist: &str) -> anyhow::Result<Option<Arc<SongMetadata>>> {
    if title.trim().is_empty() || artist.trim().is_empty() {
        return Ok(None);
    }
    let key = cache_key(title, artist);
    {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|_, (at, _)| at.elapsed() < CACHE_TTL);
        if let Some((_, found)) = cache.get(&key) {
            return Ok(found.as_ref().map(Arc::clone));
        }
    }

    // MusicBrainz asks clients to keep requests below one per second. Hold this lock for
    // both requests so opening several song cards cannot burst its public service.
    let _api_turn = API_LOCK.lock().await;
    {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|_, (at, _)| at.elapsed() < CACHE_TTL);
        if let Some((_, found)) = cache.get(&key) {
            return Ok(found.as_ref().map(Arc::clone));
        }
    }
    respect_rate_limit().await;

    let mut search = url::Url::parse("https://musicbrainz.org/ws/2/recording/")?;
    let query = format!("recording:\"{}\" AND artist:\"{}\"", title, artist);
    search.query_pairs_mut().append_pair("query", &query)
        .append_pair("fmt", "json").append_pair("limit", "5");
    let results = get_json(&search).await?;
    let Some(recording) = choose_recording(&results, title, artist) else {
        remember(key, None);
        return Ok(None);
    };
    let id = recording["id"].as_str().ok_or_else(|| anyhow::anyhow!("MusicBrainz result has no recording id"))?;

    respect_rate_limit().await;
    let mut detail = url::Url::parse(&format!("https://musicbrainz.org/ws/2/recording/{id}"))?;
    detail.query_pairs_mut().append_pair("inc", "artists+releases+labels+artist-credits+recording-rels+work-rels+tags+isrcs")
        .append_pair("fmt", "json");
    let value = get_json(&detail).await?;
    let mut parsed = parse_recording(&value);
    if let Some(work_id) = parsed.as_ref().and_then(|metadata| metadata.work_id.clone()) {
        respect_rate_limit().await;
        let mut work_url = url::Url::parse(&format!("https://musicbrainz.org/ws/2/work/{work_id}"))?;
        work_url.query_pairs_mut().append_pair("inc", "artist-rels").append_pair("fmt", "json");
        match get_json(&work_url).await {
            Ok(work) => {
                if let Some(metadata) = parsed.as_mut() {
                    for relation in work["relations"].as_array().into_iter().flatten() {
                        let role = relation["type"].as_str().unwrap_or_default();
                        let name = relation["artist"]["name"].as_str()
                            .or_else(|| relation["target-credit"].as_str());
                        push_credit(&mut metadata.credits, role, name);
                    }
                }
            }
            Err(error) => log::debug!("MusicBrainz work credits unavailable: {error:#}"),
        }
    }
    let found = parsed.map(Arc::new);
    remember(key, found.clone());
    Ok(found)
}

fn remember(key: String, value: Option<Arc<SongMetadata>>) {
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|_, (at, _)| at.elapsed() < CACHE_TTL);
    if cache.len() >= CACHE_LIMIT {
        if let Some(oldest) = cache.iter().min_by_key(|(_, (at, _))| *at).map(|(key, _)| key.clone()) {
            cache.remove(&oldest);
        }
    }
    cache.insert(key, (Instant::now(), value));
}

#[cfg(test)]
mod tests {
    use super::{choose_recording, parse_recording};

    #[test]
    fn recording_match_requires_exact_title_and_artist() {
        let value = serde_json::json!({"recordings":[
            {"id":"wrong","title":"Hello","score":100,"artist-credit":[{"name":"Other Artist"}]},
            {"id":"right","title":"Hello","score":98,"artist-credit":[{"name":"Adele"}]},
            {"id":"low","title":"Hello","score":80,"artist-credit":[{"name":"Adele"}]}
        ]});
        assert_eq!(choose_recording(&value, "Hello", "Adele").unwrap()["id"], "right");
        assert!(choose_recording(&value, "Hello", "Someone Else").is_none());
    }

    #[test]
    fn recording_match_ignores_unicode_accents() {
        let value = serde_json::json!({"recordings":[
            {"id":"accent","title":"Beyonce","score":99,"artist-credit":[{"name":"Beyonce"}]}
        ]});
        assert!(choose_recording(&value, "Beyoncé", "Beyoncé").is_some());
    }

    #[test]
    fn recording_metadata_keeps_credits_and_source() {
        let value = serde_json::json!({
            "id":"abc123",
            "first-release-date":"2020-01-02",
            "tags":[{"name":"indie rock"},{"name":"alternative"}],
            "isrcs":["USAAA2000001"],
            "relations":[
                {"type":"composer","artist":{"name":"Composer Name"}},
                {"type":"producer","artist":{"name":"Producer Name"}}
            ],
            "releases":[{"title":"First Album","date":"2020-01-02","label-info":[{"label":{"name":"Example Records"}}],"text-representation":{"language":"eng"}}]
        });
        let metadata = parse_recording(&value).unwrap();
        assert_eq!(metadata.release_date.as_deref(), Some("2020-01-02"));
        assert_eq!(metadata.label.as_deref(), Some("Example Records"));
        assert_eq!(metadata.genres, ["alternative", "indie rock"]);
        assert_eq!(metadata.credits.len(), 2);
        assert_eq!(metadata.source_url, "https://musicbrainz.org/recording/abc123");
    }
}
