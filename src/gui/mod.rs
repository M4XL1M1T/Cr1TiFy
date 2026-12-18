//! A native window for the client, built with egui and styled with CSS themes.
//!
//! The look follows the Spotify desktop client: a sidebar on the left, tabs and a grid of
//! cover cards in the middle, and a player bar at the bottom. Colors, sizes and radii come
//! from a CSS theme (see [`theme`]), so the whole look can be changed without touching code.
//!
//! The state is shared with the terminal UI: [`App`] holds the lists and the playback state,
//! the same [`Action`]s are executed against the API in background tasks, and the answers
//! come back as [`Msg`]. This module draws that state and turns clicks into calls on [`App`].

mod artist_view;
mod audio_name;
mod cover_colors;
mod dedup_view;
mod dj_voice;
mod smart_view;
mod eq_view;
mod home_layout;
mod history_view;
mod home_view;
mod icons;
mod login_view;
mod lyrics_view;
mod media_keys;
mod menu_view;
mod mini_view;
mod now_view;
mod output_view;
mod palette_view;
mod pins;
mod plugin_view;
mod queue_view;
mod releases_view;
mod quick_view;
mod search_view;
mod site_view;
mod theme_import;
mod stats_view;
mod toast;
mod tray;
mod viz_view;
mod year_view;
mod titlebar;
mod update_view;
pub mod theme;

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Painter, Rect, RichText, Sense, Shape, Stroke,
    UiBuilder, pos2, vec2,
};
use tokio::sync::mpsc;

use crate::{
    client::Client,
    error::{Error, Result},
    models::{Album, PlayTarget, format_duration, pick_image},
    tui::{
        self,
        app::{Action, App, Msg, Tab},
    },
};
use crate::release_radar;
use icons::Icon;
use update_view::{UpdateMsg, UpdateState};
use dedup_view::{Dedup, DedupAnswer};
use smart_view::{SmartAnswer, SmartPreview};
use menu_view::{Intent, Subject};
use palette_view::Palette;
use plugin_view::Plugins;
use quick_view::{Quick, QuickOpen};
use theme_import::{Import, ImportAnswer};
use lyrics_view::{LyricsAnswer, LyricsState};
use home_layout::HomeLayout;
use search_view::SearchBox;
use stats_view::{StatsPage, bar, stat_tile};
use theme::{DEFAULT_THEME, Fill, Layout, ROUND, Theme, ThemeSource};

/// Playback is re-read from Spotify this often.
const POLL_EVERY: Duration = Duration::from_secs(3);
/// The window repaints at least this often, so answers from the network show up.
const REPAINT_EVERY: Duration = Duration::from_millis(200);
/// A theme file is looked at this often to reload it after an edit.
const THEME_CHECK_EVERY: Duration = Duration::from_secs(1);
/// Card images are fetched in the smallest size that is at least this wide.
const THUMB_MIN_WIDTH: u32 = 160;
/// At most this many card images are downloaded at the same time.
const MAX_THUMBS_IN_FLIGHT: usize = 6;
/// A gradient on the content area fades out over this height, the rest is the end color.
const CONTENT_FADE: f32 = 460.0;
const TRACK_ROW_GAP: f32 = 2.0;
/// A sidebar lower than this uses rows of `SIDEBAR_ROW_LOW`, so that playlists still fit.
const SIDEBAR_LOW_BELOW: f32 = 500.0;
const SIDEBAR_ROW_LOW: f32 = 30.0;
const CARD_GAP: f32 = 12.0;

// ---------------------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------------------

/// Opens the window and blocks until it is closed. Needs a running tokio runtime
/// entered on this thread, because the API calls are spawned on it. `theme` is the name
/// of a theme or the path of a `.css` file; without it the last choice is used.
/// `built_in_player` starts the audio player (see [`crate::webplayer`]) so the app works
/// without the official Spotify app. Without a `client` (nobody is logged in) the window starts
/// with the login screen and goes on as soon as the login is done.
pub fn run(client: Option<Client>, theme: Option<&str>, built_in_player: bool) -> Result<()> {
    let mut sources = theme::available(theme::user_dir().as_deref());
    let wanted = theme.map(str::to_owned).or_else(read_saved_theme);
    let index = wanted
        .as_deref()
        .and_then(|w| pick_source(&mut sources, w))
        .or_else(|| sources.iter().position(|s| s.name == DEFAULT_THEME))
        .unwrap_or(0);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Cr1TiFy")
            .with_icon(window_icon())
            .with_decorations(false)
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([760.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Cr1TiFy",
        options,
        Box::new(move |cc| {
            install_fonts(&cc.egui_ctx);
            let mut root = Root { stage: Stage::Login(Box::new(login_screen(None))), sources, source: index, built_in_player };
            if let Some(client) = client {
                root.start(client);
            }
            Ok(Box::new(root))
        }),
    )
    .map_err(|e| Error::Io(std::io::Error::other(e.to_string())))
}

fn login_screen(note: Option<String>) -> login_view::LoginScreen {
    let config = crate::equalizer::config_dir().unwrap_or_default();
    login_view::LoginScreen::new(config, note)
}

/// The login screen, then the window itself.
enum Stage {
    Login(Box<login_view::LoginScreen>),
    Main(Box<GuiApp>),
}

/// What the window shows: the login screen while nobody is logged in, then the player.
struct Root {
    stage: Stage,
    sources: Vec<ThemeSource>,
    source: usize,
    built_in_player: bool,
}

impl Root {
    /// Goes on with the account of `client`: everything from here on is that account's.
    fn start(&mut self, client: Client) {
        let client = Arc::new(client);
        identify(&client);
        self.stage = Stage::Main(Box::new(GuiApp::new(client, self.sources.clone(), self.source, self.built_in_player)));
    }
}

/// Tells the listening history whose account is logged in, so every account has its own history.
/// Asks Spotify once and gives up after a few seconds (offline), then the old shared file is used.
fn identify(client: &Arc<Client>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let client = client.clone();
    tokio::spawn(async move {
        let _ = tx.send(client.me().await.map(|user| user.id));
    });
    if let Ok(Ok(id)) = rx.recv_timeout(Duration::from_secs(4)) {
        crate::history::set_user(&id);
    }
}

impl eframe::App for Root {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if let Stage::Main(app) = &mut self.stage {
            app.logic(ctx, frame);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let done = match &mut self.stage {
            Stage::Login(screen) => screen.draw(ui),
            Stage::Main(app) => {
                app.ui(ui, frame);
                return;
            }
        };
        if let Some(client) = done {
            self.start(client);
            ui.ctx().request_repaint();
        }
    }

    fn on_exit(&mut self) {
        if let Stage::Main(app) = &mut self.stage {
            app.on_exit();
        }
    }
}

/// The icon of the window and the task bar. The same picture is in the .exe (see build.rs).
fn window_icon() -> egui::IconData {
    let image = image::load_from_memory(include_bytes!("../../assets/icon.png")).expect("the icon is a valid PNG").into_rgba8();
    let (width, height) = image.dimensions();
    egui::IconData { rgba: image.into_raw(), width, height }
}

/// Finds the theme `wanted` by name, or loads it as a file. Returns its index.
fn pick_source(sources: &mut Vec<ThemeSource>, wanted: &str) -> Option<usize> {
    if let Some(i) = sources.iter().position(|s| s.name == wanted) {
        return Some(i);
    }
    let path = PathBuf::from(wanted);
    if !path.is_file() {
        eprintln!("theme `{wanted}` not found, using the default");
        return None;
    }
    let name = path.file_stem()?.to_str()?.to_owned();
    sources.push(ThemeSource { name, path: Some(path) });
    Some(sources.len() - 1)
}

fn theme_file() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("cr1tify").join("gui-theme.txt"))
}

fn read_saved_theme() -> Option<String> {
    let text = std::fs::read_to_string(theme_file()?).ok()?;
    let name = text.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

fn save_theme(name: &str) {
    if let Some(path) = theme_file() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, name);
    }
}

/// The accent color of a fresh install.
const DEFAULT_ACCENT: Color32 = Color32::from_rgb(30, 144, 255);

/// Colors offered in the settings next to the free color picker.
const ACCENT_CHOICES: [(&str, Color32); 7] = [
    ("Dodger blue", Color32::from_rgb(30, 144, 255)),
    ("Green", Color32::from_rgb(30, 215, 96)),
    ("Purple", Color32::from_rgb(155, 89, 255)),
    ("Pink", Color32::from_rgb(255, 79, 163)),
    ("Orange", Color32::from_rgb(255, 140, 26)),
    ("Red", Color32::from_rgb(235, 64, 52)),
    ("Teal", Color32::from_rgb(20, 184, 166)),
];

fn accent_file() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("cr1tify").join("gui-accent.txt"))
}

/// The saved accent: `#rrggbb`, or the word `theme` for the color of the theme itself.
/// Without a saved choice it is dodger blue.
fn read_saved_accent() -> Option<Color32> {
    let Ok(text) = std::fs::read_to_string(accent_file()?) else { return Some(DEFAULT_ACCENT) };
    let text = text.trim();
    if text.eq_ignore_ascii_case("theme") {
        return None;
    }
    Some(theme::parse_color(text).unwrap_or(DEFAULT_ACCENT))
}

fn save_accent(accent: Option<Color32>) {
    let Some(path) = accent_file() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text = match accent {
        Some(c) => format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b()),
        None => "theme".into(),
    };
    let _ = std::fs::write(path, text);
}

/// How long the blurred cover of the song before takes to fade out.
const COVER_FADE: Duration = Duration::from_millis(900);
/// How fast the tint of the background follows a new cover (per second, about 1 s in all).
const TINT_EASE: f32 = 4.0;

fn cover_colors_file() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("cr1tify").join("gui-cover-colors.txt"))
}

/// Whether the colors follow the cover. Off until it is switched on in Settings.
fn cover_colors_setting() -> bool {
    cover_colors_file().and_then(|p| std::fs::read_to_string(p).ok()).is_some_and(|t| t.trim() == "on")
}

fn save_cover_colors(on: bool) {
    let Some(path) = cover_colors_file() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, if on { "on" } else { "off" });
}

fn cover_accent_file() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("cr1tify").join("gui-cover-accent.txt"))
}

/// Whether the cover replaces the accent color picked in Settings. Off until switched on there.
fn cover_accent_setting() -> bool {
    cover_accent_file().and_then(|p| std::fs::read_to_string(p).ok()).is_some_and(|t| t.trim() == "on")
}

fn save_cover_accent(on: bool) {
    let Some(path) = cover_accent_file() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, if on { "on" } else { "off" });
}

/// Uses Segoe UI where it exists (the look of the desktop client), the egui fonts otherwise.
fn install_fonts(ctx: &egui::Context) {
    let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\segoeui.ttf") else {
        return;
    };
    let mut fonts = egui::FontDefinitions::default();
    fonts
        .font_data
        .insert("segoe".to_owned(), Arc::new(egui::FontData::from_owned(bytes)));
    if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        family.insert(0, "segoe".to_owned());
    }
    ctx.set_fonts(fonts);
}

// ---------------------------------------------------------------------------------------
// What is shown: pure functions of the app state
// ---------------------------------------------------------------------------------------

/// The three places in the sidebar. Each has its own tabs at the top of the content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Home,
    Search,
    Library,
}

pub fn section(tab: Tab) -> Section {
    match tab {
        Tab::Playing | Tab::Queue => Section::Home,
        Tab::Search => Section::Search,
        Tab::Playlists | Tab::Albums | Tab::Liked | Tab::Artists => Section::Library,
    }
}

/// The tabs shown above the content of a section, with their labels.
pub fn section_tabs(section: Section) -> &'static [(Tab, &'static str)] {
    match section {
        Section::Home => &[(Tab::Playing, "Now playing")],
        Section::Search => &[],
        Section::Library => &[
            (Tab::Playlists, "Playlists"),
            (Tab::Albums, "Albums"),
            (Tab::Liked, "Liked Songs"),
            (Tab::Artists, "Artists"),
        ],
    }
}

/// One line of text that ends in an ellipsis when it is wider than `max_width`.
fn elided(painter: &egui::Painter, text: impl Into<String>, font: FontId, color: Color32, max_width: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_width.max(0.0));
    painter.layout_job(job)
}

/// Text that is a link while the pointer is on it: underlined and in `hover` color. Draws it
/// left aligned at `pos` (the middle of the line), clipped to `clip`. Returns whether it was
/// clicked and how wide the text is. With `link` false it is only text.
#[allow(clippy::too_many_arguments)]
fn link_text(ui: &egui::Ui, id: egui::Id, pos: egui::Pos2, text: &str, font: FontId, color: Color32, hover: Color32, clip: Rect, link: bool) -> (bool, f32) {
    let galley = elided(ui.painter(), text, font, color, clip.right() - pos.x);
    let width = galley.size().x;
    let rect = Rect::from_min_size(pos2(pos.x, pos.y - galley.size().y / 2.0), galley.size());
    let hit = rect.intersect(clip);
    let painter = ui.painter().with_clip_rect(clip);
    let mut shade = color;
    let mut clicked = false;
    if link && hit.width() > 1.0 && hit.height() > 1.0 {
        let resp = ui.interact(hit, id, Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            shade = hover;
            painter.hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, hover));
        }
        clicked = resp.clicked();
    }
    painter.galley_with_override_text_color(rect.min, galley, shade);
    (clicked, width)
}

/// From this width on a track list has a column for the album.
const ALBUM_COLUMN_FROM: f32 = 520.0;

/// The columns of a track list, each as where it starts (from the left edge of the row) and how
/// wide it is. The heading and the rows use the same ones.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Columns {
    title: (f32, f32),
    artist: (f32, f32),
    album: Option<(f32, f32)>,
}

/// The columns of a row that is `width` wide, with the title starting at `start` and `reserve`
/// kept free on the right. `with_album` asks for the album column, which a narrow list drops.
fn track_columns(width: f32, start: f32, reserve: f32, with_album: bool) -> Columns {
    let room = (width - start - reserve).max(0.0);
    let part = |from: f32, share: f32| (start + room * from, room * share);
    if with_album && room >= ALBUM_COLUMN_FROM {
        Columns { title: part(0.0, 0.38), artist: part(0.40, 0.28), album: Some(part(0.70, 0.29)) }
    } else {
        Columns { title: part(0.0, 0.55), artist: part(0.58, 0.40), album: None }
    }
}

/// One line of a track list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub title: String,
    /// The artists.
    pub detail: String,
    /// The duration.
    pub extra: String,
    pub uri: String,
    /// The cover of the album, single or EP the song is on.
    pub image: Option<String>,
    /// Name and URI of each artist, for the clicks on the names.
    pub artists: Vec<(String, String)>,
    /// ID, name and URI of the album, for the click on the title.
    pub album: Option<(String, String, String)>,
}

impl Row {
    /// Whether the title, an artist or the album contains `needle` (lower case).
    fn matches(&self, needle: &str) -> bool {
        needle.is_empty()
            || self.title.to_lowercase().contains(needle)
            || self.detail.to_lowercase().contains(needle)
            || self.album.as_ref().is_some_and(|(_, name, _)| name.to_lowercase().contains(needle))
    }
}

fn track_row(t: &crate::models::Track) -> Row {
    Row {
        title: t.name.clone(),
        detail: t.artist_names(),
        extra: format_duration(t.duration_ms),
        uri: t.uri.clone(),
        image: t.album.as_ref().and_then(|a| image_url(&a.images)),
        artists: t.artists.iter().filter(|a| !a.uri.is_empty()).map(|a| (a.name.clone(), a.uri.clone())).collect(),
        album: t.album.as_ref().and_then(|a| Some((a.id.clone()?, a.name.clone(), a.uri.clone()))),
    }
}

/// The track rows of the current tab, or of the opened playlist or album. Empty on tabs that
/// show cards (see [`cards`]).
pub fn rows(app: &App) -> Vec<Row> {
    if let Some(v) = app.detail_view() {
        return v.tracks.iter().map(track_row).collect();
    }
    match app.tab {
        Tab::Liked => app.liked.iter().map(track_row).collect(),
        Tab::Queue => app
            .queue
            .as_ref()
            .map(|q| q.queue.iter().map(track_row).collect())
            .unwrap_or_default(),
        Tab::Search => app.search_results.iter().map(track_row).collect(),
        _ => Vec::new(),
    }
}

/// One cover card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub title: String,
    pub subtitle: String,
    pub uri: String,
    pub image: Option<String>,
}

fn image_url(images: &[crate::models::Image]) -> Option<String> {
    pick_image(images, THUMB_MIN_WIDTH).map(|i| i.url.clone())
}

pub fn playlist_cards(app: &App) -> Vec<Card> {
    app.playlists
        .iter()
        .map(|p| Card {
            title: p.name.clone(),
            subtitle: match p.owner.as_ref().and_then(|o| o.display_name.as_deref()) {
                Some(owner) => format!("By {owner}"),
                None => "Playlist".into(),
            },
            uri: p.uri.clone(),
            image: image_url(&p.images),
        })
        .collect()
}

/// The new releases of the followed artists, with month and day of the release.
pub fn radar_cards(app: &App) -> Vec<Card> {
    app.radar.iter().map(|a| album_card(a, 5..10)).collect()
}

pub fn album_cards(app: &App) -> Vec<Card> {
    app.albums.iter().map(|a| album_card(a, 0..4)).collect()
}

/// A card for an album. `date` is the part of the release date that shows.
fn album_card(a: &Album, date: std::ops::Range<usize>) -> Card {
    let date = a.release_date.as_deref().and_then(|d| d.get(date)).unwrap_or("");
    let artists = a.artists.iter().map(|x| x.name.as_str()).collect::<Vec<_>>().join(", ");
    Card {
        title: a.name.clone(),
        subtitle: [date, artists.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" \u{b7} "),
        uri: a.uri.clone(),
        image: image_url(&a.images),
    }
}

pub fn artist_cards(app: &App) -> Vec<Card> {
    app.artists
        .iter()
        .map(|a| Card {
            title: a.name.clone(),
            subtitle: "Artist".into(),
            uri: a.uri.clone(),
            image: image_url(&a.images),
        })
        .collect()
}

/// The cards of the current tab (playlists, albums or artists). Empty elsewhere.
pub fn cards(app: &App) -> Vec<Card> {
    if app.detail_view().is_some() {
        return Vec::new();
    }
    match app.tab {
        Tab::Playlists => playlist_cards(app),
        Tab::Albums => album_cards(app),
        Tab::Artists => artist_cards(app),
        _ => Vec::new(),
    }
}

/// Copies a decoded cover into an image egui can upload as a texture.
pub fn color_image(img: &image::RgbImage) -> egui::ColorImage {
    egui::ColorImage::from_rgb([img.width() as usize, img.height() as usize], img.as_raw())
}

// ---------------------------------------------------------------------------------------
// Painting helpers
// ---------------------------------------------------------------------------------------

/// The "DJ" label on the bottom left corner of a cover: the music comes from Spotify's DJ.
fn dj_badge(painter: &egui::Painter, cover: Rect, size: f32, accent: Color32) {
    let galley = painter.layout_no_wrap("DJ".into(), FontId::proportional(size), Color32::BLACK);
    let pad = vec2(size * 0.45, size * 0.2);
    let rect = Rect::from_min_size(pos2(cover.left() + size * 0.3, cover.bottom() - size * 0.3 - galley.size().y - 2.0 * pad.y), galley.size() + 2.0 * pad);
    painter.rect_filled(rect, rect.height() / 2.0, accent);
    painter.galley(rect.min + pad, galley, Color32::BLACK);
}

/// A corner radius from a theme value. Values bigger than the element give a full round.
fn corner(radius: f32, rect: Rect) -> CornerRadius {
    let max = (rect.width().min(rect.height()) / 2.0).max(0.0);
    CornerRadius::same(radius.min(max).clamp(0.0, 255.0).round() as u8)
}

/// Fills `rect`. A gradient with `fade` set runs over that height and continues in its end color.
fn paint_fill(painter: &Painter, rect: Rect, radius: f32, fill: Fill, fade: Option<f32>) {
    match fill {
        Fill::Solid(c) => {
            if c.a() > 0 {
                painter.rect_filled(rect, corner(radius, rect), c);
            }
        }
        Fill::Gradient(top, bottom) => {
            let fade_h = fade.map_or(rect.height(), |f| f.min(rect.height()));
            let upper = Rect::from_min_size(rect.min, vec2(rect.width(), fade_h));
            let mut mesh = egui::Mesh::default();
            mesh.colored_vertex(upper.left_top(), top);
            mesh.colored_vertex(upper.right_top(), top);
            mesh.colored_vertex(upper.right_bottom(), bottom);
            mesh.colored_vertex(upper.left_bottom(), bottom);
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(0, 2, 3);
            painter.add(Shape::mesh(mesh));
            if fade_h < rect.height() {
                let rest = Rect::from_min_max(pos2(rect.left(), rect.top() + fade_h), rect.max);
                painter.rect_filled(rest, 0.0, bottom);
            }
        }
    }
}

/// `top` laid over `base`, for translucent theme colors used where egui needs a solid one.
fn over(base: Color32, top: Color32) -> Color32 {
    let a = top.a() as f32 / 255.0;
    let mix = |b: u8, t: u8| (b as f32 * (1.0 - a) + t as f32 * a).round() as u8;
    // `Color32` stores premultiplied values, so un-multiply the top color first.
    let [tr, tg, tb, _] = top.to_srgba_unmultiplied();
    Color32::from_rgb(mix(base.r(), tr), mix(base.g(), tg), mix(base.b(), tb))
}

fn luminance(c: Color32) -> f32 {
    0.299 * c.r() as f32 + 0.587 * c.g() as f32 + 0.114 * c.b() as f32
}

fn rich(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).size(size).color(color)
}

// ---------------------------------------------------------------------------------------
// The window
// ---------------------------------------------------------------------------------------

enum Thumb {
    Loading,
    Failed,
    Ready(egui::TextureHandle),
}

/// What happened to a card.
enum CardEvent {
    Open,
    Play,
}

