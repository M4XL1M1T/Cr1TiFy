//! Pure state of the terminal UI. Keys go in, [`Action`]s come out, data comes
//! back as [`Msg`]. Nothing here touches the terminal or the network, so it is
//! easy to test.

use std::time::Instant;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::models::{
    Album, Artist, Device, PlayTarget, PlaybackState, Playlist, Queue, RepeatMode, SearchResults, Track,
};
use crate::stats::Stats;

const SEEK_STEP_MS: u64 = 10_000;
const VOLUME_STEP: i16 = 5;
const PAGE_STEP: usize = 10;
/// How many liked tracks starting at the selection are handed to the player.
const LIKED_PLAY_BATCH: usize = 50;
/// Start loading the next page when the selection is this close to the end of the list.
const LOAD_AHEAD: usize = 10;
/// Covers are fetched in the smallest size that is at least this wide.
const COVER_MIN_WIDTH: u32 = 640;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Playing,
    Playlists,
    Albums,
    Liked,
    Artists,
    Queue,
    Search,
}

impl Tab {
    pub const ALL: [Tab; 7] = [
        Tab::Playing,
        Tab::Playlists,
        Tab::Albums,
        Tab::Liked,
        Tab::Artists,
        Tab::Queue,
        Tab::Search,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Tab::Playing => "Playing",
            Tab::Playlists => "Playlists",
            Tab::Albums => "Albums",
            Tab::Liked => "Liked",
            Tab::Artists => "Artists",
            Tab::Queue => "Queue",
            Tab::Search => "Search",
        }
    }

    pub fn index(self) -> usize {
        Tab::ALL.iter().position(|t| *t == self).unwrap_or(0)
    }
}

/// How long a value the user just changed wins over what the server still reports.
/// Spotify needs a moment to reflect a change, polls in between show the old value.
const HOLD: std::time::Duration = std::time::Duration::from_secs(4);

#[derive(Default)]
struct Held {
    volume: Option<(u32, Instant)>,
    seek: Option<Instant>,
    playing: Option<(bool, Instant)>,
    shuffle: Option<(bool, Instant)>,
    repeat: Option<(String, Instant)>,
}

fn fresh(at: Instant) -> bool {
    at.elapsed() < HOLD
}

/// The keys of the keyboard that control a player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKey {
    PlayPause,
    Next,
    Previous,
}

/// Something the runner has to do against the API.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Play(PlayTarget),
    /// Starts Spotify's DJ on a device of the official app (experimental, see `start_dj`).
    StartDj,
    Pause,
    Next,
    Previous,
    SetVolume(u8),
    Seek(u64),
    SetShuffle(bool),
    SetRepeat(RepeatMode),
    LoadPlaylists,
    /// Loads one page of a playlist, starting at the raw entry `offset`.
    LoadPlaylist { id: String, name: String, uri: String, offset: u32 },
    LoadAlbums { offset: u32 },
    /// Loads one page of an album's tracks, starting at `offset`.
    LoadAlbum { id: String, name: String, uri: String, offset: u32 },
    /// Loads one page of liked songs, starting at the raw entry `offset`.
    LoadLiked { offset: u32 },
    /// Loads followed artists, continuing after the cursor of the previous page.
    LoadArtists { after: Option<String> },
    LoadQueue,
    /// Loads the page of an artist: best known songs and releases.
    LoadArtist { id: String, name: String },
    /// Loads all songs of one album, for the list of releases on the artist page.
    LoadAlbumTracks { id: String },
    /// Plays a long list of songs in this order: more than one request to Spotify can hold
    /// goes through a private playlist of the user that is made once and used again.
    PlayMany(Vec<String>),
    /// Plays a list in a shuffle that keeps the songs of one artist apart; `name` is for the notice.
    PlaySpread { source: crate::shuffle::Source, name: String },
    /// Gives a playlist of yours a cover made of its albums.
    MakeCover { id: String, name: String },
    /// Looks up the newest releases of the followed artists.
    LoadRadar,
    /// Loads the listening statistics (top tracks and artists, recently played).
    LoadStats,
    /// Logs in again in the browser for the permissions the statistics need, then loads them.
    GrantStats,
    /// Loads the display name of the logged in user.
    LoadMe,
    /// Asks whether the track with this URI is in the Liked Songs.
    CheckLiked(String),
    Search(String),
    /// Looks up suggestions for a half typed search (artists, songs, albums, playlists).
    Suggest(String),
    AddToQueue(String),
    /// Adds songs to one of the user's playlists (ID and name of the playlist).
    AddToPlaylist { id: String, name: String, uris: Vec<String> },
    Like(String),
    Unlike(String),
    LoadDevices,
    /// Moves playback to the device with this ID.
    Transfer { id: String, name: String },
    /// Reads the start of these playlists (ID and name) for the mixes, or takes yesterday's
    /// copy of them.
    LoadMixSource { playlists: Vec<(String, String)> },
    /// Reads a few pages of older liked songs for the "Rediscover" row.
    LoadRediscover,
    /// Saves the songs of one of our own mixes as a new playlist of the user.
    SaveMix { name: String, uris: Vec<String> },
}

impl Action {
    /// Whether the playback state should be refreshed shortly after this action.
    pub fn changes_playback(&self) -> bool {
        matches!(
            self,
            Action::Play(_)
                | Action::PlayMany(_)
                | Action::PlaySpread { .. }
                | Action::Pause
                | Action::Next
                | Action::Previous
                | Action::SetVolume(_)
                | Action::Seek(_)
                | Action::SetShuffle(_)
                | Action::SetRepeat(_)
                | Action::Transfer { .. }
        )
    }
}

/// Everything that can reach the app.
#[derive(Debug)]
pub enum Msg {
    Key(KeyEvent),
    Playback(Option<PlaybackState>),
    Playlists(Vec<Playlist>),
    /// A mix was saved as a playlist: the new list of playlists.
    SavedMix { name: String, playlists: Vec<Playlist> },
    /// A page of the tracks of a playlist or album shown on `tab`. `offset` is the
    /// raw entry count after this page, `append` is true for pages after the first one.
    DetailTracks {
        tab: Tab,
        name: String,
        uri: String,
        tracks: Vec<Track>,
        total: u32,
        offset: u32,
        append: bool,
    },
    /// A page of liked songs, same meaning of `offset` and `append`.
    Liked { tracks: Vec<Track>, total: u32, offset: u32, append: bool },
    Albums { albums: Vec<Album>, total: u32, offset: u32, append: bool },
    /// A page of followed artists. `next` is the cursor for the following page.
    Artists { artists: Vec<Artist>, total: u32, next: Option<String>, append: bool },
    Queue(Queue),
    ArtistLoaded { id: String, tracks: Vec<Track>, albums: Vec<Album> },
    ArtistFailed { id: String, error: String },
    /// The songs of one album of the artist page.
    AlbumTracks { id: String, tracks: Vec<Track> },
    AlbumTracksFailed { id: String, error: String },
    /// The newest releases of the followed artists, newest first.
    Radar(Vec<Album>),
    Stats(std::sync::Arc<Stats>),
    /// The start of the user's playlists, the base of the mixes.
    MixSource(std::sync::Arc<Vec<crate::mixes::SourcePlaylist>>),
    Rediscover(std::sync::Arc<Vec<Track>>),
    /// A media key of the keyboard was pressed.
    Media(MediaKey),
    /// The statistics need a permission the login does not have yet.
    StatsDenied,
    StatsFailed(String),
    /// The display name of the logged in user.
    Me(String),
    /// Whether the track with this URI is in the Liked Songs.
    LikedState { uri: String, liked: bool },
    /// A small image for a list entry, loaded by the window. `None` if it failed.
    Thumb { url: String, image: Option<image::RgbImage> },
    SearchResults { tracks: Vec<Track>, albums: Vec<Album>, artists: Vec<Artist> },
    /// Suggestions for the text `query` of the search box.
    Suggestions { query: String, results: Box<SearchResults> },
    /// The list of playback devices; opens the device picker.
    Devices(Vec<Device>),
    /// The result of loading the cover at `url`; `None` if the download or decoding failed.
    Cover { url: String, image: Option<image::RgbImage> },
    Notice(String),
    Error(String),
}

/// What the artist page shows.
#[derive(Debug, Clone, Default)]
pub struct ArtistView {
    pub id: String,
    pub name: String,
    pub uri: String,
    pub image: Option<String>,
    pub genres: Vec<String>,
    pub tracks: Vec<Track>,
    pub albums: Vec<Album>,
    pub loading: bool,
    pub error: Option<String>,
}

/// The songs of one release of the artist page, as far as they are known.
#[derive(Debug, Clone)]
pub enum AlbumSongs {
    Loading,
    Ready(Vec<Track>),
    Failed(String),
}

/// The ID in `spotify:artist:ID`.
pub fn artist_id(uri: &str) -> Option<&str> {
    uri.strip_prefix("spotify:artist:").filter(|id| !id.is_empty())
}

impl App {
    /// Opens the page of an artist and asks for its songs and releases.
    pub fn open_artist(&mut self, artist: &Artist, image: Option<String>) -> Vec<Action> {
        let Some(id) = artist.id.clone().or_else(|| artist_id(&artist.uri).map(str::to_owned)) else { return Vec::new() };
        self.artist = Some(ArtistView {
            id: id.clone(),
            name: artist.name.clone(),
            uri: artist.uri.clone(),
            image,
            genres: artist.genres.clone(),
            loading: true,
            ..ArtistView::default()
        });
        vec![Action::LoadArtist { id, name: artist.name.clone() }]
    }
}

