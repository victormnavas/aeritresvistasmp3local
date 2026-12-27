//! Explicit, on-demand song analysis through the Gemini Developer API.
//!
//! Only compact track metadata and already-published context are sent. Lyrics are never
//! collected or transmitted by this module. Results live in a small in-memory cache.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const MODEL: &str = "gemini-3.8-flash";
const CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const CACHE_LIMIT: usize = 64;
static CACHE: LazyLock<Mutex<HashMap<String, (Instant, String)>>> = LazyLock::new(Default::default);

fn cache_key(title: &str, artist: &str) -> String {
    format!("{}|{}", title.trim().to_lowercase(), artist.trim().to_lowercase())
}

/// Generate a cautious interpretation only after the listener presses the Song info button.
pub async fn analyze(
    http: &reqwest::Client,
    data_dir: &Path,
    title: &str,
    artist: &str,
    album: Option<&str>,
    documented_context: Option<&str>,
) -> anyhow::Result<String> {
    anyhow::ensure!(!title.trim().is_empty() && !artist.trim().is_empty(), "Faltan el título o el artista de la canción.");
    let key = crate::vault::get("gemini_api_key", data_dir)
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .filter(|key| !key.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("Configura primero tu clave de Gemini en esta ficha."))?;
    let cache_key = cache_key(title, artist);
    {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|_, (at, _)| at.elapsed() < CACHE_TTL);
        if let Some((_, result)) = cache.get(&cache_key) { return Ok(result.clone()); }
    }

    let mut prompt = format!(
        "Analiza la canción titulada {:?}, interpretada por {:?}.\nÁlbum conocido: {}.\n         Escribe en español claro y natural. Explica: (1) de qué puede tratar la canción,          (2) temas, emociones y mensaje, (3) una interpretación razonada sin atribuirla          como intención confirmada del autor, y (4) contexto de composición o grabación          únicamente si es conocido y verificable. Separa expresamente hechos documentados          de interpretaciones. No inventes fechas, historias, autores, declaraciones ni          inspiraciones. Si no hay información pública fiable sobre el origen, dilo. No          reproduzcas ni reconstruyas la letra. Mantén el análisis centrado en esta canción,          no en la biografía general del artista.",
        title.trim(), artist.trim(), album.filter(|s| !s.trim().is_empty()).unwrap_or("No indicado")
    );
    if let Some(context) = documented_context.filter(|s| !s.trim().is_empty()) {
        prompt.push_str("\n\nContexto publicado disponible (úsalo como pista, no como prueba absoluta):\n");
        prompt.push_str(&context.chars().take(2400).collect::<String>());
    }
    prompt.push_str("\n\nCierra con una nota breve indicando que la interpretación es generada por IA y puede contener errores.");

    // Interactions is Google's recommended stateless API for new integrations.
    // store=false keeps this one-shot song analysis out of server-side interaction history.
    let endpoint = "https://generativelanguage.googleapis.com/v1beta/interactions";
    let response = http.post(endpoint)
        .header("x-goog-api-key", key.trim())
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .timeout(Duration::from_secs(45))
        .json(&serde_json::json!({
            "model": MODEL,
            "input": prompt,
            "store": false
        }))
        .send().await
        .map_err(|_| anyhow::anyhow!("No se pudo conectar con Gemini. Comprueba tu conexión e inténtalo de nuevo."))?;
    if !response.status().is_success() {
        let status = response.status();
        anyhow::bail!(match status.as_u16() {
            400 => "Gemini rechazó la solicitud. Revisa la clave y vuelve a intentarlo.".to_owned(),
            401 | 403 => "Gemini no autorizó la clave. Comprueba que sea válida y tenga acceso a la API.".to_owned(),
            404 => "El modelo de Gemini solicitado no está disponible para esta clave.".to_owned(),
            429 => "Se alcanzó el límite de solicitudes de Gemini. Espera un momento e inténtalo otra vez.".to_owned(),
            500..=599 => "Gemini presenta un problema temporal. Inténtalo más tarde.".to_owned(),
            _ => format!("Gemini respondió con el estado HTTP {}.", status.as_u16()),
        });
    }
    let body: serde_json::Value = response.json().await
        .map_err(|_| anyhow::anyhow!("Gemini devolvió una respuesta que no se pudo leer."))?;
    let text = body["steps"].as_array().into_iter().flatten()
        .filter(|step| step["type"].as_str() == Some("model_output"))
        .flat_map(|step| step["content"].as_array().into_iter().flatten())
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>().join("\n")
        .trim().to_owned();
    anyhow::ensure!(!text.is_empty(), "Gemini no devolvió un análisis para esta canción.");
    let text = text.chars().take(9000).collect::<String>();
    {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|_, (at, _)| at.elapsed() < CACHE_TTL);
        if cache.len() >= CACHE_LIMIT {
            if let Some(oldest) = cache.iter().min_by_key(|(_, (at, _))| *at).map(|(k, _)| k.clone()) { cache.remove(&oldest); }
        }
        cache.insert(cache_key, (Instant::now(), text.clone()));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::cache_key;

    #[test]
    fn cache_key_uses_both_track_and_artist() {
        assert_eq!(cache_key(" Hello ", "Adele"), "hello|adele");
        assert_ne!(cache_key("Hello", "Adele"), cache_key("Hello", "Other"));
    }
}