struct GuiApp {
    app: App,
    client: Arc<Client>,
    tx: mpsc::UnboundedSender<Msg>,
    rx: mpsc::UnboundedReceiver<Msg>,
    last_poll: Instant,
    /// The cover of the playing track as a texture, with the URL it was made from.
    texture: Option<(String, egui::TextureHandle)>,
    /// Card images by URL.
    thumbs: HashMap<String, Thumb>,
    thumbs_in_flight: usize,
    sources: Vec<ThemeSource>,
    source: usize,
    theme: Arc<Theme>,
    theme_modified: Option<SystemTime>,
    last_theme_check: Instant,
    /// The theme changed and the egui visuals still have to follow.
    theme_dirty: bool,
    /// The library tab the sidebar entry leads back to.
    library_tab: Tab,
    /// Update check and install: state, the user's choices and the channel of the tasks.
    update: UpdateState,
    update_manual: bool,
    update_settings: crate::updater::Settings,
    update_tx: mpsc::UnboundedSender<UpdateMsg>,
    update_rx: mpsc::UnboundedReceiver<UpdateMsg>,
    /// The accent color that replaces the one of the theme. `None` keeps the theme's own.
    accent: Option<Color32>,
    /// The day the Release Radar was last opened, for the Friday reminder.
    radar_seen: Option<u64>,
    show_settings: bool,
    /// URIs of the pinned playlists, which the sidebar lists first.
    pinned: Vec<String>,
    /// When the empty playlist list was asked for again, and how often (the first request can
    /// fail while the window starts with many at once).
    playlist_retry: (Instant, u8),
    /// When the sleep timer pauses the music.
    sleep_at: Option<Instant>,
    /// The day the radar was read last, and when the day was last looked at.
    radar_day: u64,
    radar_checked: Instant,
    notify_releases: bool,
    /// The bars of the visualizer on the Now Playing page, and whether it is switched on.
    viz_levels: [f32; crate::webplayer::SPECTRUM_BINS],
    viz_on: bool,
    viz_peaks: [f32; crate::webplayer::SPECTRUM_BINS],
    viz_style: viz_view::Style,
    /// The window with the choices for the visualizer is open.
    viz_panel: bool,
    /// Closing the window hides it in the tray (the setting), whether it is hidden now,
    /// whether the program is really ending, and the tooltip the icon shows.
    keep_in_tray: bool,
    in_tray: bool,
    /// Announces the songs while Spotify's DJ plays.
    dj_voice: dj_voice::DjVoice,
    /// Spotify's own playlists, read through the web player (see `site_view`).
    site: site_view::Site,
    /// A notice for each new song while the window is hidden, and the song it was shown for.
    toast_songs: bool,
    toast_last: Option<String>,
    quitting: bool,
    tray_started: bool,
    tray_tip: String,
    /// Where a right-click menu entry wants to go, carried out at the end of the frame.
    menu_intent: Option<Intent>,
    /// Whether the listener for the media keys of the keyboard runs.
    media_keys_started: bool,
    /// The volume before the speaker icon muted the sound, to come back to.
    volume_before_mute: Option<u8>,
    /// Covers of albums that were opened from somewhere else than the saved albums (by URI).
    album_covers: HashMap<String, String>,
    /// The text in the filter field above a song list, and the list it belongs to.
    list_filter: String,
    /// Our own mixes and what they were made of (see `refresh_mixes`).
    mixes: Arc<Vec<crate::mixes::Mix>>,
    mixes_key: (usize, usize),
    /// The name for the playlist a mix is saved as, and the mix it is for.
    mix_name: (String, String),
    /// Whether the playlists for the mixes were asked for.
    mix_source_asked: bool,
    /// The older liked songs of "Rediscover" were asked for, and what is picked of them.
    rediscover_asked: bool,
    rediscover_picks: Vec<crate::models::Track>,
    rediscover_key: (usize, usize, usize, usize, u64),
    /// The chips above the discography of an artist.
    disco: artist_view::Disco,
    /// The discography as a list of all releases with their songs, instead of cards.
    disco_list: bool,
    /// A song of the list that was started while the releases after it were still loading.
    disco_play: Option<artist_view::DiscoPlay>,
    list_filter_key: String,
    /// A row of the shown list was clicked, so the selection is worth showing.
    row_picked: bool,
    /// The window is so low that the sidebar uses smaller rows to leave room for the playlists.
    sidebar_low: bool,
    /// The logout was asked for in the settings and waits for the second click.
    confirm_logout: bool,
    /// The logout was confirmed: the next frame deletes the login and closes the window.
    logout_requested: bool,
    /// The Client ID typed in the settings, what is asked about it, and what was confirmed
    /// (`Some(None)` is the ID of the build).
    client_id_input: String,
    client_id_action: Option<Option<String>>,
    client_id_switch: Option<Option<String>>,
    /// The window closes only to start again, with the login screen.
    relaunch: bool,
    /// The lyrics page is open instead of the normal content.
    show_lyrics: bool,
    /// The statistics page is open instead of the normal content.
    show_stats: bool,
    /// An artist page is open instead of the normal content.
    show_artist: bool,
    /// The page with the list of new releases, its time span (index in `SPANS`) and kind.
    show_releases: bool,
    releases_span: usize,
    releases_kind: artist_view::Disco,
    /// The small popup of the player bar (equalizer or output) while it is open.
    quick: Option<QuickOpen>,
    /// The plugins: the list, which ones run and what they were told.
    plugins: Plugins,
    /// The window that imports a theme from a link, and the answers of its downloads.
    import: Option<Import>,
    import_tx: mpsc::UnboundedSender<ImportAnswer>,
    import_rx: mpsc::UnboundedReceiver<ImportAnswer>,
    /// The command palette while it is open.
    palette: Option<Palette>,
    /// The Now Playing page, and whether it fills the whole screen without the side bars.
    show_now: bool,
    now_fullscreen: bool,
    /// A change of the fullscreen state of the window that still has to be sent.
    fullscreen_request: Option<bool>,
    /// The mini player is shown, a request to switch, and where the normal window was.
    mini: bool,
    mini_request: Option<bool>,
    mini_restore: Option<mini_view::Restore>,
    /// Colors of the playing cover: the cover's URL and what was taken from it.
    cover_palette: Option<(String, cover_colors::Palette)>,
    cover_blur: Option<egui::TextureHandle>,
    /// The blurred cover of the song before, faded out over the new one since the instant.
    cover_blur_fade: Option<(egui::TextureHandle, Instant)>,
    /// The tint of the cover as it is shown now: it follows the playing cover over a moment.
    shown_tint: Option<[f32; 3]>,
    /// The setting "Colors from the cover" (a theme can ask for it as well).
    cover_colors_on: bool,
    /// The cover also replaces the accent color picked in Settings.
    cover_accent_on: bool,
    /// How large the cover is drawn on the Now Playing page.
    now_cover_size: now_view::ViewSize,
    /// How large the lyrics are drawn, on the Now Playing page and in the lyrics panel.
    lyrics_size: now_view::ViewSize,
    /// The Now Playing page shows lyrics next to the cover; kept while the next lyrics load.
    now_split: bool,
    /// How many lines of synced lyrics are shown around the sung one; 0 shows them all.
    lyrics_lines: u8,
    /// The queue panel at the right edge is open. It and the lyrics exclude each other.
    show_queue: bool,
    queue_refresh_at: Option<Instant>,
    queue_polled: Instant,
    /// What the window itself noted about your listening (see `history`).
    history: Vec<crate::history::Entry>,
    history_tracker: crate::history::Tracker,
    history_tick: Instant,
    history_range: usize,
    /// The daily listening goal in minutes (0 is none), and what is known about today: the
    /// day, the plays noted when it was counted and their listening time.
    goal_minutes: u32,
    goal_today: Option<(i64, usize, u64)>,
    /// The day the goal was announced for, and whether the goal was looked at before at all
    /// (a goal that is reached when the window starts is not announced).
    goal_notified: Option<i64>,
    goal_seen: bool,
    /// The year of the "Year" page (the newest one when none is picked), and its review.
    year_pick: Option<i64>,
    year_cache: Option<((i64, usize), std::sync::Arc<crate::history::YearReview>)>,
    /// What the history says about the artist page that is open: (artist ID, plays noted).
    artist_cache: Option<((String, usize), std::sync::Arc<crate::history::ArtistSummary>)>,
    /// The search field of the title bar and its suggestions.
    search: SearchBox,
    stats_page: StatsPage,
    stats_range: crate::stats::Range,
    /// The lists of the statistics show all fifty entries instead of ten.
    stats_all: bool,
    wrapped_slide: usize,
    /// The sections of the home page and whether they are being edited.
    home: HomeLayout,
    home_edit: bool,
    /// Lyrics by song (see `lyrics_view`).
    lyrics: HashMap<String, LyricsState>,
    lyrics_tx: mpsc::UnboundedSender<LyricsAnswer>,
    lyrics_rx: mpsc::UnboundedReceiver<LyricsAnswer>,
    lyrics_base: String,
    /// The duplicate finder window of a playlist and the answers of its background jobs.
    dedup: Option<Dedup>,
    /// The smart playlists: the rules, the window, the one that is picked, the refreshes under
    /// way with what they said, and the answers.
    smart: crate::smart::Store,
    show_smart: bool,
    smart_sel: Option<String>,
    smart_delete: bool,
    smart_busy: std::collections::HashSet<String>,
    smart_notes: std::collections::HashMap<String, String>,
    smart_preview: Option<SmartPreview>,
    smart_auto_done: bool,
    smart_tx: mpsc::UnboundedSender<SmartAnswer>,
    smart_rx: mpsc::UnboundedReceiver<SmartAnswer>,
    /// The release whose notes the "What's new" window shows.
    changelog: Option<crate::updater::Release>,
    dedup_tx: mpsc::UnboundedSender<DedupAnswer>,
    dedup_rx: mpsc::UnboundedReceiver<DedupAnswer>,
    /// The song the lyrics page shows, the scroll offset and until when the user scrolls.
    lyrics_key: Option<String>,
    lyrics_scroll: f32,
    lyrics_free_until: Option<Instant>,
    /// The equalizer values shared with the player page, your own presets and the text fields.
    eq: crate::webplayer::SharedEq,
    output: crate::webplayer::SharedOutput,
    /// The player page was asked for its outputs since the settings were first opened.
    output_listed: bool,
    eq_presets: Vec<crate::equalizer::Preset>,
    eq_name: String,
    eq_message: Option<String>,
    eq_dirty: Option<Instant>,
    /// Where the equalizer is saved. `None` in tests, which must not touch the real files.
    eq_dir: Option<PathBuf>,
    /// The app icon as a texture, for the brand row of the Spotube sidebar.
    brand: Option<egui::TextureHandle>,
    /// The notice being shown and since when, to remove it after a while.
    toast_since: Option<((String, bool), Instant)>,
    /// The page URL of the built-in player, once its server listens.
    player_url: Option<std::sync::mpsc::Receiver<String>>,
    /// The hidden web view that plays the audio. Must live as long as the window.
    player_view: Option<wry::WebView>,
}