/// The tracks of one playlist or album, opened from a list on `tab`.
#[derive(Debug, Clone)]
pub struct DetailView {
    pub tab: Tab,
    pub name: String,
    pub uri: String,
    pub tracks: Vec<Track>,
    pub total: u32,
    /// Raw entries read so far (can exceed `tracks.len()` if entries are unavailable).
    pub offset: u32,
}

impl DetailView {
    /// The action that loads the page starting at `offset`.
    fn load(&self, offset: u32) -> Option<Action> {
        let kind = if self.tab == Tab::Albums { "album" } else { "playlist" };
        let id = crate::models::parse_spotify_id(&self.uri, kind)?;
        let (name, uri) = (self.name.clone(), self.uri.clone());
        Some(if self.tab == Tab::Albums {
            Action::LoadAlbum { id, name, uri, offset }
        } else {
            Action::LoadPlaylist { id, name, uri, offset }
        })
    }
}

/// The cover of the current album, already decoded.
#[derive(Debug, Clone)]
pub struct CoverImage {
    pub url: String,
    pub image: image::RgbImage,
}

/// The popup for choosing a playback device.
#[derive(Debug, Clone)]
pub struct DevicePicker {
    pub devices: Vec<Device>,
    pub selected: usize,
}

/// A message for the status line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub text: String,
    pub error: bool,
}

/// How many tabs the back button remembers.
const BACK_DEPTH: usize = 20;

/// Where the statistics stand.
#[derive(Debug, Clone, Default)]
pub enum StatsState {
    #[default]
    Idle,
    Loading,
    Ready(std::sync::Arc<Stats>),
    /// The login lacks the permission (scope) for them.
    Denied,
    Failed(String),
}

pub struct App {
    pub tab: Tab,
    /// The tabs left behind, newest last, for the back button.
    back: Vec<Tab>,
    pub playback: Option<PlaybackState>,
    playback_at: Instant,
    /// Values the user just changed, so a late server answer does not flip them back.
    held: Held,
    pub playlists: Vec<Playlist>,
    pub detail: Option<DetailView>,
    pub albums: Vec<Album>,
    pub albums_total: u32,
    albums_offset: u32,
    pub liked: Vec<Track>,
    pub liked_total: u32,
    liked_offset: u32,
    pub artists: Vec<Artist>,
    pub artists_total: u32,
    artists_next: Option<String>,
    /// A page request is in flight, so no second one is started.
    loading_more: bool,
    pub queue: Option<Queue>,
    /// New releases of the followed artists, for the home page.
    pub radar: Vec<Album>,
    /// All releases of the followed artists the radar knows (the last weeks and months).
    pub releases: Vec<Album>,
    pub stats: StatsState,
    /// The start of the user's playlists, once read (see [`crate::mixes`]).
    pub mix_source: Option<std::sync::Arc<Vec<crate::mixes::SourcePlaylist>>>,
    /// Older liked songs the "Rediscover" row picks from, besides the newest ones.
    pub rediscover: Option<std::sync::Arc<Vec<Track>>>,
    /// The artist page that is open, or was opened last.
    pub artist: Option<ArtistView>,
    /// The songs of the releases of the artist page by album ID. Kept while the window lives.
    pub album_songs: std::collections::HashMap<String, AlbumSongs>,
    pub search_input: String,
    /// The newest suggestions and the text they were asked for.
    pub suggestions: Option<(String, SearchResults)>,
    pub search_editing: bool,
    pub search_results: Vec<Track>,
    /// The albums and artists the last search found (the window shows them, the terminal does not).
    pub search_albums: Vec<Album>,
    pub search_artists: Vec<Artist>,
    pub selected: [usize; Tab::ALL.len()],
    /// Selection inside an opened playlist or album.
    pub view_selected: usize,
    pub picker: Option<DevicePicker>,
    pub cover: Option<CoverImage>,
    /// The cover URL that was asked for last, so each cover is requested once.
    cover_requested: Option<String>,
    pub status: Option<Status>,
    pub user_name: Option<String>,
    /// Whether the playing track is liked, with the URI the answer belongs to.
    liked_current: Option<(String, bool)>,
    /// The track whose liked state was asked for last.
    like_checked: Option<String>,
    pub quit: bool,
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    pub fn new() -> Self {
        Self {
            tab: Tab::Playing,
            back: Vec::new(),
            playback: None,
            playback_at: Instant::now(),
            held: Held::default(),
            playlists: Vec::new(),
            detail: None,
            albums: Vec::new(),
            albums_total: 0,
            albums_offset: 0,
            liked: Vec::new(),
            liked_total: 0,
            liked_offset: 0,
            artists: Vec::new(),
            artists_total: 0,
            artists_next: None,
            loading_more: false,
            queue: None,
            radar: Vec::new(),
            releases: Vec::new(),
            stats: StatsState::Idle,
            mix_source: None,
            rediscover: None,
            artist: None,
            album_songs: std::collections::HashMap::new(),
            search_input: String::new(),
            suggestions: None,
            search_editing: false,
            search_results: Vec::new(),
            search_albums: Vec::new(),
            search_artists: Vec::new(),
            selected: [0; Tab::ALL.len()],
            view_selected: 0,
            picker: None,
            cover: None,
            cover_requested: None,
            status: None,
            user_name: None,
            liked_current: None,
            like_checked: None,
            quit: false,
        }
    }

    // ---- playback helpers ----

    pub fn is_playing(&self) -> bool {
        self.playback.as_ref().is_some_and(|p| p.is_playing)
    }

    pub fn current_track(&self) -> Option<&Track> {
        self.playback.as_ref().and_then(|p| p.item.as_ref())
    }

    /// Whether the music comes from Spotify's DJ.
    pub fn playing_dj(&self) -> bool {
        self.playback.as_ref().and_then(|p| p.context.as_ref()).is_some_and(|c| c.uri == super::DJ_URI)
    }

    /// Progress in ms, advanced locally since the last update while playing.
    pub fn progress_ms(&self) -> u64 {
        let Some(p) = &self.playback else { return 0 };
        let base = p.progress_ms.unwrap_or(0);
        let extra = if p.is_playing {
            self.playback_at.elapsed().as_millis() as u64
        } else {
            0
        };
        let total = base + extra;
        match &p.item {
            Some(t) if t.duration_ms > 0 => total.min(t.duration_ms),
            _ => total,
        }
    }

    /// If the current track has a cover that was not requested yet, returns its URL and
    /// remembers it. Call this after every playback update and load the image.
    pub fn take_cover_request(&mut self) -> Option<String> {
        let wanted = self
            .current_track()
            .and_then(|t| t.album.as_ref())
            .and_then(|a| crate::models::pick_image(&a.images, COVER_MIN_WIDTH))
            .map(|i| i.url.clone());
        if wanted == self.cover_requested {
            return None;
        }
        if wanted.is_none() {
            self.cover = None;
        }
        self.cover_requested.clone_from(&wanted);
        wanted
    }

    fn current_track_uri(&self) -> Option<String> {
        self.current_track()
            .map(|t| t.uri.clone())
            .filter(|u| u.starts_with("spotify:track:"))
    }

    /// If the playing track has not been checked against the Liked Songs yet, returns the
    /// action that does it and remembers the track. Call after every playback update.
    pub fn take_like_check(&mut self) -> Option<Action> {
        let uri = self.current_track_uri();
        if uri == self.like_checked {
            return None;
        }
        self.like_checked.clone_from(&uri);
        uri.map(Action::CheckLiked)
    }

    /// Whether the playing track is known to be in the Liked Songs.
    pub fn is_current_liked(&self) -> bool {
        match (&self.liked_current, self.current_track_uri()) {
            (Some((uri, liked)), Some(now)) => *uri == now && *liked,
            _ => false,
        }
    }

    /// Likes the playing track, or unlikes it if it is liked. Updates the state at once.
    pub fn toggle_like_current(&mut self) -> Vec<Action> {
        let Some(uri) = self.current_track_uri() else {
            self.status = Some(Status { text: "No track is playing".into(), error: true });
            return Vec::new();
        };
        let liked = self.is_current_liked();
        self.liked_current = Some((uri.clone(), !liked));
        vec![if liked { Action::Unlike(uri) } else { Action::Like(uri) }]
    }

    /// Adds the playing track to the queue.
    pub fn queue_current(&mut self) -> Vec<Action> {
        match self.current_track_uri() {
            Some(uri) => vec![Action::AddToQueue(uri)],
            None => {
                self.status = Some(Status { text: "No track is playing".into(), error: true });
                Vec::new()
            }
        }
    }

    pub fn volume(&self) -> Option<u32> {
        self.playback.as_ref()?.device.as_ref()?.volume_percent
    }

    /// Puts the values the user changed a moment ago back over a fresh server answer.
    fn keep_held(&mut self, progress: u64, same_track: bool) {
        let Some(p) = &mut self.playback else { return };
        if let Some((v, at)) = self.held.volume
            && fresh(at)
            && let Some(d) = &mut p.device
        {
            d.volume_percent = Some(v);
        }
        if let Some(at) = self.held.seek
            && fresh(at)
            && same_track
        {
            p.progress_ms = Some(progress);
        }
        if let Some((on, at)) = self.held.playing
            && fresh(at)
        {
            p.is_playing = on;
        }
        if let Some((on, at)) = self.held.shuffle
            && fresh(at)
        {
            p.shuffle_state = Some(on);
        }
        if let Some((mode, at)) = &self.held.repeat
            && fresh(*at)
        {
            p.repeat_state = Some(mode.clone());
        }
    }

