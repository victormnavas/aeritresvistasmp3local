//! Optional music research. Nothing is fetched until the listener searches or opens a result.
use std::collections::HashMap;
use std::time::Duration;

use egui::{RichText, Ui};
use serde::Deserialize;

const STATE_ID: &str = "music-insights-state";
const MAX_CACHED_SEARCHES: usize = 16;
const MAX_CACHED_SUMMARIES: usize = 32;
const MAX_CACHED_ARTISTS: usize = 24;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Kind {
    #[default]
    Artist,
    Album,
    Song,
}

impl Kind {
    fn query_term(self) -> &'static str {
        match self {
            Self::Artist => "music artist",
            Self::Album => "music album",
            Self::Song => "song",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Artist => "artist",
            Self::Album => "album",
            Self::Song => "song",
        }
    }
}

#[derive(Clone, Default)]
struct Hit {
    title: String,
    snippet: String,
    domain: String,
}

#[derive(Clone, Default)]
struct Summary {
    title: String,
    description: String,
    extract: String,
    url: String,
}

#[derive(Clone, Default)]
struct ArtistEnrichment {
    country: Option<String>,
    area: Option<String>,
    artist_type: Option<String>,
    formed: Option<String>,
    ended: Option<String>,
    genres: Vec<String>,
    related_people: Vec<(String, String)>,
    official_urls: Vec<(String, String)>,
    source_url: String,
}

#[derive(Clone, Default)]
struct State {
    query: String,
    kind: Kind,
    /// A page/menu requested this lookup; consumed once by the page.
    pending: bool,
    loading: bool,
    error: Option<String>,
    hits: Vec<Hit>,
    selected: Option<usize>,
    summary: Option<Summary>,
    generation: u64,
    search_cache: HashMap<String, Vec<Hit>>,
    summary_cache: HashMap<String, Summary>,
    /// The song shown by Now Playing; refreshed when playback changes.
    active_track: Option<crate::model::Track>,
    active_track_id: Option<String>,
    panel_visible: bool,
    artist_cache: HashMap<String, ArtistEnrichment>,
    artist_enrichment: Option<ArtistEnrichment>,
    artist_enrichment_for: Option<String>,
    artist_loading_for: Option<String>,
}

#[derive(Deserialize)]
struct SearchResponse {
    query: Option<SearchQuery>,
}

#[derive(Deserialize)]
struct SearchQuery {
    search: Vec<SearchPage>,
}

#[derive(Deserialize)]
struct SearchPage {
    title: String,
    snippet: String,
}

#[derive(Deserialize)]
struct PageSummary {
    title: Option<String>,
    description: Option<String>,
    extract: Option<String>,
    content_urls: Option<ContentUrls>,
}

#[derive(Deserialize)]
struct ContentUrls {
    desktop: Option<DesktopUrl>,
}

#[derive(Deserialize)]
struct DesktopUrl {
    page: Option<String>,
}

fn state_id() -> egui::Id {
    egui::Id::NULL.with(egui::IdSalt::new(STATE_ID))
}

/// Prepare an on-demand lookup from an artist page or a song context menu.
pub(super) fn prepare_artist(ctx: &egui::Context, query: &str) { prepare_query(ctx, Kind::Artist, query); }
pub(super) fn prepare_album(ctx: &egui::Context, query: &str) { prepare_query(ctx, Kind::Album, query); }
pub(super) fn prepare_song(ctx: &egui::Context, query: &str) { prepare_query(ctx, Kind::Song, query); }

fn prepare_query(ctx: &egui::Context, kind: Kind, query: &str) {
    let mut state = ctx.data(|data| data.get_temp::<State>(state_id())).unwrap_or_default();
    state.query = query.trim().to_owned();
    state.kind = kind;
    state.pending = !state.query.is_empty();
    state.loading = false;
    state.error = None;
    state.hits.clear();
    state.selected = None;
    state.summary = None;
    state.generation = state.generation.wrapping_add(1);
    ctx.data_mut(|data| data.insert_temp(state_id(), state));
}

