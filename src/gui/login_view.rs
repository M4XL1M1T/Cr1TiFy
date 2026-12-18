//! The login screen, shown instead of the window while nobody is logged in (the first start,
//! and after logging out). A click on "Log in with Spotify" opens the browser, Spotify asks for
//! the permissions, and the window then runs on that account.
//!
//! Spotify only lets an app log users in with the Client ID of an app registered at
//! developer.spotify.com. That ID is not a secret (it is in every login link, the login uses
//! PKCE and needs no client secret). It is asked for once and remembered; a build can also
//! carry one (`CR1TIFY_CLIENT_ID` when compiling), then nothing is asked. Whoever wants to use
//! an app of their own instead (own limits, own redirect URI) can say so on the login screen
//! or in the settings: that ID is kept in `own-client-id.txt` and wins over the one of the build.

use std::path::{Path, PathBuf};

use super::*;
use crate::auth::{self, DEFAULT_REDIRECT_URI, DEFAULT_SCOPES, Session, SessionStore};

/// The Client ID this build was compiled with, if any.
const BUILT_IN_CLIENT_ID: Option<&str> = option_env!("CR1TIFY_CLIENT_ID");
const DASHBOARD_URL: &str = "https://developer.spotify.com/dashboard";

/// Where the Client ID is remembered, in the folder of the session file.
pub(super) fn client_id_file(config: &Path) -> PathBuf {
    config.join("client-id.txt")
}

pub(super) fn read_client_id(config: &Path) -> Option<String> {
    let text = std::fs::read_to_string(client_id_file(config)).ok()?;
    let id = text.trim();
    valid_client_id(id).then(|| id.to_owned())
}

pub(super) fn save_client_id(config: &Path, id: &str) {
    let _ = std::fs::create_dir_all(config);
    let _ = std::fs::write(client_id_file(config), id.trim());
}

/// The Client ID the user chose in place of the one of the build or the environment.
pub(super) fn own_client_id_file(config: &Path) -> PathBuf {
    config.join("own-client-id.txt")
}

pub(super) fn read_own_client_id(config: &Path) -> Option<String> {
    let text = std::fs::read_to_string(own_client_id_file(config)).ok()?;
    let id = text.trim();
    valid_client_id(id).then(|| id.to_owned())
}

pub(super) fn save_own_client_id(config: &Path, id: &str) {
    let _ = std::fs::create_dir_all(config);
    let _ = std::fs::write(own_client_id_file(config), id.trim());
}

pub(super) fn clear_own_client_id(config: &Path) {
    let _ = std::fs::remove_file(own_client_id_file(config));
}

/// The Client ID of the build or the environment: the environment is tried first, a bad value
/// is skipped.
fn default_client_id(from_env: Option<&str>, built_in: Option<&str>) -> Option<String> {
    [from_env, built_in].into_iter().flatten().map(str::trim).find(|id| valid_client_id(id)).map(str::to_owned)
}

/// Uses `id` (an app of the user's own) or, with `None`, the one of the build from the next
/// login on, and logs out so that login comes now.
pub(super) fn switch_client_id(store: Option<&SessionStore>, id: Option<&str>) -> std::result::Result<(), String> {
    let Some(store) = store else { return Err("This window has no saved login to replace".into()) };
    let config = store.path().parent().ok_or("There is no config folder")?;
    match id {
        Some(id) if valid_client_id(id.trim()) => save_own_client_id(config, id),
        Some(_) => return Err("That does not look like a Client ID (32 letters and digits)".into()),
        None => clear_own_client_id(config),
    }
    forget_login(Some(store))
}

/// Spotify's Client IDs are 32 hex digits; anything alphanumeric of a sane length is let through
/// so a change on their side does not lock anybody out.
pub(super) fn valid_client_id(id: &str) -> bool {
    (16..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric())
}

