//! The on-disk catalog for music files owned by the listener.
//!
//! Audio stays at its original paths. This database stores only metadata and
//! library relationships; clearing it never removes an audio file.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};

const FILE: &str = "local-library.db";
const SCHEMA: i32 = 1;

/// Metadata indexed for one local audio file. Paths, not copied audio, identify files.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LocalTrack {
    pub id: String,
    pub path: PathBuf,
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub composer: Option<String>,
    pub genres: Vec<String>,
    /// Original release year, not the date this file was added.
    pub year: Option<i32>,
    pub release_date: Option<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub duration_seconds: Option<u64>,
    pub file_size: Option<u64>,
    pub modified_ns: Option<u128>,
    pub format: Option<String>,
    pub bitrate_kbps: Option<u32>,
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u16>,
    pub channels: Option<u16>,
    pub added_at_ms: Option<u64>,
    pub last_played_ms: Option<u64>,
    pub play_count: u64,
    /// A five-star rating; zero means unrated.
    pub rating: u8,
    pub favorite: bool,
}

/// A genre and the number of local tracks assigned to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenreCount {
    pub name: String,
    pub tracks: u64,
}

/// A release year and the number of local tracks assigned to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YearCount {
    pub year: i32,
    pub tracks: u64,
}

/// A folder registered as a source for the local library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MusicFolder {
    pub path: PathBuf,
    pub enabled: bool,
}

/// The origin of one playlist entry. A mixed playlist never loses this distinction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaylistSource {
    Local,
    YouTubeMusic,
}

impl PlaylistSource {
    fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::YouTubeMusic => "youtube",
        }
    }
}

/// One playlist row, preserving the identity of the source track.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaylistEntry {
    pub position: u32,
    pub source: PlaylistSource,
    pub track_id: String,
}

/// A user-created playlist. Mixed playlists may contain both source types.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalPlaylist {
    pub id: String,
    pub name: String,
    pub mixed: bool,
}

/// A local-only catalog. It owns no audio files and has no dependency on the YTM library.
pub struct LocalLibrary {
    db: Connection,
    path: PathBuf,
}

