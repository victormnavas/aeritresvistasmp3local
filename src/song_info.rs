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
const USER_AGENT: &str = "Aeri/0.5.2 (https://github.com/victormnavas/aeritresvistasmp3local)";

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
    pub musicbrainz_url: Option<String>,
    pub context_summary: Option<String>,
    pub context_published: Option<String>,
    pub lastfm_url: Option<String>,
    pub community_tags: Vec<String>,
    pub listeners: Option<u64>,
    pub playcount: Option<u64>,
    pub wikipedia_song_title: Option<String>,
    pub wikipedia_song_summary: Option<String>,
    pub wikipedia_song_url: Option<String>,
    pub wikipedia_artist_title: Option<String>,
    pub wikipedia_artist_summary: Option<String>,
    pub wikipedia_artist_url: Option<String>,
    work_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SongMetadataCredit {
    pub role: String,
    pub name: String,
}

type CacheEntry = (Instant, Option<Arc<SongMetadata>>);
type SongInfoCache = Mutex<HashMap<String, CacheEntry>>;

static CACHE: LazyLock<SongInfoCache> = LazyLock::new(Default::default);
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
        musicbrainz_url: Some(format!("https://musicbrainz.org/recording/{id}")),
        work_id,
        ..SongMetadata::default()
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

fn plain_text(value: &str) -> String {
    let mut text = String::with_capacity(value.len());
    let mut in_tag = false;
    for ch in value.chars() {
        match ch {
            '<' => { in_tag = true; text.push(' '); },
            '>' => in_tag = false,
            _ if !in_tag => text.push(ch),
            _ => {}
        }
    }
    let text = text.replace("&amp;", "&").replace("&quot;", "\"")
        .replace("&#39;", "'").replace("&apos;", "'").replace("&lt;", "<")
        .replace("&gt;", ">");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    text.strip_suffix("Read more on Last.fm").unwrap_or(&text).trim().to_owned()
}

fn numeric(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str().and_then(|s| s.parse().ok()))
}

fn apply_lastfm(metadata: &mut SongMetadata, value: &Value) {
    let summary = value["wiki"]["summary"].as_str().map(plain_text)
        .filter(|summary| !summary.is_empty());
    metadata.context_summary = summary;
    metadata.context_published = value["wiki"]["published"].as_str()
        .map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    metadata.lastfm_url = value["url"].as_str().map(str::to_owned);
    metadata.listeners = numeric(&value["listeners"]);
    metadata.playcount = numeric(&value["playcount"]);
    metadata.community_tags = value["toptags"]["tag"].as_array().into_iter().flatten()
        .filter_map(|tag| tag["name"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned))
        .take(8).collect();
    metadata.community_tags.sort_by_key(|tag| tag.to_lowercase());
    metadata.community_tags.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
}


#[derive(Clone, Debug)]
struct WikipediaSummary {
    title: String,
    extract: String,
    url: String,
}

/// Read a short, introductory Wikipedia extract only after the listener asks for Song info.
/// Search results are accepted only when their page title matches the requested subject.
async fn wikipedia_summary(
    http: &reqwest::Client,
    query: &str,
    expected: &str,
    suffixes: &[&str],
    required_mention: Option<&str>,
) -> anyhow::Result<Option<WikipediaSummary>> {
    if expected.trim().is_empty() {
        return Ok(None);
    }
    let mut url = url::Url::parse("https://en.wikipedia.org/w/api.php")?;
    url.query_pairs_mut()
        .append_pair("action", "query")
        .append_pair("generator", "search")
        .append_pair("gsrsearch", query)
        .append_pair("gsrnamespace", "0")
        .append_pair("gsrlimit", "6")
        .append_pair("prop", "extracts|info")
        .append_pair("exintro", "1")
        .append_pair("explaintext", "1")
        .append_pair("exchars", "1800")
        .append_pair("inprop", "url")
        .append_pair("format", "json");
    let value = get_json_with(http, &url).await?;
    let wanted = normalize(expected);
    let mention = required_mention.map(normalize).unwrap_or_default();
    let pages = value["query"]["pages"].as_object();
    let Some(pages) = pages else { return Ok(None) };
    let mut candidates = pages.values().filter_map(|page| {
        let title = page["title"].as_str()?.trim();
        let title_key = normalize(title);
        let exact = title_key == wanted;
        let qualified = suffixes.iter().any(|suffix| title_key == format!("{wanted}{}", normalize(suffix)));
        if !exact && !qualified { return None; }
        let extract = page["extract"].as_str()?.trim();
        if extract.is_empty() { return None; }
        if !mention.is_empty() && !normalize(extract).contains(mention.as_str()) { return None; }
        let url = page["fullurl"].as_str()?.to_owned();
        Some((if exact { 0usize } else { 1usize }, WikipediaSummary {
            title: title.to_owned(),
            extract: extract.to_owned(),
            url,
        }))
    }).collect::<Vec<_>>();
    candidates.sort_by_key(|(rank, _)| *rank);
    Ok(candidates.into_iter().next().map(|(_, page)| page))
}