/// Forgets the login of `store`: the Client ID stays (so the next login needs no typing), the
/// session file goes. Without a store nothing is saved and nothing needs forgetting.
pub(super) fn forget_login(store: Option<&SessionStore>) -> std::result::Result<(), String> {
    let Some(store) = store else { return Ok(()) };
    if let (Ok(session), Some(config)) = (store.load(), store.path().parent()) {
        save_client_id(config, &session.client_id);
    }
    store.delete().map(|_| ()).map_err(|e| e.to_string())
}

impl GuiApp {
    /// The "Account" part of the settings: who is logged in, and the way out.
    pub(super) fn draw_account_settings(&mut self, ui: &mut egui::Ui) {
        ui.label(rich("Account", 15.0, ui.visuals().strong_text_color()));
        ui.add_space(2.0);
        let who = match &self.app.user_name {
            Some(name) => format!("Logged in as {name}"),
            None => "Logged in".to_owned(),
        };
        ui.label(rich(who, 13.0, Color32::GRAY));
        ui.add_space(4.0);
        if self.confirm_logout {
            ui.label(rich("The window closes and starts again with the login. Your settings and each account's history stay.", 12.0, Color32::GRAY));
            ui.horizontal(|ui| {
                if ui.button("Yes, log out").clicked() {
                    self.logout_requested = true;
                }
                if ui.button("Cancel").clicked() {
                    self.confirm_logout = false;
                }
            });
        } else if ui.button("Log out...").clicked() {
            self.confirm_logout = true;
        }
        self.draw_client_id_settings(ui);
    }