fn clean_markup(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

fn search_key(kind: Kind, query: &str) -> String {
    format!("{}:{}", kind.key(), query.trim().to_lowercase())
}

fn search_wikipedia(query: &str, kind: Kind) -> Result<Vec<Hit>, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let client = reqwest::Client::builder()
            .user_agent("Aeri-Music-Insights/1.0 (https://github.com/victormnavas/aeritresvistasmp3local)")
            .timeout(Duration::from_secs(12))
            .build()
            .map_err(|e| e.to_string())?;
        let terms = format!("{} {}", kind.query_term(), query.trim());
        let mut last_error = None;
        for domain in ["es.wikipedia.org", "en.wikipedia.org"] {
            let url = format!("https://{domain}/w/api.php");
            let response = client.get(url)
                .query(&[
                    ("action", "query"),
                    ("list", "search"),
                    ("srsearch", terms.as_str()),
                    ("srlimit", "6"),
                    ("format", "json"),
                    ("utf8", "1"),
                ])
                .send()
                .await
                .and_then(reqwest::Response::error_for_status);
            match response {
                Ok(response) => match response.json::<SearchResponse>().await {
                    Ok(data) => {
                        let hits = data.query.map(|q| q.search).unwrap_or_default()
                            .into_iter()
                            .map(|p| Hit {
                                title: p.title,
                                snippet: clean_markup(&p.snippet),
                                domain: domain.to_owned(),
                            })
                            .collect::<Vec<_>>();
                        if !hits.is_empty() {
                            return Ok(hits);
                        }
                    }
                    Err(error) => last_error = Some(error.to_string()),
                },
                Err(error) => last_error = Some(error.to_string()),
            }
        }
        if let Some(error) = last_error {
            Err(format!("No se pudo consultar Wikipedia: {error}"))
        } else {
            Ok(Vec::new())
        }
    })
}

fn page_summary(hit: &Hit) -> Result<Summary, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let client = reqwest::Client::builder()
            .user_agent("Aeri-Music-Insights/1.0 (https://github.com/victormnavas/aeritresvistasmp3local)")
            .timeout(Duration::from_secs(12))
            .build()
            .map_err(|e| e.to_string())?;
        let encoded = url::form_urlencoded::byte_serialize(hit.title.as_bytes())
            .collect::<String>()
            .replace('+', "_");
        let endpoint = format!("https://{}/api/rest_v1/page/summary/{encoded}", hit.domain);
        let response = client.get(endpoint).send().await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|e| format!("No se pudo cargar la ficha: {e}"))?;
        let data = response.json::<PageSummary>().await
            .map_err(|e| format!("No se pudo interpretar la ficha: {e}"))?;
        let url = data.content_urls
            .and_then(|u| u.desktop)
            .and_then(|u| u.page)
            .unwrap_or_else(|| format!("https://{}/wiki/{}", hit.domain, encoded));
        Ok(Summary {
            title: data.title.unwrap_or_else(|| hit.title.clone()),
            description: data.description.unwrap_or_default(),
            extract: data.extract.unwrap_or_default(),
            url,
        })
    })
}

fn launch_search(ctx: egui::Context, query: String, kind: Kind, generation: u64) {
    std::thread::spawn(move || {
        let result = search_wikipedia(&query, kind);
        ctx.data_mut(|data| {
            let mut state = data.get_temp::<State>(state_id()).unwrap_or_default();
            if state.generation != generation {
                return;
            }
            state.loading = false;
            match result {
                Ok(hits) => {
                    state.error = None;
                    state.search_cache.insert(search_key(kind, &query), hits.clone());
                    while state.search_cache.len() > MAX_CACHED_SEARCHES {
                        if let Some(key) = state.search_cache.keys().next().cloned() {
                            state.search_cache.remove(&key);
                        } else {
                            break;
                        }
                    }
                    state.hits = hits;
                    state.selected = None;
                    state.summary = None;
                }
                Err(error) => state.error = Some(error),
            }
            data.insert_temp(state_id(), state);
        });
        ctx.request_repaint();
    });
}