impl GuiApp {
    fn new(client: Arc<Client>, sources: Vec<ThemeSource>, source: usize, built_in_player: bool) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let source = source.min(sources.len().saturating_sub(1));
        let current = sources.get(source).cloned().unwrap_or(ThemeSource {
            name: DEFAULT_THEME.into(),
            path: None,
        });
        let accent = if cfg!(test) { Some(DEFAULT_ACCENT) } else { read_saved_accent() };
        let theme = current.load_with_accent(accent);
        for w in &theme.warnings {
            eprintln!("theme {}: {w}", theme.name);
        }
        let (lyrics_tx, lyrics_rx) = mpsc::unbounded_channel();
        let (dedup_tx, dedup_rx) = mpsc::unbounded_channel();
        let (smart_tx, smart_rx) = mpsc::unbounded_channel();
        let (import_tx, import_rx) = mpsc::unbounded_channel();
        let (update_tx, update_rx) = mpsc::unbounded_channel();
        let eq_dir = if cfg!(test) { None } else { crate::equalizer::config_dir() };
        let eq_settings = eq_dir.as_deref().map(crate::equalizer::load_settings).unwrap_or_default();
        let eq_presets = eq_dir.as_deref().map(crate::equalizer::load_user_presets).unwrap_or_default();
        let mut this = Self {
            app: App::new(),
            client,
            tx,
            rx,
            last_poll: Instant::now(),
            texture: None,
            thumbs: HashMap::new(),
            thumbs_in_flight: 0,
            theme_modified: current.modified(),
            sources,
            source,
            theme: Arc::new(theme),
            last_theme_check: Instant::now(),
            theme_dirty: true,
            library_tab: Tab::Playlists,
            update: UpdateState::Idle,
            update_manual: false,
            update_settings: if cfg!(test) { crate::updater::Settings::default() } else { crate::updater::Settings::load() },
            update_tx,
            update_rx,
            accent,
            radar_seen: if cfg!(test) { None } else { release_radar::load_seen() },
            show_settings: false,
            pinned: eq_dir.as_deref().map(pins::load_pins).unwrap_or_default(),
            playlist_retry: (Instant::now(), 0),
            album_covers: HashMap::new(),
            list_filter: String::new(),
            mixes: Arc::new(Vec::new()),
            mixes_key: (0, 0),
            mix_source_asked: false,
            rediscover_asked: false,
            rediscover_picks: Vec::new(),
            rediscover_key: (0, 0, 0, 0, 0),
            mix_name: (String::new(), String::new()),
            volume_before_mute: None,
            media_keys_started: false,
            sleep_at: None,
            radar_day: release_radar::today(),
            radar_checked: Instant::now(),
            notify_releases: release_radar::notify_enabled(),
            viz_levels: [0.0; crate::webplayer::SPECTRUM_BINS],
            viz_on: viz_view::load_on(),
            viz_peaks: [0.0; crate::webplayer::SPECTRUM_BINS],
            viz_style: if cfg!(test) { viz_view::Style::default() } else { viz_view::load_style() },
            viz_panel: false,
            keep_in_tray: if cfg!(test) { true } else { tray::load_keep() },
            in_tray: false,
            dj_voice: dj_voice::DjVoice::load(),
            site: site_view::Site::new(),
            toast_songs: if cfg!(test) { true } else { tray::load_song_toast() },
            toast_last: None,
            quitting: false,
            tray_started: false,
            tray_tip: String::new(),
            menu_intent: None,
            disco: artist_view::Disco::default(),
            disco_list: false,
            disco_play: None,
            list_filter_key: String::new(),
            row_picked: false,
            sidebar_low: false,
            confirm_logout: false,
            logout_requested: false,
            client_id_input: String::new(),
            client_id_action: None,
            client_id_switch: None,
            relaunch: false,
            show_lyrics: false,
            show_stats: false,
            show_artist: false,
            show_releases: false,
            releases_span: 0,
            releases_kind: artist_view::Disco::All,
            quick: None,
            plugins: Plugins::load(),
            import: None,
            import_tx,
            import_rx,
            palette: None,
            show_now: false,
            now_fullscreen: false,
            fullscreen_request: None,
            mini: false,
            mini_request: None,
            mini_restore: None,
            cover_palette: None,
            cover_blur: None,
            cover_blur_fade: None,
            shown_tint: None,
            cover_colors_on: !cfg!(test) && cover_colors_setting(),
            cover_accent_on: !cfg!(test) && cover_accent_setting(),
            now_cover_size: if cfg!(test) { now_view::ViewSize::default() } else { now_view::size_setting(now_view::COVER_SIZE_FILE) },
            now_split: false,
            lyrics_lines: if cfg!(test) { 0 } else { now_view::lines_setting() },
            lyrics_size: if cfg!(test) { now_view::ViewSize::default() } else { now_view::size_setting(now_view::LYRICS_SIZE_FILE) },
            show_queue: false,
            queue_refresh_at: None,
            queue_polled: Instant::now(),
            history: if cfg!(test) { Vec::new() } else { crate::history::load() },
            history_tracker: crate::history::Tracker::default(),
            history_tick: Instant::now(),
            history_range: 1,
            goal_minutes: history_view::load_goal(),
            goal_today: None,
            goal_notified: None,
            goal_seen: false,
            year_pick: None,
            year_cache: None,
            artist_cache: None,
            search: SearchBox::default(),
            stats_page: StatsPage::Overview,
            stats_range: crate::stats::Range::Months6,
            stats_all: false,
            wrapped_slide: 0,
            home: if cfg!(test) { HomeLayout::default() } else { HomeLayout::load() },
            home_edit: false,
            lyrics: HashMap::new(),
            lyrics_tx,
            lyrics_rx,
            lyrics_base: crate::lyrics::DEFAULT_BASE_URL.into(),
            dedup: None,
            smart: if cfg!(test) { crate::smart::Store::default() } else { crate::smart::Store::load() },
            show_smart: false,
            smart_sel: None,
            smart_delete: false,
            smart_busy: std::collections::HashSet::new(),
            smart_notes: std::collections::HashMap::new(),
            smart_preview: None,
            smart_auto_done: false,
            smart_tx,
            smart_rx,
            changelog: None,
            dedup_tx,
            dedup_rx,
            lyrics_key: None,
            lyrics_scroll: 0.0,
            lyrics_free_until: None,
            eq: Arc::new(std::sync::Mutex::new(eq_settings)),
            output: Arc::new(std::sync::Mutex::new(crate::webplayer::Output {
                selected: if cfg!(test) { String::new() } else { output_view::read_saved_output() },
                ..Default::default()
            })),
            output_listed: false,
            eq_presets,
            eq_name: String::new(),
            eq_message: None,
            eq_dirty: None,
            eq_dir,
            brand: None,
            toast_since: None,
            player_url: None,
            player_view: None,
        };
        tui::spawn_playback_poll(this.client.clone(), this.tx.clone(), Duration::ZERO);
        this.run(vec![
            Action::LoadMe,
            Action::LoadPlaylists,
            Action::LoadAlbums { offset: 0 },
            Action::LoadArtists { after: None },
            Action::LoadRadar,
        ]);
        if built_in_player {
            let tx = this.tx.clone();
            this.player_url = Some(crate::webplayer::spawn(this.client.clone(), this.eq.clone(), this.output.clone(), move |notice| {
                let _ = tx.send(match notice {
                    crate::webplayer::Notice::Info(text) => Msg::Notice(text),
                    crate::webplayer::Notice::Error(text) => Msg::Error(text),
                });
            }));
        }
        if !cfg!(test) {
            crate::updater::clean_up();
            if this.update_settings.check {
                this.start_update_check(false);
            }
        }
        this
    }

    /// Creates the hidden web view for the built-in player once its server is up. It is a
    /// 1x1 pixel child of the window, so there is no second window to look at.
    fn start_player_view(&mut self, frame: &eframe::Frame) {
        let Some(rx) = &self.player_url else { return };
        let Ok(url) = rx.try_recv() else { return };
        self.player_url = None;
        match build_player_view(frame, &url) {
            Ok(view) => {
                self.player_view = Some(view);
                audio_name::keep_named("Cr1TiFy");
            }
            Err(e) => {
                let _ = self.tx.send(Msg::Error(format!("Built-in player: {e}")));
            }
        }
    }

    /// Says it when the radar has releases that were not there before: a notice in the
    /// window and, when switched on, one of Windows.
    fn announce_releases(&mut self, albums: &[crate::models::Album]) {
        if cfg!(test) {
            return;
        }
        let (fresh, keep) = release_radar::announce(albums, release_radar::load_notified(), release_radar::today());
        release_radar::save_notified(&keep);
        if !self.notify_releases {
            return;
        }
        if let Some((title, body)) = release_radar::announcement(&fresh) {
            self.app.apply(Msg::Notice(format!("{title}: {body}")));
            toast::show(title, body);
        }
    }

    /// Whether new releases are waiting and the radar was not opened since the last Friday.
    fn radar_due(&self) -> bool {
        !self.app.radar.is_empty() && release_radar::reminder_due(self.radar_seen, release_radar::today())
    }

    fn mark_radar_seen(&mut self) {
        let today = release_radar::today();
        self.radar_seen = Some(today);
        release_radar::save_seen(today);
    }

    /// Opens an album from the radar. It is not in the saved albums, so it loads directly.
    fn open_radar_album(&mut self, idx: usize) -> Vec<Action> {
        let Some(album) = self.app.radar.get(idx) else { return Vec::new() };
        let Some(id) = album.id.clone() else { return Vec::new() };
        let load = Action::LoadAlbum { id, name: album.name.clone(), uri: album.uri.clone(), offset: 0 };
        if let Some(image) = image_url(&album.images) {
            self.album_covers.insert(album.uri.clone(), image);
        }
        self.library_tab = Tab::Albums;
        let mut actions = self.app.switch_tab(Tab::Albums);
        actions.push(load);
        actions
    }

    fn spotube(&self) -> bool {
        self.theme.layout == Layout::Spotube
    }

    fn brand_texture(&mut self, ctx: &egui::Context) -> egui::TextureHandle {
        self.brand
            .get_or_insert_with(|| {
                let icon = window_icon();
                let image = egui::ColorImage::from_rgba_unmultiplied([icon.width as usize, icon.height as usize], &icon.rgba);
                ctx.load_texture("brand", image, egui::TextureOptions::LINEAR)
            })
            .clone()
    }

    fn run(&mut self, actions: Vec<Action>) {
        for action in actions {
            // Both read from Spotify for a few seconds before anything happens.
            match &action {
                Action::PlaySpread { name, .. } => self.app.apply(Msg::Notice(format!("Shuffling {name}..."))),
                Action::MakeCover { name, .. } => self.app.apply(Msg::Notice(format!("Making a cover for {name}..."))),
                _ => {}
            }
            tui::dispatch(self.client.clone(), self.tx.clone(), action);
        }
    }

    /// Takes in the answers that arrived and polls the playback now and then.
    fn pump(&mut self, ctx: &egui::Context) {
        self.pump_site();
        // The sleep timer: pause when its time is up, and wake the window for it.
        if let Some(at) = self.sleep_at {
            let now = Instant::now();
            if now >= at {
                self.sleep_at = None;
                self.run(vec![Action::Pause]);
                self.app.apply(Msg::Notice("Sleep timer: paused".into()));
            } else {
                ctx.request_repaint_after(at - now);
            }
        }
        // A window that stays open over midnight asks for the new day's releases, so that
        // the Friday ones are announced.
        if self.radar_checked.elapsed() >= Duration::from_secs(600) {
            self.radar_checked = Instant::now();
            if self.radar_day != release_radar::today() && !cfg!(test) {
                self.radar_day = release_radar::today();
                self.run(vec![Action::LoadRadar]);
            }
        }
        if !self.media_keys_started && !cfg!(test) {
            self.media_keys_started = true;
            media_keys::listen(self.tx.clone(), ctx.clone());
        }
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Media(key) => {
                    let actions = match key {
                        tui::app::MediaKey::PlayPause => self.app.toggle_play(),
                        tui::app::MediaKey::Next => vec![Action::Next],
                        tui::app::MediaKey::Previous => vec![Action::Previous],
                    };
                    self.run(actions);
                }
                Msg::Thumb { url, image } => {
                    self.thumbs_in_flight = self.thumbs_in_flight.saturating_sub(1);
                    let thumb = match image {
                        Some(img) => Thumb::Ready(ctx.load_texture(
                            format!("thumb {url}"),
                            color_image(&img),
                            egui::TextureOptions::LINEAR,
                        )),
                        None => Thumb::Failed,
                    };
                    self.thumbs.insert(url, thumb);
                }
                Msg::Radar(albums) => {
                    self.announce_releases(&albums);
                    self.radar_day = release_radar::today();
                    self.app.apply(Msg::Radar(albums));
                }
                other => {
                    let before = self.app.current_track().map(|t| t.uri.clone());
                    self.app.apply(other);
                    // The open queue shifts when the track changes.
                    if (self.app.tab == Tab::Queue || self.show_queue || self.plugins.host.any_running()) && self.app.current_track().map(|t| t.uri.clone()) != before {
                        self.run(vec![Action::LoadQueue]);
                    }
                    if let Some(url) = self.app.take_cover_request() {
                        tui::spawn_cover_load(self.client.clone(), self.tx.clone(), url);
                    }
                    if let Some(check) = self.app.take_like_check() {
                        self.run(vec![check]);
                    }
                }
            }
        }
        self.track_history();
        if self.last_poll.elapsed() >= POLL_EVERY {
            self.last_poll = Instant::now();
            tui::spawn_playback_poll(self.client.clone(), self.tx.clone(), Duration::ZERO);
        }
    }

    /// Keeps the texture in step with the cover in the app state.
    fn sync_texture(&mut self, ctx: &egui::Context) {
        match (&self.app.cover, &self.texture) {
            (Some(c), Some((url, _))) if c.url == *url => {}
            (Some(c), _) => {
                // Mipmaps keep the small cover in the player bar crisp when it is made from 640 pixels.
                let tex = ctx.load_texture("cover", color_image(&c.image), egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear)));
                let blur = ctx.load_texture("cover blur", cover_colors::blur_image(&c.image), egui::TextureOptions::LINEAR);
                let palette = cover_colors::palette(&c.image);
                self.texture = Some((c.url.clone(), tex));
                if let Some(old) = self.cover_blur.replace(blur) {
                    self.cover_blur_fade = Some((old, Instant::now()));
                }
                let accent_before = self.effective_accent();
                self.cover_palette = Some((c.url.clone(), palette));
                if self.effective_accent() != accent_before {
                    self.set_theme(self.source);
                }
            }
            (None, _) => self.texture = None,
        }
    }

    /// Whether the colors of the page follow the cover: the setting or a theme that asks for it.
    fn cover_colors_active(&self) -> bool {
        self.cover_colors_on || self.theme.cover_colors
    }

    /// The colors of the playing cover, when the page is meant to follow them.
    fn cover_palette(&self) -> Option<cover_colors::Palette> {
        self.cover_colors_active().then(|| self.cover_palette.as_ref().map(|(_, p)| *p)).flatten()
    }

    /// The accent that replaces the one of the theme: the one picked in Settings, or the cover's
    /// when no color is picked or the cover is asked to replace it. A cover without color (gray,
    /// black and white) gives no accent: the icons that are on would look like the others.
    fn effective_accent(&self) -> Option<Color32> {
        if let Some(own) = self.accent
            && !self.cover_accent_on
        {
            return Some(own);
        }
        self.cover_palette().filter(|p| p.is_colorful()).map(|p| p.accent).or(self.accent)
    }

    /// `fill` with its top color replaced by the tint of the cover, if the page follows the cover.
    fn tinted(&self, fill: Fill) -> Fill {
        let (Some(p), Fill::Gradient(_, bottom) | Fill::Solid(bottom)) = (self.cover_palette(), fill) else { return fill };
        if bottom.a() == 0 {
            return fill;
        }
        Fill::Gradient(self.shown_tint().unwrap_or(p.tint), bottom)
    }

    /// The cover tint as it is shown now, eased toward the tint of the playing cover.
    pub(super) fn shown_tint(&self) -> Option<Color32> {
        let target = self.cover_palette.as_ref()?.1.tint;
        let [r, g, b] = self.shown_tint?;
        Some(Color32::from_rgba_premultiplied(r.round() as u8, g.round() as u8, b.round() as u8, target.a()))
    }

    /// Lets the background follow a new cover softly: the tint moves toward the new one and the
    /// blurred cover of the song before fades out.
    fn ease_cover_change(&mut self, ctx: &egui::Context) {
        if self.cover_blur_fade.as_ref().is_some_and(|(_, since)| since.elapsed() >= COVER_FADE) {
            self.cover_blur_fade = None;
        }
        let Some((_, p)) = &self.cover_palette else {
            self.shown_tint = None;
            return;
        };
        let target = [p.tint.r() as f32, p.tint.g() as f32, p.tint.b() as f32];
        let shown = self.shown_tint.get_or_insert(target);
        if shown.iter().zip(target).all(|(a, b)| (a - b).abs() < 0.5) {
            *shown = target;
        } else {
            let k = 1.0 - (-ctx.input(|i| i.stable_dt.min(0.1)) * TINT_EASE).exp();
            for (a, b) in shown.iter_mut().zip(target) {
                *a += (b - *a) * k;
            }
            ctx.request_repaint();
        }
        if self.cover_blur_fade.is_some() {
            ctx.request_repaint();
        }
    }

    /// The texture for a card image. Starts the download the first time it is asked for.
    fn thumb(&mut self, url: &str) -> Option<egui::TextureHandle> {
        match self.thumbs.get(url) {
            Some(Thumb::Ready(t)) => return Some(t.clone()),
            Some(_) => return None,
            None => {}
        }
        if self.thumbs_in_flight < MAX_THUMBS_IN_FLIGHT {
            self.thumbs.insert(url.to_owned(), Thumb::Loading);
            self.thumbs_in_flight += 1;
            spawn_thumb_load(self.client.clone(), self.tx.clone(), url.to_owned());
        }
        None
    }

    // ---- themes ----

    fn set_theme(&mut self, index: usize) {
        let Some(source) = self.sources.get(index).cloned() else { return };
        let theme = source.load_with_accent(self.effective_accent());
        for w in &theme.warnings {
            eprintln!("theme {}: {w}", theme.name);
        }
        self.source = index;
        self.theme_modified = source.modified();
        self.theme = Arc::new(theme);
        self.theme_dirty = true;
    }

    /// Reloads the theme file when it was saved, so a theme can be edited while the window runs.
    fn check_theme_reload(&mut self) {
        if self.last_theme_check.elapsed() < THEME_CHECK_EVERY {
            return;
        }
        self.last_theme_check = Instant::now();
        let Some(source) = self.sources.get(self.source) else { return };
        let modified = source.modified();
        if modified.is_some() && modified != self.theme_modified {
            self.set_theme(self.source);
        }
    }

    /// Makes the stock egui widgets (text box, menus, windows) match the theme.
    fn apply_theme(&self, ctx: &egui::Context) {
        let th = &self.theme;
        let body = th.style(&["body"], false);
        let bg = body.background.map_or(Color32::from_rgb(24, 24, 24), Fill::color);
        let text = body.color.unwrap_or(Color32::WHITE);
        let mut v = if luminance(bg) < 140.0 { egui::Visuals::dark() } else { egui::Visuals::light() };
        v.panel_fill = bg;
        v.window_fill = over(bg, th.style(&["popup"], false).background.map_or(bg, Fill::color));
        v.extreme_bg_color = over(bg, th.style(&["input"], false).background.map_or(bg, Fill::color));
        v.override_text_color = Some(text);
        let accent = th.color(&["accent"], Color32::from_rgb(30, 215, 96));
        v.selection.bg_fill = accent;
        v.selection.stroke = Stroke::new(1.0, text);
        v.window_corner_radius = CornerRadius::same(th.style(&["popup"], false).radius.unwrap_or(8.0).min(24.0) as u8);
        v.menu_corner_radius = v.window_corner_radius;
        let button = th.style(&["button"], false);
        let hovered = th.style(&["button"], true);
        let btn_bg = over(bg, button.background.map_or(bg, Fill::color));
        let btn_hover = over(bg, hovered.background.map_or(btn_bg, Fill::color));
        let radius = CornerRadius::same(button.radius.unwrap_or(6.0).min(24.0) as u8);
        for (w, fill) in [
            (&mut v.widgets.inactive, btn_bg),
            (&mut v.widgets.hovered, btn_hover),
            (&mut v.widgets.active, btn_hover),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::NONE;
            w.corner_radius = radius;
            w.fg_stroke = Stroke::new(1.0, button.color.unwrap_or(text));
        }
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, over(bg, Color32::from_rgba_unmultiplied(255, 255, 255, 24)));
        ctx.set_visuals(v);
        let size = body.font_size.unwrap_or(14.0);
        ctx.global_style_mut(|s| {
            for (style, font) in [
                (egui::TextStyle::Body, size),
                (egui::TextStyle::Button, size),
                (egui::TextStyle::Small, size - 2.0),
                (egui::TextStyle::Heading, size + 8.0),
            ] {
                s.text_styles.insert(style, FontId::proportional(font));
            }
            s.spacing.item_spacing = vec2(8.0, 6.0);
        });
    }

    // ---- frame ----

    fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.pump(&ctx);
        self.pump_updates();
        self.collect_lyrics();
        self.collect_dedup();
        self.collect_smart();
        self.smart_auto();
        self.collect_theme_import();
        self.pump_plugins();
        self.flush_eq();
        self.sync_texture(&ctx);
        self.ease_cover_change(&ctx);
        self.check_theme_reload();
        if self.theme_dirty {
            self.apply_theme(&ctx);
            self.theme_dirty = false;
        }

        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::P)) {
            self.toggle_palette();
        }
        if self.show_now && !ctx.egui_wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::F11)) {
            self.set_now_fullscreen(!self.now_fullscreen);
        }
        if let Some(full) = self.fullscreen_request.take() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(full));
        }
        self.apply_mini_request(&ctx);
        self.paint_backdrop(ui);
        if self.mini {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| self.draw_mini(ui));
            Self::handle_resize_edges(&ctx);
            self.draw_palette(&ctx);
            return;
        }

        let th = self.theme.clone();
        let chrome = !(self.show_now && self.now_fullscreen);
        let player_h = th.style(&["player"], false).height.unwrap_or(96.0);
        let side_w = th.style(&["sidebar"], false).width.unwrap_or(232.0);
        if chrome {
            egui::Panel::top("titlebar")
                .exact_size(titlebar::BAR_HEIGHT)
                .frame(egui::Frame::NONE)
                .show(ui, |ui| self.draw_titlebar(ui));
        }
        if chrome && self.update_bar_visible() {
            egui::Panel::top("update bar")
                .exact_size(36.0)
                .frame(egui::Frame::NONE)
                .show(ui, |ui| self.draw_update_bar(ui));
        }
        egui::Panel::bottom("player")
            .exact_size(player_h)
            .frame(egui::Frame::NONE)
            .show(ui, |ui| self.draw_player(ui));
        if chrome {
            egui::Panel::left("sidebar")
                .exact_size(side_w)
                .frame(egui::Frame::NONE)
                .show(ui, |ui| self.draw_sidebar(ui));
        }
        if chrome && self.show_queue {
            self.refresh_queue_when_due(&ctx);
            egui::Panel::right("queue panel")
                .exact_size(queue_view::PANEL_WIDTH)
                .frame(egui::Frame::NONE)
                .show(ui, |ui| self.draw_queue_panel(ui));
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| self.draw_content(ui));
        if let Some(intent) = self.menu_intent.take() {
            self.apply_intent(intent);
        }
        self.draw_picker(&ctx);
        self.draw_dedup(&ctx);
        self.draw_smart(&ctx);
        self.draw_site(&ctx);
        self.draw_changelog(&ctx);
        self.draw_quick(&ctx);
        self.draw_theme_import(&ctx);
        self.draw_palette(&ctx);
        Self::handle_resize_edges(&ctx);
        if self.logout_requested {
            self.log_out(&ctx);
        }
        if let Some(id) = self.client_id_switch.take() {
            self.switch_client_id_now(&ctx, id);
        }

        if (self.overlay_open()) && !ctx.egui_wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.close_overlays();
        }
        if !ctx.egui_wants_keyboard_input() {
            let actions = ctx.input(|i| shortcut_actions(&mut self.app, &|key, command| i.key_pressed(key) && i.modifiers.command == command));
            self.run(actions);
        }
        ctx.request_repaint_after(REPAINT_EVERY);
    }

    // ---- sidebar ----

    /// One entry of the sidebar: an icon and a label, with a bar on the left when active.
    /// The DJ entry. It is no page, so it is never marked as open: a dot in the accent color
    /// says that the DJ plays.
    fn sidebar_dj(&mut self, ui: &mut egui::Ui) -> egui::Response {
        let playing = self.app.playing_dj();
        let hint = if playing { "The DJ is playing. Click to start it again, right click for the voice" } else { "Start Spotify's DJ on the Spotify app. Right click for the voice" };
        let resp = self.sidebar_item(ui, Icon::Output, "DJ", false).on_hover_text(hint);
        // Stays open while the fields are used: only a click outside closes it.
        egui::Popup::context_menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            let voice = &mut self.dj_voice;
            let mut changed = ui.checkbox(&mut voice.on, "Announce the songs").changed();
            egui::Grid::new("dj voice").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                ui.label("DJ name");
                changed |= ui.add(egui::TextEdit::singleline(&mut voice.name).hint_text("none").desired_width(160.0)).changed();
                ui.end_row();
                ui.label("Volume");
                changed |= ui.add(egui::Slider::new(&mut voice.volume, 0..=100).suffix(" %")).drag_stopped();
                ui.end_row();
                ui.label("Piper folder");
                changed |= ui
                    .add(egui::TextEdit::singleline(&mut voice.piper).hint_text("empty: voice of Windows").desired_width(160.0))
                    .on_hover_text("A folder with piper.exe and a voice (.onnx) from github.com/rhasspy/piper")
                    .changed();
                ui.end_row();
            });
            changed |= ui.checkbox(&mut voice.duck, "Turn the music down while the DJ speaks").changed();
            match voice.piper_ready() {
                Some(true) => ui.weak("Speaks with Piper"),
                Some(false) => ui.colored_label(Color32::from_rgb(230, 120, 80), "No piper.exe and .onnx voice in that folder"),
                None => ui.weak("Speaks with the voice of Windows"),
            };
            if changed {
                voice.save();
            }
        });
        if playing {
            let dot = pos2(resp.rect.right() - 24.0, resp.rect.center().y);
            ui.painter().circle_filled(dot, 4.0, self.theme.color(&["accent"], Color32::GREEN));
        }
        resp
    }

    fn sidebar_item(&self, ui: &mut egui::Ui, icon: Icon, label: &str, active: bool) -> egui::Response {
        let spotube = self.spotube();
        let (full, resp) = ui.allocate_exact_size(vec2(ui.available_width(), if self.sidebar_low { SIDEBAR_ROW_LOW } else { 40.0 }), Sense::click());
        // The Spotube layout has rounded pills with a margin instead of full width bars.
        let rect = if spotube { full.shrink2(vec2(10.0, 1.0)) } else { full };
        let (icon_x, text_x) = if spotube { (20.0, 46.0) } else { (34.0, 62.0) };
        let classes: &[&str] = if active { &["sidebar-item", "active"] } else { &["sidebar-item"] };
        let st = self.theme.style(classes, resp.hovered());
        let color = st.color.unwrap_or(Color32::GRAY);
        let painter = ui.painter();
        if let Some(bg) = st.background {
            paint_fill(painter, rect, st.radius.unwrap_or(0.0), bg, None);
        }
        if active && !spotube && let Some(bar) = st.border_color {
            painter.rect_filled(Rect::from_min_size(rect.min, vec2(4.0, rect.height())), 0.0, bar);
        }
        icons::paint(
            painter,
            Rect::from_center_size(pos2(rect.left() + icon_x, rect.center().y), vec2(if spotube { 20.0 } else { 24.0 }, if spotube { 20.0 } else { 24.0 })),
            icon,
            color,
            active,
        );
        painter.text(
            pos2(rect.left() + text_x, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(st.font_size.unwrap_or(15.0)),
            color,
        );
        resp
    }

    /// The sidebar of the Spotube layout: brand, pill navigation, the user and settings.
    fn draw_sidebar_spotube(&mut self, ui: &mut egui::Ui) {
        let th = self.theme.clone();
        let st = th.style(&["sidebar"], false);
        let rect = ui.max_rect();
        if let Some(bg) = st.background {
            paint_fill(ui.painter(), rect, 0.0, bg, None);
        }
        let muted = st.color.unwrap_or(Color32::GRAY);
        let text = th.color(&["body"], Color32::WHITE);
        let mut actions = Vec::new();

        let nav = Rect::from_min_max(rect.min + vec2(0.0, 16.0), pos2(rect.right(), rect.bottom() - 64.0));
        ui.scope_builder(UiBuilder::new().max_rect(nav), |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            let current = section(self.app.tab);
            let lyrics = self.overlay_open();
            let browse = self.sidebar_item(ui, Icon::Home, "Browse", !lyrics && self.app.tab == Tab::Playing);
            if self.radar_due() {
                let dot = pos2(browse.rect.right() - 24.0, browse.rect.center().y);
                ui.painter().circle_filled(dot, 4.0, th.color(&["accent"], Color32::GREEN));
            }
            if browse.clicked() {
                self.close_overlays();
                actions.extend(self.app.switch_tab(Tab::Playing));
            }
            let liked = self.app.tab == Tab::Liked;
            if self.sidebar_item(ui, Icon::Library, "Library", !lyrics && current == Section::Library && !liked).clicked() {
                self.close_overlays();
                actions.extend(self.app.switch_tab(self.library_tab));
            }
            if self.sidebar_item(ui, Icon::Heart, "Liked Songs", !lyrics && liked).clicked() {
                self.close_overlays();
                actions.extend(self.app.switch_tab(Tab::Liked));
            }
            if self.sidebar_item(ui, Icon::Queue, "Queue", self.show_queue).clicked() {
                self.toggle_queue();
            }
            if self.sidebar_item(ui, Icon::Stats, "Stats", self.show_stats).clicked() {
                self.open_stats();
            }
            if self.sidebar_dj(ui).clicked() {
                actions.push(Action::StartDj);
            }
            ui.add_space(8.0);
            divider(ui);
            ui.add_space(8.0);
            self.draw_sidebar_playlists(ui, &mut actions, true);
        });

        // The user at the bottom: avatar, name and the settings gear.
        let row = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 60.0), rect.max);
        let name = self.app.user_name.clone().unwrap_or_else(|| "Not signed in".into());
        let avatar = Rect::from_center_size(pos2(row.left() + 34.0, row.center().y), vec2(32.0, 32.0));
        let accent = th.color(&["accent"], Color32::GREEN);
        ui.painter().circle_filled(avatar.center(), 16.0, accent);
        let initial = name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
        ui.painter().text(avatar.center(), Align2::CENTER_CENTER, initial, FontId::proportional(15.0), Color32::WHITE);
        ui.painter()
            .with_clip_rect(Rect::from_min_max(pos2(avatar.right() + 8.0, row.top()), pos2(row.right() - 44.0, row.bottom())))
            .text(pos2(avatar.right() + 10.0, row.center().y), Align2::LEFT_CENTER, name, FontId::proportional(13.0), text);
        let gear = Rect::from_center_size(pos2(row.right() - 26.0, row.center().y), vec2(30.0, 30.0));
        let resp = ui.interact(gear, ui.scope_id().with("gear"), Sense::click());
        let color = th.style(&["sidebar-item"], resp.hovered() || self.show_settings).color.unwrap_or(muted);
        icons::paint(ui.painter(), gear.shrink(5.0), Icon::Settings, color, false);
        if resp.clicked() {
            self.toggle_settings();
        }
        self.run(actions);
    }

    fn draw_sidebar(&mut self, ui: &mut egui::Ui) {
        if self.spotube() {
            return self.draw_sidebar_spotube(ui);
        }
        let th = self.theme.clone();
        let st = th.style(&["sidebar"], false);
        let rect = ui.max_rect();
        if let Some(bg) = st.background {
            paint_fill(ui.painter(), rect, 0.0, bg, None);
        }
        let muted = st.color.unwrap_or(Color32::GRAY);
        let mut actions = Vec::new();

        // A low window gets smaller rows, so that a few playlists still show.
        self.sidebar_low = rect.height() < SIDEBAR_LOW_BELOW;
        let low = self.sidebar_low;
        let foot = if low { 2.0 * SIDEBAR_ROW_LOW + 4.0 } else { 108.0 };
        let top = Rect::from_min_max(rect.min + vec2(0.0, if low { 8.0 } else { 18.0 }), pos2(rect.right(), rect.bottom() - foot - 4.0));
        ui.scope_builder(UiBuilder::new().max_rect(top), |ui| {
            // In a low window the playlists end here and not under "Settings".
            ui.set_clip_rect(top.intersect(ui.clip_rect()));
            ui.spacing_mut().item_spacing.y = 2.0;
            // Back arrow: a small button, so it does not take a whole row.
            let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), if low { 28.0 } else { 30.0 }), Sense::hover());
            let back = Rect::from_center_size(pos2(row.left() + 34.0, row.center().y), vec2(26.0, 26.0));
            let resp = ui.interact(back, ui.scope_id().with("back"), Sense::click());
            let can_go = self.overlay_open() || self.app.can_go_back();
            if resp.hovered() && can_go {
                ui.painter().rect_filled(back, 13.0, Color32::from_white_alpha(22));
            }
            let color = th.style(&["icon"], resp.hovered() && can_go).color.unwrap_or(muted);
            let color = if can_go { color } else { color.gamma_multiply(0.4) };
            icons::paint(ui.painter(), Rect::from_center_size(back.center(), vec2(16.0, 16.0)), Icon::Back, color, false);
            if resp.clicked() {
                if self.overlay_open() {
                    self.close_overlays();
                } else {
                    actions.extend(self.app.go_back());
                }
            }
            ui.add_space(2.0);

            let current = section(self.app.tab);
            let lyrics = self.overlay_open();
            if self.sidebar_item(ui, Icon::Home, "Home", !lyrics && current == Section::Home).clicked() {
                self.close_overlays();
                actions.extend(self.app.switch_tab(Tab::Playing));
            }
            let liked = self.app.tab == Tab::Liked;
            if self.sidebar_item(ui, Icon::Library, "Your Library", !lyrics && current == Section::Library && !liked).clicked() {
                self.close_overlays();
                actions.extend(self.app.switch_tab(self.library_tab));
            }
            if self.sidebar_item(ui, Icon::Heart, "Liked Songs", !lyrics && liked).clicked() {
                self.close_overlays();
                actions.extend(self.app.switch_tab(Tab::Liked));
            }
            if self.sidebar_item(ui, Icon::Stats, "Stats", self.show_stats).clicked() {
                self.open_stats();
            }
            if self.sidebar_dj(ui).clicked() {
                actions.push(Action::StartDj);
            }

            ui.add_space(if low { 4.0 } else { 10.0 });
            divider(ui);
            ui.add_space(if low { 4.0 } else { 8.0 });
            self.draw_sidebar_playlists(ui, &mut actions, false);
        });

        let bottom = Rect::from_min_max(pos2(rect.left(), rect.bottom() - foot), rect.max);
        ui.painter().hline(rect.left() + 16.0..=rect.right() - 16.0, bottom.top() - 2.0, Stroke::new(1.0, Color32::from_white_alpha(22)));
        ui.scope_builder(UiBuilder::new().max_rect(bottom), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if self.sidebar_item(ui, Icon::Settings, "Settings", self.show_settings).clicked() {
                self.toggle_settings();
            }
            let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), if low { SIDEBAR_ROW_LOW } else { 40.0 }), Sense::hover());
            icons::paint(
                ui.painter(),
                Rect::from_center_size(pos2(row.left() + 34.0, row.center().y), vec2(if low { 22.0 } else { 26.0 }, if low { 22.0 } else { 26.0 })),
                Icon::User,
                muted,
                false,
            );
            let name = self.app.user_name.clone().unwrap_or_else(|| "Not signed in".into());
            ui.painter().text(
                pos2(row.left() + 62.0, row.center().y),
                Align2::LEFT_CENTER,
                name,
                FontId::proportional(15.0),
                th.color(&["body"], Color32::WHITE),
            );
        });
        self.run(actions);
    }

    // ---- content ----

    fn draw_content(&mut self, ui: &mut egui::Ui) {
        let th = self.theme.clone();
        let st = th.style(&["content"], false);
        let rect = ui.max_rect();
        if let Some(bg) = st.background {
            paint_fill(ui.painter(), rect, 0.0, self.tinted(bg), Some(CONTENT_FADE));
        }
        if self.show_settings {
            self.draw_settings(ui, rect);
            self.draw_toast(ui, rect);
            return;
        }
        if self.show_now {
            self.draw_now(ui, rect);
            self.draw_toast(ui, rect);
            return;
        }
        if self.show_lyrics {
            self.draw_lyrics(ui, rect);
            self.draw_toast(ui, rect);
            return;
        }
        if self.show_stats {
            self.draw_stats(ui, rect);
            self.draw_toast(ui, rect);
            return;
        }
        if self.show_artist {
            self.draw_artist(ui, rect);
            self.draw_toast(ui, rect);
            return;
        }
        if self.show_releases {
            self.draw_releases(ui, rect);
            self.draw_toast(ui, rect);
            return;
        }
        let inner = rect.shrink2(vec2(st.padding.unwrap_or(28.0), st.padding.unwrap_or(28.0)));
        ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
            if !(self.spotube() && section(self.app.tab) == Section::Home) {
                self.draw_tab_strip(ui);
            }
            match self.app.tab {
                Tab::Playing => self.draw_home_page(ui),
                Tab::Search => self.draw_search(ui),
                Tab::Queue => {
                    self.draw_heading(ui, "Queue", "Up next");
                    self.draw_tracks(ui);
                }
                Tab::Liked if self.app.detail_view().is_none() => {
                    let total = self.app.liked_total;
                    self.draw_heading(ui, "Liked Songs", &format!("{total} songs"));
                    if ui.button("Shuffle, artists apart").on_hover_text("A shuffle that does not play one artist twice in a row").clicked() {
                        self.run(vec![Action::PlaySpread { source: crate::shuffle::Source::Liked, name: "Liked Songs".into() }]);
                    }
                    self.draw_tracks(ui);
                }
                _ if self.app.detail_view().is_some() => {
                    self.draw_detail_header(ui);
                    self.draw_tracks(ui);
                }
                _ => self.draw_cards(ui),
            }
        });
        self.draw_toast(ui, rect);
    }

    /// Fade factor of the notice at `now` (0 to 1), or `None` when there is none. A notice
    /// shows for a few seconds, errors for longer, and then removes itself.
    fn toast_alpha(&mut self, now: Instant) -> Option<f32> {
        let Some(status) = &self.app.status else {
            self.toast_since = None;
            return None;
        };
        let key = (status.text.clone(), status.error);
        let since = match &self.toast_since {
            Some((k, t)) if *k == key => *t,
            _ => {
                self.toast_since = Some((key, now));
                now
            }
        };
        let age = now.saturating_duration_since(since).as_secs_f32();
        let ttl = if status.error { TOAST_ERROR_SECS } else { TOAST_SECS };
        if age >= ttl {
            self.app.status = None;
            self.toast_since = None;
            return None;
        }
        Some((age / 0.15).min(1.0).min((ttl - age) / 0.4).clamp(0.0, 1.0))
    }

    /// The notice as a pill centered above the player bar. A click dismisses it.
    fn draw_toast(&mut self, ui: &mut egui::Ui, area: Rect) {
        let Some(alpha) = self.toast_alpha(Instant::now()) else { return };
        let Some(status) = self.app.status.clone() else { return };
        let th = self.theme.clone();
        let classes: &[&str] = if status.error { &["status", "error"] } else { &["status"] };
        let color = th.style(classes, false).color.unwrap_or(Color32::LIGHT_GRAY);
        let toast = th.style(&["toast"], false);
        let galley = ui.painter().layout_no_wrap(status.text, FontId::proportional(13.0), color.gamma_multiply(alpha));
        let size = vec2((galley.size().x + 36.0).min(area.width() - 40.0), 34.0);
        // Slides up a few pixels while it fades in.
        let lift = (1.0 - alpha) * 6.0;
        let rect = Rect::from_center_size(pos2(area.center().x, area.bottom() - 16.0 - size.y / 2.0 + lift), size);
        let painter = ui.painter();
        let fill = match toast.background {
            Some(Fill::Solid(c)) => c,
            Some(Fill::Gradient(top, _)) => top,
            None => Color32::from_black_alpha(200),
        };
        painter.rect_filled(rect, ROUND, fill.gamma_multiply(alpha));
        if let Some(border) = toast.border_color {
            painter.rect_stroke(rect, ROUND, Stroke::new(1.0, border.gamma_multiply(alpha)), egui::StrokeKind::Inside);
        }
        let clip = painter.with_clip_rect(rect.shrink2(vec2(14.0, 0.0)));
        clip.galley(pos2(rect.left() + 18.0, rect.center().y - galley.size().y / 2.0), galley, color);
        let resp = ui.interact(rect, ui.scope_id().with("toast"), Sense::click());
        if resp.clicked() {
            self.app.status = None;
        }
        ui.ctx().request_repaint();
    }

    fn draw_tab_strip(&mut self, ui: &mut egui::Ui) {
        let tabs = section_tabs(section(self.app.tab));
        if tabs.is_empty() {
            return;
        }
        let th = self.theme.clone();
        let mut clicked = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 28.0;
            for (tab, label) in tabs {
                let active = self.app.tab == *tab;
                let base: &[&str] = if active { &["tab", "active"] } else { &["tab"] };
                let size = th.style(&["tab"], false).font_size.unwrap_or(16.0);
                let galley = ui.painter().layout_no_wrap(
                    (*label).to_owned(),
                    FontId::proportional(size),
                    Color32::WHITE,
                );
                let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x, 32.0), Sense::click());
                let st = th.style(base, resp.hovered());
                let color = st.color.unwrap_or(Color32::GRAY);
                let painter = ui.painter();
                painter.text(rect.center_top() + vec2(0.0, 4.0), Align2::CENTER_TOP, label, FontId::proportional(size), color);
                if active && let Some(line) = st.border_color {
                    painter.rect_filled(
                        Rect::from_min_size(pos2(rect.left(), rect.bottom() - 2.0), vec2(rect.width(), 2.0)),
                        1.0,
                        line,
                    );
                }
                if resp.clicked() {
                    clicked = Some(*tab);
                }
            }
        });
        ui.add_space(18.0);
        if let Some(tab) = clicked {
            if matches!(section(tab), Section::Library) {
                self.library_tab = tab;
            }
            let actions = self.app.switch_tab(tab);
            self.run(actions);
        }
    }

    fn draw_heading(&self, ui: &mut egui::Ui, title: &str, subtitle: &str) {
        let title_st = self.theme.style(&["title"], false);
        let sub_st = self.theme.style(&["subtitle"], false);
        ui.label(rich(title, title_st.font_size.unwrap_or(30.0), title_st.color.unwrap_or(Color32::WHITE)));
        if !subtitle.is_empty() {
            ui.label(rich(subtitle, sub_st.font_size.unwrap_or(15.0), sub_st.color.unwrap_or(Color32::GRAY)));
        }
        ui.add_space(14.0);
    }

    /// Switches to the albums and opens the album at `idx` of the loaded ones.
    fn open_album(&mut self, idx: usize) -> Vec<Action> {
        self.library_tab = Tab::Albums;
        let mut actions = self.app.switch_tab(Tab::Albums);
        actions.extend(self.app.select(idx));
        actions.extend(self.app.activate());
        actions
    }

    /// The results page. The search field itself is in the title bar.
    fn draw_search(&mut self, ui: &mut egui::Ui) {
        let muted = self.theme.color(&["muted"], Color32::GRAY);
        let query = self.app.search_input.trim().to_owned();
        let nothing = self.app.search_results.is_empty() && self.app.search_albums.is_empty() && self.app.search_artists.is_empty();
        if nothing {
            self.draw_heading(ui, "Search", "");
            let hint = if query.is_empty() {
                "Type in the field at the top, Ctrl+K jumps there. Enter shows all results."
            } else {
                "Press Enter in the search field to see the results."
            };
            ui.label(rich(hint, 14.0, muted));
        } else {
            self.draw_search_results(ui, &query);
        }
    }

    /// The cover of an opened playlist or album.
    fn detail_image(&self, view: &crate::tui::app::DetailView) -> Option<String> {
        match view.tab {
            Tab::Albums => self
                .app
                .albums
                .iter()
                .find(|a| a.uri == view.uri)
                .and_then(|a| image_url(&a.images))
                .or_else(|| self.album_covers.get(&view.uri).cloned()),
            _ => self
                .app
                .playlists
                .iter()
                .find(|p| p.uri == view.uri)
                .and_then(|p| image_url(&p.images))
                .or_else(|| self.album_covers.get(&view.uri).cloned()),
        }
    }

    /// The header of an opened playlist or album.
    fn draw_detail_header(&mut self, ui: &mut egui::Ui) {
        let Some(view) = self.app.detail_view().cloned() else { return };
        let th = self.theme.clone();
        let title_st = th.style(&["title"], false);
        let muted = th.color(&["muted"], Color32::GRAY);
        let is_mix = crate::mixes::is_mix(&view.uri);
        let kind = if view.tab == Tab::Albums { "ALBUM" } else if is_mix { "MIX" } else { "PLAYLIST" };
        let image = self.detail_image(&view);
        let mut actions = Vec::new();
        let mut find_duplicates = false;
        ui.horizontal_top(|ui| {
            let size = 168.0;
            let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
            let tex = image.as_deref().and_then(|u| self.thumb(u));
            match tex {
                Some(tex) => {
                    egui::Image::new(&tex)
                        .corner_radius(corner(6.0, rect))
                        .fit_to_exact_size(rect.size())
                        .paint_at(ui, rect);
                }
                None => {
                    ui.painter().rect_filled(rect, 6.0, Color32::from_white_alpha(14));
                }
            }
            ui.add_space(16.0);
            ui.vertical(|ui| {
                ui.add_space(8.0);
                ui.label(rich(kind, 11.0, muted));
                ui.label(rich(&view.name, title_st.font_size.unwrap_or(30.0) + 6.0, title_st.color.unwrap_or(Color32::WHITE)));
                ui.label(rich(format!("{} of {} tracks", view.tracks.len(), view.total), 14.0, muted));
                ui.add_space(12.0);
                // Wrapped: a narrow window puts the buttons on a second line.
                ui.horizontal_wrapped(|ui| {
                    if self.round_play_button(ui, 44.0).clicked() {
                        // A mix of our own is no Spotify context: it plays as a list of songs.
                        actions.push(Action::Play(if is_mix {
                            PlayTarget::Uris(view.tracks.iter().map(|t| t.uri.clone()).collect())
                        } else {
                            PlayTarget::Context(view.uri.clone())
                        }));
                    }
                    if ui.button("Shuffle, artists apart").on_hover_text("A shuffle that does not play one artist twice in a row").clicked()
                        && let Some(source) = menu_view::Subject::from_uri(&view.uri, &view.name, None).and_then(|s| self.shuffle_source(&s))
                    {
                        actions.push(Action::PlaySpread { source, name: view.name.clone() });
                    }
                    if is_mix {
                        // The name of the new playlist, the one of the mix (and the day, as a daily mix is a new one every day) until changed.
                        if self.mix_name.0 != view.uri {
                            let (y, m, d) = crate::history::civil_from_days(crate::release_radar::today() as i64);
                            let name = if view.uri.ends_with(crate::mixes::DAILY_SEED) { format!("{} {y}-{m:02}-{d:02}", view.name) } else { view.name.clone() };
                            self.mix_name = (view.uri.clone(), name);
                        }
                        ui.add(egui::TextEdit::singleline(&mut self.mix_name.1).desired_width(170.0).hint_text("Playlist name"));
                        let name = self.mix_name.1.trim().to_owned();
                        let save = ui.add_enabled(!name.is_empty(), egui::Button::new("Save as playlist")).on_hover_text("Makes a private playlist of these songs in your library");
                        if save.clicked() {
                            actions.push(Action::SaveMix { name, uris: view.tracks.iter().map(|t| t.uri.clone()).collect() });
                        }
                    } else if view.tab != Tab::Albums {
                        if ui.button("Clean up").on_hover_text("Find duplicates, sort the playlist").clicked() {
                            find_duplicates = true;
                        }
                        if let Some((id, _)) = self.own_playlists().into_iter().find(|(id, _)| view.uri.ends_with(&format!(":{id}")))
                            && ui.button("New cover").on_hover_text("A cover made of the albums of this playlist. The first time Spotify asks in the browser to allow it").clicked()
                        {
                            actions.push(Action::MakeCover { id, name: view.name.clone() });
                        }
                    }
                    if ui.button("Back").clicked() {
                        self.app.go_back();
                    }
                });
            });
        });
        ui.add_space(18.0);
        if find_duplicates {
            self.start_dedup(&view.uri, &view.name);
        }
        self.run(actions);
    }

    // ---- track lists ----

    /// The filter field above a list: it narrows the loaded songs down by title, artist or album.
    fn draw_list_filter(&mut self, ui: &mut egui::Ui, total: usize, shown: usize, more: bool) {
        let muted = self.theme.color(&["muted"], Color32::GRAY);
        ui.horizontal(|ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.list_filter)
                    .id_salt("list filter")
                    .hint_text("Filter this list")
                    .desired_width(260.0),
            );
            if ui.ctx().input(|i| i.modifiers.command && i.key_pressed(egui::Key::F)) {
                resp.request_focus();
            }
            if resp.has_focus() && ui.ctx().input(|i| i.key_pressed(egui::Key::Escape)) {
                self.list_filter.clear();
                resp.surrender_focus();
            }
            if !self.list_filter.is_empty() {
                if ui.button("Clear").clicked() {
                    self.list_filter.clear();
                }
                let text = if more { format!("{shown} of {total} loaded, loading the rest...") } else { format!("{shown} of {total}") };
                ui.label(rich(text, 12.0, muted));
            }
        });
        ui.add_space(6.0);
    }

    fn draw_tracks(&mut self, ui: &mut egui::Ui) {
        let th = self.theme.clone();
        let all = rows(&self.app);
        if all.is_empty() {
            ui.label(rich("Nothing here yet", 14.0, th.color(&["muted"], Color32::GRAY)));
            return;
        }
        let row_st = th.style(&["row"], false);
        let row_h = row_st.height.unwrap_or(44.0);
        let muted = th.color(&["muted"], Color32::GRAY);
        let selected = self.app.selection();
        let playing_uri = self.app.current_track().map(|t| t.uri.clone());
        let liked_tab = self.app.detail_view().is_none() && self.app.tab == Tab::Liked;
        let mut actions = Vec::new();

        // Playlists, albums and Liked Songs can be searched. A new list starts with no filter.
        let can_filter = self.app.detail_view().is_some() || liked_tab;
        let key = format!("{:?}|{}", self.app.tab, self.app.detail_view().map_or("", |v| v.uri.as_str()));
        if self.list_filter_key != key {
            self.list_filter_key = key;
            self.list_filter.clear();
            self.row_picked = false;
        }
        let needle = if can_filter { self.list_filter.trim().to_lowercase() } else { String::new() };
        let shown: Vec<usize> = (0..all.len()).filter(|&i| all[i].matches(&needle)).collect();
        if can_filter {
            // Searching in a list that is only partly loaded needs the rest of it.
            let more = !needle.is_empty() && {
                let load = self.app.load_more_near(all.len());
                let more = !load.is_empty() || self.app.is_loading_more();
                actions.extend(load);
                more
            };
            self.draw_list_filter(ui, all.len(), shown.len(), more);
        }
        // Songs of an album carry no cover of their own: they all show the cover of the album.
        let fallback = self.app.detail_view().filter(|v| v.tab == Tab::Albums).cloned().and_then(|v| self.detail_image(&v));

        let cover_size = (row_h - 8.0).clamp(24.0, 40.0);
        let title_dx = 48.0 + cover_size + 12.0;
        let right_reserve = 80.0 + if liked_tab { 40.0 } else { 0.0 };
        // In an opened album every row would name the same album.
        let with_album = self.app.detail_view().is_none_or(|v| v.tab != Tab::Albums) && all.iter().any(|r| r.album.is_some());
        let accent = th.color(&["accent"], Color32::GREEN);

        // Column titles.
        let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
        let hp = ui.painter();
        hp.text(pos2(head.left() + 16.0, head.center().y), Align2::LEFT_CENTER, "#", FontId::proportional(12.0), muted);
        let columns = track_columns(head.width(), title_dx, right_reserve, with_album);
        let names = [Some(("TITLE", columns.title)), Some(("ARTIST", columns.artist)), columns.album.map(|c| ("ALBUM", c))];
        for (name, (x, _)) in names.into_iter().flatten() {
            hp.text(pos2(head.left() + x, head.center().y), Align2::LEFT_CENTER, name, FontId::proportional(12.0), muted);
        }
        hp.text(pos2(head.right() - 16.0, head.center().y), Align2::RIGHT_CENTER, "TIME", FontId::proportional(12.0), muted);
        hp.hline(head.x_range(), head.bottom(), Stroke::new(1.0, muted.gamma_multiply(0.3)));
        ui.add_space(4.0);

        if shown.is_empty() {
            ui.label(rich("No song matches", 14.0, muted));
            self.run(actions);
            return;
        }

        let mut open_artist: Option<(String, String)> = None;
        let mut open_album: Option<(String, String, String, Option<String>)> = None;
        ui.spacing_mut().item_spacing.y = TRACK_ROW_GAP;
        let out = egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, row_h, shown.len(), |ui, range| {
            for k in range.clone() {
                let i = shown[k];
                let row = &all[i];
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click());
                // The names are links on top of the row, so the row itself is not "hovered" over them.
                let hover = ui.rect_contains_pointer(rect);
                let is_playing = playing_uri.as_deref() == Some(row.uri.as_str());
                let mut classes = vec!["row"];
                // A list starts with its first row selected; only a row that was clicked shows it.
                if i == selected && self.row_picked {
                    classes.push("selected");
                }
                if is_playing {
                    classes.push("playing");
                }
                let st = th.style(&classes, hover);
                let color = st.color.unwrap_or(Color32::WHITE);
                if let Some(bg) = st.background {
                    paint_fill(ui.painter(), rect, st.radius.unwrap_or(4.0), bg, None);
                }
                if is_playing {
                    ui.painter().rect_filled(rect, st.radius.unwrap_or(4.0), accent.gamma_multiply(0.18));
                    let bar = Rect::from_min_max(pos2(rect.left(), rect.top() + 8.0), pos2(rect.left() + 3.0, rect.bottom() - 8.0));
                    ui.painter().rect_filled(bar, 1.5, accent);
                }
                let mid = rect.center().y;
                {
                    let painter = ui.painter();
                    if hover {
                        icons::paint(painter, Rect::from_center_size(pos2(rect.left() + 26.0, mid), vec2(16.0, 16.0)), Icon::Play, color, true);
                    } else if is_playing {
                        icons::paint(painter, Rect::from_center_size(pos2(rect.left() + 26.0, mid), vec2(16.0, 16.0)), Icon::Volume, color, true);
                    } else {
                        painter.text(pos2(rect.left() + 26.0, mid), Align2::CENTER_CENTER, format!("{}", i + 1), FontId::proportional(13.0), muted);
                    }
                }

                // The cover of the album, single or EP.
                let cover = Rect::from_min_size(pos2(rect.left() + 48.0, mid - cover_size / 2.0), vec2(cover_size, cover_size));
                let image = row.image.clone().or_else(|| fallback.clone());
                match image.as_deref().and_then(|u| self.thumb(u)) {
                    Some(tex) => {
                        egui::Image::new(&tex).corner_radius(corner(3.0, cover)).fit_to_exact_size(cover.size()).paint_at(ui, cover);
                    }
                    None => {
                        ui.painter().rect_filled(cover, 3.0, Color32::from_white_alpha(14));
                    }
                }

                // The title and the album open the album, each artist opens the artist.
                let columns = track_columns(rect.width(), title_dx, right_reserve, with_album);
                let clip_of = |(x, w): (f32, f32)| Rect::from_min_size(pos2(rect.left() + x, rect.top()), vec2(w, rect.height()));
                let title_x = rect.left() + columns.title.0;
                let title_clip = clip_of(columns.title);
                let size = st.font_size.unwrap_or(14.0);
                let (clicked, _) = link_text(
                    ui,
                    ui.scope_id().with(("row title", i)),
                    pos2(title_x, mid),
                    &row.title,
                    FontId::proportional(size + 1.0),
                    color,
                    color,
                    title_clip,
                    row.album.is_some(),
                );
                if clicked && let Some((id, name, uri)) = row.album.clone() {
                    open_album = Some((id, name, uri, image.clone()));
                }
                let artist_clip = clip_of(columns.artist);
                let mut x = artist_clip.left();
                if row.artists.is_empty() {
                    ui.painter().with_clip_rect(artist_clip).text(pos2(x, mid), Align2::LEFT_CENTER, &row.detail, FontId::proportional(size), muted);
                }
                for (n, (name, uri)) in row.artists.iter().enumerate() {
                    if n > 0 {
                        let (_, w) = link_text(ui, egui::Id::NULL, pos2(x, mid), ", ", FontId::proportional(size), muted, muted, artist_clip, false);
                        x += w;
                    }
                    let (clicked, w) =
                        link_text(ui, ui.scope_id().with(("row artist", i, n)), pos2(x, mid), name, FontId::proportional(size), muted, color, artist_clip, true);
                    x += w;
                    if clicked {
                        open_artist = Some((uri.clone(), name.clone()));
                    }
                }
                if let (Some(column), Some((id, name, uri))) = (columns.album, row.album.as_ref()) {
                    let clip = clip_of(column);
                    let (clicked, _) = link_text(ui, ui.scope_id().with(("row album", i)), pos2(clip.left(), mid), name, FontId::proportional(size), muted, color, clip, true);
                    if clicked {
                        open_album = Some((id.clone(), name.clone(), uri.clone(), image.clone()));
                    }
                }
                ui.painter().text(pos2(rect.right() - 16.0, mid), Align2::RIGHT_CENTER, &row.extra, FontId::proportional(13.0), muted);

                // In Liked Songs the heart takes the song out again.
                if liked_tab {
                    let heart = Rect::from_center_size(pos2(rect.right() - 76.0, mid), vec2(26.0, 26.0));
                    let hr = ui.interact(heart, ui.scope_id().with(("row heart", i)), Sense::click()).on_hover_text("Remove from Liked Songs");
                    let tint = if hr.hovered() { color } else { th.color(&["accent"], Color32::GREEN) };
                    icons::paint(ui.painter(), heart.shrink(4.0), Icon::Heart, tint, true);
                    if hr.clicked() {
                        self.row_picked = true;
                        actions.extend(self.app.select(i));
                        actions.extend(self.app.unlike_selected());
                    }
                }

                // The play icon that shows on hover plays with one click, like in Spotify.
                let on_icon = resp.interact_pointer_pos().is_some_and(|p| p.x < rect.left() + TRACK_PLAY_ZONE);
                if resp.double_clicked() || (resp.clicked() && on_icon) {
                    actions.extend(self.app.select(i));
                    actions.extend(self.app.activate());
                } else if resp.clicked() {
                    actions.extend(self.app.select(i));
                }
                if resp.clicked() || resp.secondary_clicked() {
                    self.row_picked = true;
                }
                let subject = Subject::from_row(row);
                resp.context_menu(|ui| {
                    actions.extend(self.app.select(i));
                    if ui.button("Play").clicked() {
                        actions.extend(self.app.activate());
                        ui.close();
                    }
                    if ui.button("Add to queue").clicked() {
                        actions.extend(self.app.queue_selected());
                        ui.close();
                    }
                    if ui.button("Like").clicked() {
                        actions.extend(self.app.like_selected());
                        ui.close();
                    }
                    if ui.button("Unlike").clicked() {
                        actions.extend(self.app.unlike_selected());
                        ui.close();
                    }
                    let mut intent = None;
                    self.menu_extras(ui, &subject, &mut actions, &mut intent);
                    if intent.is_some() {
                        self.menu_intent = intent;
                    }
                });
            }
            range.end
        });
        // Scrolling to the end of what is loaded pulls in the next page.
        let last = shown.get(out.inner.saturating_sub(1)).copied().unwrap_or(0);
        actions.extend(self.app.load_more_near(last));
        self.run(actions);
        if let Some((uri, name)) = open_artist {
            self.open_artist_by_uri(&uri, &name, None);
        } else if let Some((id, name, uri, image)) = open_album {
            self.open_album_by_uri(id, name, uri, image);
        }
    }

    // ---- cards ----

    fn card_width(&self) -> f32 {
        self.theme.style(&["card"], false).width.unwrap_or(172.0)
    }

    fn card_padding(&self) -> f32 {
        self.theme.style(&["card"], false).padding.unwrap_or(14.0)
    }

    fn card_height(&self) -> f32 {
        // Padding, image, title (two lines), subtitle, padding.
        self.card_padding() * 2.0 + (self.card_width() - 2.0 * self.card_padding()) + 70.0
    }

    fn card_columns(&self, available: f32) -> usize {
        (((available + CARD_GAP) / (self.card_width() + CARD_GAP)).floor() as usize).max(1)
    }

    /// The area of the card in column `col` of a row that spans `row`.
    fn card_rect(&self, row: Rect, col: usize) -> Rect {
        let w = self.card_width();
        Rect::from_min_size(row.min + vec2(col as f32 * (w + CARD_GAP), 0.0), vec2(w, self.card_height()))
    }

    /// Draws one card and reports a click: the card opens, its green button plays. Cards of
    /// artists are round and have no button.
    fn card(&mut self, ui: &mut egui::Ui, rect: Rect, idx: usize, card: &Card, round: bool) -> Option<CardEvent> {
        let th = self.theme.clone();
        let hover = ui.rect_contains_pointer(rect);
        let resp = ui.interact(rect, ui.scope_id().with(("card", idx)), Sense::click());
        let st = th.style(&["card"], hover);
        let pad = self.card_padding();
        let text_color = st.color.unwrap_or(Color32::WHITE);
        let muted = th.color(&["muted"], Color32::GRAY);
        if let Some(bg) = st.background {
            paint_fill(ui.painter(), rect, st.radius.unwrap_or(6.0), bg, None);
        }

        let img_size = rect.width() - 2.0 * pad;
        let img_rect = Rect::from_min_size(rect.min + vec2(pad, pad), vec2(img_size, img_size));
        let img_classes: &[&str] = if round { &["card-image", "round"] } else { &["card-image"] };
        let radius = corner(th.style(img_classes, false).radius.unwrap_or(4.0), img_rect);
        let tex = card.image.as_deref().and_then(|u| self.thumb(u));
        match tex {
            Some(tex) => {
                egui::Image::new(&tex).corner_radius(radius).fit_to_exact_size(img_rect.size()).paint_at(ui, img_rect);
            }
            None => {
                ui.painter().rect_filled(img_rect, radius, Color32::from_white_alpha(16));
                let initial = card.title.chars().next().map(String::from).unwrap_or_default();
                ui.painter().text(img_rect.center(), Align2::CENTER_CENTER, initial, FontId::proportional(img_size / 3.0), muted);
            }
        }

        // Title (up to two lines) and subtitle.
        let wrap = rect.width() - 2.0 * pad;
        let mut job = egui::text::LayoutJob::simple(
            card.title.clone(),
            FontId::proportional(st.font_size.unwrap_or(14.0)),
            text_color,
            wrap,
        );
        job.wrap.max_rows = 2;
        job.halign = Align::Center;
        let galley = ui.painter().layout_job(job);
        let title_pos = pos2(rect.center().x, img_rect.bottom() + 10.0);
        let title_h = galley.size().y;
        ui.painter().galley(title_pos, galley, text_color);
        ui.painter()
            .with_clip_rect(Rect::from_min_size(pos2(rect.left() + pad, title_pos.y), vec2(wrap, 200.0)))
            .text(
                pos2(rect.center().x, title_pos.y + title_h + 3.0),
                Align2::CENTER_TOP,
                &card.subtitle,
                FontId::proportional(12.0),
                muted,
            );

        // The green play button of playlists and albums, shown while the pointer is on the card.
        let mut event = None;
        if (hover || self.spotube()) && !round {
            let play = th.style(&["card-play"], false);
            // Spotube keeps a smaller button on every card, Spotify shows one on hover.
            let r = if self.spotube() { 15.0 } else { 22.0 };
            let center = pos2(img_rect.right() - r - 6.0, img_rect.bottom() - r - 6.0);
            let play_rect = Rect::from_center_size(center, vec2(r * 2.0, r * 2.0));
            let play_resp = ui.interact(play_rect, ui.scope_id().with(("card play", idx)), Sense::click());
            let radius = if play_resp.hovered() { r + 2.0 } else { r };
            ui.painter().circle_filled(center, radius, play.background.map_or(Color32::GREEN, Fill::color));
            icons::paint(
                ui.painter(),
                Rect::from_center_size(center, vec2(r * 0.9, r * 0.9)),
                Icon::Play,
                play.color.unwrap_or(Color32::BLACK),
                true,
            );
            if play_resp.clicked() {
                event = Some(CardEvent::Play);
            }
        }
        if event.is_none() && resp.clicked() {
            event = Some(CardEvent::Open);
        }
        if let Some(subject) = Subject::from_card(card) {
            let (mut actions, mut intent) = (Vec::new(), None);
            resp.context_menu(|ui| self.subject_menu(ui, &subject, &mut actions, &mut intent));
            self.run(actions);
            if intent.is_some() {
                self.menu_intent = intent;
            }
        }
        event
    }

    /// A grid of cards for the playlists, albums or artists tab.
    fn draw_cards(&mut self, ui: &mut egui::Ui) {
        let items = cards(&self.app);
        let round = self.app.tab == Tab::Artists;
        if items.is_empty() {
            let text = if self.app.tab == Tab::Artists { "No followed artists yet" } else { "Loading..." };
            ui.label(rich(text, 14.0, self.theme.color(&["muted"], Color32::GRAY)));
            return;
        }
        let cols = self.card_columns(ui.available_width());
        let row_h = self.card_height();
        let n_rows = items.len().div_ceil(cols);
        let mut actions = Vec::new();
        ui.spacing_mut().item_spacing.y = CARD_GAP;
        let out = egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, row_h, n_rows, |ui, range| {
            for r in range.clone() {
                let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::hover());
                for c in 0..cols {
                    let idx = r * cols + c;
                    let Some(card) = items.get(idx) else { break };
                    let rect = self.card_rect(row, c);
                    match self.card(ui, rect, idx, card, round) {
                        Some(CardEvent::Open) if self.app.tab == Tab::Artists => {
                            self.open_artist_by_uri(&card.uri, &card.title, card.image.clone());
                        }
                        Some(CardEvent::Open) => {
                            actions.extend(self.app.select(idx));
                            actions.extend(self.app.activate());
                        }
                        Some(CardEvent::Play) => {
                            actions.extend(self.app.select(idx));
                            actions.push(Action::Play(PlayTarget::Context(card.uri.clone())));
                        }
                        None => {}
                    }
                }
            }
            range.end
        });
        // The last card that is on screen decides whether the next page is loaded.
        let last = (out.inner * cols).min(items.len()).saturating_sub(1);
        actions.extend(self.app.load_more_near(last));
        self.run(actions);
    }

    // ---- player bar ----

    /// The round play button used next to a playlist or album title.
    fn round_play_button(&self, ui: &mut egui::Ui, size: f32) -> egui::Response {
        let (rect, resp) = ui.allocate_exact_size(vec2(size, size), Sense::click());
        let st = self.theme.style(&["card-play"], resp.hovered());
        ui.painter().circle_filled(rect.center(), size / 2.0, st.background.map_or(Color32::GREEN, Fill::color));
        icons::paint(ui.painter(), rect.shrink(size * 0.28), Icon::Play, st.color.unwrap_or(Color32::BLACK), true);
        resp
    }

    fn icon_button(&self, ui: &mut egui::Ui, icon: Icon, size: f32, active: bool) -> egui::Response {
        let (rect, resp) = ui.allocate_exact_size(vec2(size + 2.0 * ICON_MARGIN, size + 2.0 * ICON_MARGIN), Sense::click());
        let classes: &[&str] = if active { &["icon", "active"] } else { &["icon"] };
        let color = self.theme.style(classes, resp.hovered()).color.unwrap_or(Color32::WHITE);
        icons::paint(ui.painter(), rect.shrink(ICON_MARGIN), icon, color, active);
        resp
    }

    fn draw_player(&mut self, ui: &mut egui::Ui) {
        let th = self.theme.clone();
        let st = th.style(&["player"], false);
        let rect = ui.max_rect();
        if let Some(bg) = st.background {
            paint_fill(ui.painter(), rect, 0.0, bg, None);
        }
        let w = rect.width();
        let pad = 18.0;
        if self.spotube() {
            let left = Rect::from_min_max(pos2(rect.left() + pad, rect.top()), pos2(rect.left() + w * 0.29, rect.bottom()));
            // Six icons below, and above them the slider of the same width with the speaker.
            let right_start = (rect.left() + w * 0.71).min(rect.right() - pad - 7.0 * (ICON_CELL + ICON_GAP));
            let right = Rect::from_min_max(pos2(right_start, rect.top()), pos2(rect.right() - pad, rect.bottom()));
            let center = centered_part(rect, w, right_start);
            ui.scope_builder(UiBuilder::new().max_rect(left), |ui| self.player_left(ui));
            ui.scope_builder(UiBuilder::new().max_rect(center), |ui| self.player_center_spotube(ui));
            ui.scope_builder(UiBuilder::new().max_rect(right), |ui| self.player_right_spotube(ui));
            return;
        }
        // The icons and the volume need their room: in a narrow window the controls in the
        // middle give way to them.
        let left = Rect::from_min_max(pos2(rect.left() + pad, rect.top()), pos2(rect.left() + w * 0.29, rect.bottom()));
        let right_start = (rect.left() + w * 0.71).min(rect.right() - pad - PLAYER_RIGHT_MIN);
        let right = Rect::from_min_max(pos2(right_start, rect.top()), pos2(rect.right() - pad, rect.bottom()));
        let center = centered_part(rect, w, right_start);
        ui.scope_builder(UiBuilder::new().max_rect(left), |ui| self.player_left(ui));
        ui.scope_builder(UiBuilder::new().max_rect(center), |ui| self.player_center(ui));
        ui.scope_builder(UiBuilder::new().max_rect(right), |ui| self.player_right(ui));
    }

    /// An icon that is on or off (shuffle, repeat): besides the color of the theme, which can
    /// be too close to the color of the others (a light cover, a pale accent), a dot under the
    /// icon says it is on.
    fn toggle_icon(&self, ui: &mut egui::Ui, icon: Icon, size: f32, on: bool, label: &str) -> egui::Response {
        let resp = self.icon_button(ui, icon, size, on).on_hover_text(label);
        if on {
            let color = self.theme.style(&["icon", "active"], resp.hovered()).color.unwrap_or(Color32::WHITE);
            ui.painter().circle_filled(pos2(resp.rect.center().x, resp.rect.bottom() - 1.0), 2.0, color);
        }
        resp
    }

    fn player_left(&mut self, ui: &mut egui::Ui) {
        let th = self.theme.clone();
        let text = th.color(&["player"], Color32::WHITE);
        let muted = th.color(&["muted"], Color32::GRAY);
        let mut actions = Vec::new();
        // Laid out by hand around the vertical middle of the bar, so the text and the
        // cover line up whether one or two lines of text are shown.
        let area = ui.max_rect();
        let mid = area.center().y;
        let cover = Rect::from_center_size(pos2(area.left() + 28.0, mid), vec2(56.0, 56.0));
        match &self.texture {
            Some((_, tex)) => {
                egui::Image::new(tex).corner_radius(corner(4.0, cover)).fit_to_exact_size(cover.size()).paint_at(ui, cover);
            }
            None => {
                ui.painter().rect_filled(cover, 4.0, Color32::from_white_alpha(18));
            }
        }
        if self.app.playing_dj() {
            dj_badge(ui.painter(), cover, 11.0, th.color(&["accent"], Color32::GREEN));
        }
        if self.app.current_track().is_some() {
            let resp = ui.interact(cover, ui.scope_id().with("player cover"), Sense::click()).on_hover_text("Now Playing");
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.clicked() {
                self.toggle_now(false);
            }
        }
        // The song name opens the album (or single, or EP) it is on, each artist name opens that
        // artist's page.
        let (name, artists, album) = match self.app.current_track() {
            Some(t) => (
                t.name.clone(),
                t.artists.iter().map(|a| (a.name.clone(), a.uri.clone())).collect::<Vec<_>>(),
                t.album.as_ref().and_then(|a| a.id.clone().map(|id| (id, a.name.clone(), a.uri.clone()))),
            ),
            None => ("Nothing is playing".into(), Vec::new(), None),
        };
        let text_x = area.left() + 68.0;
        let max_w = (area.width() - 68.0 - 44.0).clamp(40.0, 210.0);
        let name_galley = elided(ui.painter(), name, FontId::proportional(14.0), text, max_w);
        let name_w = name_galley.size().x.min(max_w);
        let clip = Rect::from_min_size(pos2(text_x, mid - 40.0), vec2(max_w, 80.0));
        let painter = ui.painter().with_clip_rect(clip);
        let name_y = if artists.is_empty() { mid } else { icon_line(area) };
        let name_rect = Rect::from_min_size(pos2(text_x, name_y - name_galley.size().y / 2.0), vec2(name_w, name_galley.size().y));
        let mut open_album = None;
        let song = album.as_ref().map(|_| ui.interact(name_rect, ui.scope_id().with("player song"), Sense::click()));
        if let Some(resp) = &song {
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                painter.hline(name_rect.x_range(), name_rect.bottom(), Stroke::new(1.0, text));
            }
            if resp.clicked() {
                open_album = album.clone();
            }
        }
        painter.galley(name_rect.min, name_galley, text);
        let mut open_artist = None;
        let mut x = text_x;
        let y = icon_line(area) + 20.0;
        for (i, (artist, _)) in artists.iter().enumerate() {
            if i > 0 {
                let comma = ui.painter().layout_no_wrap(", ".into(), FontId::proportional(12.0), muted);
                painter.galley(pos2(x, y - comma.size().y / 2.0), comma.clone(), muted);
                x += comma.size().x;
            }
            let galley = elided(ui.painter(), artist.clone(), FontId::proportional(12.0), muted, clip.right() - x);
            let rect = Rect::from_min_size(pos2(x, y - galley.size().y / 2.0), galley.size());
            let hit = rect.intersect(clip);
            let mut color = muted;
            if hit.width() > 1.0 {
                let resp = ui.interact(hit, ui.scope_id().with(("player artist", i)), Sense::click());
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    color = text;
                    painter.hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, text));
                }
                if resp.clicked() {
                    open_artist = Some(i);
                }
            }
            x += galley.size().x;
            painter.galley_with_override_text_color(rect.min, galley, color);
        }
        if self.app.current_track().is_some() && !self.spotube() {
            let liked = self.app.is_current_liked();
            let color = if liked { th.color(&["accent"], Color32::GREEN) } else { th.color(&["icon"], Color32::WHITE) };
            let heart = Rect::from_center_size(pos2(text_x + name_w + 24.0, icon_line(area)), vec2(30.0, 30.0));
            let resp = ui.interact(heart, ui.scope_id().with("heart"), Sense::click());
            icons::paint(ui.painter(), heart.shrink(5.0), Icon::Heart, if resp.hovered() && !liked { text } else { color }, liked);
            if resp.clicked() {
                actions.extend(self.app.toggle_like_current());
            }
        }
        self.run(actions);
        if let Some(i) = open_artist {
            let (name, uri) = artists[i].clone();
            self.open_artist_by_uri(&uri, &name, None);
        } else if let Some((id, name, uri)) = open_album {
            let image = self.app.current_track().and_then(|t| t.album.as_ref()).and_then(|a| image_url(&a.images));
            self.open_album_by_uri(id, name, uri, image);
        }
    }

    fn player_center(&mut self, ui: &mut egui::Ui) {
        let th = self.theme.clone();
        let mut actions = Vec::new();
        let playing = self.app.is_playing();
        let shuffle = self.app.playback.as_ref().and_then(|p| p.shuffle_state).unwrap_or(false);
        let repeat_on = self.app.playback.as_ref().and_then(|p| p.repeat_state.as_deref()).is_some_and(|r| r != "off");
        let repeat_one = self.app.playback.as_ref().and_then(|p| p.repeat_state.as_deref()) == Some("track");

        let area = ui.max_rect();
        let line = icon_line(area);
        // Two rows with fixed positions: the controls on the icon line, the position below.
        let controls = Rect::from_center_size(pos2(area.center().x, line), vec2(area.width(), 40.0));
        let position = Rect::from_center_size(pos2(area.center().x, line + 28.0), vec2(area.width().min(560.0), 18.0));
        let centered = egui::Layout::left_to_right(Align::Center);

        // The cells of shuffle, previous, the 40 px play button, next, repeat and four gaps of 8.
        let total = (22.0 + 2.0 * ICON_MARGIN) * 2.0 + (20.0 + 2.0 * ICON_MARGIN) * 2.0 + 40.0 + 4.0 * 8.0;
        let controls = Rect::from_center_size(controls.center(), vec2(total, 40.0));
        ui.scope_builder(UiBuilder::new().max_rect(controls).layout(centered), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if self.toggle_icon(ui, Icon::Shuffle, 22.0, shuffle, if shuffle { "Shuffle is on" } else { "Shuffle is off" }).clicked() {
                actions.extend(self.toggle_shuffle_and_refresh());
            }
            if self.icon_button(ui, Icon::Prev, 20.0, false).clicked() {
                actions.push(Action::Previous);
            }
            let (rect, resp) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::click());
            let bp = th.style(&["button-primary"], resp.hovered());
            // A small grow on hover makes the main button feel alive.
            let grow = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.12);
            let circle = Rect::from_center_size(rect.center(), rect.size() * (1.0 + 0.08 * grow));
            if let Some(bg) = bp.background {
                paint_fill(ui.painter(), circle, ROUND, bg, None);
            }
            if let Some(border) = bp.border_color {
                ui.painter().circle_stroke(circle.center(), circle.width() / 2.0 - 1.0, Stroke::new(1.5, border));
            }
            icons::paint(
                ui.painter(),
                circle.shrink(11.0),
                if playing { Icon::Pause } else { Icon::Play },
                bp.color.unwrap_or(Color32::WHITE),
                true,
            );
            if resp.clicked() {
                actions.extend(self.app.toggle_play());
            }
            if self.icon_button(ui, Icon::Next, 20.0, false).clicked() {
                actions.push(Action::Next);
            }
            if self.toggle_icon(ui, if repeat_one { Icon::RepeatOne } else { Icon::Repeat }, 22.0, repeat_on, if repeat_one { "Repeat the song" } else if repeat_on { "Repeat is on" } else { "Repeat is off" }).clicked() {
                actions.extend(self.cycle_repeat_and_refresh());
            }
        });

        // Position: time, slider, duration. The row stays when nothing plays.
        let duration = self.app.current_track().map_or(0, |t| t.duration_ms);
        let pos = self.app.progress_ms();
        let muted = th.color(&["muted"], Color32::GRAY);
        ui.scope_builder(UiBuilder::new().max_rect(position).layout(centered), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.add_sized(vec2(40.0, 16.0), egui::Label::new(rich(format_duration(pos), 12.0, muted)));
            let width = (ui.available_width() - 48.0).max(60.0);
            if let Some(v) = self.slider(ui, pos as f64, duration as f64, width)
                && duration > 0
            {
                actions.extend(self.app.seek_to(v as u64));
            }
            ui.add_sized(vec2(40.0, 16.0), egui::Label::new(rich(format_duration(duration), 12.0, muted)));
        });
        self.run(actions);
    }

    /// Spotube: the position slider on top with the times under its ends, the controls below.
    fn player_center_spotube(&mut self, ui: &mut egui::Ui) {
        let th = self.theme.clone();
        let mut actions = Vec::new();
        let playing = self.app.is_playing();
        let shuffle = self.app.playback.as_ref().and_then(|p| p.shuffle_state).unwrap_or(false);
        let repeat_on = self.app.playback.as_ref().and_then(|p| p.repeat_state.as_deref()).is_some_and(|r| r != "off");
        let repeat_one = self.app.playback.as_ref().and_then(|p| p.repeat_state.as_deref()) == Some("track");
        let area = ui.max_rect();
        let mid = area.center().y;
        let centered = egui::Layout::left_to_right(Align::Center);
        let width = area.width().min(560.0);

        let duration = self.app.current_track().map_or(0, |t| t.duration_ms);
        let pos = self.app.progress_ms();
        let muted = th.color(&["muted"], Color32::GRAY);
        let slider_row = Rect::from_center_size(pos2(area.center().x, mid - 20.0), vec2(width, 18.0));
        ui.scope_builder(UiBuilder::new().max_rect(slider_row).layout(centered), |ui| {
            if let Some(v) = self.slider(ui, pos as f64, duration as f64, width)
                && duration > 0
            {
                actions.extend(self.app.seek_to(v as u64));
            }
        });
        let times = FontId::proportional(11.0);
        let painter = ui.painter();
        painter.text(pos2(slider_row.left(), mid - 5.0), Align2::LEFT_CENTER, format_duration(pos), times.clone(), muted);
        painter.text(pos2(slider_row.right(), mid - 5.0), Align2::RIGHT_CENTER, format_duration(duration), times, muted);

        // The cells of shuffle, previous, the play icon, next, repeat and four gaps of 10.
        let total = (22.0 + 2.0 * ICON_MARGIN) * 2.0 + (20.0 + 2.0 * ICON_MARGIN) * 2.0 + (30.0 + 2.0 * ICON_MARGIN) + 4.0 * 10.0;
        let controls = Rect::from_center_size(pos2(area.center().x, mid + 19.0), vec2(total, 40.0));
        ui.scope_builder(UiBuilder::new().max_rect(controls).layout(centered), |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if self.toggle_icon(ui, Icon::Shuffle, 22.0, shuffle, if shuffle { "Shuffle is on" } else { "Shuffle is off" }).clicked() {
                actions.extend(self.toggle_shuffle_and_refresh());
            }
            if self.icon_button(ui, Icon::Prev, 20.0, false).clicked() {
                actions.push(Action::Previous);
            }
            if self.icon_button(ui, if playing { Icon::Pause } else { Icon::Play }, 30.0, false).clicked() {
                actions.extend(self.app.toggle_play());
            }
            if self.icon_button(ui, Icon::Next, 20.0, false).clicked() {
                actions.push(Action::Next);
            }
            if self.toggle_icon(ui, if repeat_one { Icon::RepeatOne } else { Icon::Repeat }, 22.0, repeat_on, if repeat_one { "Repeat the song" } else if repeat_on { "Repeat is on" } else { "Repeat is off" }).clicked() {
                actions.extend(self.cycle_repeat_and_refresh());
            }
        });
        self.run(actions);
    }

    /// The speaker next to the volume slider: mutes, and a second click brings the volume back.
    fn toggle_mute(&mut self) -> Vec<Action> {
        match self.app.volume() {
            Some(v) if v > 0 => {
                self.volume_before_mute = Some(v.min(100) as u8);
                self.app.set_volume_to(0)
            }
            Some(_) => {
                let back = self.volume_before_mute.take().filter(|v| *v > 0).unwrap_or_else(crate::webplayer::load_volume);
                self.app.set_volume_to(back.max(1))
            }
            None => Vec::new(),
        }
    }

    /// The speaker icon beside the slider, with the cross while the volume is 0.
    fn mute_button(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let muted = self.app.volume() == Some(0);
        let button = self.icon_button(ui, if muted { Icon::Muted } else { Icon::Volume }, 20.0, false);
        if button.on_hover_text(if muted { "Unmute" } else { "Mute" }).clicked() {
            actions.extend(self.toggle_mute());
        }
    }

    /// Spotube: the volume slider on top, queue, devices and the heart below.
    fn player_right_spotube(&mut self, ui: &mut egui::Ui) {
        let mut actions = Vec::new();
        let area = ui.max_rect();
        let mid = area.center().y;
        // The slider spans exactly the visible icons below it: each icon cell has a 4px
        // margin that is not painted, so the rail starts and ends at the glyph edges.
        let icons = if self.app.current_track().is_some() { 6.0 } else { 5.0 };
        let span = icons * ICON_CELL + (icons - 1.0) * ICON_GAP - 2.0 * ICON_MARGIN;
        let top = Rect::from_min_max(
            pos2(area.left(), mid - 20.0 - 9.0),
            pos2(area.right() - ICON_MARGIN, mid - 20.0 + 9.0),
        );
        ui.scope_builder(UiBuilder::new().max_rect(top).layout(egui::Layout::right_to_left(Align::Center)), |ui| {
            if let Some(vol) = self.app.volume()
                && let Some(v) = self.volume_slider(ui, vol, span.min(top.width()))
            {
                actions.extend(self.app.set_volume_to(v as u8));
            }
            if self.app.volume().is_some() {
                // The icon takes the free place left of the slider.
                self.mute_button(ui, &mut actions);
            }
        });
        let row = Rect::from_center_size(pos2(area.center().x, mid + 19.0), vec2(area.width(), 30.0));
        ui.scope_builder(UiBuilder::new().max_rect(row).layout(egui::Layout::right_to_left(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = ICON_GAP;
            if self.app.current_track().is_some() {
                let liked = self.app.is_current_liked();
                let heart = self.icon_button(ui, Icon::Heart, 20.0, liked);
                if heart.clicked() {
                    actions.extend(self.app.toggle_like_current());
                }
            }
            if self.icon_button(ui, Icon::Devices, 20.0, false).clicked() {
                actions.push(Action::LoadDevices);
            }
            let output = self.icon_button(ui, Icon::Output, 20.0, self.quick_is(Quick::Output)).on_hover_text("Audio output");
            if output.clicked() {
                self.toggle_quick(Quick::Output, output.rect);
            }
            let eq = self.icon_button(ui, Icon::Equalizer, 20.0, self.quick_is(Quick::Equalizer)).on_hover_text("Equalizer");
            if eq.clicked() {
                self.toggle_quick(Quick::Equalizer, eq.rect);
            }
            if self.icon_button(ui, Icon::Lyrics, 20.0, self.show_lyrics).clicked() {
                self.toggle_lyrics();
            }
            if self.icon_button(ui, Icon::Queue, 20.0, self.show_queue).clicked() {
                self.toggle_queue();
            }
        });
        self.run(actions);
    }

    fn player_right(&mut self, ui: &mut egui::Ui) {
        let mut actions = Vec::new();
        let area = ui.max_rect();
        // The icons sit in the middle of the bar, not on the line of the controls.
        let row = Rect::from_center_size(pos2(area.center().x, area.center().y), vec2(area.width(), 30.0));
        ui.scope_builder(UiBuilder::new().max_rect(row).layout(egui::Layout::right_to_left(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if let Some(vol) = self.app.volume() {
                // The slider gets what the number, the speaker and the five icons leave.
                let rest = 7.0 * ICON_CELL + 7.0 * 6.0;
                let slider = (ui.available_width() - rest).clamp(50.0, 110.0);
                self.volume_number(ui, vol);
                if let Some(v) = self.volume_slider(ui, vol, slider) {
                    actions.extend(self.app.set_volume_to(v as u8));
                }
                self.mute_button(ui, &mut actions);
            }
            if self.icon_button(ui, Icon::Devices, 20.0, false).clicked() {
                actions.push(Action::LoadDevices);
            }
            let output = self.icon_button(ui, Icon::Output, 20.0, self.quick_is(Quick::Output)).on_hover_text("Audio output");
            if output.clicked() {
                self.toggle_quick(Quick::Output, output.rect);
            }
            let eq = self.icon_button(ui, Icon::Equalizer, 20.0, self.quick_is(Quick::Equalizer)).on_hover_text("Equalizer");
            if eq.clicked() {
                self.toggle_quick(Quick::Equalizer, eq.rect);
            }
            if self.icon_button(ui, Icon::Lyrics, 20.0, self.show_lyrics).clicked() {
                self.toggle_lyrics();
            }
            if self.icon_button(ui, Icon::Queue, 20.0, self.show_queue).clicked() {
                self.toggle_queue();
            }
        });
        self.run(actions);
    }

    /// A thin slider drawn from the theme. Returns the new value when the user lets go
    /// of it or clicks on it.
    fn slider(&self, ui: &mut egui::Ui, value: f64, max: f64, width: f32) -> Option<f64> {
        self.slider_with_wheel(ui, value, max, width, None, false)
    }

    /// The volume slider: whole percents, the mouse wheel over it changes the volume by 5, and
    /// it answers while it is dragged (a few times a second) so the sound follows the knob.
    /// The percent shows above the knob while the pointer is on the slider.
    fn volume_slider(&self, ui: &mut egui::Ui, volume: u32, width: f32) -> Option<f64> {
        self.slider_with_wheel(ui, volume as f64, 100.0, width, Some(VOLUME_WHEEL_STEP), true)
    }

    /// The volume as a number next to the slider.
    fn volume_number(&self, ui: &mut egui::Ui, volume: u32) {
        let muted = self.theme.color(&["muted"], Color32::GRAY);
        let (rect, _) = ui.allocate_exact_size(vec2(26.0, 18.0), Sense::hover());
        ui.painter().text(rect.right_center(), Align2::RIGHT_CENTER, volume.min(100).to_string(), FontId::proportional(12.0), muted);
    }

    /// A slider that answers with its new value when it is clicked or let go. With `wheel`
    /// the wheel moves it by that much per notch while the pointer is over it. With `whole`
    /// it works in whole numbers, shows the number above the knob while the pointer is on it
    /// and also answers while it is dragged, at most every `LIVE_EVERY` seconds and only when
    /// the number changed.
    fn slider_with_wheel(&self, ui: &mut egui::Ui, value: f64, max: f64, width: f32, wheel: Option<f64>, whole: bool) -> Option<f64> {
        let (rect, resp) = ui.allocate_exact_size(vec2(width, 18.0), Sense::click_and_drag());
        if let Some(step) = wheel
            && resp.hovered()
        {
            let notch: f32 = ui.input(|i| i.events.iter().filter_map(|e| if let egui::Event::MouseWheel { delta, .. } = e { Some(delta.y) } else { None }).sum());
            if notch != 0.0 {
                return Some((value + step * f64::from(notch.signum())).clamp(0.0, max));
            }
        }
        let mut shown = value.clamp(0.0, max);
        let interacting = resp.dragged() || resp.drag_stopped() || resp.clicked();
        if interacting && let Some(p) = ui.input(|i| i.pointer.latest_pos()) {
            let t = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64;
            shown = t * max;
        }
        if whole {
            shown = shown.round();
        }
        // While it is dragged: an answer when the number changed, not more often than that.
        let mut live = None;
        if whole && resp.dragged() && !resp.drag_stopped() {
            let now = ui.input(|i| i.time);
            let sent: Option<(f64, f64)> = ui.data(|d| d.get_temp(resp.id));
            if sent.is_none_or(|(v, at)| v != shown && now - at >= LIVE_EVERY) {
                ui.data_mut(|d| d.insert_temp(resp.id, (shown, now)));
                live = Some(shown);
            }
        } else if resp.drag_stopped() {
            ui.data_mut(|d| d.remove_temp::<(f64, f64)>(resp.id));
        }
        let th = &self.theme;
        let hover = resp.hovered() || resp.dragged();
        if hover {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        // The rail lies on whole pixels, so its edges stay sharp, and it is a pill: the ends
        // are half circles.
        let ppp = ui.ctx().pixels_per_point();
        let snap = |v: f32| (v * ppp).round() / ppp;
        let height = (4.0 * ppp).round() / ppp;
        let rail = Rect::from_min_size(pos2(snap(rect.left()), snap(rect.center().y - height / 2.0)), vec2(snap(rect.width()), height));
        let radius = height / 2.0;
        let painter = ui.painter();
        if let Some(bg) = th.style(&["slider"], false).background {
            paint_fill(painter, rail, radius, bg, None);
        }
        let frac = if max > 0.0 { (shown / max) as f32 } else { 0.0 };
        // Never narrower than its own height, so that a small value still shows as a round dot.
        let fill_width = if frac > 0.0 { (rail.width() * frac).max(height) } else { 0.0 };
        let fill = Rect::from_min_size(rail.min, vec2(fill_width, rail.height()));
        if fill_width > 0.0
            && let Some(bg) = th.style(&["slider-fill"], hover).background
        {
            paint_fill(painter, fill, radius, bg, None);
        }
        // The knob grows out of the end of the fill when the pointer comes near.
        let show = ui.ctx().animate_bool_with_time(resp.id.with("knob"), hover || self.spotube(), 0.12);
        if show > 0.01 {
            let knob = th.style(&["slider-knob"], false).background.map_or(Color32::WHITE, Fill::color);
            let center = pos2(fill.right().max(rail.left() + radius), rail.center().y);
            painter.circle_filled(center + vec2(0.0, 1.0), 7.0 * show, Color32::from_black_alpha((60.0 * show) as u8));
            painter.circle_filled(center, 6.0 * show, knob);
        }
        if whole && hover {
            // On its own layer, so the slider's small box does not cut it off.
            let layer = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, resp.id.with("readout")));
            let center = pos2(fill.right().max(rail.left() + radius), rail.center().y);
            let at = pos2(center.x, rail.top() - 17.0);
            let galley = layer.layout_no_wrap(format!("{}", shown as u32), FontId::proportional(12.0), Color32::WHITE);
            let bubble = Rect::from_center_size(at, galley.size() + vec2(12.0, 6.0));
            layer.rect_filled(bubble, 6.0, Color32::from_black_alpha(215));
            layer.galley(bubble.center() - galley.size() / 2.0, galley, Color32::WHITE);
        }
        (resp.drag_stopped() || resp.clicked()).then_some(shown).or(live)
    }

    // ---- popups ----

    /// Opens the settings page, or closes it when it is open.
    fn toggle_settings(&mut self) {
        let open = !self.show_settings;
        self.close_overlays();
        self.show_settings = open;
        self.confirm_logout = false;
    }

    /// The settings as a page that replaces the content and scrolls.
    fn draw_settings(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let mut chosen = None;
        let mut accent_choice: Option<Option<Color32>> = None;
        let title = self.theme.style(&["title"], false);
        let inner = rect.shrink2(vec2(self.theme.style(&["content"], false).padding.unwrap_or(28.0), 20.0));
        ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
            ui.label(rich("Settings", title.font_size.unwrap_or(30.0), title.color.unwrap_or(Color32::WHITE)));
            ui.add_space(10.0);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.set_max_width(760.0);
                self.draw_account_settings(ui);
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(4.0);
                ui.label(rich("Theme", 15.0, ui.visuals().strong_text_color()));
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    for (i, source) in self.sources.iter().enumerate() {
                        let label = if source.path.is_some() { format!("{} (file)", source.name) } else { source.name.clone() };
                        if ui.selectable_label(i == self.source, label).clicked() {
                            chosen = Some(i);
                        }
                    }
                });
                match theme::user_dir() {
                    Some(dir) => ui.label(rich(format!("Own themes: {}", dir.display()), 12.0, Color32::GRAY)),
                    None => ui.label(rich("No config directory for own themes", 12.0, Color32::GRAY)),
                };
                if ui.button("Import a theme from a link...").clicked() {
                    self.open_theme_import();
                }
                if !self.theme.warnings.is_empty() {
                    ui.label(rich(format!("{} warnings, see the console", self.theme.warnings.len()), 12.0, Color32::LIGHT_RED));
                }
                ui.add_space(8.0);
                self.draw_update_settings(ui);
                ui.add_space(8.0);
                self.draw_site_settings(ui);
                ui.add_space(8.0);
                let mut keep = self.keep_in_tray;
                if tray::AVAILABLE
                    && ui.checkbox(&mut keep, "Keep playing in the tray when the window closes").on_hover_text("The window hides and the icon in the tray brings it back. Quit is in the menu of the icon.").changed()
                {
                    self.keep_in_tray = keep;
                    tray::save_keep(keep);
                }
                let mut songs = self.toast_songs;
                if tray::AVAILABLE
                    && ui.checkbox(&mut songs, "Show a notice for each new song while the window is hidden").changed()
                {
                    self.toast_songs = songs;
                    tray::save_song_toast(songs);
                }
                ui.add_space(8.0);
                let mut notify = self.notify_releases;
                let hint = "A notice, also from Windows, when an artist you follow has a new release. It is checked once a day.";
                if ui.checkbox(&mut notify, "Notify about new releases").on_hover_text(hint).changed() {
                    self.notify_releases = notify;
                    if !cfg!(test) {
                        release_radar::set_notify(notify);
                    }
                }
                ui.add_space(8.0);
                ui.label(rich("Accent color", 15.0, ui.visuals().strong_text_color()));
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    for (name, color) in ACCENT_CHOICES {
                        let (rect, resp) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
                        ui.painter().circle_filled(rect.center(), 10.0, color);
                        if self.accent == Some(color) {
                            ui.painter().circle_stroke(rect.center(), 12.0, Stroke::new(2.0, ui.visuals().strong_text_color()));
                        }
                        if resp.on_hover_text(name).clicked() {
                            accent_choice = Some(Some(color));
                        }
                    }
                    let mut rgb = self.accent.map_or([30, 144, 255], |c| [c.r(), c.g(), c.b()]);
                    if ui.color_edit_button_srgb(&mut rgb).on_hover_text("Pick any color").changed() {
                        accent_choice = Some(Some(Color32::from_rgb(rgb[0], rgb[1], rgb[2])));
                    }
                    if ui.selectable_label(self.accent.is_none(), "Theme color").clicked() {
                        accent_choice = Some(None);
                    }
                });
                ui.add_space(4.0);
                let mut follow = self.cover_colors_on;
                let hint = "The page backgrounds take the color of the cover of the playing song, and so does the accent when it is the theme color";
                if ui.checkbox(&mut follow, "Colors from the cover").on_hover_text(hint).changed() {
                    self.cover_colors_on = follow;
                    save_cover_colors(follow);
                    self.set_theme(self.source);
                }
                // Only worth asking when there is a color of your own and a cover that could replace it.
                if self.cover_colors_active() && self.accent.is_some() {
                    let mut replace = self.cover_accent_on;
                    let hint = "The color of the cover replaces your accent color while a song with a colorful cover plays";
                    if ui.checkbox(&mut replace, "Accent color from the cover too").on_hover_text(hint).changed() {
                        self.cover_accent_on = replace;
                        save_cover_accent(replace);
                        self.set_theme(self.source);
                    }
                }
                ui.add_space(8.0);
                self.draw_plugin_settings(ui);
                ui.add_space(8.0);
                self.draw_player_hint(ui);
                self.draw_output_settings(ui);
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(4.0);
                ui.label(rich("Equalizer", 15.0, ui.visuals().strong_text_color()));
                ui.add_space(4.0);
                self.draw_equalizer(ui);
                ui.add_space(24.0);
            });
        });
        if let Some(i) = chosen {
            self.set_theme(i);
            save_theme(&self.sources[i].name);
        }
        if let Some(accent) = accent_choice {
            self.accent = accent;
            self.set_theme(self.source);
            save_accent(accent);
        }
    }

    fn draw_picker(&mut self, ctx: &egui::Context) {
        let Some(picker) = &self.app.picker else { return };
        let devices: Vec<_> = picker
            .devices
            .iter()
            .map(|d| (d.name.clone(), d.kind.clone(), d.is_active))
            .collect();
        let mut chosen = None;
        let mut close = false;
        egui::Window::new("Playback device")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                for (i, (name, kind, active)) in devices.iter().enumerate() {
                    let mark = if *active { "  (active)" } else { "" };
                    if ui.selectable_label(*active, format!("{name}  [{kind}]{mark}")).clicked() {
                        chosen = Some(i);
                    }
                }
                ui.separator();
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
        if let Some(i) = chosen {
            let actions = self.app.choose_device(i);
            self.run(actions);
        } else if close {
            self.app.close_picker();
        }
    }
}