    /// "Spotify app": the Client ID in use, and a way to log in with an app of one's own.
    fn draw_client_id_settings(&mut self, ui: &mut egui::Ui) {
        let muted = Color32::GRAY;
        let store = self.client.store();
        let config = store.and_then(|s| s.path().parent()).map(Path::to_path_buf);
        let own = config.as_deref().and_then(read_own_client_id);
        let in_use = store.and_then(|s| s.load().ok()).map(|s| s.client_id);
        let has_default = default_client_id(std::env::var("CR1TIFY_CLIENT_ID").ok().as_deref(), BUILT_IN_CLIENT_ID).is_some();
        ui.add_space(10.0);
        ui.label(rich("Spotify app (Client ID)", 15.0, ui.visuals().strong_text_color()));
        ui.add_space(2.0);
        let which = match (&in_use, &own) {
            (Some(id), Some(o)) if id == o => format!("Your own app: {id}"),
            (Some(id), _) if has_default => format!("The app of this build: {id}"),
            (Some(id), _) => format!("Client ID: {id}"),
            (None, _) => "Not logged in with a saved login".to_owned(),
        };
        ui.label(rich(which, 12.0, muted));
        if let Some(action) = self.client_id_action.clone() {
            let what = match &action {
                Some(_) => "Log out and log in again with this Client ID?",
                None => "Log out and log in again with the Client ID of this build?",
            };
            ui.label(rich(format!("{what} The window closes and starts again with the login. Your settings and each account's history stay."), 12.0, muted));
            ui.horizontal(|ui| {
                if ui.button("Yes, switch").clicked() {
                    self.client_id_switch = Some(action.clone());
                    self.client_id_action = None;
                }
                if ui.button("Cancel").clicked() {
                    self.client_id_action = None;
                }
            });
            return;
        }
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.client_id_input).hint_text("Client ID of your own Spotify app").desired_width(300.0));
            let id = self.client_id_input.trim().to_owned();
            if ui.add_enabled(valid_client_id(&id), egui::Button::new("Use it...")).on_hover_text("Logs out and logs in again with this app").clicked() {
                self.client_id_action = Some(Some(id));
            }
        });
        if own.is_some() && has_default && ui.button("Use the Client ID of this build again...").clicked() {
            self.client_id_action = Some(None);
        }
        ui.label(rich(format!("Create an app on the Spotify dashboard and add the redirect URI {DEFAULT_REDIRECT_URI} to it. Your own app has its own limits, which helps when Spotify limits the shared one."), 12.0, muted));
    }

    /// Switches the Client ID and restarts the program, which then shows the login screen.
    pub(super) fn switch_client_id_now(&mut self, ctx: &egui::Context, id: Option<String>) {
        self.client_id_switch = None;
        match switch_client_id(self.client.store(), id.as_deref()) {
            Ok(()) => {
                self.relaunch = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(e) => self.app.apply(Msg::Error(format!("Cannot switch the Client ID: {e}"))),
        }
    }

    /// Deletes the login and restarts the program, which then shows the login screen.
    pub(super) fn log_out(&mut self, ctx: &egui::Context) {
        self.logout_requested = false;
        self.confirm_logout = false;
        match forget_login(self.client.store()) {
            Ok(()) => {
                self.relaunch = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(e) => self.app.apply(Msg::Error(format!("Cannot log out: {e}"))),
        }
    }
}

enum LoginState {
    Idle,
    /// The browser was opened; the link is kept so it can be opened or copied again.
    Waiting(Option<String>),
    Failed(String),
}

enum LoginEvent {
    Url(String),
    Done(std::result::Result<Session, String>),
}

pub(super) struct LoginScreen {
    config: PathBuf,
    client_id: String,
    /// The ID comes from the build, so the field is not shown.
    fixed_id: bool,
    /// The ID of the build or the environment, if there is one (it stays available when the
    /// user types an own one).
    default_id: Option<String>,
    state: LoginState,
    /// A line above the button, for example "You are logged out".
    note: Option<String>,
    tx: mpsc::UnboundedSender<LoginEvent>,
    rx: mpsc::UnboundedReceiver<LoginEvent>,
    task: Option<tokio::task::JoinHandle<()>>,
    icon: Option<egui::TextureHandle>,
}

impl LoginScreen {
    pub(super) fn new(config: PathBuf, note: Option<String>) -> Self {
        let from_env = std::env::var("CR1TIFY_CLIENT_ID").ok();
        Self::with_ids(config, note, from_env.as_deref(), BUILT_IN_CLIENT_ID)
    }

    /// An ID from the environment or the build is fixed: it is used and the field is not shown,
    /// so the user only presses the button. Otherwise the remembered ID fills the field.
    fn with_ids(config: PathBuf, note: Option<String>, from_env: Option<&str>, built_in: Option<&str>) -> Self {
        let default_id = default_client_id(from_env, built_in);
        // An app of the user's own comes first, then the one of the build, then the one used last.
        let (client_id, fixed_id) = match (read_own_client_id(&config), &default_id) {
            (Some(own), _) => (own, false),
            (None, Some(default)) => (default.clone(), true),
            (None, None) => (read_client_id(&config).unwrap_or_default(), false),
        };
        let (tx, rx) = mpsc::unbounded_channel();
        LoginScreen { config, client_id, fixed_id, default_id, state: LoginState::Idle, note, tx, rx, task: None, icon: None }
    }

    fn waiting(&self) -> bool {
        matches!(self.state, LoginState::Waiting(_))
    }

    /// Keeps the ID that is used for the login. Next to an ID of the build, a typed one is the
    /// user's own choice and stays.
    fn remember(&self, id: &str) {
        save_client_id(&self.config, id);
        if self.default_id.is_some() && !self.fixed_id {
            save_own_client_id(&self.config, id);
        }
    }

    /// Opens the browser and waits for Spotify's answer in the background.
    fn start(&mut self) {
        let id = self.client_id.trim().to_owned();
        if !valid_client_id(&id) {
            self.state = LoginState::Failed("That does not look like a Client ID (32 letters and digits)".into());
            return;
        }
        self.remember(&id);
        self.state = LoginState::Waiting(None);
        let tx = self.tx.clone();
        self.task = Some(tokio::spawn(async move {
            let http = reqwest::Client::new();
            let url_tx = tx.clone();
            let result = auth::login(&http, &id, DEFAULT_REDIRECT_URI, DEFAULT_SCOPES, move |url| {
                let _ = webbrowser::open(url);
                let _ = url_tx.send(LoginEvent::Url(url.to_owned()));
            })
            .await
            .map_err(|e| match e {
                Error::Io(io) if io.kind() == std::io::ErrorKind::AddrInUse => {
                    format!("Port 8888 is in use, close the program that uses it and try again ({io})")
                }
                other => other.to_string(),
            });
            let _ = tx.send(LoginEvent::Done(result));
        }));
    }

    fn cancel(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        self.state = LoginState::Idle;
    }

    /// Takes in what the login task reported. Returns the client of a finished login.
    fn poll(&mut self) -> Option<Client> {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                LoginEvent::Url(url) => {
                    if self.waiting() {
                        self.state = LoginState::Waiting(Some(url));
                    }
                }
                LoginEvent::Done(_) if !self.waiting() => {}
                LoginEvent::Done(Err(e)) => self.state = LoginState::Failed(e),
                LoginEvent::Done(Ok(session)) => {
                    self.task = None;
                    let store = SessionStore::new(self.config.join("session.json"));
                    if let Err(e) = store.save(&session) {
                        self.state = LoginState::Failed(format!("Cannot save the login: {e}"));
                        continue;
                    }
                    return Some(Client::new(session, Some(store)));
                }
            }
        }
        None
    }

    /// Draws the screen. Returns the client once the login is done.
    pub(super) fn draw(&mut self, ui: &mut egui::Ui) -> Option<Client> {
        let ctx = ui.ctx().clone();
        let done = self.poll();
        if self.waiting() {
            ctx.request_repaint_after(Duration::from_millis(300));
        }
        let rect = ui.max_rect();
        let bg = Color32::from_rgb(18, 18, 18);
        ui.painter().rect_filled(rect, 0.0, bg);
        let accent = read_saved_accent().unwrap_or(DEFAULT_ACCENT);
        let muted = Color32::from_gray(160);

        // The title bar: it moves the window and has the buttons.
        let bar = Rect::from_min_size(rect.min, vec2(rect.width(), titlebar::BAR_HEIGHT));
        let drag = Rect::from_min_max(bar.min, pos2(bar.right() - 3.0 * 46.0, bar.bottom()));
        let resp = ui.interact(drag, egui::Id::NULL.with("login drag"), Sense::click_and_drag());
        if resp.hovered() && ctx.input(|i| i.pointer.primary_pressed()) {
            GuiApp::begin_move(&ctx);
        }
        GuiApp::continue_move(&ctx);
        let icon = self
            .icon
            .get_or_insert_with(|| {
                let image = image::load_from_memory(include_bytes!("../../assets/icon.png")).expect("the icon is a valid PNG").into_rgba8();
                let size = [image.width() as usize, image.height() as usize];
                ctx.load_texture("login icon", egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw()), egui::TextureOptions::LINEAR)
            })
            .clone();
        let small = Rect::from_center_size(pos2(bar.left() + 20.0, bar.center().y), vec2(16.0, 16.0));
        egui::Image::new(&icon).fit_to_exact_size(small.size()).paint_at(ui, small);
        ui.painter().text(pos2(bar.left() + 36.0, bar.center().y), Align2::LEFT_CENTER, "Cr1TiFy", FontId::proportional(12.5), Color32::from_gray(210));
        GuiApp::draw_window_buttons(ui, &ctx, bar, Color32::from_gray(220));

        // The card.
        let width = 420.0_f32.min(rect.width() - 40.0);
        let body = Rect::from_min_max(pos2(rect.center().x - width / 2.0, bar.bottom() + 30.0), pos2(rect.center().x + width / 2.0, rect.bottom() - 20.0));
        let mut start = false;
        let mut cancel = false;
        let mut back_to_default = false;
        let mut own_app = false;
        ui.scope_builder(UiBuilder::new().max_rect(body), |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.add_space(((body.height() - 380.0) / 3.0).max(0.0));
                ui.vertical_centered(|ui| {
                    ui.add(egui::Image::new(&icon).fit_to_exact_size(vec2(72.0, 72.0)).corner_radius(16.0));
                    ui.add_space(14.0);
                    ui.label(rich("Welcome to Cr1TiFy", 28.0, Color32::WHITE));
                    ui.add_space(6.0);
                    ui.label(rich("Log in with your Spotify account. Everything in the app then runs through that account.", 14.0, muted));
                });
                ui.add_space(22.0);
                if let Some(note) = &self.note {
                    ui.label(rich(note, 13.0, accent));
                    ui.add_space(8.0);
                }

                let busy = self.waiting();
                if !self.fixed_id {
                    ui.label(rich("Client ID of your Spotify app", 13.0, Color32::from_gray(210)));
                    let edit = ui.add_enabled(
                        !busy,
                        egui::TextEdit::singleline(&mut self.client_id).hint_text("32 letters and digits").desired_width(f32::INFINITY),
                    );
                    if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !busy {
                        start = true;
                    }
                    ui.add_space(4.0);
                    ui.label(rich(
                        format!("Create an app on the Spotify dashboard, add the redirect URI {DEFAULT_REDIRECT_URI} to it and paste its Client ID here. It is remembered."),
                        12.0,
                        muted,
                    ));
                    ui.horizontal(|ui| {
                        if ui.small_button("Open the dashboard").clicked() {
                            let _ = webbrowser::open(DASHBOARD_URL);
                        }
                        if ui.small_button("Copy the redirect URI").clicked() {
                            ui.ctx().copy_text(DEFAULT_REDIRECT_URI.to_owned());
                        }
                        if self.default_id.is_some() && !busy && ui.small_button("Use the Client ID of this build").clicked() {
                            back_to_default = true;
                        }
                    });
                    ui.add_space(14.0);
                }

                match &self.state {
                    LoginState::Idle => {}
                    LoginState::Waiting(url) => {
                        ui.label(rich("Waiting for the browser. Finish the login there, then come back.", 13.0, accent));
                        if let Some(url) = url {
                            ui.horizontal(|ui| {
                                if ui.small_button("Open the page again").clicked() {
                                    let _ = webbrowser::open(url);
                                }
                                if ui.small_button("Copy the link").clicked() {
                                    ui.ctx().copy_text(url.clone());
                                }
                            });
                        }
                        ui.add_space(8.0);
                    }
                    LoginState::Failed(e) => {
                        ui.label(rich(e, 13.0, Color32::from_rgb(255, 120, 120)));
                        ui.add_space(8.0);
                    }
                }

                ui.vertical_centered(|ui| {
                    if busy {
                        if ui.add_sized([200.0, 38.0], egui::Button::new("Cancel")).clicked() {
                            cancel = true;
                        }
                    } else {
                        let button = egui::Button::new(rich("Log in with Spotify", 15.0, Color32::BLACK)).fill(accent).corner_radius(8.0);
                        if ui.add_sized([240.0, 40.0], button).clicked() {
                            start = true;
                        }
                        if self.fixed_id {
                            ui.add_space(6.0);
                            if ui.small_button("Use my own Spotify app (Client ID)").on_hover_text("For an app you made on the Spotify dashboard, with its own limits").clicked() {
                                own_app = true;
                            }
                        }
                    }
                });
            });
        });
        if back_to_default && let Some(default) = self.default_id.clone() {
            clear_own_client_id(&self.config);
            self.client_id = default;
            self.fixed_id = true;
        }
        if own_app {
            self.fixed_id = false;
            self.client_id.clear();
        }
        if cancel {
            self.cancel();
        } else if start {
            self.start();
        }
        GuiApp::handle_resize_edges(&ctx);
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cr1tify-login-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn client_ids_are_checked_and_remembered() {
        assert!(valid_client_id("ed51fb9044cf4be6add281cfc94dd03b"));
        assert!(!valid_client_id(""));
        assert!(!valid_client_id("short"));
        assert!(!valid_client_id("has spaces in it but is long enough"));
        let dir = temp("id");
        assert_eq!(read_client_id(&dir), None);
        save_client_id(&dir, "  ed51fb9044cf4be6add281cfc94dd03b \n");
        assert_eq!(read_client_id(&dir).as_deref(), Some("ed51fb9044cf4be6add281cfc94dd03b"));
        std::fs::write(client_id_file(&dir), "garbage!").unwrap();
        assert_eq!(read_client_id(&dir), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_remembered_id_is_filled_in() {
        let dir = temp("fill");
        save_client_id(&dir, "0123456789abcdef0123456789abcdef");
        let screen = LoginScreen::with_ids(dir.clone(), Some("Logged out".into()), None, None);
        assert_eq!(screen.client_id, "0123456789abcdef0123456789abcdef");
        assert!(!screen.fixed_id);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn an_id_from_the_build_wins_and_hides_the_field() {
        let dir = temp("built-in");
        save_client_id(&dir, "0123456789abcdef0123456789abcdef");
        let build = "ffffffffffffffffffffffffffffffff";
        let screen = LoginScreen::with_ids(dir.clone(), None, None, Some(build));
        assert_eq!(screen.client_id, build);
        assert!(screen.fixed_id);
        // The environment is tried first, and a bad value is skipped.
        let env = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
        assert_eq!(LoginScreen::with_ids(dir.clone(), None, Some(env), Some(build)).client_id, env);
        let skipped = LoginScreen::with_ids(dir.clone(), None, Some("bad"), Some(build));
        assert_eq!(skipped.client_id, build);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn an_own_id_wins_over_the_build_and_can_be_given_up_again() {
        let dir = temp("own");
        let build = "ffffffffffffffffffffffffffffffff";
        let own = "0123456789abcdef0123456789abcdef";
        // Nothing chosen: the build's ID, field hidden.
        let screen = LoginScreen::with_ids(dir.clone(), None, None, Some(build));
        assert_eq!((screen.client_id.as_str(), screen.fixed_id), (build, true));
        // Typing an own one on the screen keeps it for the next start.
        let mut screen = screen;
        screen.fixed_id = false;
        screen.client_id = own.into();
        screen.remember(own);
        assert_eq!(read_own_client_id(&dir).as_deref(), Some(own));
        let again = LoginScreen::with_ids(dir.clone(), None, None, Some(build));
        assert_eq!((again.client_id.as_str(), again.fixed_id), (own, false), "the field shows the own one");
        assert_eq!(again.default_id.as_deref(), Some(build), "the build's one stays available");
        // A bad file is ignored, and clearing goes back to the build.
        std::fs::write(own_client_id_file(&dir), "bad!").unwrap();
        assert_eq!(LoginScreen::with_ids(dir.clone(), None, None, Some(build)).client_id, build);
        save_own_client_id(&dir, own);
        clear_own_client_id(&dir);
        assert_eq!(read_own_client_id(&dir), None);
        // Without an ID of the build, an own file is not written (the remembered one does it).
        let plain = LoginScreen::with_ids(dir.clone(), None, None, None);
        plain.remember(own);
        assert_eq!(read_own_client_id(&dir), None);
        assert_eq!(read_client_id(&dir).as_deref(), Some(own));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn switching_the_client_id_logs_out_and_keeps_the_choice() {
        let dir = temp("switch");
        let store = SessionStore::new(dir.join("session.json"));
        let session = Session {
            client_id: "ffffffffffffffffffffffffffffffff".into(),
            redirect_uri: DEFAULT_REDIRECT_URI.into(),
            token: auth::Token { access_token: "a".into(), refresh_token: None, expires_at: 0, scope: String::new() },
        };
        let own = "0123456789abcdef0123456789abcdef";
        store.save(&session).unwrap();
        assert!(switch_client_id(Some(&store), Some("nope")).is_err());
        assert!(store.path().exists(), "a bad ID changes nothing");
        switch_client_id(Some(&store), Some(&format!(" {own} "))).unwrap();
        assert!(!store.path().exists());
        assert_eq!(read_own_client_id(&dir).as_deref(), Some(own));
        store.save(&session).unwrap();
        switch_client_id(Some(&store), None).unwrap();
        assert_eq!(read_own_client_id(&dir), None);
        assert!(switch_client_id(None, Some(own)).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_bad_id_is_refused_before_the_browser_opens() {
        let dir = temp("bad");
        let mut screen = LoginScreen::new(dir.clone(), None);
        screen.client_id = "nope".into();
        screen.start();
        assert!(matches!(screen.state, LoginState::Failed(_)));
        assert!(screen.task.is_none());
        assert_eq!(read_client_id(&dir), None, "nothing is saved for a bad id");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_finished_login_saves_the_session_and_gives_a_client() {
        let dir = temp("done");
        let mut screen = LoginScreen::new(dir.clone(), None);
        screen.state = LoginState::Waiting(None);
        let session = Session {
            client_id: "0123456789abcdef0123456789abcdef".into(),
            redirect_uri: DEFAULT_REDIRECT_URI.into(),
            token: auth::Token { access_token: "a".into(), refresh_token: Some("r".into()), expires_at: auth::now_secs() + 3600, scope: String::new() },
        };
        screen.tx.send(LoginEvent::Url("https://accounts.spotify.com/authorize?x".into())).unwrap();
        assert!(screen.poll().is_none());
        assert!(matches!(&screen.state, LoginState::Waiting(Some(u)) if u.contains("authorize")));
        screen.tx.send(LoginEvent::Done(Ok(session))).unwrap();
        let client = screen.poll().expect("a client");
        assert!(client.store().is_some());
        let saved = SessionStore::new(dir.join("session.json")).load().unwrap();
        assert_eq!(saved.client_id, "0123456789abcdef0123456789abcdef");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn logging_out_keeps_the_client_id_and_deletes_the_session() {
        let dir = temp("logout");
        let store = SessionStore::new(dir.join("session.json"));
        let session = Session {
            client_id: "0123456789abcdef0123456789abcdef".into(),
            redirect_uri: DEFAULT_REDIRECT_URI.into(),
            token: auth::Token { access_token: "a".into(), refresh_token: None, expires_at: 0, scope: String::new() },
        };
        store.save(&session).unwrap();
        forget_login(Some(&store)).unwrap();
        assert!(!store.path().exists());
        assert_eq!(read_client_id(&dir).as_deref(), Some("0123456789abcdef0123456789abcdef"));
        // A second logout, or one without a saved session, is not an error.
        forget_login(Some(&store)).unwrap();
        forget_login(None).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_failed_login_shows_why_and_a_cancelled_one_is_ignored() {
        let dir = temp("fail");
        let mut screen = LoginScreen::new(dir.clone(), None);
        screen.state = LoginState::Waiting(None);
        screen.tx.send(LoginEvent::Done(Err("denied".into()))).unwrap();
        assert!(screen.poll().is_none());
        assert!(matches!(&screen.state, LoginState::Failed(e) if e == "denied"));
        // An answer that arrives after Cancel is dropped.
        screen.cancel();
        screen.tx.send(LoginEvent::Done(Err("late".into()))).unwrap();
        assert!(screen.poll().is_none());
        assert!(matches!(screen.state, LoginState::Idle));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