async fn get_json_with(http: &reqwest::Client, url: &url::Url) -> anyhow::Result<Value> {
    let response = http
        .get(url.clone())
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(Duration::from_secs(10))
        .send().await?
        .error_for_status()?;
    Ok(response.json().await?)
}

fn has_information(metadata: &SongMetadata) -> bool {
    metadata.musicbrainz_url.is_some()
        || metadata.context_summary.is_some()
        || !metadata.community_tags.is_empty()
        || metadata.listeners.is_some()
        || metadata.playcount.is_some()
        || metadata.wikipedia_song_summary.is_some()
        || metadata.wikipedia_artist_summary.is_some()
}

/// Find catalogue and community context only when the user opens Song info.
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
    // both catalogue requests so opening several song cards cannot burst its public service.
    let _api_turn = API_LOCK.lock().await;
    {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|_, (at, _)| at.elapsed() < CACHE_TTL);
        if let Some((_, found)) = cache.get(&key) {
            return Ok(found.as_ref().map(Arc::clone));
        }
    }

    let mut parsed = None;
    respect_rate_limit().await;
    let mut search = url::Url::parse("https://musicbrainz.org/ws/2/recording/")?;
    let query = format!("recording:\"{}\" AND artist:\"{}\"", title, artist);
    search.query_pairs_mut().append_pair("query", &query)
        .append_pair("fmt", "json").append_pair("limit", "5");

    match get_json(&search).await {
        Ok(results) => {
            if let Some(recording) = choose_recording(&results, title, artist)
                && let Some(id) = recording["id"].as_str()
            {
                    respect_rate_limit().await;
                    let mut detail = url::Url::parse(&format!("https://musicbrainz.org/ws/2/recording/{id}"))?;
                    detail.query_pairs_mut().append_pair("inc", "artists+releases+labels+artist-credits+recording-rels+work-rels+tags+isrcs")
                        .append_pair("fmt", "json");
                    match get_json(&detail).await {
                        Ok(value) => parsed = parse_recording(&value),
                        Err(error) => log::debug!("MusicBrainz recording details unavailable: {error:#}"),
                    }
            }
        }
        Err(error) => log::debug!("MusicBrainz search unavailable: {error:#}"),
    }

    if let Some(work_id) = parsed.as_ref().and_then(|metadata: &SongMetadata| metadata.work_id.clone()) {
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

    // Last.fm can contribute a short, community-written context note even when MusicBrainz
    // has no sufficiently reliable recording match. It is optional at build time.
    let lastfm_http = crate::proxy::http();
    match crate::lastfm::track_info(&lastfm_http, artist, title).await {
        Ok(Some(value)) => {
            if parsed.is_none() {
                parsed = Some(SongMetadata::default());
            }
            if let Some(metadata) = parsed.as_mut() {
                apply_lastfm(metadata, &value);
            }
        }
        Ok(None) => {}
        Err(error) => log::debug!("Last.fm track context unavailable: {error:#}"),
    }

    // Wikipedia adds editorial context for the song and artist. Like the other sources,
    // it is strictly on-demand and cached with this recording; ambiguous title matches
    // are rejected rather than presenting an unrelated article.
    let wiki_http = crate::proxy::http();
    let song_query = format!("\"{}\" \"{}\" song", title, artist);
    let artist_query = format!("\"{}\"", artist);
    let (song_wiki, artist_wiki) = tokio::join!(
        wikipedia_summary(&wiki_http, &song_query, title, &["song"], Some(artist)),
        wikipedia_summary(&wiki_http, &artist_query, artist, &["musician", "singer", "band", "rapper", "composer", "producer"], None),
    );
    if let Ok(Some(wiki)) = song_wiki {
        let metadata = parsed.get_or_insert_with(SongMetadata::default);
        metadata.wikipedia_song_title = Some(wiki.title);
        metadata.wikipedia_song_summary = Some(wiki.extract);
        metadata.wikipedia_song_url = Some(wiki.url);
    }
    if let Ok(Some(wiki)) = artist_wiki {
        let metadata = parsed.get_or_insert_with(SongMetadata::default);
        metadata.wikipedia_artist_title = Some(wiki.title);
        metadata.wikipedia_artist_summary = Some(wiki.extract);
        metadata.wikipedia_artist_url = Some(wiki.url);
    }

    let found = parsed.filter(has_information).map(Arc::new);
    remember(key, found.clone());
    Ok(found)
}

fn remember(key: String, value: Option<Arc<SongMetadata>>) {
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|_, (at, _)| at.elapsed() < CACHE_TTL);
    if cache.len() >= CACHE_LIMIT
        && let Some(oldest) = cache.iter().min_by_key(|(_, (at, _))| *at).map(|(key, _)| key.clone())
    {
        cache.remove(&oldest);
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
    fn lastfm_context_strips_html_and_read_more_link() {
        assert_eq!(super::plain_text("<p>Track &amp; story</p><a>Read more on Last.fm</a>"), "Track & story");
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
        assert_eq!(metadata.musicbrainz_url.as_deref(), Some("https://musicbrainz.org/recording/abc123"));
    }
}