    fn set_progress(&mut self, ms: u64) {
        if let Some(p) = &mut self.playback {
            p.progress_ms = Some(ms);
            self.playback_at = Instant::now();
        }
    }

    // ---- selection helpers ----

    fn in_detail_view(&self) -> bool {
        self.detail.as_ref().is_some_and(|d| d.tab == self.tab)
    }

    /// The opened playlist or album, if it belongs to the current tab.
    pub fn detail_view(&self) -> Option<&DetailView> {
        self.detail.as_ref().filter(|d| d.tab == self.tab)
    }

    fn tab_len(&self, tab: Tab) -> usize {
        match tab {
            Tab::Playing => 0,
            Tab::Playlists => self.playlists.len(),
            Tab::Albums => self.albums.len(),
            Tab::Liked => self.liked.len(),
            Tab::Artists => self.artists.len(),
            Tab::Queue => self.queue.as_ref().map_or(0, |q| q.queue.len()),
            Tab::Search => self.search_results.len(),
        }
    }

    fn list_len(&self) -> usize {
        match self.detail_view() {
            Some(v) => v.tracks.len(),
            None => self.tab_len(self.tab),
        }
    }

    /// Index of the highlighted row in the list of the current tab.
    pub fn selection(&self) -> usize {
        if self.in_detail_view() {
            self.view_selected
        } else {
            self.selected[self.tab.index()]
        }
    }

    /// Highlights row `idx` of the current list, as a click would. Returns the action
    /// that loads the next page if the row is close to the end.
    pub fn select(&mut self, idx: usize) -> Vec<Action> {
        let len = self.list_len();
        *self.selection_mut() = idx.min(len.saturating_sub(1));
        self.move_and_load(0)
    }

    /// Goes one step back: out of an opened playlist or album, otherwise to the tab that was
    /// shown before. Returns what the tab needs to load.
    pub fn go_back(&mut self) -> Vec<Action> {
        if self.in_detail_view() {
            self.detail = None;
            return Vec::new();
        }
        match self.back.pop() {
            Some(tab) => self.enter_tab(tab),
            None => Vec::new(),
        }
    }

    /// Whether the back button has anywhere to go.
    pub fn can_go_back(&self) -> bool {
        self.in_detail_view() || !self.back.is_empty()
    }

    pub fn queue_selected(&mut self) -> Vec<Action> {
        self.with_target(|t| Action::AddToQueue(t.uri.clone()))
    }

    pub fn like_selected(&mut self) -> Vec<Action> {
        self.with_target(|t| Action::Like(t.uri.clone()))
    }

    pub fn unlike_selected(&mut self) -> Vec<Action> {
        self.unlike_target()
    }

    /// Starts a search for the text in the search box. Empty input does nothing.
    pub fn submit_search(&mut self) -> Vec<Action> {
        self.search_editing = false;
        let query = self.search_input.trim().to_owned();
        if query.is_empty() { Vec::new() } else { vec![Action::Search(query)] }
    }

    /// Moves the playback position to `ms`, kept inside the track.
    pub fn seek_to(&mut self, ms: u64) -> Vec<Action> {
        let Some(track) = self.current_track() else {
            return Vec::new();
        };
        let duration = track.duration_ms;
        let target = if duration > 0 { ms.min(duration.saturating_sub(1000)) } else { ms };
        self.set_progress(target);
        self.held.seek = Some(Instant::now());
        vec![Action::Seek(target)]
    }

    /// Sets the volume to `percent`. Needs a device that reports a volume.
    pub fn set_volume_to(&mut self, percent: u8) -> Vec<Action> {
        let current = self.volume().map(|v| v as i16);
        match current {
            Some(c) => self.change_volume(percent.min(100) as i16 - c),
            None => self.change_volume(0),
        }
    }

    /// Picks the device at `idx` in the open device picker and closes it.
    pub fn choose_device(&mut self, idx: usize) -> Vec<Action> {
        if let Some(p) = &mut self.picker {
            p.selected = idx.min(p.devices.len().saturating_sub(1));
        }
        self.handle_picker_key(KeyEvent::from(KeyCode::Enter))
    }

    pub fn close_picker(&mut self) {
        self.picker = None;
    }

    fn selection_mut(&mut self) -> &mut usize {
        if self.in_detail_view() {
            &mut self.view_selected
        } else {
            &mut self.selected[self.tab.index()]
        }
    }

    fn move_selection(&mut self, delta: isize) {
        let len = self.list_len();
        let sel = self.selection_mut();
        if len == 0 {
            *sel = 0;
            return;
        }
        *sel = (*sel as isize + delta).clamp(0, len as isize - 1) as usize;
    }

    fn clamp_selections(&mut self) {
        for tab in Tab::ALL {
            let len = self.tab_len(tab);
            let sel = &mut self.selected[tab.index()];
            *sel = (*sel).min(len.saturating_sub(1));
        }
        if let Some(v) = &self.detail {
            self.view_selected = self.view_selected.min(v.tracks.len().saturating_sub(1));
        }
    }

    // ---- input ----

    pub fn switch_tab(&mut self, tab: Tab) -> Vec<Action> {
        if tab != self.tab {
            self.back.push(self.tab);
            if self.back.len() > BACK_DEPTH {
                self.back.remove(0);
            }
        }
        self.enter_tab(tab)
    }

    fn enter_tab(&mut self, tab: Tab) -> Vec<Action> {
        self.tab = tab;
        match tab {
            Tab::Playlists if self.playlists.is_empty() => vec![Action::LoadPlaylists],
            Tab::Albums if self.albums.is_empty() => vec![Action::LoadAlbums { offset: 0 }],
            Tab::Liked if self.liked.is_empty() => vec![Action::LoadLiked { offset: 0 }],
            Tab::Artists if self.artists.is_empty() => vec![Action::LoadArtists { after: None }],
            Tab::Queue => vec![Action::LoadQueue],
            _ => Vec::new(),
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Vec<Action> {
        if self.search_editing {
            return self.handle_search_key(key);
        }
        if self.picker.is_some() {
            return self.handle_picker_key(key);
        }
        self.status = None;
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quit = true;
            return Vec::new();
        }
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char(c @ '1'..='7') => {
                let tab = Tab::ALL[c as usize - '1' as usize];
                return self.switch_tab(tab);
            }
            KeyCode::Tab => {
                let next = Tab::ALL[(self.tab.index() + 1) % Tab::ALL.len()];
                return self.switch_tab(next);
            }
            KeyCode::BackTab => {
                let prev = Tab::ALL[(self.tab.index() + Tab::ALL.len() - 1) % Tab::ALL.len()];
                return self.switch_tab(prev);
            }
            KeyCode::Char('/') => {
                self.tab = Tab::Search;
                self.search_editing = true;
            }
            KeyCode::Up | KeyCode::Char('k') => return self.move_and_load(-1),
            KeyCode::Down | KeyCode::Char('j') => return self.move_and_load(1),
            KeyCode::PageUp => return self.move_and_load(-(PAGE_STEP as isize)),
            KeyCode::PageDown => return self.move_and_load(PAGE_STEP as isize),
            KeyCode::Home => return self.move_and_load(isize::MIN / 2),
            KeyCode::End => return self.move_and_load(isize::MAX / 2),
            KeyCode::Char('d') => return vec![Action::LoadDevices],
            KeyCode::Char('a') => return self.with_target(|t| Action::AddToQueue(t.uri.clone())),
            KeyCode::Char('f') => return self.with_target(|t| Action::Like(t.uri.clone())),
            KeyCode::Char('u') => return self.unlike_target(),
            KeyCode::Enter => return self.activate(),
            KeyCode::Esc | KeyCode::Backspace => {
                if self.in_detail_view() {
                    self.detail = None;
                }
            }
            KeyCode::Char(' ') => return self.toggle_play(),
            KeyCode::Char('n') => return vec![Action::Next],
            KeyCode::Char('p') => return vec![Action::Previous],
            KeyCode::Char('+') | KeyCode::Char('=') => return self.change_volume(VOLUME_STEP),
            KeyCode::Char('-') => return self.change_volume(-VOLUME_STEP),
            KeyCode::Right | KeyCode::Char('l') => return self.seek_by(SEEK_STEP_MS as i64),
            KeyCode::Left | KeyCode::Char('h') => return self.seek_by(-(SEEK_STEP_MS as i64)),
            KeyCode::Char('s') => return self.toggle_shuffle(),
            KeyCode::Char('r') => return self.cycle_repeat(),
            _ => {}
        }
        Vec::new()
    }

    /// Moves the selection and starts loading the next page when it gets close to the end.
    fn move_and_load(&mut self, delta: isize) -> Vec<Action> {
        self.move_selection(delta);
        self.load_more_near(self.selection())
    }

    /// Whether a next page of a list is being loaded right now.
    pub fn is_loading_more(&self) -> bool {
        self.loading_more
    }

    /// Starts loading the next page if row `pos` is close to the end of the loaded rows and
    /// more exist. A window can pass the last visible row while scrolling.
    pub fn load_more_near(&mut self, pos: usize) -> Vec<Action> {
        if self.loading_more {
            return Vec::new();
        }
        let sel = pos;
        let near_end = |len: usize| sel + LOAD_AHEAD >= len;
        let action = match self.detail_view() {
            Some(v) if v.offset < v.total && near_end(v.tracks.len()) => v.load(v.offset),
            Some(_) => None,
            None => match self.tab {
                Tab::Liked if self.liked_offset < self.liked_total && near_end(self.liked.len()) => {
                    Some(Action::LoadLiked { offset: self.liked_offset })
                }
                Tab::Albums if self.albums_offset < self.albums_total && near_end(self.albums.len()) => {
                    Some(Action::LoadAlbums { offset: self.albums_offset })
                }
                Tab::Artists if self.artists_next.is_some() && near_end(self.artists.len()) => {
                    Some(Action::LoadArtists { after: self.artists_next.clone() })
                }
                _ => None,
            },
        };
        match action {
            Some(a) => {
                self.loading_more = true;
                vec![a]
            }
            None => Vec::new(),
        }
    }