/// Downloads and decodes a card image in the background. A failure is reported as `image: None`.
/// Keyboard shortcuts for the player: Space plays and pauses, Ctrl with left or right
/// skips, Ctrl with up or down changes the volume. `pressed(key, command)` tells whether the
/// key went down in this frame with (or without) the command key held.
fn shortcut_actions(app: &mut App, pressed: &dyn Fn(egui::Key, bool) -> bool) -> Vec<Action> {
    let mut actions = Vec::new();
    if pressed(egui::Key::Space, false) {
        actions.extend(app.toggle_play());
    }
    if pressed(egui::Key::ArrowRight, true) {
        actions.push(Action::Next);
    }
    if pressed(egui::Key::ArrowLeft, true) {
        actions.push(Action::Previous);
    }
    for (key, step) in [(egui::Key::ArrowUp, 5i32), (egui::Key::ArrowDown, -5)] {
        if pressed(key, true)
            && let Some(volume) = app.volume()
        {
            actions.extend(app.set_volume_to((volume as i32 + step).clamp(0, 100) as u8));
        }
    }
    actions
}

/// Width of the number column of a track row, where the hover play icon sits.
const TRACK_PLAY_ZONE: f32 = 52.0;

/// Icon buttons in the player bar: 20px glyph, 4px unpainted margin on each side, 6px gap.
/// How much one notch of the mouse wheel over the volume slider changes the volume.
const VOLUME_WHEEL_STEP: f64 = 5.0;
/// How often (seconds) a dragged volume slider tells the volume. Spotify limits the app, so
/// the sound follows the knob a few times a second, and the last value always comes at the end.
const LIVE_EVERY: f64 = 0.2;
const ICON_MARGIN: f32 = 4.0;
const ICON_CELL: f32 = 20.0 + 2.0 * ICON_MARGIN;
const ICON_GAP: f32 = 6.0;
/// The least width of the right side of the player bar: five icons, the speaker, a short
/// volume slider and its number.
const PLAYER_RIGHT_MIN: f32 = 296.0;
const TOAST_SECS: f32 = 4.0;
const TOAST_ERROR_SECS: f32 = 8.0;

