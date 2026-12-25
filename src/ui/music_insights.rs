//! Optional music research. Nothing is fetched until the listener searches or opens a result.
use std::collections::HashMap;
use std::time::Duration;

use egui::{RichText, Ui};
use serde::Deserialize;

const STATE_ID: &str = "music-insights-state";
const MAX_CACHED_SEARCHES: usize = 16;
const MAX_CACHED_SUMMARIES: usize = 32;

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

fn external_search_url(base: &str, query: &str) -> String {
    let encoded = url::form_urlencoded::byte_serialize(query.as_bytes()).collect::<String>();
    format!("{base}{encoded}")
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
    let current = ui.ctx().data(|data| data.get_temp::<State>(state_id()));
    if !current.is_some_and(|state| state.kind == Kind::Artist && state.query == artist.name.trim()) {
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
        ui.ctx().data_mut(|data| data.insert_temp(state_id(), state));
    }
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
                if let Some(album) = &track.album {
                    if ui.button(format!("Ver álbum · {}", album.name)).clicked() {
                        contextual_request = Some((Kind::Album, album.name.clone()));
                    }
                }
            });
        });
        ui.add_space(12.0);
    }
    ui.label(RichText::new("DETALLES Y CONTEXTO").size(18.0).strong());
    ui.add_space(10.0);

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

    if !state.query.trim().is_empty() {
        ui.add_space(18.0);
        ui.separator();
        ui.label(RichText::new("Otras fuentes").strong());
        ui.label(RichText::new("Estas búsquedas se abren en tu navegador; sus resultados no se cargan hasta que las solicites.").small().color(crate::theme::text_dim()));
        let q = state.query.trim();
        let (mb_type, discogs_type) = match state.kind {
            Kind::Artist => ("artist", "artist"),
            Kind::Album => ("release", "release"),
            Kind::Song => ("recording", "release"),
        };
        ui.horizontal_wrapped(|ui| {
            if state.kind == Kind::Artist {
                ui.hyperlink_to("Fotos del artista", external_search_url("https://www.google.com/search?tbm=isch&q=", q));
                ui.hyperlink_to("Integrantes y formación", external_search_url("https://www.google.com/search?q=", &format!("{} integrantes miembros formación", q)));
                ui.hyperlink_to("País y géneros musicales", external_search_url("https://www.google.com/search?q=", &format!("{} país origen géneros musicales", q)));
                ui.hyperlink_to("Año de fundación", external_search_url("https://www.google.com/search?q=", &format!("{} año de formación fundación", q)));
            }
            ui.hyperlink_to("Información y noticias", external_search_url("https://www.google.com/search?q=", q));
            ui.hyperlink_to("Instagram oficial", external_search_url("https://www.google.com/search?q=", &format!("{} site:instagram.com official", q)));
            ui.hyperlink_to("Web oficial", external_search_url("https://www.google.com/search?q=", &format!("{} sitio oficial", q)));
            ui.hyperlink_to("Oyentes mensuales (fuente)", external_search_url("https://www.google.com/search?q=", &format!("{} Spotify oyentes mensuales", q)));
            ui.hyperlink_to("MusicBrainz · datos y créditos", external_search_url(&format!("https://musicbrainz.org/search?type={mb_type}&query="), q));
            ui.hyperlink_to("Discogs · ediciones y créditos", external_search_url(&format!("https://www.discogs.com/search/?type={discogs_type}&q="), q));
            ui.hyperlink_to("Songkick · conciertos", external_search_url("https://www.songkick.com/search?query=", q));
            ui.hyperlink_to("Bandsintown · próximos shows", external_search_url("https://www.bandsintown.com/search?query=", q));
            ui.hyperlink_to("JamBase · conciertos", external_search_url("https://www.jambase.com/search?q=", q));
        });
    }

    ctx.data_mut(|data| data.insert_temp(state_id(), state.clone()));
    if let Some((kind, query)) = contextual_request {
        prepare_query(&ctx, kind, &query);
        return;
    }
    if start_search && state.loading {
        launch_search(ctx.clone(), state.query.trim().to_owned(), state.kind, state.generation);
    }
    if let Some(hit) = open_summary {
        launch_summary(ctx, hit, state.generation);
    }
}