    /// The track a key like `a` or `f` refers to: the playing track on the Playing tab,
    /// otherwise the highlighted row.
    fn target_track(&self) -> Option<Track> {
        let sel = self.selection();
        let track = match self.tab {
            Tab::Playing => self.current_track(),
            Tab::Playlists | Tab::Albums => self.detail_view()?.tracks.get(sel),
            Tab::Liked => self.liked.get(sel),
            Tab::Artists => None,
            Tab::Queue => self.queue.as_ref()?.queue.get(sel),
            Tab::Search => self.search_results.get(sel),
        }?;
        (track.uri.starts_with("spotify:track:")).then(|| track.clone())
    }

    fn with_target(&mut self, make: impl Fn(&Track) -> Action) -> Vec<Action> {
        match self.target_track() {
            Some(t) => vec![make(&t)],
            None => {
                self.status = Some(Status { text: "No track selected".into(), error: true });
                Vec::new()
            }
        }
    }

    fn unlike_target(&mut self) -> Vec<Action> {
        let actions = self.with_target(|t| Action::Unlike(t.uri.clone()));
        // On the Liked tab the row disappears right away.
        if self.tab == Tab::Liked && !actions.is_empty() {
            let sel = self.selection();
            if sel < self.liked.len() {
                self.liked.remove(sel);
                self.liked_total = self.liked_total.saturating_sub(1);
                self.liked_offset = self.liked_offset.saturating_sub(1);
                self.clamp_selections();
            }
        }
        actions
    }

    fn handle_picker_key(&mut self, key: KeyEvent) -> Vec<Action> {
        let Some(picker) = &mut self.picker else {
            return Vec::new();
        };
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('d') => self.picker = None,
            KeyCode::Up | KeyCode::Char('k') => picker.selected = picker.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                picker.selected = (picker.selected + 1).min(picker.devices.len().saturating_sub(1));
            }
            KeyCode::Enter => {
                let chosen = picker.devices.get(picker.selected).cloned();
                self.picker = None;
                match chosen {
                    Some(Device { id: Some(id), name, .. }) => return vec![Action::Transfer { id, name }],
                    Some(d) => {
                        self.status = Some(Status {
                            text: format!("{} cannot be controlled (no device ID)", d.name),
                            error: true,
                        });
                    }
                    None => {}
                }
            }
            _ => {}
        }
        Vec::new()
    }

    fn handle_search_key(&mut self, key: KeyEvent) -> Vec<Action> {
        match key.code {
            KeyCode::Esc => self.search_editing = false,
            KeyCode::Enter => {
                self.search_editing = false;
                let query = self.search_input.trim().to_owned();
                if !query.is_empty() {
                    return vec![Action::Search(query)];
                }
            }
            KeyCode::Backspace => {
                self.search_input.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.search_input.push(c);
            }
            _ => {}
        }
        Vec::new()
    }

    pub fn activate(&mut self) -> Vec<Action> {
        let sel = self.selection();
        match self.tab {
            Tab::Playlists | Tab::Albums if self.in_detail_view() => {
                let view = self.detail_view().expect("checked by the guard");
                // A mix of our own is no Spotify playlist: it plays as a list of songs.
                if crate::mixes::is_mix(&view.uri) {
                    let uris: Vec<String> = view.tracks.iter().skip(sel).map(|t| t.uri.clone()).collect();
                    return if uris.is_empty() { Vec::new() } else { vec![Action::Play(PlayTarget::Uris(uris))] };
                }
                match view.tracks.get(sel) {
                    Some(t) if !t.uri.is_empty() => vec![Action::Play(PlayTarget::ContextAt {
                        context_uri: view.uri.clone(),
                        track_uri: t.uri.clone(),
                    })],
                    _ => Vec::new(),
                }
            }
            Tab::Playlists => match self.playlists.get(sel).and_then(|p| Some((p.id.clone()?, p))) {
                Some((id, p)) => vec![Action::LoadPlaylist {
                    id,
                    name: p.name.clone(),
                    uri: p.uri.clone(),
                    offset: 0,
                }],
                None => Vec::new(),
            },
            Tab::Albums => match self.albums.get(sel).and_then(|a| Some((a.id.clone()?, a))) {
                Some((id, a)) => vec![Action::LoadAlbum {
                    id,
                    name: a.name.clone(),
                    uri: a.uri.clone(),
                    offset: 0,
                }],
                None => Vec::new(),
            },
            Tab::Artists => match self.artists.get(sel) {
                Some(a) if !a.uri.is_empty() => {
                    vec![Action::Play(PlayTarget::Context(a.uri.clone()))]
                }
                _ => Vec::new(),
            },
            Tab::Liked => {
                let uris: Vec<String> = self
                    .liked
                    .iter()
                    .skip(sel)
                    .take(LIKED_PLAY_BATCH)
                    .filter(|t| !t.uri.is_empty())
                    .map(|t| t.uri.clone())
                    .collect();
                if uris.is_empty() {
                    Vec::new()
                } else {
                    vec![Action::Play(PlayTarget::Uris(uris))]
                }
            }
            Tab::Search => match self.search_results.get(sel) {
                Some(t) if !t.uri.is_empty() => {
                    vec![Action::Play(PlayTarget::Uris(vec![t.uri.clone()]))]
                }
                _ => Vec::new(),
            },
            // Spotify cannot jump inside the queue, so play the chosen track followed by the
            // rest of the queue, in the same order.
            Tab::Queue => {
                let uris: Vec<String> = self
                    .queue
                    .iter()
                    .flat_map(|q| q.queue.iter())
                    .skip(sel)
                    .take(LIKED_PLAY_BATCH)
                    .filter(|t| !t.uri.is_empty())
                    .map(|t| t.uri.clone())
                    .collect();
                if uris.is_empty() { Vec::new() } else { vec![Action::Play(PlayTarget::Uris(uris))] }
            }
            Tab::Playing => Vec::new(),
        }
    }

    pub fn toggle_play(&mut self) -> Vec<Action> {
        if self.is_playing() {
            if let Some(p) = &mut self.playback {
                p.is_playing = false;
            }
            let progress = self.progress_ms();
            self.set_progress(progress);
            self.held.playing = Some((false, Instant::now()));
            vec![Action::Pause]
        } else {
            if let Some(p) = &mut self.playback {
                p.is_playing = true;
            }
            self.playback_at = Instant::now();
            self.held.playing = Some((true, Instant::now()));
            vec![Action::Play(PlayTarget::Resume)]
        }
    }

    pub fn change_volume(&mut self, delta: i16) -> Vec<Action> {
        let Some(current) = self.volume() else {
            self.status = Some(Status {
                text: "No active device with volume control".into(),
                error: true,
            });
            return Vec::new();
        };
        let new = (current as i16 + delta).clamp(0, 100) as u8;
        if let Some(d) = self.playback.as_mut().and_then(|p| p.device.as_mut()) {
            d.volume_percent = Some(new as u32);
        }
        self.held.volume = Some((new as u32, Instant::now()));
        vec![Action::SetVolume(new)]
    }

    pub fn seek_by(&mut self, delta_ms: i64) -> Vec<Action> {
        let Some(track) = self.current_track() else {
            return Vec::new();
        };
        let duration = track.duration_ms;
        let target = (self.progress_ms() as i64 + delta_ms).max(0) as u64;
        let target = if duration > 0 { target.min(duration.saturating_sub(1000)) } else { target };
        self.set_progress(target);
        self.held.seek = Some(Instant::now());
        vec![Action::Seek(target)]
    }

    pub fn toggle_shuffle(&mut self) -> Vec<Action> {
        let Some(p) = &mut self.playback else {
            return Vec::new();
        };
        let new = !p.shuffle_state.unwrap_or(false);
        p.shuffle_state = Some(new);
        self.held.shuffle = Some((new, Instant::now()));
        vec![Action::SetShuffle(new)]
    }

    pub fn cycle_repeat(&mut self) -> Vec<Action> {
        let Some(p) = &mut self.playback else {
            return Vec::new();
        };
        let next = match p.repeat_state.as_deref() {
            Some("off") | None => RepeatMode::Context,
            Some("context") => RepeatMode::Track,
            _ => RepeatMode::Off,
        };
        p.repeat_state = Some(next.as_str().to_owned());
        self.held.repeat = Some((next.as_str().to_owned(), Instant::now()));
        vec![Action::SetRepeat(next)]
    }

    // ---- data coming back ----

    /// Applies a message. Keys are handled by [`App::handle_key`] instead.
    pub fn apply(&mut self, msg: Msg) {
        match msg {
            Msg::Key(_) => {}
            Msg::Playback(state) => {
                let progress = self.progress_ms();
                let before = self.current_track().map(|t| t.uri.clone());
                self.playback = state;
                self.playback_at = Instant::now();
                let same_track = self.current_track().map(|t| t.uri.clone()) == before;
                self.keep_held(progress, same_track);
            }
            Msg::Playlists(list) => self.playlists = list,
            Msg::SavedMix { name, playlists } => {
                self.playlists = playlists;
                self.status = Some(Status { text: format!("Saved \"{name}\" as a playlist"), error: false });
            }
            Msg::DetailTracks { tab, name, uri, tracks, total, offset, append } => {
                self.loading_more = false;
                match &mut self.detail {
                    // A later page of the playlist or album that is still open.
                    Some(v) if append && v.tab == tab && v.uri == uri => {
                        v.tracks.extend(tracks);
                        v.total = total;
                        v.offset = offset;
                    }
                    // A late page of something the user already left.
                    _ if append => {}
                    _ => {
                        self.detail = Some(DetailView { tab, name, uri, tracks, total, offset });
                        self.view_selected = 0;
                    }
                }
            }
            Msg::Liked { tracks, total, offset, append } => {
                self.loading_more = false;
                if append {
                    self.liked.extend(tracks);
                } else {
                    self.liked = tracks;
                }
                self.liked_total = total;
                self.liked_offset = offset;
            }
            Msg::Albums { albums, total, offset, append } => {
                self.loading_more = false;
                if append {
                    self.albums.extend(albums);
                } else {
                    self.albums = albums;
                }
                self.albums_total = total;
                self.albums_offset = offset;
            }
            Msg::Artists { artists, total, next, append } => {
                self.loading_more = false;
                if append {
                    self.artists.extend(artists);
                } else {
                    self.artists = artists;
                }
                self.artists_total = total;
                self.artists_next = next;
            }
            Msg::Queue(q) => self.queue = Some(q),
            Msg::Radar(albums) => {
                // The home page shows the last weeks, the page of the releases all of them.
                let today = crate::release_radar::today();
                self.radar = albums
                    .iter()
                    .filter(|a| a.release_date.as_deref().and_then(crate::release_radar::release_day).is_none_or(|d| today.saturating_sub(d) <= crate::release_radar::WINDOW_DAYS))
                    .cloned()
                    .collect();
                self.releases = albums;
            }
            Msg::Stats(stats) => self.stats = StatsState::Ready(stats),
            Msg::MixSource(list) => self.mix_source = Some(list),
            Msg::Rediscover(list) => self.rediscover = Some(list),
            // The window turns the media keys into actions itself.
            Msg::Media(_) => {}
            Msg::ArtistLoaded { id, tracks, albums } => {
                if let Some(view) = self.artist.as_mut().filter(|v| v.id == id) {
                    view.tracks = tracks;
                    view.albums = albums;
                    view.loading = false;
                }
            }
            Msg::ArtistFailed { id, error } => {
                if let Some(view) = self.artist.as_mut().filter(|v| v.id == id) {
                    view.loading = false;
                    view.error = Some(error);
                }
            }
            Msg::AlbumTracks { id, tracks } => {
                self.album_songs.insert(id, AlbumSongs::Ready(tracks));
            }
            Msg::AlbumTracksFailed { id, error } => {
                self.album_songs.insert(id, AlbumSongs::Failed(error));
            }
            Msg::StatsDenied => self.stats = StatsState::Denied,
            Msg::StatsFailed(e) => self.stats = StatsState::Failed(e),
            Msg::Me(name) => self.user_name = Some(name),
            Msg::LikedState { uri, liked } => {
                // Only the answer for the track that is playing now counts.
                if self.current_track_uri().as_deref() == Some(uri.as_str()) {
                    self.liked_current = Some((uri, liked));
                }
            }
            // Only the window uses thumbnails, it takes them before they get here.
            Msg::Thumb { .. } => {}
            Msg::Suggestions { query, results } => self.suggestions = Some((query, *results)),
            Msg::SearchResults { tracks, albums, artists } => {
                self.search_results = tracks;
                self.search_albums = albums;
                self.search_artists = artists;
                self.selected[Tab::Search.index()] = 0;
            }
            Msg::Cover { url, image } => {
                // Only the cover that was asked for last counts, older answers are stale.
                if self.cover_requested.as_deref() == Some(url.as_str()) {
                    self.cover = image.map(|image| CoverImage { url, image });
                }
            }
            Msg::Devices(devices) => {
                if devices.is_empty() {
                    self.status = Some(Status {
                        text: "No devices found, open Spotify on a device first".into(),
                        error: true,
                    });
                } else {
                    let selected = devices.iter().position(|d| d.is_active).unwrap_or(0);
                    self.picker = Some(DevicePicker { devices, selected });
                }
            }
            Msg::Notice(text) => self.status = Some(Status { text, error: false }),
            Msg::Error(text) => {
                self.loading_more = false;
                self.status = Some(Status { text, error: true });
            }
        }
        self.clamp_selections();
    }
}