fn launch_summary(ctx: egui::Context, hit: Hit, generation: u64) {
    std::thread::spawn(move || {
        let result = page_summary(&hit);
        ctx.data_mut(|data| {
            let mut state = data.get_temp::<State>(state_id()).unwrap_or_default();
            if state.generation != generation {
                return;
            }
            state.loading = false;
            match result {
                Ok(summary) => {
                    state.error = None;
                    state.summary_cache.insert(format!("{}:{}", hit.domain, hit.title), summary.clone());
                    while state.summary_cache.len() > MAX_CACHED_SUMMARIES {
                        if let Some(key) = state.summary_cache.keys().next().cloned() {
                            state.summary_cache.remove(&key);
                        } else {
                            break;
                        }
                    }
                    state.summary = Some(summary);
                }
                Err(error) => state.error = Some(error),
            }
            data.insert_temp(state_id(), state);
        });
        ctx.request_repaint();
    });
}

fn format_count(value: u64) -> String {
    if value >= 1_000_000 {
        format!("{:.1} M", value as f64 / 1_000_000.0)
    } else if value >= 1_000 {
        format!("{:.1} mil", value as f64 / 1_000.0)
    } else {
        value.to_string()
    }
}

fn format_duration(seconds: u32) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn artist_enrichment(name: &str) -> Result<ArtistEnrichment, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all().build().map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let client = reqwest::Client::builder()
            .user_agent("Aeri/0.5 (music metadata; contact: github.com/victormnavas/aeritresvistasmp3local)")
            .timeout(Duration::from_secs(15)).build().map_err(|e| e.to_string())?;
        let query = format!("artist:\"{}\"", name.replace('"', ""));
        let response = client.get("https://musicbrainz.org/ws/2/artist/")
            .query(&[("query", query.as_str()), ("fmt", "json"), ("limit", "5")])
            .send().await.and_then(reqwest::Response::error_for_status)
            .map_err(|e| format!("MusicBrainz no respondió: {e}"))?;
        let data: serde_json::Value = response.json().await.map_err(|e| e.to_string())?;
        let wanted = name.trim().to_lowercase();
        let candidate = data.get("artists").and_then(|v| v.as_array())
            .and_then(|artists| artists.iter().find(|a| {
                let found = a.get("name").and_then(|v| v.as_str()).unwrap_or_default().trim().to_lowercase();
                found == wanted && a.get("score").and_then(|v| v.as_u64()).unwrap_or(0) >= 90
            }));
        let Some(candidate) = candidate else {
            return Ok(ArtistEnrichment::default());
        };
        let id = candidate.get("id").and_then(|v| v.as_str()).unwrap_or_default();
        if id.is_empty() { return Ok(ArtistEnrichment::default()); }
        let detail = client.get(format!("https://musicbrainz.org/ws/2/artist/{id}"))
            .query(&[("inc", "artist-rels+url-rels+genres+tags"), ("fmt", "json")])
            .send().await.and_then(reqwest::Response::error_for_status)
            .map_err(|e| format!("No se pudo cargar el perfil MusicBrainz: {e}"))?;
        let artist: serde_json::Value = detail.json().await.map_err(|e| e.to_string())?;
        let text = |value: &serde_json::Value, key: &str| value.get(key).and_then(|v| v.as_str()).map(str::to_owned);
        let life = artist.get("life-span").cloned().unwrap_or_default();
        let area = artist.get("begin-area").and_then(|v| v.get("name")).and_then(|v| v.as_str()).map(str::to_owned);
        let mut genres: Vec<String> = Vec::new();
        for tag in artist.get("genres").and_then(|v| v.as_array()).or_else(|| artist.get("tags").and_then(|v| v.as_array())).into_iter().flatten() {
            if let Some(tag_name) = tag.get("name").and_then(|v| v.as_str())
                && !genres.iter().any(|g| g.eq_ignore_ascii_case(tag_name))
            {
                genres.push(tag_name.to_owned());
            }
            if genres.len() >= 8 { break; }
        }
        let mut related_people = Vec::new();
        for relation in artist.get("relations").and_then(|v| v.as_array()).into_iter().flatten() {
            let relation_type = text(relation, "type").unwrap_or_default();
            if let Some(person) = relation.get("artist").and_then(|v| v.get("name")).and_then(|v| v.as_str())
                && (relation_type.to_lowercase().contains("member")
                    || relation_type.to_lowercase().contains("collaboration"))
            {
                related_people.push((relation_type, person.to_owned()));
            }
        }
        related_people.sort(); related_people.dedup(); related_people.truncate(12);
        let mut official_urls = Vec::new();
        for relation in artist.get("relations").and_then(|v| v.as_array()).into_iter().flatten() {
            let relation_type = text(relation, "type").unwrap_or_default();
            if let Some(url) = relation.get("url").and_then(|v| v.get("resource")).and_then(|v| v.as_str()) {
                let kind = relation_type.to_lowercase();
                if kind.contains("official homepage") || kind.contains("wikidata") || kind.contains("wikipedia") || kind.contains("social network") {
                    official_urls.push((relation_type, url.to_owned()));
                }
            }
        }
        official_urls.sort(); official_urls.dedup(); official_urls.truncate(8);
        Ok(ArtistEnrichment {
            country: text(&artist, "country").or_else(|| artist.get("area").and_then(|v| v.get("name")).and_then(|v| v.as_str()).map(str::to_owned)),
            area,
            artist_type: text(&artist, "type"),
            formed: text(&life, "begin"),
            ended: text(&life, "end"),
            genres, related_people, official_urls,
            source_url: format!("https://musicbrainz.org/artist/{id}"),
        })
    })
}