impl LocalLibrary {
    /// Open or create the catalog beside the app's other per-user data.
    pub fn open(data_dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("create local library directory {}", data_dir.display()))?;
        let path = data_dir.join(FILE);
        let db = Connection::open(&path)
            .with_context(|| format!("open local library {}", path.display()))?;
        db.busy_timeout(Duration::from_secs(3))?;
        db.pragma_update(None, "foreign_keys", true)?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        let check: String = db.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
        if check != "ok" {
            bail!("local library database failed integrity check: {check}");
        }
        Self::migrate(&db)?;
        Ok(Self { db, path })
    }

    /// The database path, useful for diagnostics and backup settings.
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn migrate(db: &Connection) -> Result<()> {
        let version: i32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version > SCHEMA {
            bail!("local library was created by a newer version (schema {version})");
        }
        if version == 0 {
            db.execute_batch(
                "BEGIN IMMEDIATE;
                 CREATE TABLE local_tracks (
                    id TEXT PRIMARY KEY NOT NULL,
                    path TEXT NOT NULL UNIQUE,
                    title TEXT NOT NULL,
                    artist TEXT,
                    album TEXT,
                    album_artist TEXT,
                    composer TEXT,
                    year INTEGER,
                    release_date TEXT,
                    track_number INTEGER,
                    disc_number INTEGER,
                    duration_seconds INTEGER,
                    file_size INTEGER,
                    modified_ns TEXT,
                    format TEXT,
                    bitrate_kbps INTEGER,
                    sample_rate INTEGER,
                    bit_depth INTEGER,
                    channels INTEGER,
                    added_at_ms INTEGER NOT NULL,
                    last_played_ms INTEGER,
                    play_count INTEGER NOT NULL DEFAULT 0,
                    rating INTEGER NOT NULL DEFAULT 0 CHECK(rating BETWEEN 0 AND 5),
                    favorite INTEGER NOT NULL DEFAULT 0 CHECK(favorite IN (0, 1))
                 );
                 CREATE INDEX local_tracks_title ON local_tracks(title COLLATE NOCASE);
                 CREATE INDEX local_tracks_artist ON local_tracks(artist COLLATE NOCASE);
                 CREATE INDEX local_tracks_album ON local_tracks(album COLLATE NOCASE);
                 CREATE INDEX local_tracks_year ON local_tracks(year);
                 CREATE INDEX local_tracks_path ON local_tracks(path);
                 CREATE TABLE local_genres (
                    id INTEGER PRIMARY KEY,
                    name TEXT NOT NULL,
                    normalized TEXT NOT NULL UNIQUE
                 );
                 CREATE TABLE local_track_genres (
                    track_id TEXT NOT NULL REFERENCES local_tracks(id) ON DELETE CASCADE,
                    genre_id INTEGER NOT NULL REFERENCES local_genres(id) ON DELETE CASCADE,
                    PRIMARY KEY(track_id, genre_id)
                 );
                 CREATE INDEX local_track_genres_genre ON local_track_genres(genre_id);
                 CREATE TABLE local_folders (
                    path TEXT PRIMARY KEY NOT NULL,
                    enabled INTEGER NOT NULL DEFAULT 1 CHECK(enabled IN (0, 1)),
                    added_at_ms INTEGER NOT NULL
                 );
                 CREATE TABLE local_playlists (
                    id TEXT PRIMARY KEY NOT NULL,
                    name TEXT NOT NULL,
                    mixed INTEGER NOT NULL DEFAULT 0 CHECK(mixed IN (0, 1)),
                    created_at_ms INTEGER NOT NULL,
                    updated_at_ms INTEGER NOT NULL
                 );
                 CREATE TABLE local_playlist_items (
                    playlist_id TEXT NOT NULL REFERENCES local_playlists(id) ON DELETE CASCADE,
                    position INTEGER NOT NULL,
                    source TEXT NOT NULL CHECK(source IN ('local', 'youtube')),
                    track_id TEXT NOT NULL,
                    PRIMARY KEY(playlist_id, position)
                 );
                 CREATE INDEX local_playlist_items_track ON local_playlist_items(source, track_id);
                 PRAGMA user_version = 1;
                 COMMIT;",
            )?;
        }
        Ok(())
    }

    /// Insert or refresh a track's metadata. This never copies, moves or edits the file.
    pub fn upsert_track(&mut self, track: &LocalTrack) -> Result<()> {
        if track.id.trim().is_empty() || track.path.as_os_str().is_empty() {
            bail!("a local track needs a stable id and a file path");
        }
        if track.rating > 5 {
            bail!("a local track rating must be between zero and five");
        }
        let path = track.path.to_string_lossy().into_owned();
        let now = crate::unix_ms();
        let added_at = track.added_at_ms.unwrap_or(now);
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO local_tracks
             (id, path, title, artist, album, album_artist, composer, year, release_date,
              track_number, disc_number, duration_seconds, file_size, modified_ns, format,
              bitrate_kbps, sample_rate, bit_depth, channels, added_at_ms, last_played_ms,
              play_count, rating, favorite)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                     ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24)
             ON CONFLICT(id) DO UPDATE SET
              path=excluded.path, title=excluded.title, artist=excluded.artist,
              album=excluded.album, album_artist=excluded.album_artist,
              composer=excluded.composer, year=excluded.year, release_date=excluded.release_date,
              track_number=excluded.track_number, disc_number=excluded.disc_number,
              duration_seconds=excluded.duration_seconds, file_size=excluded.file_size,
              modified_ns=excluded.modified_ns, format=excluded.format,
              bitrate_kbps=excluded.bitrate_kbps, sample_rate=excluded.sample_rate,
              bit_depth=excluded.bit_depth, channels=excluded.channels,
              last_played_ms=coalesce(excluded.last_played_ms, local_tracks.last_played_ms),
              play_count=max(excluded.play_count, local_tracks.play_count)",
            params![
                track.id,
                path,
                track.title,
                track.artist,
                track.album,
                track.album_artist,
                track.composer,
                track.year,
                track.release_date,
                track.track_number,
                track.disc_number,
                track
                    .duration_seconds
                    .map(|v| v.min(i64::MAX as u64) as i64),
                track.file_size.map(|v| v.min(i64::MAX as u64) as i64),
                track.modified_ns.map(|v| v.to_string()),
                track.format,
                track.bitrate_kbps,
                track.sample_rate,
                track.bit_depth,
                track.channels,
                added_at as i64,
                track.last_played_ms.map(|v| v as i64),
                track.play_count as i64,
                track.rating,
                track.favorite
            ],
        )?;
        tx.execute(
            "DELETE FROM local_track_genres WHERE track_id=?1",
            [&track.id],
        )?;
        for genre in &track.genres {
            let name = genre.trim();
            if name.is_empty() {
                continue;
            }
            let normalized = normalize_genre(name);
            tx.execute(
                "INSERT INTO local_genres(name, normalized) VALUES (?1, ?2)
                 ON CONFLICT(normalized) DO NOTHING",
                params![name, normalized],
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO local_track_genres(track_id, genre_id)
                 SELECT ?1, id FROM local_genres WHERE normalized=?2",
                params![track.id, normalized],
            )?;
        }
        tx.execute(
            "DELETE FROM local_genres WHERE NOT EXISTS
             (SELECT 1 FROM local_track_genres WHERE genre_id=local_genres.id)",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// All tracks in title order, with genres loaded in a second indexed query.
    pub fn tracks(&self) -> Result<Vec<LocalTrack>> {
        let mut stmt = self.db.prepare(
            "SELECT id,path,title,artist,album,album_artist,composer,year,release_date,
             track_number,disc_number,duration_seconds,file_size,modified_ns,format,
             bitrate_kbps,sample_rate,bit_depth,channels,added_at_ms,last_played_ms,
             play_count,rating,favorite FROM local_tracks ORDER BY title COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], read_track)?;
        let mut tracks = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        self.attach_genres(&mut tracks)?;
        Ok(tracks)
    }

    /// Favorite tracks, independent of the YouTube Music likes list.
    pub fn favorites(&self) -> Result<Vec<LocalTrack>> {
        self.tracks_by_query(
            "SELECT id,path,title,artist,album,album_artist,composer,year,release_date,
             track_number,disc_number,duration_seconds,file_size,modified_ns,format,
             bitrate_kbps,sample_rate,bit_depth,channels,added_at_ms,last_played_ms,
             play_count,rating,favorite FROM local_tracks WHERE favorite=1
             ORDER BY title COLLATE NOCASE",
            [],
        )
    }

    /// Tracks most recently added to the local catalog.
    pub fn recently_added(&self, limit: u32) -> Result<Vec<LocalTrack>> {
        self.tracks_by_query(
            "SELECT id,path,title,artist,album,album_artist,composer,year,release_date,
             track_number,disc_number,duration_seconds,file_size,modified_ns,format,
             bitrate_kbps,sample_rate,bit_depth,channels,added_at_ms,last_played_ms,
             play_count,rating,favorite FROM local_tracks
             ORDER BY added_at_ms DESC,title COLLATE NOCASE LIMIT ?1",
            [limit],
        )
    }

    /// Local listening history, newest play first.
    pub fn history(&self, limit: u32) -> Result<Vec<LocalTrack>> {
        self.tracks_by_query(
            "SELECT id,path,title,artist,album,album_artist,composer,year,release_date,
             track_number,disc_number,duration_seconds,file_size,modified_ns,format,
             bitrate_kbps,sample_rate,bit_depth,channels,added_at_ms,last_played_ms,
             play_count,rating,favorite FROM local_tracks WHERE last_played_ms IS NOT NULL
             ORDER BY last_played_ms DESC LIMIT ?1",
            [limit],
        )
    }

    /// Distinct artists represented by local tracks and their track counts.
    pub fn artists(&self) -> Result<Vec<(String, u64)>> {
        let mut stmt = self.db.prepare(
            "SELECT artist,count(*) FROM local_tracks
             WHERE artist IS NOT NULL AND trim(artist)!=''
             GROUP BY artist COLLATE NOCASE ORDER BY artist COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Distinct albums represented by local tracks and their track counts.
    pub fn albums(&self) -> Result<Vec<(String, String, u64)>> {
        let mut stmt = self.db.prepare(
            "SELECT album,coalesce(album_artist,artist,''),count(*) FROM local_tracks
             WHERE album IS NOT NULL AND trim(album)!=''
             GROUP BY album COLLATE NOCASE,coalesce(album_artist,artist,'') COLLATE NOCASE
             ORDER BY album COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? as u64))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Search only the local catalog. Online library results are never included.
    pub fn search(&self, query: &str) -> Result<Vec<LocalTrack>> {
        let query = query.trim();
        if query.is_empty() {
            return self.tracks();
        }
        let pattern = format!("%{query}%");
        let mut stmt = self.db.prepare(
            "SELECT DISTINCT t.id,t.path,t.title,t.artist,t.album,t.album_artist,t.composer,
             t.year,t.release_date,t.track_number,t.disc_number,t.duration_seconds,t.file_size,
             t.modified_ns,t.format,t.bitrate_kbps,t.sample_rate,t.bit_depth,t.channels,
             t.added_at_ms,t.last_played_ms,t.play_count,t.rating,t.favorite
             FROM local_tracks t LEFT JOIN local_track_genres tg ON tg.track_id=t.id
             LEFT JOIN local_genres g ON g.id=tg.genre_id
             WHERE t.title LIKE ?1 COLLATE NOCASE OR t.artist LIKE ?1 COLLATE NOCASE
                OR t.album LIKE ?1 COLLATE NOCASE OR t.album_artist LIKE ?1 COLLATE NOCASE
                OR g.name LIKE ?1 COLLATE NOCASE
             ORDER BY t.title COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([pattern], read_track)?;
        let mut tracks = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        self.attach_genres(&mut tracks)?;
        Ok(tracks)
    }

    /// Distinct genres with track counts. Genre matching is case-insensitive.
    pub fn genres(&self) -> Result<Vec<GenreCount>> {
        let mut stmt = self.db.prepare(
            "SELECT g.name,count(tg.track_id) FROM local_genres g
             JOIN local_track_genres tg ON tg.genre_id=g.id
             GROUP BY g.id ORDER BY g.name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(GenreCount {
                name: r.get(0)?,
                tracks: r.get::<_, i64>(1)? as u64,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Tracks tagged with a genre, regardless of capitalization in the source tags.
    pub fn tracks_by_genre(&self, genre: &str) -> Result<Vec<LocalTrack>> {
        let normalized = normalize_genre(genre);
        self.tracks_by_query(
            "SELECT t.id,t.path,t.title,t.artist,t.album,t.album_artist,t.composer,t.year,
             t.release_date,t.track_number,t.disc_number,t.duration_seconds,t.file_size,
             t.modified_ns,t.format,t.bitrate_kbps,t.sample_rate,t.bit_depth,t.channels,
             t.added_at_ms,t.last_played_ms,t.play_count,t.rating,t.favorite
             FROM local_tracks t JOIN local_track_genres tg ON tg.track_id=t.id
             JOIN local_genres g ON g.id=tg.genre_id WHERE g.normalized=?1
             ORDER BY t.title COLLATE NOCASE",
            [normalized.as_str()],
        )
    }

    /// Distinct original release years with track counts. Unknown years remain unassigned.
    pub fn years(&self) -> Result<Vec<YearCount>> {
        let mut stmt = self.db.prepare(
            "SELECT year,count(*) FROM local_tracks WHERE year IS NOT NULL
             GROUP BY year ORDER BY year DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(YearCount {
                year: r.get(0)?,
                tracks: r.get::<_, i64>(1)? as u64,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Tracks from one original release year.
    pub fn tracks_by_year(&self, year: i32) -> Result<Vec<LocalTrack>> {
        self.tracks_by_query(
            "SELECT id,path,title,artist,album,album_artist,composer,year,release_date,
             track_number,disc_number,duration_seconds,file_size,modified_ns,format,
             bitrate_kbps,sample_rate,bit_depth,channels,added_at_ms,last_played_ms,
             play_count,rating,favorite FROM local_tracks WHERE year=?1
             ORDER BY album COLLATE NOCASE,disc_number,track_number,title COLLATE NOCASE",
            [year],
        )
    }

    /// Tracks whose file is inside a folder. Recursive mode includes subfolders.
    pub fn tracks_in_folder(&self, folder: &Path, recursive: bool) -> Result<Vec<LocalTrack>> {
        let root = folder
            .to_string_lossy()
            .trim_end_matches(['/', '\\'])
            .to_owned();
        let exact = root.clone();
        let nested = format!("{root}/%");
        let windows_nested = format!("{root}\\%");
        let mut stmt = self.db.prepare(
            "SELECT id,path,title,artist,album,album_artist,composer,year,release_date,
             track_number,disc_number,duration_seconds,file_size,modified_ns,format,
             bitrate_kbps,sample_rate,bit_depth,channels,added_at_ms,last_played_ms,
             play_count,rating,favorite FROM local_tracks
             WHERE path=?1 OR (?2 AND (path LIKE ?3 OR path LIKE ?4))
             ORDER BY path COLLATE NOCASE,title COLLATE NOCASE",
        )?;
        let rows = stmt.query_map(
            params![exact, recursive, nested, windows_nested],
            read_track,
        )?;
        let mut tracks = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        self.attach_genres(&mut tracks)?;
        Ok(tracks)
    }

    /// Register a folder without moving or copying anything in it.
    pub fn add_folder(&self, path: &Path) -> Result<()> {
        let path = path.to_string_lossy().into_owned();
        self.db.execute(
            "INSERT INTO local_folders(path,enabled,added_at_ms) VALUES(?1,1,?2)
             ON CONFLICT(path) DO UPDATE SET enabled=1",
            params![path, crate::unix_ms() as i64],
        )?;
        Ok(())
    }

    pub fn set_folder_enabled(&self, path: &Path, enabled: bool) -> Result<()> {
        let path = path.to_string_lossy().into_owned();
        self.db.execute(
            "UPDATE local_folders SET enabled=?1 WHERE path=?2",
            params![enabled, path],
        )?;
        Ok(())
    }

    pub fn remove_folder(&self, path: &Path) -> Result<()> {
        let path = path.to_string_lossy().into_owned();
        self.db
            .execute("DELETE FROM local_folders WHERE path=?1", [path])?;
        Ok(())
    }

    pub fn folders(&self) -> Result<Vec<MusicFolder>> {
        let mut stmt = self
            .db
            .prepare("SELECT path,enabled FROM local_folders ORDER BY path COLLATE NOCASE")?;
        let rows = stmt.query_map([], |r| {
            Ok(MusicFolder {
                path: PathBuf::from(r.get::<_, String>(0)?),
                enabled: r.get(1)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Create a playlist. The caller chooses whether it may contain YTM entries.
    pub fn create_playlist(&self, name: &str, mixed: bool) -> Result<LocalPlaylist> {
        let name = name.trim();
        if name.is_empty() {
            bail!("playlist name cannot be empty");
        }
        let id = uuid::Uuid::new_v4().to_string();
        let now = crate::unix_ms() as i64;
        self.db.execute(
            "INSERT INTO local_playlists(id,name,mixed,created_at_ms,updated_at_ms)
             VALUES(?1,?2,?3,?4,?4)",
            params![id, name, mixed, now],
        )?;
        Ok(LocalPlaylist {
            id,
            name: name.to_owned(),
            mixed,
        })
    }

    /// Append an entry without rewriting or translating its source ID.
    pub fn add_playlist_entry(
        &self,
        playlist_id: &str,
        source: PlaylistSource,
        track_id: &str,
    ) -> Result<()> {
        if track_id.trim().is_empty() {
            bail!("playlist entry needs a source track id");
        }
        let mixed: Option<bool> = self
            .db
            .query_row(
                "SELECT mixed FROM local_playlists WHERE id=?1",
                [playlist_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(mixed) = mixed else {
            bail!("playlist not found");
        };
        if source == PlaylistSource::YouTubeMusic && !mixed {
            bail!("only mixed playlists may contain YouTube Music entries");
        }
        if source == PlaylistSource::Local {
            let exists: bool = self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM local_tracks WHERE id=?1)",
                [track_id],
                |r| r.get(0),
            )?;
            if !exists {
                bail!("local playlist entry does not exist in the local catalog");
            }
        }
        let position: i64 = self.db.query_row(
            "SELECT coalesce(max(position)+1,0) FROM local_playlist_items WHERE playlist_id=?1",
            [playlist_id],
            |r| r.get(0),
        )?;
        self.db.execute(
            "INSERT INTO local_playlist_items(playlist_id,position,source,track_id)
             VALUES(?1,?2,?3,?4)",
            params![playlist_id, position, source.as_str(), track_id],
        )?;
        self.db.execute(
            "UPDATE local_playlists SET updated_at_ms=?1 WHERE id=?2",
            params![crate::unix_ms() as i64, playlist_id],
        )?;
        Ok(())
    }

    pub fn playlists(&self) -> Result<Vec<LocalPlaylist>> {
        let mut stmt = self
            .db
            .prepare("SELECT id,name,mixed FROM local_playlists ORDER BY name COLLATE NOCASE")?;
        let rows = stmt.query_map([], |r| {
            Ok(LocalPlaylist {
                id: r.get(0)?,
                name: r.get(1)?,
                mixed: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn playlist_entries(&self, playlist_id: &str) -> Result<Vec<PlaylistEntry>> {
        let mut stmt = self.db.prepare(
            "SELECT position,source,track_id FROM local_playlist_items
             WHERE playlist_id=?1 ORDER BY position",
        )?;
        let rows = stmt.query_map([playlist_id], |r| {
            let source: String = r.get(1)?;
            let source = match source.as_str() {
                "local" => PlaylistSource::Local,
                "youtube" => PlaylistSource::YouTubeMusic,
                _ => return Err(rusqlite::Error::InvalidQuery),
            };
            Ok(PlaylistEntry {
                position: r.get::<_, i64>(0)? as u32,
                source,
                track_id: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Rename a local playlist without changing its entries or their source identity.
    pub fn rename_playlist(&self, playlist_id: &str, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            bail!("playlist name cannot be empty");
        }
        let changed = self.db.execute(
            "UPDATE local_playlists SET name=?1,updated_at_ms=?2 WHERE id=?3",
            params![name, crate::unix_ms() as i64, playlist_id],
        )?;
        if changed == 0 {
            bail!("playlist not found");
        }
        Ok(())
    }

    /// Delete a playlist and its rows; referenced audio files are untouched.
    pub fn delete_playlist(&self, playlist_id: &str) -> Result<()> {
        let changed = self
            .db
            .execute("DELETE FROM local_playlists WHERE id=?1", [playlist_id])?;
        if changed == 0 {
            bail!("playlist not found");
        }
        Ok(())
    }

    /// Remove one playlist row and compact the remaining positions.
    pub fn remove_playlist_entry(&mut self, playlist_id: &str, position: u32) -> Result<()> {
        let tx = self.db.transaction()?;
        let changed = tx.execute(
            "DELETE FROM local_playlist_items WHERE playlist_id=?1 AND position=?2",
            params![playlist_id, position],
        )?;
        if changed == 0 {
            bail!("playlist entry not found");
        }
        let mut stmt = tx.prepare("SELECT source,track_id FROM local_playlist_items WHERE playlist_id=?1 ORDER BY position")?;
        let rows = stmt.query_map([playlist_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        let entries = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        tx.execute(
            "DELETE FROM local_playlist_items WHERE playlist_id=?1",
            [playlist_id],
        )?;
        for (index, (source, track_id)) in entries.iter().enumerate() {
            tx.execute("INSERT INTO local_playlist_items(playlist_id,position,source,track_id) VALUES(?1,?2,?3,?4)",
                params![playlist_id, index as i64, source, track_id])?;
        }
        tx.execute(
            "UPDATE local_playlists SET updated_at_ms=?1 WHERE id=?2",
            params![crate::unix_ms() as i64, playlist_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Move a playlist row while preserving each entry's local/YouTube Music source.
    pub fn move_playlist_entry(&mut self, playlist_id: &str, from: u32, to: u32) -> Result<()> {
        let tx = self.db.transaction()?;
        let mut stmt = tx.prepare("SELECT source,track_id FROM local_playlist_items WHERE playlist_id=?1 ORDER BY position")?;
        let rows = stmt.query_map([playlist_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut entries = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        if from as usize >= entries.len() || to as usize >= entries.len() {
            bail!("playlist position is out of range");
        }
        let entry = entries.remove(from as usize);
        entries.insert(to as usize, entry);
        tx.execute(
            "DELETE FROM local_playlist_items WHERE playlist_id=?1",
            [playlist_id],
        )?;
        for (index, (source, track_id)) in entries.iter().enumerate() {
            tx.execute("INSERT INTO local_playlist_items(playlist_id,position,source,track_id) VALUES(?1,?2,?3,?4)",
                params![playlist_id, index as i64, source, track_id])?;
        }
        tx.execute(
            "UPDATE local_playlists SET updated_at_ms=?1 WHERE id=?2",
            params![crate::unix_ms() as i64, playlist_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Files whose paths are no longer available; catalog rows are retained for recovery.
    pub fn missing_tracks(&self) -> Result<Vec<LocalTrack>> {
        Ok(self
            .tracks()?
            .into_iter()
            .filter(|track| !track.path.is_file())
            .collect())
    }

    pub fn set_favorite(&self, track_id: &str, favorite: bool) -> Result<()> {
        self.db.execute(
            "UPDATE local_tracks SET favorite=?1 WHERE id=?2",
            params![favorite, track_id],
        )?;
        Ok(())
    }

    pub fn set_rating(&self, track_id: &str, rating: u8) -> Result<()> {
        if rating > 5 {
            bail!("rating must be between zero and five");
        }
        self.db.execute(
            "UPDATE local_tracks SET rating=?1 WHERE id=?2",
            params![rating, track_id],
        )?;
        Ok(())
    }

    /// Record a local play independently from YouTube Music listening history.
    pub fn record_play(&self, track_id: &str) -> Result<()> {
        let changed = self.db.execute(
            "UPDATE local_tracks SET play_count=play_count+1,last_played_ms=?1 WHERE id=?2",
            params![crate::unix_ms() as i64, track_id],
        )?;
        if changed == 0 {
            bail!("local track not found");
        }
        Ok(())
    }

    /// Remove catalog metadata for a file; the source audio file is never deleted.
    pub fn remove_track(&self, track_id: &str) -> Result<()> {
        self.db
            .execute("DELETE FROM local_tracks WHERE id=?1", [track_id])?;
        self.db.execute(
            "DELETE FROM local_playlist_items WHERE source='local' AND track_id=?1",
            [track_id],
        )?;
        Ok(())
    }

    /// Clear the local catalog only. Mixed playlists keep their YouTube Music entries.
    /// No file on disk is touched.
    pub fn clear_catalog(&mut self) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM local_playlist_items WHERE source='local'", [])?;
        tx.execute("DELETE FROM local_tracks", [])?;
        tx.execute("DELETE FROM local_genres", [])?;
        tx.execute("DELETE FROM local_folders", [])?;
        tx.commit()?;
        self.db
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE); VACUUM;")?;
        Ok(())
    }

    fn tracks_by_query<P: rusqlite::Params>(
        &self,
        sql: &str,
        params: P,
    ) -> Result<Vec<LocalTrack>> {
        let mut stmt = self.db.prepare(sql)?;
        let rows = stmt.query_map(params, read_track)?;
        let mut tracks = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        self.attach_genres(&mut tracks)?;
        Ok(tracks)
    }

    /// Load genre relationships with one indexed query rather than one query per track.
    fn attach_genres(&self, tracks: &mut [LocalTrack]) -> Result<()> {
        if tracks.is_empty() {
            return Ok(());
        }
        let mut by_track: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        let mut stmt = self.db.prepare(
            "SELECT tg.track_id,g.name FROM local_track_genres tg
             JOIN local_genres g ON g.id=tg.genre_id
             ORDER BY tg.track_id,g.name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (track_id, genre) = row?;
            by_track.entry(track_id).or_default().push(genre);
        }
        for track in tracks {
            track.genres = by_track.remove(&track.id).unwrap_or_default();
        }
        Ok(())
    }
}

fn normalize_genre(value: &str) -> String {
    value.trim().to_lowercase()
}

fn read_track(row: &rusqlite::Row<'_>) -> rusqlite::Result<LocalTrack> {
    let modified: Option<String> = row.get(13)?;
    Ok(LocalTrack {
        id: row.get(0)?,
        path: PathBuf::from(row.get::<_, String>(1)?),
        title: row.get(2)?,
        artist: row.get(3)?,
        album: row.get(4)?,
        album_artist: row.get(5)?,
        composer: row.get(6)?,
        year: row.get(7)?,
        release_date: row.get(8)?,
        track_number: row.get(9)?,
        disc_number: row.get(10)?,
        duration_seconds: row.get::<_, Option<i64>>(11)?.map(|v| v as u64),
        file_size: row.get::<_, Option<i64>>(12)?.map(|v| v as u64),
        modified_ns: modified.and_then(|v| v.parse().ok()),
        format: row.get(14)?,
        bitrate_kbps: row.get(15)?,
        sample_rate: row.get(16)?,
        bit_depth: row.get(17)?,
        channels: row.get(18)?,
        added_at_ms: row.get::<_, Option<i64>>(19)?.map(|v| v as u64),
        last_played_ms: row.get::<_, Option<i64>>(20)?.map(|v| v as u64),
        play_count: row.get::<_, i64>(21)? as u64,
        rating: row.get::<_, i64>(22)? as u8,
        favorite: row.get(23)?,
        genres: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("aeri-local-library-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn track(dir: &Path, id: &str, title: &str) -> LocalTrack {
        LocalTrack {
            id: id.into(),
            path: dir.join(format!("{id}.flac")),
            title: title.into(),
            artist: Some("Artist".into()),
            album: Some("Album".into()),
            genres: vec!["Rock".into(), "Alternative".into()],
            year: Some(1998),
            ..Default::default()
        }
    }

    #[test]
    fn indexes_tracks_genres_years_and_search_without_touching_audio() {
        let dir = temp_dir();
        let audio = dir.join("one.flac");
        std::fs::write(&audio, b"not changed").unwrap();
        let mut library = LocalLibrary::open(&dir).unwrap();
        let mut song = track(&dir, "one", "First Song");
        song.path = audio.clone();
        library.upsert_track(&song).unwrap();

        assert_eq!(library.tracks().unwrap().len(), 1);
        assert_eq!(library.search("first").unwrap()[0].id, "one");
        assert_eq!(library.tracks_by_genre("rOcK").unwrap().len(), 1);
        assert_eq!(library.genres().unwrap().len(), 2);
        assert_eq!(
            library.years().unwrap(),
            vec![YearCount {
                year: 1998,
                tracks: 1
            }]
        );
        assert_eq!(std::fs::read(&audio).unwrap(), b"not changed");
        drop(library);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn favorites_recent_history_artists_and_albums_are_queryable() {
        let dir = temp_dir();
        let mut library = LocalLibrary::open(&dir).unwrap();
        let mut first = track(&dir, "local:first", "First");
        first.favorite = true;
        first.added_at_ms = Some(10);
        first.last_played_ms = Some(30);
        let mut second = track(&dir, "local:second", "Second");
        second.added_at_ms = Some(20);
        second.last_played_ms = Some(40);
        library.upsert_track(&first).unwrap();
        library.upsert_track(&second).unwrap();

        assert_eq!(
            library
                .favorites()
                .unwrap()
                .iter()
                .map(|t| t.id.as_str())
                .collect::<Vec<_>>(),
            vec!["local:first"]
        );
        assert_eq!(library.recently_added(1).unwrap()[0].id, "local:second");
        assert_eq!(library.history(1).unwrap()[0].id, "local:second");
        assert_eq!(library.artists().unwrap()[0].1, 2);
        assert_eq!(library.albums().unwrap()[0].2, 2);
        drop(library);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn mixed_playlist_keeps_local_and_youtube_sources_distinct() {
        let dir = temp_dir();
        let mut library = LocalLibrary::open(&dir).unwrap();
        library
            .upsert_track(&track(&dir, "local:one", "Local Song"))
            .unwrap();
        let playlist = library.create_playlist("Road trip", true).unwrap();
        library
            .add_playlist_entry(&playlist.id, PlaylistSource::Local, "local:one")
            .unwrap();
        library
            .add_playlist_entry(&playlist.id, PlaylistSource::YouTubeMusic, "youtube-id")
            .unwrap();
        let entries = library.playlist_entries(&playlist.id).unwrap();
        assert_eq!(entries[0].source, PlaylistSource::Local);
        assert_eq!(entries[1].source, PlaylistSource::YouTubeMusic);
        assert_eq!(entries[1].track_id, "youtube-id");
        drop(library);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn playlist_editing_preserves_source_and_compacts_positions() {
        let dir = temp_dir();
        let mut library = LocalLibrary::open(&dir).unwrap();
        library.upsert_track(&track(&dir, "local:a", "A")).unwrap();
        library.upsert_track(&track(&dir, "local:b", "B")).unwrap();
        let playlist = library.create_playlist("Mix", true).unwrap();
        library
            .add_playlist_entry(&playlist.id, PlaylistSource::Local, "local:a")
            .unwrap();
        library
            .add_playlist_entry(&playlist.id, PlaylistSource::YouTubeMusic, "yt:b")
            .unwrap();
        library
            .add_playlist_entry(&playlist.id, PlaylistSource::Local, "local:b")
            .unwrap();
        library.move_playlist_entry(&playlist.id, 2, 0).unwrap();
        let moved = library.playlist_entries(&playlist.id).unwrap();
        assert_eq!(
            moved
                .iter()
                .map(|e| e.track_id.as_str())
                .collect::<Vec<_>>(),
            vec!["local:b", "local:a", "yt:b"]
        );
        assert_eq!(moved[2].source, PlaylistSource::YouTubeMusic);
        library.remove_playlist_entry(&playlist.id, 1).unwrap();
        let remaining = library.playlist_entries(&playlist.id).unwrap();
        assert_eq!(
            remaining.iter().map(|e| e.position).collect::<Vec<_>>(),
            vec![0, 1]
        );
        assert_eq!(remaining[1].source, PlaylistSource::YouTubeMusic);
        library.rename_playlist(&playlist.id, "Renamed").unwrap();
        assert_eq!(library.playlists().unwrap()[0].name, "Renamed");
        library.delete_playlist(&playlist.id).unwrap();
        assert!(library.playlists().unwrap().is_empty());
        drop(library);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn updating_a_relinked_path_preserves_playlist_identity() {
        let dir = temp_dir();
        let old_path = dir.join("old.mp3");
        let new_path = dir.join("new.mp3");
        std::fs::write(&old_path, b"old").unwrap();
        std::fs::write(&new_path, b"new").unwrap();
        let mut library = LocalLibrary::open(&dir).unwrap();
        let mut song = track(&dir, "local:stable-id", "Song");
        song.path = old_path;
        library.upsert_track(&song).unwrap();
        let playlist = library.create_playlist("Keep me", false).unwrap();
        library
            .add_playlist_entry(&playlist.id, PlaylistSource::Local, "local:stable-id")
            .unwrap();

        song.path = new_path.clone();
        song.title = "Recovered song".into();
        library.upsert_track(&song).unwrap();

        let saved = library.tracks().unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].path, new_path);
        assert_eq!(saved[0].title, "Recovered song");
        let entries = library.playlist_entries(&playlist.id).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].track_id, "local:stable-id");
        drop(library);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_tracks_are_reported_without_removing_catalog_rows() {
        let dir = temp_dir();
        let mut library = LocalLibrary::open(&dir).unwrap();
        library
            .upsert_track(&track(&dir, "local:missing", "Missing"))
            .unwrap();
        assert_eq!(library.missing_tracks().unwrap().len(), 1);
        assert_eq!(library.tracks().unwrap().len(), 1);
        drop(library);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn clear_catalog_keeps_audio_and_youtube_rows_in_mixed_playlists() {
        let dir = temp_dir();
        let audio = dir.join("one.mp3");
        std::fs::write(&audio, b"audio").unwrap();
        let mut library = LocalLibrary::open(&dir).unwrap();
        let mut song = track(&dir, "local:one", "Local Song");
        song.path = audio.clone();
        library.upsert_track(&song).unwrap();
        let playlist = library.create_playlist("Mixed", true).unwrap();
        library
            .add_playlist_entry(&playlist.id, PlaylistSource::Local, "local:one")
            .unwrap();
        library
            .add_playlist_entry(&playlist.id, PlaylistSource::YouTubeMusic, "yt-song")
            .unwrap();

        library.clear_catalog().unwrap();

        assert!(library.tracks().unwrap().is_empty());
        let entries = library.playlist_entries(&playlist.id).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].source, PlaylistSource::YouTubeMusic);
        assert_eq!(std::fs::read(&audio).unwrap(), b"audio");
        drop(library);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn folders_and_play_statistics_are_local() {
        let dir = temp_dir();
        let folder = dir.join("Music");
        std::fs::create_dir_all(&folder).unwrap();
        let mut library = LocalLibrary::open(&dir).unwrap();
        let mut song = track(&dir, "local:one", "Local Song");
        song.path = folder.join("song.mp3");
        library.upsert_track(&song).unwrap();
        library.add_folder(&folder).unwrap();
        library.record_play("local:one").unwrap();
        library.set_favorite("local:one", true).unwrap();
        library.set_rating("local:one", 5).unwrap();

        // A metadata rescan with default preference fields must not erase user choices.
        song.title = "Updated title".into();
        library.upsert_track(&song).unwrap();

        assert_eq!(library.tracks_in_folder(&folder, true).unwrap().len(), 1);
        let saved = &library.tracks().unwrap()[0];
        assert_eq!(saved.title, "Updated title");
        assert_eq!(saved.play_count, 1);
        assert!(saved.favorite);
        assert_eq!(saved.rating, 5);
        assert_eq!(library.folders().unwrap().len(), 1);
        drop(library);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