/// The middle part of the player bar: always centered on the middle of the window, so the
/// controls sit in the middle in every size. It is as wide as 40 % of the bar, and narrower
/// when the right side needs the room (then it shrinks on both sides, it does not move).
fn centered_part(bar: Rect, width: f32, right_start: f32) -> Rect {
    let cx = bar.center().x;
    let half = (width * 0.20).min(right_start - 8.0 - cx).max(0.0);
    Rect::from_min_max(pos2(cx - half, bar.top()), pos2(cx + half, bar.bottom()))
}

/// A thin line across the sidebar that sets one group of entries apart from the next.
fn divider(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(rect.left() + 16.0..=rect.right() - 16.0, rect.center().y, Stroke::new(1.0, Color32::from_white_alpha(22)));
}

/// The horizontal line the controls of the player bar sit on: a little above the bar's
/// middle, because the position slider takes the space below them.
fn icon_line(bar: Rect) -> f32 {
    bar.center().y - 9.0
}

fn build_player_view(frame: &eframe::Frame, url: &str) -> std::result::Result<wry::WebView, String> {
    use wry::{WebViewBuilder, dpi::{LogicalPosition, LogicalSize}, WebContext};
    #[cfg(windows)]
    use wry::WebViewBuilderExtWindows;
    let data_dir = dirs::config_dir().map(|d| d.join("cr1tify").join("webplayer-profile"));
    // The context must outlive the view; one per process is enough.
    let context = Box::leak(Box::new(WebContext::new(data_dir)));
    let builder = WebViewBuilder::new_with_web_context(context)
        .with_url(url)
        .with_initialization_script(crate::webplayer::hook_script(&format!("{url}status"), &format!("{url}eq")))
        // The page reads the names of the audio outputs, which the engine only shows to a page
        // that has had the microphone. It never records: the stream is stopped right away.
        .with_permission_handler(|kind| match kind {
            wry::PermissionKind::Microphone => wry::PermissionResponse::Allow,
            _ => wry::PermissionResponse::Default,
        })
        .with_bounds(wry::Rect {
            position: LogicalPosition::new(0, 0).into(),
            size: LogicalSize::new(1, 1).into(),
        });
    // Without this the browser engine refuses to start audio without a click.
    #[cfg(windows)]
    let builder = builder.with_additional_browser_args(
        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --autoplay-policy=no-user-gesture-required",
    );
    builder.build_as_child(frame).map_err(|e| e.to_string())
}