fn launch_artist_enrichment(ctx: egui::Context, name: String) {
    std::thread::spawn(move || {
        let cache_key = name.trim().to_lowercase();
        let result = artist_enrichment(&name);
        ctx.data_mut(|data| {
            let mut state = data.get_temp::<State>(state_id()).unwrap_or_default();
            if state.artist_loading_for.as_deref() != Some(cache_key.as_str()) { return; }
            state.artist_loading_for = None;
            match result {
                Ok(info) => {
                    state.artist_cache.insert(cache_key.clone(), info.clone());
                    while state.artist_cache.len() > MAX_CACHED_ARTISTS {
                        if let Some(key) = state.artist_cache.keys().next().cloned() { state.artist_cache.remove(&key); } else { break; }
                    }
                    if state.artist_enrichment_for.as_deref() == Some(cache_key.as_str()) { state.artist_enrichment = Some(info); }
                }
                Err(error) => log::warn!("MusicBrainz artist enrichment failed: {error}"),
            }
            data.insert_temp(state_id(), state);
        });
        ctx.request_repaint();
    });
}

/// Keep the Now Playing information tied to the song actually playing.
pub(super) fn mark_hidden(ctx: &egui::Context) {
    let mut state = ctx.data(|data| data.get_temp::<State>(state_id())).unwrap_or_default();
    state.panel_visible = false;
    ctx.data_mut(|data| data.insert_temp(state_id(), state));
}

pub(super) fn panel_for_track(ui: &mut Ui, track: &crate::model::Track) {
    let ctx = ui.ctx();
    let mut state = ctx.data(|data| data.get_temp::<State>(state_id())).unwrap_or_default();
    if state.active_track_id.as_deref() != Some(track.id.as_str()) || (!state.panel_visible && !state.pending) {
        state.active_track_id = Some(track.id.clone());
        state.active_track = Some(track.clone());
        state.query = track.title.clone();
        state.kind = Kind::Song;
        state.pending = false;
        state.loading = false;
        state.error = None;
        state.hits.clear();
        state.selected = None;
        state.summary = None;
        state.generation = state.generation.wrapping_add(1);
    } else {
        state.active_track = Some(track.clone());
    }
    state.panel_visible = true;
    ctx.data_mut(|data| data.insert_temp(state_id(), state));
    panel(ui);
}

