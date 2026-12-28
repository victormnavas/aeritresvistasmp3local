//! M3U/M3U8 path handling for playlists made from locally owned audio files.
//!
//! Entries are paths only: importing or exporting a playlist never copies, moves, or
//! modifies the referenced audio. Relative entries are resolved against the playlist file.

use std::path::{Path, PathBuf};

/// Parse an M3U or M3U8 document into file paths, resolving relative entries from its folder.
/// Metadata directives (including EXTINF) are intentionally ignored.
pub fn parse(contents: &str, playlist_file: &Path) -> Vec<PathBuf> {
    let base = playlist_file.parent().unwrap_or_else(|| Path::new("."));
    contents
        .lines()
        .map(|line| line.trim().trim_start_matches('\u{feff}'))
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let path = PathBuf::from(line);
            if path.is_absolute() {
                path
            } else {
                base.join(path)
            }
        })
        .collect()
}

fn relative_path(base: &Path, target: &Path) -> Option<PathBuf> {
    let base: Vec<_> = base.components().collect();
    let target: Vec<_> = target.components().collect();
    let common = base.iter().zip(&target).take_while(|(a, b)| a == b).count();
    // A shared filesystem root alone is not enough to make two paths siblings.
    // Keep paths on different top-level directories absolute (for example /music and /other).
    if common <= 1 || base.first() != target.first() {
        return None;
    }
    let mut relative = PathBuf::new();
    for component in &base[common..] {
        if matches!(component, std::path::Component::Normal(_)) {
            relative.push("..");
        } else {
            return None;
        }
    }
    for component in &target[common..] {
        relative.push(component.as_os_str());
    }
    Some(relative)
}

/// Serialize paths as UTF-8 M3U8, preferring relative paths when roots match.
pub fn serialize(paths: &[PathBuf], playlist_file: &Path) -> String {
    let base = playlist_file.parent().unwrap_or_else(|| Path::new("."));
    let mut output = String::from("#EXTM3U\n");
    for path in paths {
        let stored = relative_path(base, path).unwrap_or_else(|| path.clone());
        output.push_str(&stored.to_string_lossy().replace('\\', "/"));
        output.push('\n');
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_utf8_bom_metadata_and_relative_paths() {
        let file = Path::new("/music/playlists/favorites.m3u8");
        let parsed = parse(
            "\u{feff}#EXTM3U\n#EXTINF:210,Artist - Song\n../Albums/song.flac\n/mnt/music/live.mp3\n",
            file,
        );
        assert_eq!(
            parsed,
            vec![
                PathBuf::from("/music/playlists/../Albums/song.flac"),
                PathBuf::from("/mnt/music/live.mp3"),
            ]
        );
    }

    #[test]
    fn ignores_blank_lines_and_metadata_without_dropping_duplicate_entries() {
        let file = Path::new("/music/list.m3u");
        let parsed = parse("#EXTM3U\n\n#EXTINF:10,Title\nsong.mp3\nsong.mp3\n", file);
        assert_eq!(
            parsed,
            vec![
                PathBuf::from("/music/song.mp3"),
                PathBuf::from("/music/song.mp3")
            ]
        );
    }

    #[test]
    fn writes_relative_paths_and_keeps_external_paths_absolute() {
        let file = Path::new("/music/playlists/list.m3u8");
        let text = serialize(
            &[
                PathBuf::from("/music/albums/song.flac"),
                PathBuf::from("/other/drive/live.mp3"),
            ],
            file,
        );
        assert_eq!(
            text,
            "#EXTM3U\n../albums/song.flac\n/other/drive/live.mp3\n"
        );
        assert_eq!(
            parse(&text, file),
            vec![
                PathBuf::from("/music/playlists/../albums/song.flac"),
                PathBuf::from("/other/drive/live.mp3"),
            ]
        );
    }
}