fn spawn_thumb_load(client: Arc<Client>, tx: mpsc::UnboundedSender<Msg>, url: String) {
    tokio::spawn(async move {
        let image = match client.download_image(&url).await {
            Ok(bytes) => tokio::task::spawn_blocking(move || tui::cover::decode(&bytes, tui::cover::THUMB_SIZE))
                .await
                .ok()
                .flatten(),
            Err(_) => None,
        };
        let _ = tx.send(Msg::Thumb { url, image });
    });
}

impl eframe::App for GuiApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.tray_logic(ctx);
        let dj = self.app.playing_dj();
        let playback = self.app.playback.as_ref();
        let playing = playback.is_some_and(|p| p.is_playing);
        let item = playback.and_then(|p| p.item.as_ref());
        let artists = item.map(|t| t.artist_names()).unwrap_or_default();
        let song = item.map(|t| (t.id.as_deref().unwrap_or(&t.uri), t.name.as_str(), artists.as_str()));
        self.dj_voice.observe(dj, playing, song);
        if let Some(volume) = self.dj_voice.duck_volume(self.app.volume()) {
            let actions = self.app.set_volume_to(volume);
            self.run(actions);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.in_tray = false;
        self.start_player_view(frame);
        self.start_site_view(frame, ui.ctx());
        self.draw(ui);
    }

    fn on_exit(&mut self) {
        tray::remove();
        // The song that plays when the window closes still counts.
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let entry = self.history_tracker.finish(now);
        self.store_play(entry);
        self.plugins.host.stop_all();
        // After a logout the program starts again, and its first window is the login.
        if self.relaunch
            && let Ok(exe) = std::env::current_exe()
        {
            let _ = std::process::Command::new(exe).args(std::env::args_os().skip(1)).spawn();
        }
    }
}

#[cfg(test)]
mod tests {
    use image::{Rgb, RgbImage};

    use super::*;
    use crate::{
        models::{Album, Artist, Device, Image, Playlist, PlaylistOwner, PlaylistTracksRef, Queue},
        tui::app::tests_support::{playing_state, track},
    };

    fn image(width: u32) -> Image {
        Image { url: format!("https://img/{width}"), width: Some(width), height: Some(width) }
    }

    fn album(n: &str) -> Album {
        Album {
            id: Some(n.into()),
            name: format!("Album {n}"),
            uri: format!("spotify:album:{n}"),
            artists: vec![Artist {
                id: None,
                name: "Daft Punk".into(),
                uri: String::new(),
                genres: Vec::new(),
                images: Vec::new(),
            }],
            release_date: Some("2013-05-17".into()),
            total_tracks: Some(13),
            album_type: None,
            images: vec![image(640), image(300), image(64)],
        }
    }

    fn playlist(n: &str) -> Playlist {
        Playlist {
            id: Some(n.into()),
            name: format!("PL {n}"),
            uri: format!("spotify:playlist:{n}"),
            description: None,
            owner: Some(PlaylistOwner { id: "o".into(), display_name: Some("Pascal".into()) }),
            tracks: Some(PlaylistTracksRef { total: 42 }),
            images: vec![image(300)],
        }
    }

    #[test]
    fn sections_group_the_tabs_like_the_sidebar() {
        assert_eq!(section(Tab::Playing), Section::Home);
        assert_eq!(section(Tab::Queue), Section::Home);
        assert_eq!(section(Tab::Search), Section::Search);
        for tab in [Tab::Playlists, Tab::Albums, Tab::Liked, Tab::Artists] {
            assert_eq!(section(tab), Section::Library);
        }
        // Every tab can be reached from the strip of its section, except the search tab (the
        // field in the title bar) and the queue (a panel at the right edge).
        for tab in Tab::ALL.into_iter().filter(|t| !matches!(t, Tab::Search | Tab::Queue)) {
            assert!(section_tabs(section(tab)).iter().any(|(t, _)| *t == tab), "{tab:?}");
        }
        assert!(section_tabs(Section::Search).is_empty());
    }

    #[test]
    fn a_filter_finds_title_artist_and_album_in_any_case() {
        let row = Row {
            title: "Give It All".into(),
            detail: "Rise Against, Someone".into(),
            extra: "2:50".into(),
            uri: "spotify:track:g".into(),
            image: None,
            artists: Vec::new(),
            album: Some(("a".into(), "Siren Song".into(), "spotify:album:a".into())),
        };
        assert!(row.matches(""));
        assert!(row.matches("give it"));
        assert!(row.matches("rise against"));
        assert!(row.matches("siren"));
        assert!(!row.matches("zzz"));
    }

    #[test]
    fn a_wide_track_list_has_an_album_column() {
        let wide = track_columns(900.0, 100.0, 80.0, true);
        let album = wide.album.expect("room for the album");
        // The columns follow each other and end before the reserved space.
        assert!(wide.title.0 + wide.title.1 <= wide.artist.0);
        assert!(wide.artist.0 + wide.artist.1 <= album.0);
        assert!(album.0 + album.1 <= 900.0 - 80.0);
        // A narrow list and a list without albums give the room to title and artist.
        for columns in [track_columns(560.0, 100.0, 80.0, true), track_columns(900.0, 100.0, 80.0, false)] {
            assert_eq!(columns.album, None);
            assert!(columns.artist.0 > columns.title.0 + columns.title.1);
        }
        assert_eq!(track_columns(50.0, 100.0, 80.0, true).title.1, 0.0);
    }

    #[tokio::test]
    async fn the_cover_leaves_a_picked_accent_alone() {
        let mut gui = gui();
        let green = Color32::from_rgb(10, 200, 10);
        gui.cover_colors_on = true;
        gui.cover_palette = Some(("url".into(), cover_colors::Palette { tint: Color32::BLACK, accent: green }));
        assert_eq!(gui.effective_accent(), Some(DEFAULT_ACCENT));
        gui.cover_accent_on = true;
        assert_eq!(gui.effective_accent(), Some(green));
        // Without a color of your own ("Theme color") the cover's is used as before.
        gui.cover_accent_on = false;
        gui.accent = None;
        assert_eq!(gui.effective_accent(), Some(green));
    }

    #[test]
    fn track_rows_describe_the_lists() {
        let mut app = App::new();
        assert!(rows(&app).is_empty());
        app.tab = Tab::Liked;
        app.apply(Msg::Liked { tracks: vec![track("x")], total: 1, offset: 1, append: false });
        assert_eq!(
            rows(&app),
            vec![Row {
                title: "x".into(),
                detail: String::new(),
                extra: "3:20".into(),
                uri: "spotify:track:x".into(),
                image: None,
                artists: Vec::new(),
                album: None,
            }]
        );
        app.tab = Tab::Queue;
        app.apply(Msg::Queue(Queue { currently_playing: None, queue: vec![track("q1"), track("q2")] }));
        assert_eq!(rows(&app).len(), 2);
        app.tab = Tab::Search;
        app.apply(Msg::SearchResults { tracks: vec![track("s")], albums: Vec::new(), artists: Vec::new() });
        assert_eq!(rows(&app)[0].title, "s");
        // Tabs with cards have no track rows.
        app.tab = Tab::Albums;
        assert!(rows(&app).is_empty());
    }

    #[test]
    fn cards_carry_title_subtitle_and_the_right_image() {
        let mut app = App::new();
        app.tab = Tab::Albums;
        app.apply(Msg::Albums { albums: vec![album("1")], total: 1, offset: 1, append: false });
        // 300 is the smallest image that is at least 160 wide.
        assert_eq!(
            cards(&app),
            vec![Card {
                title: "Album 1".into(),
                subtitle: "2013 \u{b7} Daft Punk".into(),
                uri: "spotify:album:1".into(),
                image: Some("https://img/300".into()),
            }]
        );
        app.tab = Tab::Playlists;
        app.apply(Msg::Playlists(vec![playlist("p")]));
        let c = cards(&app);
        assert_eq!(c[0].subtitle, "By Pascal");
        assert_eq!(c[0].image.as_deref(), Some("https://img/300"));
        assert_eq!(playlist_cards(&app), c);
        app.tab = Tab::Artists;
        app.apply(Msg::Artists {
            artists: vec![Artist { id: None, name: "A".into(), uri: "spotify:artist:a".into(), genres: vec![], images: vec![] }],
            total: 1,
            next: None,
            append: false,
        });
        let c = cards(&app);
        assert_eq!((c[0].subtitle.as_str(), c[0].image.clone()), ("Artist", None));
        app.tab = Tab::Liked;
        assert!(cards(&app).is_empty());
    }

    #[test]
    fn an_opened_playlist_shows_tracks_instead_of_cards() {
        let mut app = App::new();
        app.tab = Tab::Playlists;
        app.apply(Msg::Playlists(vec![playlist("p")]));
        app.apply(Msg::DetailTracks {
            tab: Tab::Playlists,
            name: "PL p".into(),
            uri: "spotify:playlist:p".into(),
            tracks: vec![track("t1"), track("t2")],
            total: 2,
            offset: 2,
            append: false,
        });
        assert_eq!(rows(&app).len(), 2);
        assert!(cards(&app).is_empty());
        app.go_back();
        assert!(rows(&app).is_empty());
        assert_eq!(cards(&app).len(), 1);
    }

    #[tokio::test]
    async fn a_playlist_of_the_sidebar_opens_even_when_another_one_is_open() {
        let mut gui = gui();
        gui.app.tab = Tab::Playlists;
        gui.app.apply(Msg::Playlists(vec![playlist("a"), playlist("b")]));
        gui.app.apply(Msg::DetailTracks {
            tab: Tab::Playlists,
            name: "PL a".into(),
            uri: "spotify:playlist:a".into(),
            tracks: vec![track("t1"), track("t2")],
            total: 2,
            offset: 2,
            append: false,
        });
        assert!(gui.app.detail_view().is_some());
        // The click on the other playlist asks for that playlist and plays nothing.
        let actions = gui.open_playlist(1);
        assert!(gui.app.detail_view().is_none());
        assert!(matches!(actions.as_slice(), [Action::LoadPlaylist { uri, .. }] if uri == "spotify:playlist:b"), "{actions:?}");
    }

    #[test]
    fn color_image_keeps_size_and_pixels() {
        let mut img = RgbImage::new(3, 2);
        img.put_pixel(2, 1, Rgb([10, 20, 30]));
        let c = color_image(&img);
        assert_eq!(c.resolution(), [3, 2]);
        assert_eq!(c.pixels()[5], Color32::from_rgb(10, 20, 30));
    }

    #[test]
    fn translucent_colors_are_laid_over_the_background() {
        let bg = Color32::from_rgb(100, 100, 100);
        assert_eq!(over(bg, Color32::from_rgba_unmultiplied(200, 200, 200, 0)), bg);
        assert_eq!(over(bg, Color32::from_rgb(200, 0, 0)), Color32::from_rgb(200, 0, 0));
        let half = over(Color32::BLACK, Color32::from_rgba_unmultiplied(255, 255, 255, 128));
        assert!((127..=129).contains(&half.r()), "{half:?}");
        assert!(luminance(Color32::WHITE) > 250.0 && luminance(Color32::BLACK) < 1.0);
    }