/// The artist page already has structured YouTube Music data. Present it as a
/// compact editorial profile instead of sending the listener to generic searches.
pub(super) fn artist_page(ui: &mut Ui, artist: &crate::backend::ArtistPage) {
    let mut state = ui.ctx().data(|data| data.get_temp::<State>(state_id())).unwrap_or_default();
    state.kind = Kind::Artist;
    state.query = artist.name.clone();
    state.pending = false;
    state.loading = false;
    state.error = None;
    state.hits.clear();
    state.selected = None;
    state.summary = None;
    state.active_track = None;
    state.active_track_id = None;
    state.panel_visible = false;
    let cache_key = artist.name.trim().to_lowercase();
    let mut launch_artist = false;
    if state.artist_enrichment_for.as_deref() != Some(cache_key.as_str()) {
        state.artist_enrichment_for = Some(cache_key.clone());
        state.artist_enrichment = state.artist_cache.get(&cache_key).cloned();
        if state.artist_enrichment.is_none() && state.artist_loading_for.as_deref() != Some(cache_key.as_str()) {
            state.artist_loading_for = Some(cache_key.clone());
            launch_artist = true;
        }
    }
    let enrichment = state.artist_enrichment.clone();
    let artist_loading = state.artist_loading_for.as_deref() == Some(cache_key.as_str());
    let ctx = ui.ctx().clone();
    ui.ctx().data_mut(|data| data.insert_temp(state_id(), state));
    if launch_artist { launch_artist_enrichment(ctx, artist.name.clone()); }
    ui.add_space(12.0);
    ui.group(|ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new("ARTISTA · PERFIL MUSICAL").small().strong().color(crate::theme::text_dim()));
        ui.add_space(4.0);
        ui.label(RichText::new(&artist.name).size(25.0).strong());
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if let Some(listeners) = artist.monthly_audience {
                ui.group(|ui| {
                    ui.label(RichText::new(format_count(listeners)).size(19.0).strong());
                    ui.label(RichText::new("oyentes mensuales").small().color(crate::theme::text_dim()));
                    ui.label(RichText::new("YouTube Music").small().color(crate::theme::text_dim()));
                });
            }
            if let Some(subscribers) = artist.subscribers {
                ui.group(|ui| {
                    ui.label(RichText::new(format_count(subscribers)).size(19.0).strong());
                    ui.label(RichText::new("suscriptores").small().color(crate::theme::text_dim()));
                    ui.label(RichText::new("YouTube").small().color(crate::theme::text_dim()));
                });
            }
            ui.group(|ui| {
                ui.label(RichText::new(artist.top.len().to_string()).size(19.0).strong());
                ui.label(RichText::new("canciones destacadas").small().color(crate::theme::text_dim()));
            });
            let albums = artist.releases.iter().map(|s| s.cards.len()).sum::<usize>();
            ui.group(|ui| {
                ui.label(RichText::new(albums.to_string()).size(19.0).strong());
                ui.label(RichText::new("lanzamientos visibles").small().color(crate::theme::text_dim()));
            });
        });
        if let Some(description) = artist.description.as_deref().filter(|s| !s.trim().is_empty()) {
            ui.add_space(10.0);
            ui.label(RichText::new("SOBRE EL ARTISTA").small().strong().color(crate::theme::text_dim()));
            ui.label(description);
        }
        if let Some(info) = &enrichment {
            ui.add_space(12.0);
            ui.label(RichText::new("DATOS BIOGRÁFICOS Y MUSICALES").size(16.0).strong());
            ui.horizontal_wrapped(|ui| {
                if let Some(country) = &info.country { ui.label(RichText::new(format!("País · {country}")).strong()); }
                if let Some(area) = &info.area { ui.label(RichText::new(format!("Origen · {area}")).strong()); }
                if let Some(kind) = &info.artist_type { ui.label(RichText::new(format!("Tipo · {kind}")).strong()); }
                if let Some(formed) = &info.formed { ui.label(RichText::new(format!("Desde · {formed}")).strong()); }
                if let Some(ended) = &info.ended { ui.label(RichText::new(format!("Hasta · {ended}")).strong()); }
            });
            if !info.genres.is_empty() {
                ui.label(RichText::new(format!("Géneros · {}", info.genres.join(" · "))).color(crate::theme::text_dim()));
            }
            if !info.related_people.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new("INTEGRANTES Y COLABORACIONES REGISTRADAS").small().strong().color(crate::theme::text_dim()));
                for (relation, person) in &info.related_people {
                    ui.label(format!("{person} · {relation}"));
                }
            }
            if !info.official_urls.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new("ENLACES REGISTRADOS").small().strong().color(crate::theme::text_dim()));
                ui.horizontal_wrapped(|ui| {
                    for (label, url) in &info.official_urls { ui.hyperlink_to(label, url); }
                });
            }
            if !info.source_url.is_empty() { ui.hyperlink_to("Ficha de MusicBrainz", &info.source_url); }
        } else if artist_loading {
            ui.label(RichText::new("Consultando datos biográficos en MusicBrainz…").small().color(crate::theme::text_dim()));
        } else {
            ui.label(RichText::new("No hay una ficha biográfica coincidente disponible en MusicBrainz.").small().color(crate::theme::text_dim()));
        }
        if !artist.top.is_empty() {
            ui.add_space(12.0);
            ui.label(RichText::new("TEMAS IMPRESCINDIBLES").size(16.0).strong());
            for (i, song) in artist.top.iter().take(6).enumerate() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{:02}", i + 1)).color(crate::theme::text_dim()).monospace());
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&song.title).strong());
                        let mut detail = song.artist_line();
                        if let Some(plays) = song.plays {
                            if !detail.is_empty() { detail.push_str("  ·  "); }
                            detail.push_str(&format!("{} reproducciones", format_count(plays)));
                        }
                        if !detail.is_empty() {
                            ui.label(RichText::new(detail).small().color(crate::theme::text_dim()));
                        }
                    });
                });
            }
        }
        for shelf in &artist.releases {
            if !shelf.cards.is_empty() {
                ui.add_space(10.0);
                ui.label(RichText::new(shelf.title.to_uppercase()).small().strong().color(crate::theme::text_dim()));
                ui.horizontal_wrapped(|ui| {
                    for card in shelf.cards.iter().take(8) {
                        ui.group(|ui| {
                            ui.set_max_width(150.0);
                            ui.label(RichText::new(&card.title).strong());
                            ui.label(RichText::new(&card.subtitle).small().color(crate::theme::text_dim()));
                        });
                    }
                });
            }
        }
        if !artist.similar.is_empty() {
            ui.add_space(10.0);
            ui.label(RichText::new("ARTISTAS RELACIONADOS").size(16.0).strong());
            ui.horizontal_wrapped(|ui| {
                for card in artist.similar.iter().take(8) {
                    ui.label(RichText::new(format!("♪ {}", card.title)).strong());
                }
            });
        }
        ui.label(RichText::new("Datos proporcionados por YouTube Music. Los campos no disponibles no se inventan.").small().color(crate::theme::text_dim()));
    });
}