#[cfg(test)]
pub mod tests_support {
    use crate::models::{Device, PlaybackState, Track};

    pub fn track(n: &str) -> Track {
        Track {
            id: Some(n.into()),
            name: n.into(),
            uri: format!("spotify:track:{n}"),
            duration_ms: 200_000,
            explicit: false,
            artists: Vec::new(),
            album: None,
            popularity: None,
        }
    }

    pub fn playing_state() -> PlaybackState {
        PlaybackState {
            is_playing: true,
            progress_ms: Some(60_000),
            item: Some(track("a")),
            device: Some(Device {
                id: Some("d".into()),
                name: "PC".into(),
                kind: "Computer".into(),
                is_active: true,
                volume_percent: Some(50),
            }),
            shuffle_state: Some(false),
            repeat_state: Some("off".into()),
            context: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::tests_support::{playing_state, track};
    use super::*;
    use ratatui::crossterm::event::KeyEvent;

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn code(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    fn liked(tracks: Vec<Track>, total: u32) -> Msg {
        let offset = tracks.len() as u32;
        Msg::Liked { tracks, total, offset, append: false }
    }

    fn many(prefix: &str, n: usize) -> Vec<Track> {
        (0..n).map(|i| track(&format!("{prefix}{i}"))).collect()
    }

    fn playlist(id: &str) -> Playlist {
        Playlist {
            id: Some(id.into()),
            name: format!("PL {id}"),
            uri: format!("spotify:playlist:{id}"),
            description: None,
            owner: None,
            tracks: None,
            images: Vec::new(),
        }
    }

    #[test]
    fn number_keys_switch_tabs_and_request_data() {
        let mut app = App::new();
        assert_eq!(app.handle_key(key('2')), vec![Action::LoadPlaylists]);
        assert_eq!(app.tab, Tab::Playlists);
        assert_eq!(app.handle_key(key('4')), vec![Action::LoadLiked { offset: 0 }]);
        assert_eq!(app.handle_key(key('6')), vec![Action::LoadQueue]);
        assert_eq!(app.handle_key(key('1')), vec![]);
        // Already loaded lists are not fetched again.
        app.apply(Msg::Playlists(vec![playlist("x")]));
        assert_eq!(app.handle_key(key('2')), vec![]);
    }

    #[test]
    fn tab_key_cycles_both_ways() {
        let mut app = App::new();
        app.handle_key(code(KeyCode::BackTab));
        assert_eq!(app.tab, Tab::Search);
        app.handle_key(code(KeyCode::Tab));
        assert_eq!(app.tab, Tab::Playing);
    }

    #[test]
    fn q_and_ctrl_c_quit() {
        let mut app = App::new();
        app.handle_key(key('q'));
        assert!(app.quit);
        let mut app = App::new();
        app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert!(app.quit);
    }

    #[test]
    fn the_dj_is_told_by_the_context() {
        let mut app = App::new();
        app.apply(Msg::Playback(Some(playing_state())));
        assert!(!app.playing_dj());
        let mut state = playing_state();
        state.context = Some(crate::models::PlayContext { uri: crate::tui::DJ_URI.into() });
        app.apply(Msg::Playback(Some(state)));
        assert!(app.playing_dj());
    }

    #[test]
    fn space_toggles_playback_optimistically() {
        let mut app = App::new();
        app.apply(Msg::Playback(Some(playing_state())));
        assert_eq!(app.handle_key(key(' ')), vec![Action::Pause]);
        assert!(!app.is_playing());
        assert_eq!(app.handle_key(key(' ')), vec![Action::Play(PlayTarget::Resume)]);
        assert!(app.is_playing());
    }

    #[test]
    fn volume_is_clamped_and_needs_a_device() {
        let mut app = App::new();
        assert!(app.handle_key(key('+')).is_empty());
        assert!(app.status.is_some());

        let mut state = playing_state();
        state.device.as_mut().unwrap().volume_percent = Some(98);
        app.apply(Msg::Playback(Some(state)));
        assert_eq!(app.handle_key(key('+')), vec![Action::SetVolume(100)]);
        assert_eq!(app.volume(), Some(100));
        assert_eq!(app.handle_key(key('-')), vec![Action::SetVolume(95)]);
    }

    #[test]
    fn activating_a_queue_row_plays_it_and_the_rest() {
        let mut app = App::new();
        app.tab = Tab::Queue;
        app.apply(Msg::Queue(Queue { currently_playing: None, queue: vec![track("q1"), track("q2"), track("q3")] }));
        app.selected[Tab::Queue.index()] = 1;
        assert_eq!(
            app.activate(),
            vec![Action::Play(PlayTarget::Uris(vec!["spotify:track:q2".into(), "spotify:track:q3".into()]))]
        );
        app.selected[Tab::Queue.index()] = 7;
        assert!(app.activate().is_empty());
    }

    #[test]
    fn a_stale_server_answer_does_not_undo_what_the_user_just_changed() {
        let mut app = App::new();
        let mut state = playing_state();
        state.is_playing = false; // no local progress drift in the test
        app.apply(Msg::Playback(Some(state.clone())));
        app.seek_to(120_000);
        app.set_volume_to(80);
        app.toggle_shuffle();
        // Spotify still reports the old values for a moment.
        app.apply(Msg::Playback(Some(state.clone())));
        assert_eq!(app.progress_ms(), 120_000);
        assert_eq!(app.volume(), Some(80));
        assert_eq!(app.playback.as_ref().unwrap().shuffle_state, Some(true));
        // A different track is never stuck at the old position.
        let mut next = state;
        next.item = Some(track("b"));
        next.progress_ms = Some(0);
        app.apply(Msg::Playback(Some(next)));
        assert_eq!(app.progress_ms(), 0);
    }

    #[test]
    fn the_server_wins_again_after_the_hold_time() {
        let mut app = App::new();
        let mut state = playing_state();
        state.is_playing = false;
        app.apply(Msg::Playback(Some(state.clone())));
        app.set_volume_to(80);
        app.held.volume = Some((80, Instant::now() - HOLD - std::time::Duration::from_millis(1)));
        app.apply(Msg::Playback(Some(state)));
        assert_eq!(app.volume(), Some(50));
    }

    #[test]
    fn seek_moves_by_ten_seconds_and_stays_in_the_track() {
        let mut app = App::new();
        let mut state = playing_state();
        state.is_playing = false; // no local progress drift in the test
        app.apply(Msg::Playback(Some(state)));
        assert_eq!(app.handle_key(code(KeyCode::Right)), vec![Action::Seek(70_000)]);
        assert_eq!(app.handle_key(code(KeyCode::Left)), vec![Action::Seek(60_000)]);
        for _ in 0..30 {
            app.handle_key(code(KeyCode::Left));
        }
        assert_eq!(app.progress_ms(), 0);
        for _ in 0..30 {
            app.handle_key(code(KeyCode::Right));
        }
        assert_eq!(app.progress_ms(), 199_000);
    }

    #[test]
    fn shuffle_and_repeat_cycle() {
        let mut app = App::new();
        assert!(app.handle_key(key('s')).is_empty()); // nothing playing
        app.apply(Msg::Playback(Some(playing_state())));
        assert_eq!(app.handle_key(key('s')), vec![Action::SetShuffle(true)]);
        assert_eq!(app.handle_key(key('s')), vec![Action::SetShuffle(false)]);
        assert_eq!(app.handle_key(key('r')), vec![Action::SetRepeat(RepeatMode::Context)]);
        assert_eq!(app.handle_key(key('r')), vec![Action::SetRepeat(RepeatMode::Track)]);
        assert_eq!(app.handle_key(key('r')), vec![Action::SetRepeat(RepeatMode::Off)]);
    }

    #[test]
    fn selection_moves_within_bounds() {
        let mut app = App::new();
        app.apply(liked(vec![track("a"), track("b"), track("c")], 3));
        app.handle_key(key('4'));
        app.handle_key(key('k'));
        assert_eq!(app.selection(), 0);
        app.handle_key(key('j'));
        app.handle_key(key('j'));
        app.handle_key(key('j'));
        assert_eq!(app.selection(), 2);
        app.handle_key(code(KeyCode::Home));
        assert_eq!(app.selection(), 0);
        app.handle_key(code(KeyCode::End));
        assert_eq!(app.selection(), 2);
    }

    #[test]
    fn enter_on_liked_plays_from_the_selection() {
        let mut app = App::new();
        app.apply(liked(vec![track("a"), track("b"), track("c")], 3));
        app.handle_key(key('4'));
        app.handle_key(key('j'));
        assert_eq!(
            app.handle_key(code(KeyCode::Enter)),
            vec![Action::Play(PlayTarget::Uris(vec![
                "spotify:track:b".into(),
                "spotify:track:c".into()
            ]))]
        );
    }

    #[test]
    fn playlist_drill_down_and_back() {
        let mut app = App::new();
        app.apply(Msg::Playlists(vec![playlist("p1"), playlist("p2")]));
        app.handle_key(key('2'));
        app.handle_key(key('j'));
        assert_eq!(
            app.handle_key(code(KeyCode::Enter)),
            vec![Action::LoadPlaylist { id: "p2".into(), name: "PL p2".into(), uri: "spotify:playlist:p2".into(), offset: 0 }]
        );
        app.apply(Msg::DetailTracks {
            tab: Tab::Playlists,
            name: "PL p2".into(),
            uri: "spotify:playlist:p2".into(),
            tracks: vec![track("a"), track("b")],
            total: 2,
            offset: 2,
            append: false,
        });
        app.handle_key(key('j'));
        assert_eq!(
            app.handle_key(code(KeyCode::Enter)),
            vec![Action::Play(PlayTarget::ContextAt {
                context_uri: "spotify:playlist:p2".into(),
                track_uri: "spotify:track:b".into(),
            })]
        );
        app.handle_key(code(KeyCode::Esc));
        assert!(app.detail.is_none());
        // The list selection from before is kept.
        assert_eq!(app.selection(), 1);
    }

    #[test]
    fn search_input_flow() {
        let mut app = App::new();
        app.handle_key(key('/'));
        assert!(app.search_editing);
        assert_eq!(app.tab, Tab::Search);
        // Keys like q and space are text while editing.
        for c in "daft q".chars() {
            assert!(app.handle_key(key(c)).is_empty());
        }
        assert!(!app.quit);
        app.handle_key(code(KeyCode::Backspace));
        assert_eq!(app.search_input, "daft ");
        assert_eq!(app.handle_key(code(KeyCode::Enter)), vec![Action::Search("daft".into())]);
        assert!(!app.search_editing);

        app.apply(Msg::SearchResults { tracks: vec![track("a")], albums: Vec::new(), artists: Vec::new() });
        assert_eq!(
            app.handle_key(code(KeyCode::Enter)),
            vec![Action::Play(PlayTarget::Uris(vec!["spotify:track:a".into()]))]
        );
    }

    #[test]
    fn empty_search_does_nothing_and_esc_cancels() {
        let mut app = App::new();
        app.handle_key(key('/'));
        assert!(app.handle_key(code(KeyCode::Enter)).is_empty());
        app.handle_key(key('/'));
        app.handle_key(code(KeyCode::Esc));
        assert!(!app.search_editing);
    }

    #[test]
    fn data_shrinking_clamps_the_selection() {
        let mut app = App::new();
        app.apply(liked(vec![track("a"), track("b"), track("c")], 3));
        app.handle_key(key('4'));
        app.handle_key(code(KeyCode::End));
        app.apply(liked(vec![track("a")], 1));
        assert_eq!(app.selection(), 0);
    }

    #[test]
    fn errors_show_up_in_the_status_and_clear_on_next_key() {
        let mut app = App::new();
        app.apply(Msg::Error("boom".into()));
        assert_eq!(app.status, Some(Status { text: "boom".into(), error: true }));
        app.handle_key(key('1'));
        assert!(app.status.is_none());
    }

    #[test]
    fn scrolling_near_the_end_loads_the_next_liked_page_once() {
        let mut app = App::new();
        app.apply(Msg::Liked { tracks: many("t", 50), total: 120, offset: 50, append: false });
        app.handle_key(key('4'));
        // Far from the end: nothing to load.
        assert!(app.handle_key(key('j')).is_empty());
        // Jump to the end: one request for the next page.
        assert_eq!(app.handle_key(code(KeyCode::End)), vec![Action::LoadLiked { offset: 50 }]);
        // While it is in flight no second request is made.
        assert!(app.handle_key(code(KeyCode::End)).is_empty());
        app.apply(Msg::Liked { tracks: many("u", 50), total: 120, offset: 100, append: true });
        assert_eq!(app.liked.len(), 100);
        assert_eq!(app.handle_key(code(KeyCode::End)), vec![Action::LoadLiked { offset: 100 }]);
        app.apply(Msg::Liked { tracks: many("v", 20), total: 120, offset: 120, append: true });
        assert_eq!(app.liked.len(), 120);
        // Everything is loaded now.
        assert!(app.handle_key(code(KeyCode::End)).is_empty());
    }

    #[test]
    fn a_failed_page_load_can_be_retried() {
        let mut app = App::new();
        app.apply(Msg::Liked { tracks: many("t", 50), total: 120, offset: 50, append: false });
        app.handle_key(key('4'));
        assert!(!app.handle_key(code(KeyCode::End)).is_empty());
        app.apply(Msg::Error("rate limited".into()));
        assert!(!app.handle_key(code(KeyCode::End)).is_empty());
    }

    #[test]
    fn playlist_pages_append_and_late_pages_are_dropped() {
        let mut app = App::new();
        let page = |uri: &str, tracks, offset, append| Msg::DetailTracks {
            tab: Tab::Playlists,
            name: "P".into(),
            uri: uri.into(),
            tracks,
            total: 80,
            offset,
            append,
        };
        app.handle_key(key('2'));
        app.apply(page("spotify:playlist:p1", many("a", 50), 50, false));
        assert_eq!(
            app.handle_key(code(KeyCode::End)),
            vec![Action::LoadPlaylist {
                id: "p1".into(),
                name: "P".into(),
                uri: "spotify:playlist:p1".into(),
                offset: 50
            }]
        );
        app.apply(page("spotify:playlist:p1", many("b", 30), 80, true));
        assert_eq!(app.detail.as_ref().unwrap().tracks.len(), 80);
        // A page for a playlist that was left in the meantime is ignored.
        app.handle_key(code(KeyCode::Esc));
        app.apply(page("spotify:playlist:p1", many("c", 10), 90, true));
        assert!(app.detail.is_none());
    }

    #[test]
    fn a_q_f_u_act_on_the_highlighted_track() {
        let mut app = App::new();
        app.apply(liked(vec![track("a"), track("b")], 2));
        app.handle_key(key('4'));
        app.handle_key(key('j'));
        assert_eq!(app.handle_key(key('a')), vec![Action::AddToQueue("spotify:track:b".into())]);
        assert_eq!(app.handle_key(key('f')), vec![Action::Like("spotify:track:b".into())]);
        // Unliking on the Liked tab removes the row right away.
        assert_eq!(app.handle_key(key('u')), vec![Action::Unlike("spotify:track:b".into())]);
        assert_eq!(app.liked.len(), 1);
        assert_eq!(app.liked_total, 1);
        assert_eq!(app.selection(), 0);
    }

    #[test]
    fn on_the_playing_tab_keys_act_on_the_current_track() {
        let mut app = App::new();
        assert!(app.handle_key(key('f')).is_empty());
        assert!(app.status.as_ref().is_some_and(|s| s.error));
        app.apply(Msg::Playback(Some(playing_state())));
        assert_eq!(app.handle_key(key('f')), vec![Action::Like("spotify:track:a".into())]);
    }

    #[test]
    fn notices_are_not_errors() {
        let mut app = App::new();
        app.apply(Msg::Notice("done".into()));
        assert_eq!(app.status, Some(Status { text: "done".into(), error: false }));
    }

    fn album(id: &str) -> Album {
        Album {
            id: Some(id.into()),
            name: format!("Album {id}"),
            uri: format!("spotify:album:{id}"),
            artists: Vec::new(),
            release_date: Some("2024-06-05".into()),
            total_tracks: Some(10),
            album_type: None,
            images: Vec::new(),
        }
    }

    fn artist(id: &str) -> Artist {
        Artist {
            id: Some(id.into()),
            name: format!("Artist {id}"),
            uri: format!("spotify:artist:{id}"),
            genres: Vec::new(),
            images: Vec::new(),
        }
    }

    #[test]
    fn seven_tabs_with_number_keys() {
        let mut app = App::new();
        assert_eq!(app.handle_key(key('3')), vec![Action::LoadAlbums { offset: 0 }]);
        assert_eq!(app.tab, Tab::Albums);
        assert_eq!(app.handle_key(key('5')), vec![Action::LoadArtists { after: None }]);
        assert_eq!(app.tab, Tab::Artists);
        app.handle_key(key('7'));
        assert_eq!(app.tab, Tab::Search);
        assert!(app.handle_key(key('8')).is_empty());
        assert_eq!(app.tab, Tab::Search);
    }

    #[test]
    fn album_opens_its_tracks_and_plays_from_a_track() {
        let mut app = App::new();
        app.apply(Msg::Albums { albums: vec![album("x"), album("y")], total: 2, offset: 2, append: false });
        app.handle_key(key('3'));
        app.handle_key(key('j'));
        assert_eq!(
            app.handle_key(code(KeyCode::Enter)),
            vec![Action::LoadAlbum {
                id: "y".into(),
                name: "Album y".into(),
                uri: "spotify:album:y".into(),
                offset: 0
            }]
        );
        app.apply(Msg::DetailTracks {
            tab: Tab::Albums,
            name: "Album y".into(),
            uri: "spotify:album:y".into(),
            tracks: vec![track("a"), track("b")],
            total: 2,
            offset: 2,
            append: false,
        });
        app.handle_key(key('j'));
        assert_eq!(
            app.handle_key(code(KeyCode::Enter)),
            vec![Action::Play(PlayTarget::ContextAt {
                context_uri: "spotify:album:y".into(),
                track_uri: "spotify:track:b".into(),
            })]
        );
        // Like and queue keys work on the album's tracks too.
        assert_eq!(app.handle_key(key('a')), vec![Action::AddToQueue("spotify:track:b".into())]);
        app.handle_key(code(KeyCode::Esc));
        assert!(app.detail_view().is_none());
        assert_eq!(app.selection(), 1);
    }

    #[test]
    fn a_mix_of_our_own_plays_as_a_list_of_songs_from_the_chosen_one() {
        let mut app = App::new();
        app.tab = Tab::Playlists;
        app.apply(Msg::DetailTracks {
            tab: Tab::Playlists,
            name: "Metalcore Mix".into(),
            uri: "cr1tify:mix:metalcore".into(),
            tracks: vec![track("a"), track("b"), track("c")],
            total: 3,
            offset: 3,
            append: false,
        });
        app.select(1);
        assert_eq!(
            app.activate(),
            vec![Action::Play(PlayTarget::Uris(vec!["spotify:track:b".into(), "spotify:track:c".into()]))]
        );
        // All of it is loaded, so scrolling never asks for more.
        assert!(app.load_more_near(2).is_empty());
    }

    #[test]
    fn a_saved_mix_replaces_the_playlists_and_says_so() {
        let mut app = App::new();
        app.apply(Msg::SavedMix { name: "Jazz Mix".into(), playlists: Vec::new() });
        assert!(app.status.as_ref().is_some_and(|s| !s.error && s.text.contains("Jazz Mix")));
    }

    #[test]
    fn an_opened_album_is_not_shown_on_the_playlists_tab() {
        let mut app = App::new();
        app.apply(Msg::DetailTracks {
            tab: Tab::Albums,
            name: "Album".into(),
            uri: "spotify:album:y".into(),
            tracks: vec![track("a")],
            total: 1,
            offset: 1,
            append: false,
        });
        app.handle_key(key('2'));
        assert!(app.detail_view().is_none());
        app.handle_key(key('3'));
        assert!(app.detail_view().is_some());
    }

    #[test]
    fn album_tracks_page_in_with_the_album_action() {
        let mut app = App::new();
        app.handle_key(key('3'));
        app.apply(Msg::DetailTracks {
            tab: Tab::Albums,
            name: "Big".into(),
            uri: "spotify:album:big".into(),
            tracks: many("t", 50),
            total: 80,
            offset: 50,
            append: false,
        });
        assert_eq!(
            app.handle_key(code(KeyCode::End)),
            vec![Action::LoadAlbum {
                id: "big".into(),
                name: "Big".into(),
                uri: "spotify:album:big".into(),
                offset: 50
            }]
        );
    }

    #[test]
    fn albums_page_by_offset() {
        let mut app = App::new();
        let albums = |n| (0..n).map(|i| album(&i.to_string())).collect::<Vec<_>>();
        app.apply(Msg::Albums { albums: albums(50), total: 90, offset: 50, append: false });
        app.handle_key(key('3'));
        assert_eq!(app.handle_key(code(KeyCode::End)), vec![Action::LoadAlbums { offset: 50 }]);
        app.apply(Msg::Albums { albums: albums(40), total: 90, offset: 90, append: true });
        assert_eq!(app.albums.len(), 90);
        assert!(app.handle_key(code(KeyCode::End)).is_empty());
    }

    #[test]
    fn artists_page_by_cursor_and_enter_plays_the_artist() {
        let mut app = App::new();
        let artists = |n| (0..n).map(|i| artist(&i.to_string())).collect::<Vec<_>>();
        app.apply(Msg::Artists { artists: artists(50), total: 70, next: Some("cur".into()), append: false });
        app.handle_key(key('5'));
        assert_eq!(
            app.handle_key(code(KeyCode::End)),
            vec![Action::LoadArtists { after: Some("cur".into()) }]
        );
        app.apply(Msg::Artists { artists: artists(20), total: 70, next: None, append: true });
        assert_eq!(app.artists.len(), 70);
        assert!(app.handle_key(code(KeyCode::End)).is_empty());
        assert_eq!(
            app.handle_key(code(KeyCode::Enter)),
            vec![Action::Play(PlayTarget::Context("spotify:artist:19".into()))]
        );
        // Artists are not tracks.
        assert!(app.handle_key(key('f')).is_empty());
        assert!(app.status.as_ref().is_some_and(|s| s.error));
    }

    fn device(id: Option<&str>, name: &str, active: bool) -> Device {
        Device {
            id: id.map(str::to_owned),
            name: name.into(),
            kind: "Computer".into(),
            is_active: active,
            volume_percent: Some(10),
        }
    }

    #[test]
    fn device_picker_selects_and_transfers() {
        let mut app = App::new();
        assert_eq!(app.handle_key(key('d')), vec![Action::LoadDevices]);
        app.apply(Msg::Devices(vec![device(Some("a"), "PC-PK", false), device(Some("b"), "PKORDAS", true)]));
        // The active device is preselected.
        assert_eq!(app.picker.as_ref().unwrap().selected, 1);
        // Playback keys are ignored while the picker is open.
        assert!(app.handle_key(key('n')).is_empty());
        app.handle_key(key('k'));
        assert_eq!(
            app.handle_key(code(KeyCode::Enter)),
            vec![Action::Transfer { id: "a".into(), name: "PC-PK".into() }]
        );
        assert!(app.picker.is_none());
        assert!(Action::Transfer { id: "a".into(), name: "x".into() }.changes_playback());
    }

    #[test]
    fn device_picker_cancel_empty_list_and_missing_id() {
        let mut app = App::new();
        app.apply(Msg::Devices(Vec::new()));
        assert!(app.picker.is_none());
        assert!(app.status.as_ref().is_some_and(|s| s.error));

        app.apply(Msg::Devices(vec![device(None, "Restricted", false)]));
        assert!(app.handle_key(code(KeyCode::Enter)).is_empty());
        assert!(app.status.as_ref().unwrap().text.contains("cannot be controlled"));

        app.apply(Msg::Devices(vec![device(Some("a"), "PC", false)]));
        app.handle_key(code(KeyCode::Esc));
        assert!(app.picker.is_none());
        // 'q' closes the picker instead of quitting.
        app.apply(Msg::Devices(vec![device(Some("a"), "PC", false)]));
        app.handle_key(key('q'));
        assert!(app.picker.is_none());
        assert!(!app.quit);
    }

    fn state_with_cover(urls: &[(&str, u32)]) -> PlaybackState {
        let mut state = playing_state();
        let track = state.item.as_mut().unwrap();
        track.album = Some(Album {
            images: urls
                .iter()
                .map(|(u, w)| crate::models::Image { url: (*u).into(), width: Some(*w), height: Some(*w) })
                .collect(),
            ..album("cv")
        });
        state
    }

    #[test]
    fn the_cover_is_requested_once_per_url() {
        let mut app = App::new();
        assert_eq!(app.take_cover_request(), None);
        app.apply(Msg::Playback(Some(state_with_cover(&[("big", 640), ("mid", 300), ("small", 64)]))));
        assert_eq!(app.take_cover_request().as_deref(), Some("big"));
        // Every poll brings the same track again, but the cover is not asked for twice.
        app.apply(Msg::Playback(Some(state_with_cover(&[("big", 640), ("mid", 300), ("small", 64)]))));
        assert_eq!(app.take_cover_request(), None);
        // A new album asks again.
        app.apply(Msg::Playback(Some(state_with_cover(&[("other", 300)]))));
        assert_eq!(app.take_cover_request().as_deref(), Some("other"));
    }

    #[test]
    fn covers_are_stored_unless_stale_or_failed() {
        let mut app = App::new();
        let img = || image::RgbImage::new(2, 2);
        app.apply(Msg::Playback(Some(state_with_cover(&[("a", 300)]))));
        app.take_cover_request();
        // An answer for a cover that is no longer wanted is dropped.
        app.apply(Msg::Cover { url: "old".into(), image: Some(img()) });
        assert!(app.cover.is_none());
        app.apply(Msg::Cover { url: "a".into(), image: Some(img()) });
        assert_eq!(app.cover.as_ref().unwrap().url, "a");
        // A failed load clears it and is not retried on the next poll.
        app.apply(Msg::Playback(Some(state_with_cover(&[("b", 300)]))));
        assert_eq!(app.take_cover_request().as_deref(), Some("b"));
        app.apply(Msg::Cover { url: "b".into(), image: None });
        assert!(app.cover.is_none());
        app.apply(Msg::Playback(Some(state_with_cover(&[("b", 300)]))));
        assert_eq!(app.take_cover_request(), None);
    }

    #[test]
    fn a_track_without_cover_clears_the_old_one() {
        let mut app = App::new();
        app.apply(Msg::Playback(Some(state_with_cover(&[("a", 300)]))));
        app.take_cover_request();
        app.apply(Msg::Cover { url: "a".into(), image: Some(image::RgbImage::new(2, 2)) });
        app.apply(Msg::Playback(Some(playing_state()))); // no album
        assert_eq!(app.take_cover_request(), None);
        assert!(app.cover.is_none());
    }

    // ---- calls used by the window ----

    #[test]
    fn select_picks_a_row_and_loads_the_next_page_near_the_end() {
        let mut app = App::new();
        app.tab = Tab::Liked;
        app.apply(liked(many("t", 50), 120));
        // Far from the end: only the selection moves.
        assert!(app.select(3).is_empty());
        assert_eq!(app.selection(), 3);
        // Close to the end: the next page is requested once.
        assert_eq!(app.select(45), vec![Action::LoadLiked { offset: 50 }]);
        assert!(app.select(46).is_empty());
        // Out of range is clamped.
        app.apply(liked(many("u", 5), 5));
        assert!(app.select(99).is_empty());
        assert_eq!(app.selection(), 4);
    }

    #[test]
    fn scrolling_to_the_end_loads_more_without_a_selection() {
        let mut app = App::new();
        app.tab = Tab::Liked;
        app.apply(liked(many("t", 50), 120));
        assert!(app.load_more_near(10).is_empty());
        assert_eq!(app.load_more_near(49), vec![Action::LoadLiked { offset: 50 }]);
        assert!(app.load_more_near(49).is_empty());
    }

    #[test]
    fn seek_to_and_volume_to_set_absolute_values() {
        let mut app = App::new();
        assert!(app.seek_to(1000).is_empty());
        app.apply(Msg::Playback(Some(tests_support::playing_state())));
        assert_eq!(app.seek_to(90_000), vec![Action::Seek(90_000)]);
        assert_eq!(app.progress_ms() / 1000, 90);
        // Never past the end of the 200 s track.
        assert_eq!(app.seek_to(999_000), vec![Action::Seek(199_000)]);
        assert_eq!(app.set_volume_to(80), vec![Action::SetVolume(80)]);
        assert_eq!(app.volume(), Some(80));
        assert_eq!(app.set_volume_to(250), vec![Action::SetVolume(100)]);
    }

    #[test]
    fn submit_search_and_go_back() {
        let mut app = App::new();
        assert!(app.submit_search().is_empty());
        app.search_input = "  daft  ".into();
        assert_eq!(app.submit_search(), vec![Action::Search("daft".into())]);

        app.tab = Tab::Playlists;
        app.apply(Msg::DetailTracks {
            tab: Tab::Playlists,
            name: "n".into(),
            uri: "spotify:playlist:p".into(),
            tracks: many("t", 2),
            total: 2,
            offset: 2,
            append: false,
        });
        assert!(app.detail_view().is_some());
        app.go_back();
        assert!(app.detail_view().is_none());
    }

    #[test]
    fn back_returns_to_the_tabs_left_behind() {
        let mut app = App::new();
        assert!(!app.can_go_back());
        app.switch_tab(Tab::Search);
        app.switch_tab(Tab::Search);
        app.switch_tab(Tab::Queue);
        assert!(app.can_go_back());
        assert_eq!(app.go_back(), Vec::new());
        assert_eq!(app.tab, Tab::Search);
        app.go_back();
        assert_eq!(app.tab, Tab::Playing);
        assert!(!app.can_go_back());
        app.go_back();
        assert_eq!(app.tab, Tab::Playing, "nothing to go back to");
        // Going back does not add to the history.
        assert!(app.back.is_empty());
        // Tabs that load something ask for it again.
        app.switch_tab(Tab::Albums);
        app.switch_tab(Tab::Queue);
        assert_eq!(app.go_back(), vec![Action::LoadAlbums { offset: 0 }]);
        assert_eq!(app.go_back(), Vec::new());
        assert_eq!(app.tab, Tab::Playing);
    }

    #[test]
    fn choose_device_transfers_and_close_picker_closes() {
        let mut app = App::new();
        app.apply(Msg::Devices(vec![device(Some("a"), "A", true), device(Some("b"), "B", false)]));
        assert_eq!(
            app.choose_device(1),
            vec![Action::Transfer { id: "b".into(), name: "B".into() }]
        );
        assert!(app.picker.is_none());
        app.apply(Msg::Devices(vec![device(Some("a"), "A", true)]));
        app.close_picker();
        assert!(app.picker.is_none());
    }

    #[test]
    fn queue_like_and_unlike_selected_use_the_highlighted_track() {
        let mut app = App::new();
        app.tab = Tab::Liked;
        app.apply(liked(many("t", 3), 3));
        app.select(1);
        assert_eq!(app.queue_selected(), vec![Action::AddToQueue("spotify:track:t1".into())]);
        assert_eq!(app.like_selected(), vec![Action::Like("spotify:track:t1".into())]);
        assert_eq!(app.unlike_selected(), vec![Action::Unlike("spotify:track:t1".into())]);
        assert_eq!(app.liked.len(), 2);
    }

    #[test]
    fn the_liked_state_of_the_playing_track_is_checked_once_and_toggled() {
        let mut app = App::new();
        assert!(app.take_like_check().is_none());
        assert!(!app.is_current_liked());
        assert!(app.toggle_like_current().is_empty());
        assert!(app.queue_current().is_empty());

        app.apply(Msg::Playback(Some(tests_support::playing_state())));
        assert_eq!(app.take_like_check(), Some(Action::CheckLiked("spotify:track:a".into())));
        // Asked only once per track.
        assert!(app.take_like_check().is_none());

        // An answer for another track is dropped.
        app.apply(Msg::LikedState { uri: "spotify:track:zzz".into(), liked: true });
        assert!(!app.is_current_liked());
        app.apply(Msg::LikedState { uri: "spotify:track:a".into(), liked: true });
        assert!(app.is_current_liked());

        assert_eq!(app.toggle_like_current(), vec![Action::Unlike("spotify:track:a".into())]);
        assert!(!app.is_current_liked());
        assert_eq!(app.toggle_like_current(), vec![Action::Like("spotify:track:a".into())]);
        assert!(app.is_current_liked());
        assert_eq!(app.queue_current(), vec![Action::AddToQueue("spotify:track:a".into())]);

        // Next track: the state is unknown again and gets checked.
        let mut next = tests_support::playing_state();
        next.item = Some(tests_support::track("b"));
        app.apply(Msg::Playback(Some(next)));
        assert!(!app.is_current_liked());
        assert_eq!(app.take_like_check(), Some(Action::CheckLiked("spotify:track:b".into())));
    }

    #[test]
    fn user_name_and_thumbs_are_taken_in() {
        let mut app = App::new();
        app.apply(Msg::Me("Pascal".into()));
        assert_eq!(app.user_name.as_deref(), Some("Pascal"));
        // Thumbnails belong to the window, the app state ignores them.
        app.apply(Msg::Thumb { url: "u".into(), image: None });
    }
}

