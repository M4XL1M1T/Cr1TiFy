//! Lenient models for the parts of the Spotify Web API we use.
//! Almost everything except names is optional so API changes do not break parsing.

use serde::{Deserialize, Deserializer, Serialize};

fn skip_nulls<'de, D, T>(d: D) -> std::result::Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    let items: Vec<Option<T>> = Vec::deserialize(d)?;
    Ok(items.into_iter().flatten().collect())
}

#[derive(Debug, Clone, Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
pub struct Page<T> {
    #[serde(default = "Vec::new", deserialize_with = "skip_nulls")]
    pub items: Vec<T>,
    #[serde(default)]
    pub total: u32,
    #[serde(default)]
    pub limit: u32,
    #[serde(default)]
    pub offset: u32,
    #[serde(default)]
    pub next: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct User {
    pub id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default)]
    pub product: Option<String>,
    #[serde(default)]
    pub uri: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Artist {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub uri: String,
    #[serde(default)]
    pub genres: Vec<String>,
    /// Only present on full artist objects, for example the followed artists.
    #[serde(default)]
    pub images: Vec<Image>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Album {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub uri: String,
    #[serde(default)]
    pub artists: Vec<Artist>,
    #[serde(default)]
    pub release_date: Option<String>,
    #[serde(default)]
    pub total_tracks: Option<u32>,
    /// "album", "single" or "compilation".
    #[serde(default)]
    pub album_type: Option<String>,
    #[serde(default)]
    pub images: Vec<Image>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Image {
    pub url: String,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
}

/// The URL of the smallest image that is at least `min_width` wide, or the largest one if
/// none is. Images without a size count as the largest. `None` for an empty list.
pub fn pick_image(images: &[Image], min_width: u32) -> Option<&Image> {
    let big_enough = images
        .iter()
        .filter(|i| i.width.is_none_or(|w| w >= min_width))
        .min_by_key(|i| i.width.unwrap_or(u32::MAX));
    big_enough.or_else(|| images.iter().max_by_key(|i| i.width.unwrap_or(0)))
}

/// A track. Also used for podcast episodes in playback state, which lack artists.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Track {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub uri: String,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub explicit: bool,
    #[serde(default)]
    pub artists: Vec<Artist>,
    #[serde(default)]
    pub album: Option<Album>,
    /// 0 to 100, how popular the track is right now. Not always sent.
    #[serde(default)]
    pub popularity: Option<u32>,
}

impl Track {
    pub fn artist_names(&self) -> String {
        self.artists
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct PlaylistOwner {
    pub id: String,
    #[serde(default)]
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PlaylistTracksRef {
    #[serde(default)]
    pub total: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Playlist {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub uri: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub owner: Option<PlaylistOwner>,
    /// Spotify renamed this field from `tracks` to `items`, accept both.
    #[serde(default, alias = "items")]
    pub tracks: Option<PlaylistTracksRef>,
    #[serde(default)]
    pub images: Vec<Image>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Device {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub is_active: bool,
    #[serde(default)]
    pub volume_percent: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PlaybackState {
    #[serde(default)]
    pub is_playing: bool,
    #[serde(default)]
    pub progress_ms: Option<u64>,
    #[serde(default)]
    pub item: Option<Track>,
    #[serde(default)]
    pub device: Option<Device>,
    #[serde(default)]
    pub shuffle_state: Option<bool>,
    #[serde(default)]
    pub repeat_state: Option<String>,
    /// What the song plays from (album, playlist, artist), when Spotify says.
    #[serde(default)]
    pub context: Option<PlayContext>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PlayContext {
    #[serde(default)]
    pub uri: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SavedTrack {
    #[serde(default)]
    pub added_at: Option<String>,
    pub track: Track,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SavedAlbum {
    #[serde(default)]
    pub added_at: Option<String>,
    pub album: Album,
}

/// A podcast show.
#[derive(Debug, Clone, Deserialize)]
pub struct Show {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub uri: String,
    #[serde(default)]
    pub publisher: Option<String>,
    #[serde(default)]
    pub total_episodes: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SavedShow {
    #[serde(default)]
    pub added_at: Option<String>,
    pub show: Show,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Episode {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub uri: String,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub release_date: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Cursors {
    #[serde(default)]
    pub after: Option<String>,
}

/// A page that is continued with a cursor (`after`) instead of an offset.
#[derive(Debug, Clone, Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
pub struct CursorPage<T> {
    #[serde(default = "Vec::new", deserialize_with = "skip_nulls")]
    pub items: Vec<T>,
    #[serde(default)]
    pub total: u32,
    #[serde(default)]
    pub cursors: Option<Cursors>,
}

impl<T> CursorPage<T> {
    /// The cursor for the next page, if there is one.
    pub fn next_cursor(&self) -> Option<&str> {
        self.cursors.as_ref()?.after.as_deref()
    }
}

/// Response of `GET /me/following?type=artist`.
#[derive(Debug, Clone, Deserialize)]
pub struct FollowedArtists {
    pub artists: CursorPage<Artist>,
}

/// One entry of a playlist. `item` is null for removed or unavailable entries.
#[derive(Debug, Clone, Deserialize)]
pub struct PlaylistItem {
    #[serde(default)]
    pub added_at: Option<String>,
    /// Spotify renamed this field from `track` to `item`, accept both.
    #[serde(default, alias = "track")]
    pub item: Option<Track>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Queue {
    #[serde(default)]
    pub currently_playing: Option<Track>,
    #[serde(default, deserialize_with = "skip_nulls")]
    pub queue: Vec<Track>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SearchResults {
    #[serde(default)]
    pub tracks: Option<Page<Track>>,
    #[serde(default)]
    pub albums: Option<Page<Album>>,
    #[serde(default)]
    pub artists: Option<Page<Artist>>,
    #[serde(default)]
    pub playlists: Option<Page<Playlist>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchType {
    Track,
    Album,
    Artist,
    Playlist,
}

impl SearchType {
    pub fn as_str(self) -> &'static str {
        match self {
            SearchType::Track => "track",
            SearchType::Album => "album",
            SearchType::Artist => "artist",
            SearchType::Playlist => "playlist",
        }
    }
}

/// What `Client::play` should start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayTarget {
    /// Resume the current playback.
    Resume,
    /// Play these track URIs.
    Uris(Vec<String>),
    /// Play an album, artist or playlist URI.
    Context(String),
    /// Play an album or playlist starting at one of its tracks.
    ContextAt {
        context_uri: String,
        track_uri: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatMode {
    Off,
    /// Repeat the current track.
    Track,
    /// Repeat the current album or playlist.
    Context,
}

impl RepeatMode {
    pub fn as_str(self) -> &'static str {
        match self {
            RepeatMode::Off => "off",
            RepeatMode::Track => "track",
            RepeatMode::Context => "context",
        }
    }
}

impl std::str::FromStr for RepeatMode {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, String> {
        match s {
            "off" => Ok(RepeatMode::Off),
            "track" => Ok(RepeatMode::Track),
            "context" => Ok(RepeatMode::Context),
            other => Err(format!("unknown repeat mode `{other}`, use off, track or context")),
        }
    }
}

/// Finds a device by exact ID, exact name or a unique part of its name (case-insensitive).
pub fn pick_device<'a>(devices: &'a [Device], query: &str) -> std::result::Result<&'a Device, String> {
    let q = query.trim().to_lowercase();
    if let Some(d) = devices.iter().find(|d| d.id.as_deref() == Some(query.trim())) {
        return Ok(d);
    }
    if let Some(d) = devices.iter().find(|d| d.name.to_lowercase() == q) {
        return Ok(d);
    }
    let matches: Vec<&Device> = devices.iter().filter(|d| d.name.to_lowercase().contains(&q)).collect();
    match matches.as_slice() {
        [one] => Ok(one),
        [] => Err(format!("no device matches `{query}`, see `cr1tify devices`")),
        many => Err(format!(
            "`{query}` matches several devices ({}), be more specific",
            many.iter().map(|d| d.name.as_str()).collect::<Vec<_>>().join(", ")
        )),
    }
}

/// Formats milliseconds as `m:ss`.
pub fn format_duration(ms: u64) -> String {
    let secs = ms / 1000;
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// Extracts the ID of a given kind (`track`, `playlist`, ...) from a Spotify URI
/// (`spotify:playlist:ID`), an open.spotify.com URL, or a bare ID.
pub fn parse_spotify_id(input: &str, kind: &str) -> Option<String> {
    let input = input.trim();
    let id = if let Some(rest) = input.strip_prefix("spotify:") {
        let mut parts = rest.split(':');
        if parts.next()? != kind {
            return None;
        }
        parts.next()?
    } else if input.contains("open.spotify.com") {
        let path = input.split(['?', '#']).next()?;
        let mut segments = path.split('/');
        segments.find(|s| *s == kind)?;
        segments.next()?
    } else {
        input
    };
    (!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric())).then(|| id.to_owned())
}

/// Like [`parse_spotify_id`] but returns the full `spotify:<kind>:<id>` URI.
pub fn spotify_uri(input: &str, kind: &str) -> Option<String> {
    parse_spotify_id(input, kind).map(|id| format!("spotify:{kind}:{id}"))
}

/// Parses `90`, `1:30` or `1:02:03` (seconds, m:ss, h:mm:ss) into milliseconds.
pub fn parse_position(s: &str) -> Option<u64> {
    let mut total: u64 = 0;
    let parts: Vec<&str> = s.trim().split(':').collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    for (i, part) in parts.iter().enumerate() {
        let n: u64 = part.parse().ok()?;
        // Everything after the first part must look like minutes or seconds.
        if i > 0 && n >= 60 {
            return None;
        }
        total = total.checked_mul(60)?.checked_add(n)?;
    }
    total.checked_mul(1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_search_with_null_items() {
        let json = r#"{
            "tracks": {
                "items": [
                    null,
                    {"id": "1", "name": "Song", "uri": "spotify:track:1", "duration_ms": 61000,
                     "artists": [{"id": "a", "name": "A", "uri": "spotify:artist:a"},
                                 {"id": "b", "name": "B", "uri": "spotify:artist:b"}]}
                ],
                "total": 2, "limit": 10, "offset": 0, "next": null
            }
        }"#;
        let res: SearchResults = serde_json::from_str(json).unwrap();
        let tracks = res.tracks.unwrap();
        assert_eq!(tracks.items.len(), 1);
        assert_eq!(tracks.items[0].artist_names(), "A, B");
        assert_eq!(tracks.total, 2);
    }

    #[test]
    fn parses_episode_as_track() {
        let json = r#"{"is_playing": true, "progress_ms": 5, "item": {"name": "Ep 1", "uri": "spotify:episode:x", "duration_ms": 1000}}"#;
        let state: PlaybackState = serde_json::from_str(json).unwrap();
        assert!(state.is_playing);
        assert_eq!(state.item.unwrap().artist_names(), "");
    }

    #[test]
    fn playlist_track_count_accepts_old_and_new_field() {
        let new: Playlist = serde_json::from_str(r#"{"name":"P","items":{"total":20}}"#).unwrap();
        let old: Playlist = serde_json::from_str(r#"{"name":"P","tracks":{"total":7}}"#).unwrap();
        assert_eq!(new.tracks.unwrap().total, 20);
        assert_eq!(old.tracks.unwrap().total, 7);
    }

    #[test]
    fn extracts_spotify_ids() {
        let id = "6GGoADlhmEGe6Z17PxepOV";
        assert_eq!(parse_spotify_id(&format!("spotify:playlist:{id}"), "playlist").as_deref(), Some(id));
        assert_eq!(
            parse_spotify_id(&format!("https://open.spotify.com/playlist/{id}?si=abc"), "playlist").as_deref(),
            Some(id)
        );
        assert_eq!(
            parse_spotify_id(&format!("https://open.spotify.com/intl-de/playlist/{id}"), "playlist").as_deref(),
            Some(id)
        );
        assert_eq!(parse_spotify_id(id, "playlist").as_deref(), Some(id));
        // wrong kind or garbage
        assert_eq!(parse_spotify_id(&format!("spotify:album:{id}"), "playlist"), None);
        assert_eq!(parse_spotify_id("https://open.spotify.com/album/abc", "playlist"), None);
        assert_eq!(parse_spotify_id("not an id!", "track"), None);
        assert_eq!(parse_spotify_id("", "track"), None);
        assert_eq!(spotify_uri(id, "track").unwrap(), format!("spotify:track:{id}"));
    }

    #[test]
    fn parses_playlist_items_old_and_new_shape() {
        let new = r#"{"items":[{"added_at":"x","item":{"name":"A","uri":"u"}},{"item":null}],"total":2}"#;
        let old = r#"{"items":[{"track":{"name":"B","uri":"u"}}],"total":1}"#;
        let new: Page<PlaylistItem> = serde_json::from_str(new).unwrap();
        let old: Page<PlaylistItem> = serde_json::from_str(old).unwrap();
        assert_eq!(new.items[0].item.as_ref().unwrap().name, "A");
        assert!(new.items[1].item.is_none());
        assert_eq!(old.items[0].item.as_ref().unwrap().name, "B");
    }

    #[test]
    fn parses_saved_albums_and_followed_artists() {
        let albums: Page<SavedAlbum> = serde_json::from_str(
            r#"{"items":[{"added_at":"x","album":{"name":"Starfire","uri":"spotify:album:1","total_tracks":19,
                "artists":[{"name":"A","uri":"spotify:artist:a"}]}}],"total":1}"#,
        )
        .unwrap();
        assert_eq!(albums.items[0].album.name, "Starfire");
        assert_eq!(albums.items[0].album.total_tracks, Some(19));

        let artists: FollowedArtists = serde_json::from_str(
            r#"{"artists":{"items":[{"name":"A","uri":"spotify:artist:a"}],"total":40,"cursors":{"after":"cur"}}}"#,
        )
        .unwrap();
        assert_eq!(artists.artists.items[0].name, "A");
        assert_eq!(artists.artists.next_cursor(), Some("cur"));
        let last: FollowedArtists =
            serde_json::from_str(r#"{"artists":{"items":[],"total":0,"cursors":{"after":null}}}"#).unwrap();
        assert_eq!(last.artists.next_cursor(), None);
    }

    #[test]
    fn parses_shows_and_episodes() {
        let shows: Page<SavedShow> = serde_json::from_str(
            r#"{"items":[{"added_at":"x","show":{"id":"s1","name":"Sternengeschichten","uri":"spotify:show:s1",
                "publisher":"Florian Freistetter","total_episodes":500,"description":"long text"}}],"total":1}"#,
        )
        .unwrap();
        assert_eq!(shows.items[0].show.name, "Sternengeschichten");
        assert_eq!(shows.items[0].show.total_episodes, Some(500));
        let eps: Page<Episode> = serde_json::from_str(
            r#"{"items":[null,{"name":"Ep 1","uri":"spotify:episode:e1","duration_ms":61000,"release_date":"2026-01-02"}],"total":2}"#,
        )
        .unwrap();
        assert_eq!(eps.items.len(), 1);
        assert_eq!(eps.items[0].release_date.as_deref(), Some("2026-01-02"));
    }

    #[test]
    fn parses_queue() {
        let q: Queue = serde_json::from_str(
            r#"{"currently_playing":{"name":"Now","uri":"u"},"queue":[{"name":"Next","uri":"u2"},null]}"#,
        )
        .unwrap();
        assert_eq!(q.currently_playing.unwrap().name, "Now");
        assert_eq!(q.queue.len(), 1);
        let empty: Queue = serde_json::from_str(r#"{"currently_playing":null,"queue":[]}"#).unwrap();
        assert!(empty.currently_playing.is_none());
    }

    #[test]
    fn picks_devices_by_id_or_name() {
        let dev = |id: &str, name: &str| Device {
            id: Some(id.into()),
            name: name.into(),
            kind: "Computer".into(),
            is_active: false,
            volume_percent: None,
        };
        let list = vec![dev("id1", "PKORDAS"), dev("id2", "PC-PK"), dev("id3", "Pascals Echo Dot")];
        assert_eq!(pick_device(&list, "id2").unwrap().name, "PC-PK");
        assert_eq!(pick_device(&list, "pkordas").unwrap().id.as_deref(), Some("id1"));
        assert_eq!(pick_device(&list, "echo").unwrap().id.as_deref(), Some("id3"));
        assert!(pick_device(&list, "p").unwrap_err().contains("several"));
        assert!(pick_device(&list, "phone").unwrap_err().contains("no device"));
        // An exact name wins even if it is also part of another name.
        let list = vec![dev("a", "PC"), dev("b", "PC-PK")];
        assert_eq!(pick_device(&list, "PC").unwrap().id.as_deref(), Some("a"));
    }

    #[test]
    fn picks_a_fitting_cover() {
        let img = |url: &str, w: Option<u32>| Image { url: url.into(), width: w, height: w };
        let list = vec![img("big", Some(640)), img("mid", Some(300)), img("small", Some(64))];
        assert_eq!(pick_image(&list, 300).unwrap().url, "mid");
        assert_eq!(pick_image(&list, 100).unwrap().url, "mid");
        assert_eq!(pick_image(&list, 1000).unwrap().url, "big");
        assert_eq!(pick_image(&[img("none", None)], 300).unwrap().url, "none");
        assert!(pick_image(&[], 300).is_none());
    }

    #[test]
    fn parses_positions() {
        assert_eq!(parse_position("90"), Some(90_000));
        assert_eq!(parse_position("1:30"), Some(90_000));
        assert_eq!(parse_position("1:02:03"), Some(3_723_000));
        assert_eq!(parse_position("0"), Some(0));
        assert_eq!(parse_position("1:75"), None);
        assert_eq!(parse_position("abc"), None);
        assert_eq!(parse_position(""), None);
        assert_eq!(parse_position("-5"), None);
    }

    #[test]
    fn repeat_mode_roundtrip() {
        for m in [RepeatMode::Off, RepeatMode::Track, RepeatMode::Context] {
            assert_eq!(m.as_str().parse::<RepeatMode>().unwrap(), m);
        }
        assert!("loop".parse::<RepeatMode>().is_err());
    }

    #[test]
    fn formats_duration() {
        assert_eq!(format_duration(61_000), "1:01");
        assert_eq!(format_duration(0), "0:00");
    }
}