    #[test]
    fn corners_are_clamped_to_the_element() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(40.0, 20.0));
        assert_eq!(corner(ROUND, rect), CornerRadius::same(10));
        assert_eq!(corner(4.0, rect), CornerRadius::same(4));
        assert_eq!(corner(-3.0, rect), CornerRadius::same(0));
    }

    #[test]
    fn a_theme_name_or_a_css_file_picks_the_theme() {
        let mut sources = theme::available(None);
        assert_eq!(pick_source(&mut sources, "daylight"), Some(1));
        assert_eq!(pick_source(&mut sources, "no such theme"), None);
        let path = std::env::temp_dir().join(format!("cr1tify-pick-{}.css", std::process::id()));
        std::fs::write(&path, ".a { color: #fff; }").unwrap();
        let i = pick_source(&mut sources, path.to_str().unwrap()).unwrap();
        assert_eq!(sources[i].path.as_deref(), Some(path.as_path()));
        assert_eq!(sources.len(), theme::BUILTIN.len() + 1);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn keyboard_shortcuts_control_the_player() {
        let mut app = App::new();
        app.apply(Msg::Playback(Some(playing_state())));
        let only = |key: egui::Key, command: bool| move |k: egui::Key, c: bool| k == key && c == command;
        assert_eq!(shortcut_actions(&mut app, &only(egui::Key::ArrowRight, true)), vec![Action::Next]);
        assert_eq!(shortcut_actions(&mut app, &only(egui::Key::ArrowLeft, true)), vec![Action::Previous]);
        // Arrows without Ctrl and an unrelated key do nothing.
        assert!(shortcut_actions(&mut app, &only(egui::Key::ArrowRight, false)).is_empty());
        assert!(shortcut_actions(&mut app, &only(egui::Key::A, true)).is_empty());
        assert!(!shortcut_actions(&mut app, &only(egui::Key::Space, false)).is_empty());
        let before = app.volume().expect("the test state has a device with a volume");
        let up = shortcut_actions(&mut app, &only(egui::Key::ArrowUp, true));
        assert_eq!(up.len(), 1);
        assert_eq!(app.volume(), Some((before + 5).min(100)));
    }

    #[test]
    fn the_player_controls_stay_in_the_middle_of_the_window_in_every_size() {
        for width in [700.0f32, 900.0, 1000.0, 1100.0, 1400.0, 1920.0] {
            let bar = Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 90.0));
            let right_start = (width * 0.71).min(width - 18.0 - PLAYER_RIGHT_MIN);
            let part = centered_part(bar, width, right_start);
            assert!((part.center().x - width / 2.0).abs() < 0.01, "width {width}: the middle part is off center");
            assert!(part.right() <= right_start, "width {width}: the middle part runs into the right side");
        }
    }

    #[tokio::test]
    async fn the_wheel_over_the_volume_slider_changes_the_volume_by_five() {
        let ctx = egui::Context::default();
        let gui = gui();
        let at = pos2(60.0, 20.0);
        // Returns what the slider answered in a frame with these events.
        let frame_with = |events: Vec<egui::Event>| -> Option<f64> {
            let mut answer = None;
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(300.0, 100.0))), events, ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| {
                answer = gui.volume_slider(ui, 40, 110.0);
            });
            output.textures_delta.clear();
            answer
        };
        let wheel = |y: f32| egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta: vec2(0.0, y), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: egui::Modifiers::NONE };
        // The pointer has to be over the slider first, then the wheel moves it.
        assert_eq!(frame_with(vec![egui::Event::PointerMoved(at)]), None);
        assert_eq!(frame_with(vec![wheel(1.0)]), Some(45.0));
        assert_eq!(frame_with(vec![wheel(-1.0)]), Some(35.0));
        // Away from the slider the wheel does nothing.
        assert_eq!(frame_with(vec![egui::Event::PointerMoved(pos2(280.0, 90.0))]), None);
        assert_eq!(frame_with(vec![wheel(1.0)]), None);
    }

    #[tokio::test]
    async fn the_volume_slider_works_in_whole_percents_and_follows_the_knob_while_it_is_dragged() {
        let ctx = egui::Context::default();
        let gui = gui();
        let left = std::cell::Cell::new(0.0f32);
        let frame_at = |time: f64, events: Vec<egui::Event>| -> Option<f64> {
            let mut answer = None;
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(300.0, 100.0))), time: Some(time), events, ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| {
                left.set(ui.cursor().left());
                answer = gui.volume_slider(ui, 40, 110.0);
            });
            output.textures_delta.clear();
            answer
        };
        let press = |pos: egui::Pos2, pressed: bool| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        // Where the pointer has to be for a percent: the rail is 110 px wide.
        let x = |percent: f32| pos2(left.get() + 110.0 * percent / 100.0, 10.0);
        frame_at(0.0, vec![]);
        frame_at(0.01, vec![egui::Event::PointerMoved(x(40.0))]);
        assert_eq!(frame_at(0.02, vec![press(x(40.0), true)]), None, "nothing happens when the button goes down");
        // The drag has started: the first number is told at once, a whole number.
        let first = frame_at(0.05, vec![egui::Event::PointerMoved(x(60.4))]).expect("the first number of the drag");
        assert_eq!(first, first.round());
        assert!((first - 60.0).abs() <= 1.0, "{first}");
        // A new number right away is held back, the same number later is not told again.
        assert_eq!(frame_at(0.10, vec![egui::Event::PointerMoved(x(70.0))]), None);
        assert_eq!(frame_at(0.50, vec![egui::Event::PointerMoved(x(70.0))]).map(f64::round), Some(70.0));
        assert_eq!(frame_at(0.90, vec![egui::Event::PointerMoved(x(70.0))]), None);
        // Letting go tells the last number, and 100 is reachable at the very end.
        assert_eq!(frame_at(0.95, vec![egui::Event::PointerMoved(x(120.0)), press(x(120.0), false)]), Some(100.0));
    }

    #[tokio::test]
    async fn the_settings_offer_an_own_client_id_and_only_switch_after_the_question() {
        let ctx = egui::Context::default();
        let mut gui = gui();
        fill(&mut gui);
        gui.show_settings = true;
        frame(&mut gui, &ctx);
        let own = "0123456789abcdef0123456789abcdef".to_owned();
        gui.client_id_input = own.clone();
        frame(&mut gui, &ctx);
        // The question for an own ID and for the one of the build both draw.
        gui.client_id_action = Some(Some(own.clone()));
        frame(&mut gui, &ctx);
        gui.client_id_action = Some(None);
        frame(&mut gui, &ctx);
        assert!(gui.client_id_switch.is_none() && !gui.relaunch, "nothing happens before the yes");
        // A window without a saved login cannot switch, and says so instead of closing.
        gui.client_id_switch = Some(Some(own));
        frame(&mut gui, &ctx);
        assert!(!gui.relaunch);
        assert!(gui.app.status.as_ref().is_some_and(|s| s.error && s.text.contains("Cannot switch the Client ID")), "{:?}", gui.app.status);
    }

    #[tokio::test]
    async fn the_sleep_timer_pauses_when_its_time_is_up() {
        let ctx = egui::Context::default();
        let mut gui = gui();
        gui.app.apply(Msg::Playback(Some(playing_state())));
        let titles = |gui: &GuiApp| gui.palette_entries().into_iter().map(|e| e.title).collect::<Vec<_>>();
        assert!(titles(&gui).iter().any(|t| t == "Sleep timer: pause in 30 minutes"));
        gui.run_command(palette_view::Cmd::Sleep(30));
        assert!(gui.sleep_at.is_some());
        assert!(titles(&gui).iter().any(|t| t.starts_with("Sleep timer: turn off")));
        assert!(!titles(&gui).iter().any(|t| t.starts_with("Sleep timer: pause in")));
        // Not yet: nothing happens.
        gui.pump(&ctx);
        assert!(gui.sleep_at.is_some());
        gui.sleep_at = Some(Instant::now());
        gui.pump(&ctx);
        assert!(gui.sleep_at.is_none());
        assert!(gui.app.status.as_ref().is_some_and(|s| s.text.contains("Sleep timer")));
        // Turning it off.
        gui.run_command(palette_view::Cmd::Sleep(15));
        gui.run_command(palette_view::Cmd::Sleep(0));
        assert!(gui.sleep_at.is_none());
    }

    #[tokio::test]
    async fn the_speaker_mutes_and_brings_the_volume_back() {
        let mut gui = gui();
        gui.app.apply(Msg::Playback(Some(playing_state())));
        let before = gui.app.volume().expect("the test state has a device with a volume");
        assert_eq!(gui.toggle_mute(), vec![Action::SetVolume(0)]);
        assert_eq!(gui.app.volume(), Some(0));
        assert_eq!(gui.toggle_mute(), vec![Action::SetVolume(before as u8)]);
        assert_eq!(gui.app.volume(), Some(before));
    }

    #[test]
    fn the_window_icon_decodes() {
        let icon = window_icon();
        assert_eq!((icon.width, icon.height), (256, 256));
        assert_eq!(icon.rgba.len(), 256 * 256 * 4);
        // The corners are transparent (rounded square), the middle is not.
        assert_eq!(icon.rgba[3], 0);
        assert_eq!(icon.rgba[(128 * 256 + 128) * 4 + 3], 255);
    }

    #[tokio::test]
    async fn the_equalizer_draws_saves_and_manages_presets() {
        use crate::equalizer::{self, Settings};
        let dir = std::env::temp_dir().join(format!("cr1tify-gui-eq-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ctx = egui::Context::default();
        let mut gui = gui();
        gui.eq_dir = Some(dir.clone());
        gui.show_settings = true;
        for index in 0..gui.sources.len() {
            gui.set_theme(index);
            frame(&mut gui, &ctx);
            frame(&mut gui, &ctx);
        }
        // Changes reach the shared state at once and the disk after a moment.
        gui.set_eq_settings(Settings { enabled: true, preamp: -3.0, gains: [4.0; 10], preset: "Custom".into(), ..Settings::default() });
        gui.flush_eq();
        assert!(!dir.join("eq.json").exists(), "not yet, the value may still change");
        gui.eq_dirty = Some(Instant::now() - Duration::from_secs(2));
        gui.flush_eq();
        assert_eq!(equalizer::load_settings(&dir).gains, [4.0; 10]);
        assert!(gui.eq.lock().unwrap().enabled);
        frame(&mut gui, &ctx);

        // Presets of your own: save, refuse built-in and empty names, replace, delete.
        assert!(gui.save_preset_as("Mine").is_ok());
        assert_eq!(gui.eq_settings().preset, "Mine");
        assert!(gui.save_preset_as("Rock").is_err() && gui.save_preset_as("  ").is_err());
        gui.set_eq_settings(Settings { gains: [1.0; 10], ..gui.eq_settings() });
        assert!(gui.save_preset_as("Mine").is_ok());
        let saved = equalizer::load_user_presets(&dir);
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].gains, [1.0; 10]);
        frame(&mut gui, &ctx);
        gui.delete_preset("Mine");
        assert!(equalizer::load_user_presets(&dir).is_empty());
        assert_eq!(gui.eq_settings().preset, "Custom");
        frame(&mut gui, &ctx);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn the_lyrics_page_draws_in_every_state_and_theme() {
        use crate::lyrics::{Line, Lyrics};
        let ctx = egui::Context::default();
        let mut gui = gui();
        fill(&mut gui);
        gui.toggle_lyrics();
        let key = lyrics_view_key(&gui);
        let synced = Lyrics {
            lines: (0..40).map(|i| Line { time_ms: Some(i * 5_000), text: if i % 7 == 6 { String::new() } else { format!("Line number {i} of the song") } }).collect(),
            synced: true,
            instrumental: false,
        };
        let plain = Lyrics { lines: vec![Line { time_ms: None, text: "just text".into() }; 5], synced: false, instrumental: false };
        let states = [
            LyricsState::Loading,
            LyricsState::Missing,
            LyricsState::Failed("offline".into()),
            LyricsState::Ready(Arc::new(Lyrics { lines: Vec::new(), synced: false, instrumental: true })),
            LyricsState::Ready(Arc::new(plain)),
            LyricsState::Ready(Arc::new(synced)),
        ];
        for index in 0..gui.sources.len() {
            gui.set_theme(index);
            for state in &states {
                let copy = match state {
                    LyricsState::Loading => LyricsState::Loading,
                    LyricsState::Missing => LyricsState::Missing,
                    LyricsState::Failed(e) => LyricsState::Failed(e.clone()),
                    LyricsState::Ready(l) => LyricsState::Ready(l.clone()),
                };
                gui.lyrics.insert(key.clone(), copy);
                frame(&mut gui, &ctx);
                frame(&mut gui, &ctx);
            }
        }
        // Nothing playing: a hint instead of a lookup.
        gui.app.apply(Msg::Playback(None));
        frame(&mut gui, &ctx);
    }

    /// The key the lyrics of the playing song are stored under.
    fn lyrics_view_key(gui: &GuiApp) -> String {
        let track = gui.app.current_track().expect("a track plays").clone();
        if track.uri.is_empty() { format!("{}|{}", track.name, track.artist_names()) } else { track.uri }
    }

    #[test]
    fn toggling_the_lyrics_retries_failed_lookups_only() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _guard = rt.enter();
        let mut gui = gui();
        gui.lyrics.insert("a".into(), LyricsState::Failed("x".into()));
        gui.lyrics.insert("b".into(), LyricsState::Missing);
        gui.toggle_lyrics();
        assert!(gui.show_lyrics && !gui.lyrics.contains_key("a") && gui.lyrics.contains_key("b"));
        gui.toggle_lyrics();
        assert!(!gui.show_lyrics);
    }

    #[tokio::test]
    async fn the_player_bar_popups_open_draw_and_toggle() {
        let ctx = egui::Context::default();
        let mut gui = gui();
        gui.app.apply(Msg::Playback(Some(playing_state())));
        let icon = Rect::from_min_size(pos2(900.0, 700.0), vec2(28.0, 28.0));
        for index in 0..gui.sources.len() {
            gui.set_theme(index);
            for kind in [Quick::Equalizer, Quick::Output] {
                gui.toggle_quick(kind, icon);
                assert!(gui.quick_is(kind));
                frame(&mut gui, &ctx);
                gui.toggle_quick(kind, icon);
                assert!(gui.quick.is_none());
            }
        }
        // Changing the equalizer from the popup's settings reaches the shared state.
        let mut settings = gui.eq_settings();
        settings.enabled = true;
        gui.set_eq_settings(settings);
        assert!(gui.eq_settings().enabled);

    }

    #[tokio::test]
    async fn the_duplicate_window_follows_its_background_jobs() {
        use crate::duplicates::Report;
        use dedup_view::DedupEvent;
        let mut gui = gui();
        gui.dedup = Some(Dedup::new("p1", "spotify:playlist:p1", "Mix"));
        // An answer for another playlist is ignored.
        gui.dedup_tx.send(("other".into(), DedupEvent::Scanned(Err("x".into())))).unwrap();
        gui.dedup_tx.send(("p1".into(), DedupEvent::Scanned(Ok(Report::default())))).unwrap();
        gui.collect_dedup();
        assert!(gui.dedup.is_some());
        gui.dedup_tx.send(("p1".into(), DedupEvent::Removed(Ok(2)))).unwrap();
        gui.collect_dedup();
        assert!(gui.dedup.is_none(), "the window closes after the removal");
        assert_eq!(gui.app.status.as_ref().map(|s| s.text.as_str()), Some("Removed 2 extra copies from Mix"));
    }

    #[tokio::test]
    async fn a_notice_fades_in_and_removes_itself() {
        let mut gui = gui();
        let t0 = Instant::now();
        assert_eq!(gui.toast_alpha(t0), None);
        gui.app.apply(Msg::Notice("hello".into()));
        assert_eq!(gui.toast_alpha(t0), Some(0.0));
        assert_eq!(gui.toast_alpha(t0 + Duration::from_secs(1)), Some(1.0));
        // Errors stay longer than plain notices.
        let late = t0 + Duration::from_secs_f32(TOAST_SECS + 0.1);
        assert_eq!(gui.toast_alpha(late), None);
        assert!(gui.app.status.is_none());
        gui.app.apply(Msg::Error("boom".into()));
        assert!(gui.toast_alpha(late).is_some());
        assert!(gui.toast_alpha(late + Duration::from_secs_f32(TOAST_ERROR_SECS)).is_none());
        assert!(gui.app.status.is_none());
        // A new text restarts the timer.
        gui.app.apply(Msg::Notice("one".into()));
        gui.toast_alpha(late);
        gui.app.apply(Msg::Notice("two".into()));
        assert_eq!(gui.toast_alpha(late + Duration::from_secs(3)), Some(0.0));
    }

    pub(super) fn gui() -> GuiApp {
        // Nothing listens on port 1: background requests fail, the window must still work.
        let session = crate::Session {
            client_id: "cid".into(),
            redirect_uri: "http://127.0.0.1:8888/callback".into(),
            token: crate::auth::Token {
                access_token: "t".into(),
                refresh_token: None,
                expires_at: u64::MAX,
                scope: String::new(),
            },
        };
        let client = Client::new(session, None).with_base_urls("http://127.0.0.1:1", "http://127.0.0.1:1");
        let mut gui = GuiApp::new(Arc::new(client), theme::available(None), 0, false);
        gui.lyrics_base = "http://127.0.0.1:1".into();
        gui
    }

    pub(super) fn frame(gui: &mut GuiApp, ctx: &egui::Context) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1100.0, 700.0))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| gui.draw(ui));
        output.textures_delta.clear();
    }

    fn fill(gui: &mut GuiApp) {
        gui.app.apply(Msg::Playback(Some(playing_state())));
        gui.app.apply(Msg::Me("Pascal".into()));
        gui.app.apply(Msg::Playlists((0..30).map(|i| playlist(&i.to_string())).collect()));
        gui.app.apply(Msg::Albums { albums: vec![album("1"), album("2")], total: 2, offset: 2, append: false });
        gui.app.apply(Msg::Liked {
            tracks: (0..60).map(|i| track(&format!("t{i}"))).collect(),
            total: 60,
            offset: 60,
            append: false,
        });
        gui.app.apply(Msg::SearchResults { tracks: vec![track("s")], albums: Vec::new(), artists: Vec::new() });
        gui.app.apply(Msg::Queue(Queue { currently_playing: None, queue: vec![track("q")] }));
    }

    #[tokio::test]
    async fn every_tab_draws_in_every_theme() {
        let ctx = egui::Context::default();
        let mut gui = gui();
        fill(&mut gui);
        for index in 0..gui.sources.len() {
            gui.set_theme(index);
            for tab in Tab::ALL {
                gui.app.tab = tab;
                frame(&mut gui, &ctx);
                frame(&mut gui, &ctx);
            }
        }
    }

    #[tokio::test]
    async fn the_buttons_of_the_now_playing_page_sit_in_the_top_right_corner() {
        fn walk(s: &egui::Shape, out: &mut Vec<egui::Pos2>) {
            match s {
                egui::Shape::Text(t) if ["Visualizer", "Fullscreen", "Close"].contains(&t.galley.text()) => out.push(t.pos),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        let mut gui = gui();
        fill(&mut gui);
        // The visualizer would ask for the spectrum, a global that another test watches.
        gui.viz_on = false;
        for index in 0..gui.sources.len() {
            gui.set_theme(index);
            gui.show_now = true;
            for _ in 0..3 {
                frame(&mut gui, &ctx);
            }
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1100.0, 700.0))), ..Default::default() };
            let output = ctx.run_ui(input, |ui| gui.draw(ui));
            let mut found = Vec::new();
            output.shapes.iter().for_each(|c| walk(&c.shape, &mut found));
            assert_eq!(found.len(), 3, "theme {index}");
            assert!(found.iter().all(|p| p.x > 700.0 && p.y < 120.0), "theme {index}: {found:?}");
        }
    }

    fn sample_stats() -> crate::stats::Stats {
        use crate::stats::{Played, RangeStats, Stats};
        let artist = |i: usize| serde_json::from_value(serde_json::json!({
            "name": format!("Artist {i}"), "uri": format!("spotify:artist:{i}"), "genres": ["metal", "rock"]
        })).unwrap();
        let track = |i: usize| serde_json::from_value(serde_json::json!({
            "name": format!("Song {i}"), "uri": format!("spotify:track:{i}"), "duration_ms": 200_000,
            "popularity": 40 + i, "artists": [{"name": "Artist 1"}], "album": {"name": "A", "release_date": "2019-05-01"}
        })).unwrap();
        let range = RangeStats { tracks: (0..12).map(track).collect(), artists: (0..12).map(artist).collect() };
        Stats { ranges: [range.clone(), range.clone(), range], recent: vec![Played { track: track(1), played_at: "2026-12-02T10:00:00Z".into() }] }
    }

    fn sample_artist_with_releases(gui: &mut GuiApp) {
        let album = |id: &str, kind: &str, n: u32| -> crate::models::Album {
            serde_json::from_value(serde_json::json!({ "id": id, "name": format!("Release {id}"), "uri": format!("spotify:album:{id}"), "album_type": kind, "total_tracks": n, "release_date": "2024-05-03" })).unwrap()
        };
        let artist: crate::models::Artist = serde_json::from_value(serde_json::json!({ "id": "ar", "name": "Band", "uri": "spotify:artist:ar" })).unwrap();
        gui.show_artist = true;
        gui.app.open_artist(&artist, None);
        gui.app.apply(Msg::ArtistLoaded { id: "ar".into(), tracks: vec![track("p1")], albums: vec![album("x1", "single", 1), album("x2", "album", 3), album("x3", "album", 2), album("x4", "album", 2)] });
    }

    #[tokio::test]
    async fn the_artist_page_shows_your_own_numbers_only_when_you_played_the_artist() {
        let ctx = egui::Context::default();
        let mut gui = gui();
        fill(&mut gui);
        sample_artist_with_releases(&mut gui);
        frame(&mut gui, &ctx);
        assert_eq!(gui.artist_cache.as_ref().map(|c| c.1.plays), Some(0), "nothing noted yet");

        let play = |ts: u64, uri: &str| crate::history::Entry { ts, uri: uri.into(), name: uri.into(), artists: vec!["band".into()], album: String::new(), duration_ms: 200_000, listened_ms: 120_000, image: None };
        gui.history = vec![play(1_000_000, "spotify:track:a"), play(2_000_000, "spotify:track:a"), play(3_000_000, "spotify:track:b")];
        frame(&mut gui, &ctx);
        let cached = gui.artist_cache.as_ref().unwrap();
        assert_eq!((cached.1.plays, cached.1.tracks[0].uri.as_str()), (3, "spotify:track:a"), "found by name, any case");

        // A new play is counted, the same history is not worked out twice.
        gui.history.push(play(4_000_000, "spotify:track:c"));
        frame(&mut gui, &ctx);
        assert_eq!(gui.artist_cache.as_ref().map(|c| c.1.plays), Some(4));
    }

    #[tokio::test]
    async fn the_discography_as_a_list_asks_a_few_releases_at_a_time_and_plays_across_them() {
        use crate::tui::app::AlbumSongs;
        let ctx = egui::Context::default();
        let mut gui = gui();
        fill(&mut gui);
        sample_artist_with_releases(&mut gui);
        frame(&mut gui, &ctx);
        assert!(gui.app.album_songs.is_empty(), "cards do not ask for the songs");

        gui.disco_list = true;
        frame(&mut gui, &ctx);
        let loading = |gui: &GuiApp| gui.app.album_songs.values().filter(|s| matches!(s, AlbumSongs::Loading)).count();
        assert_eq!(loading(&gui), 3, "three at a time");
        assert!(!gui.app.album_songs.contains_key("x4"));

        // The songs arrive: the fourth release is asked for and every page state draws.
        let song = |i: usize, id: &str| track(&format!("{id}{i}"));
        gui.app.apply(Msg::AlbumTracks { id: "x1".into(), tracks: vec![song(0, "x1")] });
        gui.app.apply(Msg::AlbumTracks { id: "x2".into(), tracks: (0..3).map(|i| song(i, "x2")).collect() });
        gui.app.apply(Msg::AlbumTracksFailed { id: "x3".into(), error: "429".into() });
        frame(&mut gui, &ctx);
        assert!(gui.app.album_songs.contains_key("x4"));
        gui.app.apply(Msg::AlbumTracks { id: "x4".into(), tracks: (0..2).map(|i| song(i, "x4")).collect() });
        for filter in [artist_view::Disco::All, artist_view::Disco::Albums, artist_view::Disco::Singles] {
            gui.disco = filter;
            frame(&mut gui, &ctx);
        }
        gui.disco = artist_view::Disco::All;

        // A song started while a later release is still unknown waits, and goes away when
        // the filter changes.
        gui.app.album_songs.insert("x4".into(), AlbumSongs::Loading);
        gui.disco_play = Some(artist_view::DiscoPlay { artist: "ar".into(), disco: gui.disco, album: "x1".into(), track: 0 });
        frame(&mut gui, &ctx);
        assert!(gui.disco_play.is_some(), "still waiting for x4");
        gui.disco = artist_view::Disco::Singles;
        frame(&mut gui, &ctx);
        assert!(gui.disco_play.is_none(), "the filter changed");

        // Once everything is there the song plays and the request is gone.
        gui.disco = artist_view::Disco::All;
        gui.app.apply(Msg::AlbumTracks { id: "x4".into(), tracks: (0..2).map(|i| song(i, "x4")).collect() });
        gui.disco_play = Some(artist_view::DiscoPlay { artist: "ar".into(), disco: gui.disco, album: "x1".into(), track: 0 });
        frame(&mut gui, &ctx);
        assert!(gui.disco_play.is_none(), "played");
    }

    #[tokio::test]
    async fn the_statistics_page_draws_every_page_and_range_and_every_state() {
        use crate::tui::app::StatsState;
        let ctx = egui::Context::default();
        let mut gui = gui();
        fill(&mut gui);
        for state in [StatsState::Idle, StatsState::Loading, StatsState::Denied, StatsState::Failed("boom".into())] {
            gui.show_stats = true;
            gui.app.stats = state;
            frame(&mut gui, &ctx);
        }
        // The history pages draw with nothing noted and with plays of two years.
        gui.show_stats = true;
        for page in [stats_view::StatsPage::History, stats_view::StatsPage::Year] {
            gui.stats_page = page;
            frame(&mut gui, &ctx);
        }
        let entry = |ts: u64| crate::history::Entry { ts, uri: format!("spotify:track:{ts}"), name: "Song".into(), artists: vec!["Band".into()], album: String::new(), duration_ms: 200_000, listened_ms: 120_000, image: None };
        gui.history = vec![entry(1_700_000_000), entry(1_735_000_000), entry(1_735_090_000)];
        for page in [stats_view::StatsPage::History, stats_view::StatsPage::Year] {
            gui.stats_page = page;
            frame(&mut gui, &ctx);
        }
        gui.year_pick = Some(2023);
        frame(&mut gui, &ctx);
        assert_eq!(gui.year_cache.as_ref().map(|c| c.0 .0), Some(2023));
        gui.year_pick = None;
        gui.history.clear();
        frame(&mut gui, &ctx);
        gui.app.apply(Msg::Stats(Arc::new(sample_stats())));
        for page in [stats_view::StatsPage::Overview, stats_view::StatsPage::Wrapped, stats_view::StatsPage::Year, stats_view::StatsPage::History] {
            for range in crate::stats::Range::ALL {
                gui.stats_page = page;
                gui.stats_range = range;
                gui.stats_all = false;
                for slide in 0..9 {
                    gui.wrapped_slide = slide;
                    frame(&mut gui, &ctx);
                }
            }
        }
        gui.stats_all = true;
        gui.stats_page = stats_view::StatsPage::Overview;
        frame(&mut gui, &ctx);
        // No data at all is a note, not a crash.
        gui.app.apply(Msg::Stats(Arc::new(crate::stats::Stats::default())));
        frame(&mut gui, &ctx);
        for theme in 0..gui.sources.len() {
            gui.set_theme(theme);
            frame(&mut gui, &ctx);
        }
    }

    #[tokio::test]
    async fn opening_the_statistics_loads_them_once_and_closes_the_lyrics() {
        use crate::tui::app::StatsState;
        let mut gui = gui();
        gui.show_lyrics = true;
        gui.open_stats();
        assert!(gui.show_stats && !gui.show_lyrics);
        assert!(matches!(gui.app.stats, StatsState::Loading));
        gui.toggle_lyrics();
        assert!(gui.show_lyrics && !gui.show_stats);
        gui.close_overlays();
        assert!(!gui.show_lyrics && !gui.show_stats);
    }

    #[tokio::test]
    async fn the_now_page_draws_with_and_without_the_visualizer() {
        let ctx = egui::Context::default();
        let mut gui = gui();
        fill(&mut gui);
        gui.show_now = true;
        for on in [true, false, true] {
            gui.viz_on = on;
            frame(&mut gui, &ctx);
            frame(&mut gui, &ctx);
        }
        // The window with the choices draws, and every style draws on the page.
        gui.viz_panel = true;
        for kind in viz_view::Kind::ALL {
            gui.viz_style.kind = kind;
            frame(&mut gui, &ctx);
        }
        gui.viz_style.tint = viz_view::Tint::Custom;
        frame(&mut gui, &ctx);
        assert!(gui.viz_levels.iter().all(|l| *l == 0.0), "no sound, no bars");
    }

    #[tokio::test]
    async fn the_menu_offers_only_own_playlists_and_its_entries_open_pages() {
        let mut gui = gui();
        let mut other = playlist("x");
        other.owner = Some(PlaylistOwner { id: "someone".into(), display_name: Some("Someone".into()) });
        gui.app.playlists = vec![playlist("a"), other];
        assert_eq!(gui.own_playlists().len(), 2, "all of them while the name is unknown");
        gui.app.user_name = Some("Pascal".into());
        assert_eq!(gui.own_playlists(), vec![("a".to_owned(), "PL a".to_owned())]);

        // An entry that goes to a playlist opens it, one for an unknown playlist does nothing.
        gui.app.tab = Tab::Playing;
        gui.apply_intent(Intent::OpenPlaylist("spotify:playlist:nope".into()));
        assert_eq!(gui.app.tab, Tab::Playing);
        gui.apply_intent(Intent::OpenPlaylist("spotify:playlist:a".into()));
        assert_eq!(gui.library_tab, Tab::Playlists);
        gui.apply_intent(Intent::Cleanup("spotify:playlist:a".into(), "PL a".into()));
        assert!(gui.dedup.is_some());
    }

    #[tokio::test]
    async fn the_menu_of_every_kind_draws_and_clicks_nothing_by_itself() {
        use menu_view::Subject;
        let ctx = egui::Context::default();
        let mut gui = gui();
        fill(&mut gui);
        let subjects: Vec<Subject> = [
            "spotify:track:t",
            "spotify:album:a",
            "spotify:playlist:p",
            "spotify:artist:r",
            "cr1tify:mix:m",
        ]
        .iter()
        .filter_map(|uri| Subject::from_uri(uri, "Name", None))
        .collect();
        assert_eq!(subjects.len(), 5);
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 600.0))), ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| {
            for s in &subjects {
                let (mut actions, mut intent) = (Vec::new(), None);
                gui.subject_menu(ui, s, &mut actions, &mut intent);
                assert!(actions.is_empty() && intent.is_none());
            }
        });
        output.textures_delta.clear();
    }

    #[tokio::test]
    async fn cards_rows_and_queue_draw_with_menus_in_place() {
        let ctx = egui::Context::default();
        let mut gui = gui();
        fill(&mut gui);
        gui.app.tab = Tab::Playing;
        gui.show_queue = true;
        gui.app.apply(Msg::Queue(Queue { currently_playing: None, queue: vec![track("q1"), track("q2")] }));
        for tab in [Tab::Playing, Tab::Playlists, Tab::Albums, Tab::Liked, Tab::Artists] {
            gui.app.tab = tab;
            frame(&mut gui, &ctx);
        }
        assert!(gui.menu_intent.is_none(), "nothing was clicked");
    }

    #[tokio::test]
    async fn the_mini_player_draws_and_the_window_comes_back() {
        let ctx = egui::Context::default();
        let mut gui = gui();
        fill(&mut gui);
        gui.show_queue = true;
        gui.toggle_mini();
        frame(&mut gui, &ctx);
        assert!(gui.mini && gui.mini_restore.is_some(), "the size to come back to is kept");
        assert!(!gui.show_queue, "the panels are closed");
        frame(&mut gui, &ctx);
        // The palette still opens over it, and the full window returns on request.
        gui.toggle_mini();
        frame(&mut gui, &ctx);
        assert!(!gui.mini && gui.mini_restore.is_none());
        frame(&mut gui, &ctx);
        // Asking for what is shown already changes nothing.
        gui.mini_request = Some(false);
        frame(&mut gui, &ctx);
        assert!(!gui.mini);
    }

    #[tokio::test]
    async fn the_button_in_the_mini_player_brings_the_big_window_back() {
        let ctx = egui::Context::default();
        let mut gui = gui();
        fill(&mut gui);
        gui.toggle_mini();
        frame(&mut gui, &ctx);
        assert!(gui.mini);
        // The button is top right of the body, below the strip of the window buttons.
        let at = pos2(1100.0 - 14.0 - 14.0, 26.0 + 6.0 + 14.0);
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        for (time, events) in [(0.0, vec![egui::Event::PointerMoved(at)]), (0.1, vec![button(true)]), (0.2, vec![button(false)])] {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1100.0, 700.0))), time: Some(time), events, ..Default::default() };
            let _ = ctx.run_ui(input, |ui| gui.draw(ui));
        }
        assert_eq!(gui.mini_request, Some(false), "a click asks for the normal window");
        frame(&mut gui, &ctx);
        assert!(!gui.mini);
    }

    #[tokio::test]
    async fn the_cleanup_window_sorts_and_reports_what_happened() {
        use crate::{duplicates::Report, playlist_sort::Applied};
        use dedup_view::DedupEvent;
        let ctx = egui::Context::default();
        let mut gui = gui();
        gui.dedup = Some(Dedup::new("p1", "spotify:playlist:p1", "Mix"));
        gui.dedup_tx.send(("p1".into(), DedupEvent::Scanned(Ok(Report::default())))).unwrap();
        gui.collect_dedup();
        frame(&mut gui, &ctx);
        // A playlist that cannot be sorted says why and stays open.
        gui.dedup_tx.send(("p1".into(), DedupEvent::Sorted(Ok(Applied::Refused("local files".into()))))).unwrap();
        gui.collect_dedup();
        assert!(gui.dedup.is_some());
        frame(&mut gui, &ctx);
        // A finished sorting closes the window and says so.
        gui.dedup_tx.send(("p1".into(), DedupEvent::Sorted(Ok(Applied::Sorted(12))))).unwrap();
        gui.collect_dedup();
        assert!(gui.dedup.is_none());
        assert!(gui.app.status.as_ref().is_some_and(|s| s.text.starts_with("Sorted 12 songs of Mix by")));
    }

    #[tokio::test]
    async fn the_home_page_can_be_edited_and_draws_in_every_theme() {
        use home_layout::HomeItem;
        let ctx = egui::Context::default();
        let mut gui = gui();
        fill(&mut gui);
        gui.app.tab = Tab::Playing;
        gui.app.apply(Msg::Stats(Arc::new(sample_stats())));
        for index in 0..gui.sources.len() {
            gui.set_theme(index);
            for edit in [false, true] {
                gui.home_edit = edit;
                gui.home = HomeLayout::default();
                gui.home.toggle(8);
                gui.home.toggle(9);
                frame(&mut gui, &ctx);
                frame(&mut gui, &ctx);
            }
        }
        // The statistics sections are asked for when they are shown and nothing is loaded.
        let mut gui = self::gui();
        gui.home = HomeLayout::default();
        gui.home.toggle(8);
        gui.app.tab = Tab::Playing;
        frame(&mut gui, &ctx);
        assert!(matches!(gui.app.stats, crate::tui::app::StatsState::Loading));
        assert!(gui.home.shows(HomeItem::TopArtists));
    }

    #[tokio::test]
    async fn a_mix_opens_like_a_playlist_with_its_own_play_and_save_buttons() {
        let ctx = egui::Context::default();
        let mut gui = gui();
        gui.mixes = Arc::new(vec![crate::mixes::Mix {
            seed: "jazz".into(),
            name: "Jazz Mix".into(),
            uri: "cr1tify:mix:jazz".into(),
            tracks: vec![track("a"), track("b")],
            image: Some("https://img/jazz".into()),
            favorites: vec!["Miles".into()],
            weight: 2.0,
        }]);
        let cards = gui.section_cards(home_layout::HomeItem::Mixes).unwrap();
        assert_eq!((cards[0].title.as_str(), cards[0].uri.as_str()), ("Jazz Mix", "cr1tify:mix:jazz"));
        assert!(gui.open_mix("cr1tify:mix:nothing").is_empty());
        gui.open_mix("cr1tify:mix:jazz");
        let view = gui.app.detail_view().expect("the mix is open");
        assert_eq!((view.name.as_str(), view.tracks.len(), view.total), ("Jazz Mix", 2, 2));
        assert_eq!(gui.detail_image(&view.clone()).as_deref(), Some("https://img/jazz"));
        frame(&mut gui, &ctx);
        frame(&mut gui, &ctx);
    }

    #[tokio::test]
    async fn the_home_page_shows_new_releases_and_the_friday_reminder() {
        let ctx = egui::Context::default();
        let mut gui = gui();
        fill(&mut gui);
        gui.app.tab = Tab::Playing;
        // Nothing new: no row and nothing to remind of.
        gui.radar_seen = None;
        assert!(!gui.radar_due());
        frame(&mut gui, &ctx);

        // Releases of today are on the home page, older ones only on the page of the releases.
        let on_day = |n: &str, days_ago: u64| {
            let (y, m, d) = crate::history::civil_from_days((release_radar::today() - days_ago) as i64);
            Album { release_date: Some(format!("{y}-{m:02}-{d:02}")), ..album(n) }
        };
        gui.app.apply(Msg::Radar(vec![on_day("r1", 0), on_day("r2", 3), on_day("r3", 60)]));
        assert_eq!(radar_cards(&gui.app).len(), 2);
        assert_eq!(gui.app.releases.len(), 3);
        gui.open_releases();
        frame(&mut gui, &ctx);
        assert!(gui.show_releases && gui.overlay_open());
        gui.releases_span = 1;
        frame(&mut gui, &ctx);
        gui.close_overlays();
        assert!(!gui.show_releases);
        // Opening the page counts as having seen the radar.
        assert!(!gui.radar_due());
        gui.radar_seen = None;
        assert!(gui.radar_due(), "never opened, so a reminder waits");
        gui.radar_seen = Some(release_radar::today());
        assert!(!gui.radar_due(), "opened today");
        gui.radar_seen = None;
        for index in 0..gui.sources.len() {
            gui.set_theme(index);
            frame(&mut gui, &ctx);
            frame(&mut gui, &ctx);
        }
        // An album of the radar opens straight into its track list.
        let actions = gui.open_radar_album(1);
        assert!(actions.iter().any(|a| matches!(a, Action::LoadAlbum { .. })));
    }

    #[tokio::test]
    async fn the_update_bar_waits_for_the_user_and_remembers_a_skip() {
        use crate::updater::{Download, Release};
        let ctx = egui::Context::default();
        let mut gui = gui();
        fill(&mut gui);
        let release = Release {
            version: "9.9.9".into(),
            page_url: "https://github.com/x/y/releases/tag/v9.9.9".into(),
            notes: "notes".into(),
            download: Some(Download { exe_url: "a".into(), sums_url: "b".into(), size: 1 }),
        };
        // A found version only shows a bar, nothing is downloaded by itself.
        gui.update_tx.send(UpdateMsg::Checked(Ok(Some(release.clone())))).unwrap();
        frame(&mut gui, &ctx);
        assert_eq!(gui.update, UpdateState::Available(release.clone()));
        assert!(gui.update_bar_visible());

        // Every state draws, in the bar and in the settings.
        gui.show_settings = true;
        for state in [
            UpdateState::Available(release.clone()),
            UpdateState::Available(Release { download: None, ..release.clone() }),
            UpdateState::Downloading("9.9.9".into()),
            UpdateState::Installed("9.9.9".into(), PathBuf::from("app.exe")),
            UpdateState::Failed("offline".into()),
            UpdateState::Checking,
            UpdateState::UpToDate,
            UpdateState::Idle,
        ] {
            gui.update = state;
            frame(&mut gui, &ctx);
        }

        // "What's new" shows the notes in a window of its own and closes again.
        gui.update = UpdateState::Available(release.clone());
        gui.changelog = None;
        frame(&mut gui, &ctx);
        gui.changelog = Some(release.clone());
        frame(&mut gui, &ctx);
        gui.changelog = Some(Release { notes: String::new(), ..release.clone() });
        frame(&mut gui, &ctx);
        gui.changelog = None;

        // A skipped version stays hidden after the automatic check, but not after "Check now".
        gui.update = UpdateState::Idle;
        gui.update_settings.skipped = Some("9.9.9".into());
        gui.update_manual = false;
        gui.update_tx.send(UpdateMsg::Checked(Ok(Some(release.clone())))).unwrap();
        gui.pump_updates();
        assert_eq!(gui.update, UpdateState::Idle);
        gui.update_manual = true;
        gui.update_tx.send(UpdateMsg::Checked(Ok(Some(release)))).unwrap();
        gui.pump_updates();
        assert!(matches!(gui.update, UpdateState::Available(_)));
        // Nothing newer: only a manual check says so, a failed automatic one stays quiet.
        gui.update_tx.send(UpdateMsg::Checked(Ok(None))).unwrap();
        gui.pump_updates();
        assert_eq!(gui.update, UpdateState::UpToDate);
        gui.update_manual = false;
        gui.update_tx.send(UpdateMsg::Checked(Err("offline".into()))).unwrap();
        gui.pump_updates();
        assert_eq!(gui.update, UpdateState::Idle);
    }

    #[tokio::test]
    async fn closing_the_window_hides_it_in_the_tray_and_the_icon_brings_it_back() {
        use egui::{ViewportCommand as Cmd, ViewportEvent, ViewportId, ViewportInfo};
        let ctx = egui::Context::default();
        let mut gui = gui();
        fill(&mut gui);
        let commands = |output: &egui::FullOutput| -> Vec<Cmd> {
            output.viewport_output.get(&ViewportId::ROOT).map(|v| v.commands.clone()).unwrap_or_default()
        };
        let run = |ctx: &egui::Context, gui: &mut GuiApp, input: egui::RawInput| {
            let mut out = ctx.run_ui(input, |ui| gui.tray_logic(ui.ctx()));
            out.textures_delta.clear();
            out
        };
        let close = || {
            let mut input = egui::RawInput::default();
            input.viewports.insert(ViewportId::ROOT, ViewportInfo { events: vec![ViewportEvent::Close], ..Default::default() });
            input
        };

        // The close button hides the window and keeps it alive.
        let out = run(&ctx, &mut gui, close());
        assert!(gui.in_tray);
        assert!(commands(&out).contains(&Cmd::CancelClose));
        assert!(commands(&out).contains(&Cmd::Visible(false)));

        // The tray icon brings it back.
        tray::push(tray::Cmd::Show);
        let out = run(&ctx, &mut gui, egui::RawInput::default());
        assert!(!gui.in_tray);
        assert!(commands(&out).contains(&Cmd::Visible(true)));
        assert!(tray::take().is_empty());

        // While hidden the window still takes in what arrives, here the answers of the player.
        gui.in_tray = true;
        gui.app.apply(Msg::Playback(None));
        gui.tx.send(Msg::Notice("while hidden".into())).unwrap();
        run(&ctx, &mut gui, egui::RawInput::default());
        assert!(gui.rx.try_recv().is_err(), "a hidden window still reads what arrives");

        // The sleep timer of the menu starts and stops the timer of the window.
        tray::push(tray::Cmd::Sleep(30));
        run(&ctx, &mut gui, egui::RawInput::default());
        assert!(gui.sleep_at.is_some());
        tray::push(tray::Cmd::Sleep(0));
        run(&ctx, &mut gui, egui::RawInput::default());
        assert!(gui.sleep_at.is_none());

        // A new song while hidden gets a notice with the artists and the album.
        let (title, line) = tray::song_notice(&track("n"));
        assert_eq!(title, track("n").name);
        assert!(line.starts_with(&track("n").artist_names()));

        // "Quit" and the setting really close it.
        gui.in_tray = false;
        tray::push(tray::Cmd::Quit);
        let out = run(&ctx, &mut gui, egui::RawInput::default());
        assert!(gui.quitting && commands(&out).contains(&Cmd::Close));
        let out = run(&ctx, &mut gui, close());
        assert!(!commands(&out).contains(&Cmd::CancelClose));
        gui.quitting = false;
        gui.keep_in_tray = false;
        let out = run(&ctx, &mut gui, close());
        assert!(!commands(&out).contains(&Cmd::CancelClose));
        assert!(!gui.in_tray);
    }

    #[tokio::test]
    async fn spotifys_own_playlists_stay_off_until_switched_on_and_draw_when_on() {
        use crate::spotify_site::{Entry, SiteMsg};
        let ctx = egui::Context::default();
        let mut gui = gui();
        fill(&mut gui);
        // Off: the command only says what to do first.
        gui.run_command(palette_view::Cmd::SpotifyLists);
        assert!(!gui.site.connect_open && !gui.site.page_open);
        assert!(gui.app.status.as_ref().is_some_and(|s| s.text.contains("Settings")));

        // On, not connected yet: the login window opens.
        gui.site.on = true;
        gui.run_command(palette_view::Cmd::SpotifyLists);
        assert!(gui.site.connect_open);
        frame(&mut gui, &ctx);

        // The page reports its library and that it is logged in: the login closes by itself,
        // the wanted lists are remembered and the others are folded away.
        let e = |id: &str, name: &str| Entry { id: id.into(), name: name.into() };
        gui.site.msg_tx.send(SiteMsg::Library(vec![e("37i9dQZ1", "Release Radar"), e("37i9dQZ2", "Dein Mixtape 2"), e("37i9dQZ3", "Metal Radio")])).unwrap();
        gui.site.msg_tx.send(SiteMsg::Session(true)).unwrap();
        frame(&mut gui, &ctx);
        assert!(!gui.site.connect_open && gui.site.page_open && gui.site.connected());
        assert_eq!(gui.site.sync.known.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Release Radar", "Dein Mixtape 2"]);
        assert_eq!(gui.site.lists.len(), 3);
        frame(&mut gui, &ctx);

        // A copy opens its playlist in the page; the songs the page reports are written.
        gui.save_site_copy(e("37i9dQZ2", "Dein Mixtape 2"));
        frame(&mut gui, &ctx);
        let run = gui.site.run.as_ref().expect("a run");
        assert!(matches!(&run.current, Some((job, site_view::Stage::Opening(_))) if job.entry.id == "37i9dQZ2"));
        assert_eq!(gui.site.saving(), Some("37i9dQZ2"));
        // Songs of another playlist are ignored; none at all ends the run with the reason.
        gui.site.msg_tx.send(SiteMsg::Songs { id: "other".into(), uris: vec!["spotify:track:a".into()], total: 1, error: String::new() }).unwrap();
        frame(&mut gui, &ctx);
        assert!(matches!(&gui.site.run.as_ref().unwrap().current, Some((_, site_view::Stage::Opening(_)))));
        gui.site.msg_tx.send(SiteMsg::Songs { id: "37i9dQZ2".into(), uris: Vec::new(), total: 0, error: "HTTP 401".into() }).unwrap();
        frame(&mut gui, &ctx);
        assert!(gui.site.run.is_none());
        assert!(gui.site.message.as_deref().is_some_and(|m| m.contains("HTTP 401") && m.contains("Mixtape 2")));

        // A run of the mirrors: a mirror that was written is remembered and told.
        gui.site.sync_note = None;
        gui.start_sync();
        frame(&mut gui, &ctx);
        let job = gui.site.run.as_ref().and_then(|r| r.current.as_ref().map(|(j, _)| j.clone())).expect("the first job");
        assert_eq!(job.entry.name, "Release Radar");
        gui.site.tx.send(site_view::Answer::Written { job, result: Ok((Some("mine".into()), 2)) }).unwrap();
        frame(&mut gui, &ctx);
        let job = gui.site.run.as_ref().and_then(|r| r.current.as_ref().map(|(j, _)| j.clone())).expect("the second job");
        assert_eq!(job.entry.name, "Dein Mixtape 2");
        gui.site.tx.send(site_view::Answer::Written { job, result: Err("boom".into()) }).unwrap();
        frame(&mut gui, &ctx);
        assert!(gui.site.run.is_none());
        assert_eq!(gui.site.sync.copies.get("37i9dQZ1").map(String::as_str), Some("mine"));
        assert!(gui.site.sync_note.as_deref().is_some_and(|n| n.contains("Mixtape 2") && n.contains("boom")));
        gui.show_settings = true;
        frame(&mut gui, &ctx);
    }

    #[tokio::test]
    async fn an_opened_playlist_settings_and_picker_draw() {
        let ctx = egui::Context::default();
        let mut gui = gui();
        fill(&mut gui);
        gui.app.tab = Tab::Playlists;
        gui.app.apply(Msg::DetailTracks {
            tab: Tab::Playlists,
            name: "PL 1".into(),
            uri: "spotify:playlist:1".into(),
            tracks: (0..5).map(|i| track(&format!("d{i}"))).collect(),
            total: 5,
            offset: 5,
            append: false,
        });
        gui.show_settings = true;
        gui.app.apply(Msg::Devices(vec![Device {
            id: Some("d".into()),
            name: "PC".into(),
            kind: "Computer".into(),
            is_active: true,
            volume_percent: Some(40),
        }]));
        frame(&mut gui, &ctx);
        assert!(gui.app.picker.is_some());
    }

    #[tokio::test]
    async fn the_cover_becomes_a_texture_and_goes_away_with_the_state() {
        let ctx = egui::Context::default();
        let mut gui = gui();
        gui.app.apply(Msg::Playback(Some(playing_state())));
        gui.app.cover = Some(crate::tui::app::CoverImage {
            url: "u".into(),
            image: RgbImage::from_pixel(8, 8, Rgb([1, 2, 3])),
        });
        frame(&mut gui, &ctx);
        assert!(gui.texture.as_ref().is_some_and(|(url, _)| url == "u"));
        gui.app.cover = None;
        frame(&mut gui, &ctx);
        assert!(gui.texture.is_none());
    }

    #[tokio::test]
    async fn thumbnails_are_requested_once_and_stored_when_they_arrive() {
        let ctx = egui::Context::default();
        let mut gui = gui();
        assert!(gui.thumb("https://img/a").is_none());
        assert_eq!(gui.thumbs_in_flight, 1);
        // Asked again while loading: no second download.
        assert!(gui.thumb("https://img/a").is_none());
        assert_eq!(gui.thumbs_in_flight, 1);
        // Only a few downloads run at the same time.
        for i in 0..20 {
            gui.thumb(&format!("https://img/{i}"));
        }
        assert_eq!(gui.thumbs_in_flight, MAX_THUMBS_IN_FLIGHT);

        gui.tx
            .send(Msg::Thumb { url: "https://img/a".into(), image: Some(RgbImage::from_pixel(4, 4, Rgb([9, 9, 9]))) })
            .unwrap();
        gui.tx.send(Msg::Thumb { url: "https://img/0".into(), image: None }).unwrap();
        gui.pump(&ctx);
        assert!(gui.thumb("https://img/a").is_some());
        // A failed one is not retried.
        let before = gui.thumbs_in_flight;
        assert!(gui.thumb("https://img/0").is_none());
        assert_eq!(gui.thumbs_in_flight, before);
    }

    #[tokio::test]
    async fn switching_the_theme_changes_the_colors_and_marks_visuals_dirty() {
        let mut gui = gui();
        gui.theme_dirty = false;
        let dark = gui.theme.style(&["body"], false).background;
        gui.set_theme(1);
        assert!(gui.theme_dirty);
        assert_eq!(gui.theme.name, "daylight");
        assert_ne!(gui.theme.style(&["body"], false).background, dark);
        // Out of range is ignored.
        gui.set_theme(99);
        assert_eq!(gui.theme.name, "daylight");
    }

    #[tokio::test]
    async fn an_edited_theme_file_is_reloaded() {
        let path = std::env::temp_dir().join(format!("cr1tify-reload-{}.css", std::process::id()));
        std::fs::write(&path, ".body { color: #111111; }").unwrap();
        let mut sources = theme::available(None);
        let i = pick_source(&mut sources, path.to_str().unwrap()).unwrap();
        let session = crate::Session {
            client_id: "c".into(),
            redirect_uri: "http://127.0.0.1:8888/callback".into(),
            token: crate::auth::Token { access_token: "t".into(), refresh_token: None, expires_at: u64::MAX, scope: String::new() },
        };
        let client = Client::new(session, None).with_base_urls("http://127.0.0.1:1", "http://127.0.0.1:1");
        let mut gui = GuiApp::new(Arc::new(client), sources, i, false);
        assert_eq!(gui.theme.style(&["body"], false).color, Some(Color32::from_rgb(0x11, 0x11, 0x11)));

        std::fs::write(&path, ".body { color: #222222; }").unwrap();
        // Make sure the modification time differs even on coarse file systems.
        let later = SystemTime::now() + Duration::from_secs(5);
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(later).unwrap();
        gui.last_theme_check = Instant::now() - THEME_CHECK_EVERY;
        gui.check_theme_reload();
        assert_eq!(gui.theme.style(&["body"], false).color, Some(Color32::from_rgb(0x22, 0x22, 0x22)));
        std::fs::remove_file(path).unwrap();
    }
}