/// Drawn inside the contextual Now Playing panel; network work remains on demand.
pub(super) fn panel(ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let mut state = ctx.data(|data| data.get_temp::<State>(state_id())).unwrap_or_default();
    let mut start_search = state.pending;
    state.pending = false;
    let mut open_summary: Option<Hit> = None;
    let mut launch_artist: Option<String> = None;

    // Artist facts are loaded inside Now Playing, only after the listener selects Artist.
    if state.kind == Kind::Artist && !state.query.trim().is_empty() {
        let cache_key = state.query.trim().to_lowercase();
        if state.artist_enrichment_for.as_deref() != Some(cache_key.as_str()) {
            state.artist_enrichment_for = Some(cache_key.clone());
            state.artist_enrichment = state.artist_cache.get(&cache_key).cloned();
        }
        if state.artist_enrichment.is_none()
            && state.artist_loading_for.as_deref() != Some(cache_key.as_str())
        {
            state.artist_loading_for = Some(cache_key);
            launch_artist = Some(state.query.trim().to_owned());
        }
    }

    ui.add_space(12.0);
    let mut contextual_request: Option<(Kind, String)> = None;
    if let Some(track) = state.active_track.clone() {
        ui.group(|ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("AHORA SUENA").small().strong().color(crate::theme::text_dim()));
                    ui.label(RichText::new(&track.title).size(22.0).strong());
                    ui.label(RichText::new(track.artist_line()).color(crate::theme::text_dim()));
                    if let Some(album) = &track.album {
                        ui.label(RichText::new(format!("Álbum · {}", album.name)).small().color(crate::theme::text_dim()));
                    }
                });
            });
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                if let Some(duration) = track.duration {
                    ui.label(RichText::new(format!("◷ {}", format_duration(duration))).strong());
                }
                if let Some(plays) = track.plays {
                    ui.label(RichText::new(format!("▶ {} reproducciones", format_count(plays))).strong());
                }
                if track.explicit {
                    ui.label(RichText::new("EXPLÍCITA").small().strong());
                }
                if let Some(number) = track.track_nr {
                    ui.label(RichText::new(format!("PISTA {number}")).small().strong());
                }
            });
            ui.horizontal_wrapped(|ui| {
                for artist in &track.artists {
                    if ui.button(format!("Ver artista · {}", artist.name)).clicked() {
                        contextual_request = Some((Kind::Artist, artist.name.clone()));
                    }
                }
                if let Some(album) = &track.album
                    && ui.button(format!("Ver álbum · {}", album.name)).clicked()
                {
                    contextual_request = Some((Kind::Album, album.name.clone()));
                }
            });
        });
        ui.add_space(12.0);
    }
    ui.label(RichText::new("DETALLES Y CONTEXTO").size(18.0).strong());
    ui.add_space(10.0);

    if state.kind == Kind::Artist {
        if let Some(info) = state.artist_enrichment.as_ref() {
            ui.group(|ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("PERFIL DEL ARTISTA").small().strong().color(crate::theme::text_dim()));
                ui.add_space(5.0);
                ui.horizontal_wrapped(|ui| {
                    if let Some(country) = &info.country {
                        ui.label(RichText::new(format!("País · {country}")).strong());
                    }
                    if let Some(area) = &info.area {
                        ui.label(RichText::new(format!("Origen · {area}")).strong());
                    }
                    if let Some(kind) = &info.artist_type {
                        ui.label(RichText::new(format!("Tipo · {kind}")).strong());
                    }
                    if let Some(formed) = &info.formed {
                        ui.label(RichText::new(format!("Activo desde · {formed}")).strong());
                    }
                    if let Some(ended) = &info.ended {
                        ui.label(RichText::new(format!("Actividad hasta · {ended}")).strong());
                    }
                });
                if !info.genres.is_empty() {
                    ui.add_space(5.0);
                    ui.label(RichText::new("GÉNEROS").small().strong().color(crate::theme::text_dim()));
                    ui.horizontal_wrapped(|ui| {
                        for genre in &info.genres {
                            ui.label(egui::RichText::new(genre).strong());
                        }
                    });
                }
                if !info.related_people.is_empty() {
                    ui.add_space(5.0);
                    ui.label(RichText::new("INTEGRANTES Y COLABORADORES REGISTRADOS").small().strong().color(crate::theme::text_dim()));
                    for (relation, person) in &info.related_people {
                        ui.label(format!("{person} · {relation}"));
                    }
                }
                if !info.official_urls.is_empty() {
                    ui.add_space(5.0);
                    ui.label(RichText::new("PRESENCIA OFICIAL").small().strong().color(crate::theme::text_dim()));
                    ui.horizontal_wrapped(|ui| {
                        for (label, url) in &info.official_urls {
                            ui.hyperlink_to(label, url);
                        }
                    });
                }
                if !info.source_url.is_empty() {
                    ui.hyperlink_to("Fuente de los datos · MusicBrainz", &info.source_url);
                }
            });
        } else if state.artist_loading_for.as_deref() == Some(state.query.trim().to_lowercase().as_str()) {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Consultando perfil, origen y géneros…").small().color(crate::theme::text_dim()));
            });
        } else {
            ui.label(RichText::new("No se encontró una ficha coincidente con datos biográficos verificables.").small().color(crate::theme::text_dim()));
        }
    }

    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(&mut state.kind, Kind::Artist, "Artista");
        ui.selectable_value(&mut state.kind, Kind::Album, "Álbum");
        ui.selectable_value(&mut state.kind, Kind::Song, "Canción");
    });
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        let response = ui.add_sized(
            [ui.available_width().min(520.0), 38.0],
            egui::TextEdit::singleline(&mut state.query)
                .hint_text("Nombre del artista, álbum o canción…"),
        );
        if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            start_search = true;
        }
        if ui.add_enabled(!state.loading && !state.query.trim().is_empty(), egui::Button::new("Investigar")).clicked() {
            start_search = true;
        }
    });

    if start_search {
        let query = state.query.trim().to_owned();
        let key = search_key(state.kind, &query);
        state.generation = state.generation.wrapping_add(1);
        state.loading = true;
        state.error = None;
        state.summary = None;
        state.selected = None;
        if let Some(cached) = state.search_cache.get(&key).cloned() {
            state.hits = cached;
            state.loading = false;
        } else {
            state.hits.clear();
        }
    }

    ui.add_space(12.0);
    if state.loading {
        ui.spinner();
        ui.label("Consultando fuentes…");
    }
    if let Some(error) = &state.error {
        ui.colored_label(crate::theme::text_dim(), error);
    }
    if !state.hits.is_empty() {
        ui.add_space(8.0);
        ui.label(RichText::new("Coincidencias").strong());
        for (index, hit) in state.hits.iter().enumerate() {
            let selected = state.selected == Some(index);
            if ui.selectable_label(selected, RichText::new(&hit.title).strong()).clicked() {
                state.selected = Some(index);
                // Invalidate any slower summary request for the previously selected result.
                state.generation = state.generation.wrapping_add(1);
                state.loading = false;
                state.summary = state.summary_cache.get(&format!("{}:{}", hit.domain, hit.title)).cloned();
                if state.summary.is_none() {
                    open_summary = Some(hit.clone());
                    state.loading = true;
                    state.error = None;
                }
            }
            if !hit.snippet.is_empty() {
                ui.label(RichText::new(&hit.snippet).small().color(crate::theme::text_dim()));
            }
            ui.add_space(5.0);
        }
    } else if !state.loading && state.error.is_none() && !state.query.trim().is_empty() {
        ui.label(RichText::new("No hay coincidencias todavía. Prueba con otro nombre o una búsqueda más específica.").color(crate::theme::text_dim()));
    }

    if let Some(summary) = &state.summary {
        ui.add_space(14.0);
        ui.separator();
        ui.label(RichText::new(&summary.title).size(22.0).strong());
        if !summary.description.is_empty() {
            ui.label(RichText::new(&summary.description).italics().color(crate::theme::text_dim()));
        }
        ui.add_space(6.0);
        ui.label(&summary.extract);
        ui.add_space(8.0);
        ui.hyperlink_to("Leer artículo completo en Wikipedia", &summary.url);
    }

    // External research link farms were intentionally removed: this panel presents
    // information in-app and keeps source attribution beside the facts it supports.

    ctx.data_mut(|data| data.insert_temp(state_id(), state.clone()));
    if let Some((kind, query)) = contextual_request {
        prepare_query(&ctx, kind, &query);
        return;
    }
    if let Some(name) = launch_artist {
        launch_artist_enrichment(ctx.clone(), name);
    }
    if start_search && state.loading {
        launch_search(ctx.clone(), state.query.trim().to_owned(), state.kind, state.generation);
    }
    if let Some(hit) = open_summary {
        launch_summary(ctx, hit, state.generation);
    }
}
