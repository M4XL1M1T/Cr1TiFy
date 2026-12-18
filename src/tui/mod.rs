//! A terminal UI for the client, built with ratatui.
//!
//! `app` holds the state and key handling, `ui` draws it, and this module runs
//! the event loop: keys go to the app, the actions it returns are executed
//! against the API in background tasks, and their results come back as messages.

pub mod app;
pub mod cover;
pub mod ui;

use std::{
    sync::{
        Arc, LazyLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use ratatui::{
    DefaultTerminal,
    crossterm::event::{self, Event, KeyEventKind},
};
use tokio::{sync::mpsc, time};

use crate::{
    client::Client,
    error::{Error, Result},
    models::{Album, SearchType, Track},
    stats::{Range, RangeStats, Stats},
};
use app::{Action, App, Msg, Tab};

const REDRAW_EVERY: Duration = Duration::from_millis(250);
/// Playback is re-read from Spotify every this many redraws.
const POLL_EVERY_TICKS: u32 = 12;
/// Spotify needs a moment before the state reflects a command.
const REFRESH_DELAY: Duration = Duration::from_millis(400);
const PAGE: u32 = 50;
/// The number of the newest volume change. Only the newest one is still sent.
static VOLUME_TURN: AtomicU64 = AtomicU64::new(0);
/// Lets one volume request at a time through to Spotify.
static VOLUME_LOCK: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

/// Runs the UI until the user quits. Restores the terminal on the way out, also on errors.
pub async fn run(client: Client) -> Result<()> {
    let mut terminal = ratatui::init();
    let result = event_loop(&mut terminal, Arc::new(client)).await;
    ratatui::restore();
    result
}

async fn event_loop(terminal: &mut DefaultTerminal, client: Arc<Client>) -> Result<()> {
    let (tx, mut rx) = mpsc::unbounded_channel::<Msg>();
    spawn_input_thread(tx.clone());
    spawn_playback_poll(client.clone(), tx.clone(), Duration::ZERO);

    let mut app = App::new();
    let mut ticker = time::interval(REDRAW_EVERY);
    let mut ticks = 0u32;

    while !app.quit {
        terminal.draw(|f| ui::render(f, &app))?;
        tokio::select! {
            Some(msg) = rx.recv() => match msg {
                Msg::Key(key) => {
                    for action in app.handle_key(key) {
                        dispatch(client.clone(), tx.clone(), action);
                    }
                }
                other => {
                    app.apply(other);
                    if let Some(url) = app.take_cover_request() {
                        spawn_cover_load(client.clone(), tx.clone(), url);
                    }
                }
            },
            _ = ticker.tick() => {
                ticks += 1;
                if ticks.is_multiple_of(POLL_EVERY_TICKS) {
                    spawn_playback_poll(client.clone(), tx.clone(), Duration::ZERO);
                }
            }
        }
    }
    Ok(())
}

/// Reads terminal events on a plain thread and forwards key presses.
/// It ends by itself once the receiver is gone.
fn spawn_input_thread(tx: mpsc::UnboundedSender<Msg>) {
    std::thread::spawn(move || {
        loop {
            match event::poll(Duration::from_millis(100)) {
                Ok(true) => {
                    if let Ok(Event::Key(key)) = event::read()
                        && key.kind == KeyEventKind::Press
                        && tx.send(Msg::Key(key)).is_err()
                    {
                        break;
                    }
                }
                Ok(false) => {
                    if tx.is_closed() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });
}

/// Downloads and decodes a cover in the background. A failure is reported as `image: None`.
pub fn spawn_cover_load(client: Arc<Client>, tx: mpsc::UnboundedSender<Msg>, url: String) {
    tokio::spawn(async move {
        let image = match client.download_image(&url).await {
            Ok(bytes) => tokio::task::spawn_blocking(move || cover::decode(&bytes, cover::COVER_SIZE))
                .await
                .ok()
                .flatten(),
            Err(_) => None,
        };
        let _ = tx.send(Msg::Cover { url, image });
    });
}

pub fn spawn_playback_poll(client: Arc<Client>, tx: mpsc::UnboundedSender<Msg>, delay: Duration) {
    tokio::spawn(async move {
        if !delay.is_zero() {
            time::sleep(delay).await;
        }
        let msg = match client.playback_state().await {
            Ok(state) => Msg::Playback(state),
            Err(e) => Msg::Error(short_error(&e)),
        };
        let _ = tx.send(msg);
    });
}

pub fn dispatch(client: Arc<Client>, tx: mpsc::UnboundedSender<Msg>, action: Action) {
    // Numbered when it is sent off, not when its task happens to start.
    let volume_turn = matches!(action, Action::SetVolume(_)).then(|| VOLUME_TURN.fetch_add(1, Ordering::SeqCst) + 1);
    tokio::spawn(async move {
        // Volume changes go one after the other, and one that a newer one has overtaken is not
        // sent at all. Before, a dragged slider sent many requests at once and an old one could
        // arrive last, so the speaker ended on another volume than the slider showed.
        let _volume_lock = match volume_turn {
            Some(turn) => {
                let lock = VOLUME_LOCK.lock().await;
                if VOLUME_TURN.load(Ordering::SeqCst) != turn {
                    return;
                }
                Some(lock)
            }
            None => None,
        };
        let refresh = action.changes_playback();
        match execute(&client, action).await {
            Ok(Some(msg)) => {
                let _ = tx.send(msg);
            }
            Ok(None) => {}
            Err(e) => {
                if std::env::var_os("CR1TIFY_DEBUG").is_some() {
                    eprintln!("action failed: {e}");
                }
                let _ = tx.send(Msg::Error(short_error(&e)));
            }
        }
        if refresh {
            spawn_playback_poll(client, tx, REFRESH_DELAY);
        }
    });
}

/// The releases of the last weeks of the (up to 50) followed artists. One request per
/// artist, one after the other, in the background.
/// The releases of an artist, three pages of ten at most.
/// All songs of an album, page by page (an album of more than 500 songs does not exist).
async fn load_all_album_tracks(client: &Client, id: &str) -> crate::error::Result<Vec<Track>> {
    let mut all = Vec::new();
    for page in 0..10 {
        let got = client.album_tracks(id, PAGE, page * PAGE).await?;
        let more = got.next.is_some();
        all.extend(got.items);
        if !more {
            break;
        }
    }
    Ok(all)
}

async fn load_artist_albums(client: &Client, id: &str, name: &str) -> crate::error::Result<Vec<crate::models::Album>> {
    let mut all = Vec::new();
    for page in 0..3 {
        let items = match client.artist_albums_page(id, 10, page * 10).await {
            Ok(p) => p.items,
            // The albums endpoint is limited hard for this app: a search finds the releases too.
            Err(e) if page == 0 => return client.artist_albums_by_search(id, name).await.map_err(|_| e),
            Err(_) => break,
        };
        let full = items.len() == 10;
        all.extend(items);
        if !full {
            break;
        }
    }
    Ok(all)
}

async fn load_radar(client: &Client) -> Result<Vec<Album>> {
    let today = crate::release_radar::today();
    // Asked once a day: every artist costs a request and Spotify limits the app hard.
    let cached = crate::release_radar::load_cache();
    if let Some((day, albums)) = &cached
        && *day == today
    {
        return Ok(crate::release_radar::within(albums.clone(), today, crate::release_radar::WIDE_DAYS));
    }
    let artists = client.followed_artists(PAGE, None).await?.items;
    let debug = std::env::var_os("CR1TIFY_DEBUG").is_some();
    // The years a release of the window can have been made in.
    let (year_from, _, _) = crate::history::civil_from_days(today.saturating_sub(crate::release_radar::WIDE_DAYS) as i64);
    let (year_to, _, _) = crate::history::civil_from_days(today as i64);
    let mut albums = Vec::new();
    // Once the album endpoint limits the app, the rest is asked by search (which has its own limit).
    let mut by_search = false;
    let mut failed = 0;
    for artist in artists {
        let Some(id) = artist.id else { continue };
        let result = if by_search {
            client.artist_recent_by_search(&id, &artist.name, year_from, year_to).await
        } else {
            client.artist_albums(&id, 10).await.map(|p| p.items)
        };
        match result {
            Ok(found) => albums.extend(found),
            Err(crate::error::Error::RateLimited(wait)) if !by_search => {
                if debug {
                    eprintln!("radar: album endpoint limited ({wait:?}) at {}, searching instead", artist.name);
                }
                by_search = true;
                match client.artist_recent_by_search(&id, &artist.name, year_from, year_to).await {
                    Ok(found) => albums.extend(found),
                    Err(_) => failed += 1,
                }
            }
            // Limited twice: stop, more requests only make it last longer. Use the old radar.
            Err(crate::error::Error::RateLimited(_)) => {
                if debug {
                    eprintln!("radar: search limited as well at {}", artist.name);
                }
                return Ok(crate::release_radar::within(albums.into_iter().chain(cached.map(|c| c.1).unwrap_or_default()).collect(), today, crate::release_radar::WIDE_DAYS));
            }
            // One artist failing must not hide the others.
            Err(_) => failed += 1,
        }
    }
    if debug {
        eprintln!("radar: {} albums found, {failed} artists failed, by search: {by_search}", albums.len());
    }
    let found = crate::release_radar::within(albums, today, crate::release_radar::WIDE_DAYS);
    crate::release_radar::save_cache(today, &found);
    Ok(found)
}

/// The top items of all three time ranges and the recently played tracks. Fails with a 403
/// when the login does not have the permissions for them yet.
async fn load_stats(client: &Client) -> Result<Stats> {
    let mut stats = Stats::default();
    for range in Range::ALL {
        let tracks = client.top_tracks(range.api(), 50).await?.items;
        let artists = client.top_artists(range.api(), 50).await?.items;
        stats.ranges[range.index()] = RangeStats { tracks, artists };
    }
    // The list of recent plays is a bonus, the page works without it.
    stats.recent = client.recently_played(50).await.unwrap_or_default();
    Ok(stats)
}

fn stats_message(result: Result<Stats>) -> Msg {
    match result {
        Ok(stats) => Msg::Stats(std::sync::Arc::new(stats)),
        Err(Error::Api { status: 403, .. }) => Msg::StatsDenied,
        Err(e) => Msg::StatsFailed(short_error(&e)),
    }
}

/// The playlist behind Spotify's DJ. Not part of the official API: Spotify may refuse it, and
/// only its own apps play the voice between the songs.
pub const DJ_URI: &str = "spotify:playlist:37i9dQZF1EYkqdzj48dyYq";

/// Starts the DJ on the active device of the official app, else on any other device than the
/// built-in player (which cannot play it), else wherever Spotify likes.
async fn start_dj(client: &Client) -> Result<Msg> {
    let devices = client.devices().await.unwrap_or_default();
    let official = |d: &&crate::models::Device| d.name != crate::webplayer::DEVICE_NAME && d.id.is_some();
    let device = devices.iter().filter(official).find(|d| d.is_active).or_else(|| devices.iter().find(official));
    client.play(crate::models::PlayTarget::Context(DJ_URI.into()), device.and_then(|d| d.id.as_deref())).await?;
    Ok(Msg::Notice(match device {
        Some(d) => format!("DJ started on \"{}\"", d.name),
        None => "DJ started. Open the Spotify app on a phone or PC to hear the voice".into(),
    }))
}

/// Performs one action. Loads return the data as a message, commands return nothing.
async fn execute(client: &Client, action: Action) -> Result<Option<Msg>> {
    match action {
        Action::Play(target) => client.play(target, None).await?,
        Action::StartDj => return start_dj(client).await.map(Some),
        Action::Pause => client.pause(None).await?,
        Action::Next => client.next(None).await?,
        Action::Previous => client.previous(None).await?,
        Action::SetVolume(v) => {
            // Muting is not a volume to come back at: the player never starts silent.
            if v > 0 {
                crate::webplayer::save_volume(v);
            }
            client.set_volume(v, None).await?
        }
        Action::Seek(ms) => client.seek(ms, None).await?,
        Action::SetShuffle(on) => client.set_shuffle(on, None).await?,
        Action::SetRepeat(mode) => client.set_repeat(mode, None).await?,
        Action::LoadPlaylists => {
            let page = client.my_playlists(PAGE, 0).await?;
            return Ok(Some(Msg::Playlists(page.items)));
        }
        Action::LoadPlaylist { id, name, uri, offset } => {
            let page = client.playlist_items(&id, PAGE, offset).await?;
            let (total, next_offset) = (page.total, next_offset(offset, page.next.is_some(), page.total));
            // Unavailable entries have no track and are skipped.
            let tracks: Vec<Track> = page.items.into_iter().filter_map(|i| i.item).collect();
            return Ok(Some(Msg::DetailTracks {
                tab: Tab::Playlists,
                name,
                uri,
                tracks,
                total,
                offset: next_offset,
                append: offset > 0,
            }));
        }
        Action::LoadAlbums { offset } => {
            let page = client.saved_albums(PAGE, offset).await?;
            let (total, next) = (page.total, next_offset(offset, page.next.is_some(), page.total));
            let albums = page.items.into_iter().map(|s| s.album).collect();
            return Ok(Some(Msg::Albums { albums, total, offset: next, append: offset > 0 }));
        }
        Action::LoadAlbum { id, name, uri, offset } => {
            let page = client.album_tracks(&id, PAGE, offset).await?;
            let (total, next) = (page.total, next_offset(offset, page.next.is_some(), page.total));
            return Ok(Some(Msg::DetailTracks {
                tab: Tab::Albums,
                name,
                uri,
                tracks: page.items,
                total,
                offset: next,
                append: offset > 0,
            }));
        }
        Action::LoadArtists { after } => {
            let append = after.is_some();
            let page = client.followed_artists(PAGE, after.as_deref()).await?;
            let next = page.next_cursor().map(str::to_owned);
            return Ok(Some(Msg::Artists { total: page.total, artists: page.items, next, append }));
        }
        Action::LoadLiked { offset } => {
            let page = client.saved_tracks(PAGE, offset).await?;
            let (total, next_offset) = (page.total, next_offset(offset, page.next.is_some(), page.total));
            let tracks: Vec<Track> = page.items.into_iter().map(|s| s.track).collect();
            return Ok(Some(Msg::Liked {
                tracks,
                total,
                offset: next_offset,
                append: offset > 0,
            }));
        }
        Action::LoadDevices => return Ok(Some(Msg::Devices(client.devices().await?))),
        Action::Transfer { id, name } => {
            // Keep playing if something was playing, the device list may show the old state.
            let was_playing = client.playback_state().await?.is_some_and(|s| s.is_playing);
            client.transfer_playback(&id, was_playing).await?;
            return Ok(Some(Msg::Notice(format!("Playback moved to {name}"))));
        }
        Action::AddToQueue(uri) => {
            client.add_to_queue(&uri, None).await?;
            return Ok(Some(Msg::Notice("Added to the queue".into())));
        }
        Action::AddToPlaylist { id, name, uris } => {
            client.playlist_add(&id, &uris).await?;
            return Ok(Some(Msg::Notice(format!("Added to {name}"))));
        }
        Action::Like(uri) => {
            client.save_to_library(&[uri]).await?;
            return Ok(Some(Msg::Notice("Added to Liked Songs".into())));
        }
        Action::Unlike(uri) => {
            client.remove_from_library(&[uri]).await?;
            return Ok(Some(Msg::Notice("Removed from Liked Songs".into())));
        }
        Action::LoadQueue => return Ok(Some(Msg::Queue(client.queue().await?))),
        Action::LoadArtist { id, name } => {
            let (tracks, albums) = tokio::join!(client.artist_top_tracks(&id, &name), load_artist_albums(client, &id, &name));
            return Ok(Some(match (tracks, albums) {
                (Err(e), Err(_)) => Msg::ArtistFailed { id, error: e.to_string() },
                (tracks, albums) => Msg::ArtistLoaded {
                    id,
                    tracks: tracks.unwrap_or_default(),
                    albums: albums.unwrap_or_default(),
                },
            }));
        }
        Action::LoadAlbumTracks { id } => {
            return Ok(Some(match load_all_album_tracks(client, &id).await {
                Ok(tracks) => Msg::AlbumTracks { id, tracks },
                Err(e) => Msg::AlbumTracksFailed { id, error: e.to_string() },
            }));
        }
        Action::PlayMany(uris) => {
            crate::queue_playlist::play_many(client, &uris).await?;
        }
        Action::MakeCover { id, name } => {
            let count = match crate::mosaic::apply(client, &id).await {
                Err(e) if crate::mosaic::needs_permission(&e) => {
                    // The login is older than this feature: ask Spotify once, then try again.
                    client
                        .relogin(|url| {
                            let _ = webbrowser::open(url);
                        })
                        .await?;
                    crate::mosaic::apply(client, &id).await?
                }
                other => other?,
            };
            return Ok(Some(Msg::Notice(format!("{name} has a new cover made of {count} albums"))));
        }
        Action::PlaySpread { source, name } => {
            let count = crate::shuffle::play(client, source).await?;
            return Ok(Some(Msg::Notice(format!("Shuffled {count} songs of {name}, artists apart"))));
        }
        Action::LoadRadar => return Ok(Some(Msg::Radar(load_radar(client).await?))),
        Action::LoadStats => return Ok(Some(stats_message(load_stats(client).await))),
        Action::GrantStats => {
            client
                .relogin(|url| {
                    let _ = webbrowser::open(url);
                })
                .await?;
            return Ok(Some(stats_message(load_stats(client).await)));
        }
        Action::CheckLiked(uri) => {
            let liked = client.in_library(std::slice::from_ref(&uri)).await?.first().copied().unwrap_or(false);
            return Ok(Some(Msg::LikedState { uri, liked }));
        }
        Action::LoadMixSource { playlists } => {
            let today = crate::release_radar::today();
            let cached = crate::mixes::load_cache();
            if let Some((day, list)) = &cached
                && *day == today
            {
                return Ok(Some(Msg::MixSource(std::sync::Arc::new(list.clone()))));
            }
            // Four readers work through the playlists side by side, a fifth one reads the
            // liked songs. All stop at the first "too many requests".
            const READERS: usize = 4;
            let debug = std::env::var_os("CR1TIFY_DEBUG").is_some();
            let limited = std::sync::atomic::AtomicBool::new(false);
            let read = |worker: usize| {
                let (playlists, limited) = (&playlists, &limited);
                async move {
                    let mut done = Vec::new();
                    for (index, (id, name)) in playlists.iter().enumerate().skip(worker).step_by(READERS) {
                        if limited.load(std::sync::atomic::Ordering::Relaxed) {
                            break;
                        }
                        let result = client.playlist_items(id, PAGE, 0).await;
                        if debug {
                            match &result {
                                Ok(page) => eprintln!("mix source: {name}: {} entries", page.items.len()),
                                Err(e) => eprintln!("mix source: {name}: {e}"),
                            }
                        }
                        match result {
                            Ok(page) => done.push((index, crate::mixes::SourcePlaylist { name: name.clone(), tracks: page.items.into_iter().filter_map(|i| i.item).collect(), liked: false })),
                            Err(Error::RateLimited(_)) => {
                                limited.store(true, std::sync::atomic::Ordering::Relaxed);
                                break;
                            }
                            // A playlist that cannot be read is left out.
                            Err(_) => {}
                        }
                    }
                    done
                }
            };
            let liked = async {
                let mut tracks = Vec::new();
                for offset in [0, PAGE] {
                    match client.saved_tracks(PAGE, offset).await {
                        Ok(page) => tracks.extend(page.items.into_iter().map(|s| s.track)),
                        Err(_) => break,
                    }
                }
                tracks
            };
            let (a, b, c, d, liked) = tokio::join!(read(0), read(1), read(2), read(3), liked);
            let mut lists: Vec<(usize, crate::mixes::SourcePlaylist)> = [a, b, c, d].into_iter().flatten().collect();
            lists.sort_by_key(|(index, _)| *index);
            let mut found: Vec<crate::mixes::SourcePlaylist> = lists.into_iter().map(|(_, list)| list).collect();
            if !liked.is_empty() {
                found.push(crate::mixes::SourcePlaylist { name: "Liked Songs".into(), tracks: liked, liked: true });
            }
            let complete = !limited.load(std::sync::atomic::Ordering::Relaxed);
            if complete {
                crate::mixes::save_cache(today, &found);
            } else if found.is_empty() {
                found = cached.map(|c| c.1).unwrap_or_default();
            }
            return Ok(Some(Msg::MixSource(std::sync::Arc::new(found))));
        }
        Action::LoadRediscover => {
            let today = crate::release_radar::today();
            let cached = crate::rediscover::load_cache();
            if let Some((day, list)) = &cached
                && *day == today
            {
                return Ok(Some(Msg::Rediscover(std::sync::Arc::new(list.clone()))));
            }
            // One song asked for tells how many there are.
            let total = client.saved_tracks(1, 0).await.map_or(0, |p| p.total);
            let mut tracks = Vec::new();
            let mut failed = false;
            for offset in crate::rediscover::offsets(total, today) {
                match client.saved_tracks(crate::rediscover::PAGE, offset).await {
                    Ok(page) => tracks.extend(page.items.into_iter().map(|s| s.track)),
                    Err(_) => {
                        failed = true;
                        break;
                    }
                }
            }
            if failed || tracks.is_empty() {
                // Keep what an earlier day found rather than nothing.
                tracks = cached.map(|c| c.1).unwrap_or_default();
            } else {
                crate::rediscover::save_cache(today, &tracks);
            }
            return Ok(Some(Msg::Rediscover(std::sync::Arc::new(tracks))));
        }
        Action::SaveMix { name, uris } => {
            let list = client.create_playlist(&name, false, Some("Made by Cr1TiFy from what you listen to")).await?;
            if let Some(id) = list.id.as_deref() {
                client.playlist_add(id, &uris).await?;
            }
            let page = client.my_playlists(PAGE, 0).await?;
            return Ok(Some(Msg::SavedMix { name, playlists: page.items }));
        }
        Action::LoadMe => {
            let me = client.me().await?;
            return Ok(Some(Msg::Me(me.display_name.unwrap_or(me.id))));
        }
        Action::Suggest(query) => {
            // Typing asks often and a miss costs nothing, so a failure is not shown.
            let types = [SearchType::Artist, SearchType::Track, SearchType::Album, SearchType::Playlist];
            return Ok(client
                .search(&query, &types, 4)
                .await
                .ok()
                .map(|results| Msg::Suggestions { query, results: Box::new(results) }));
        }
        Action::Search(query) => {
            let res = client.search(&query, &[SearchType::Track, SearchType::Album, SearchType::Artist], 10).await?;
            return Ok(Some(Msg::SearchResults {
                tracks: res.tracks.map(|p| p.items).unwrap_or_default(),
                albums: res.albums.map(|p| p.items).unwrap_or_default(),
                artists: res.artists.map(|p| p.items).unwrap_or_default(),
            }));
        }
    }
    Ok(None)
}

/// Offset of the page after the one at `offset`. Counted in raw entries, not in the items kept,
/// because null entries are dropped while parsing and would shift later pages.
fn next_offset(offset: u32, has_next: bool, total: u32) -> u32 {
    if has_next { offset + PAGE } else { total.max(offset) }
}

/// One line, so a long HTML error body cannot wreck the layout.
fn short_error(e: &crate::error::Error) -> String {
    let text = e.to_string();
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("error");
    line.chars().take(200).collect()
}
