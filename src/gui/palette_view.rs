//! The command palette (`Ctrl+Shift+P`): one box in which you type a few letters of what you
//! want and press Enter. It knows pages, playback, themes and settings, and the commands
//! that plugins bring (see [`crate::plugins`]).

use super::*;

/// What a palette entry does.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Cmd {
    Home,
    Dj,
    Library,
    LikedSongs,
    Queue,
    /// The small window that stays on top.
    Mini,
    Stats,
    Releases,
    /// The playlists Spotify makes for you, read through the web player.
    SpotifyLists,
    /// Pauses after this many minutes, 0 turns the timer off.
    Sleep(u32),
    Lyrics,
    NowPlaying,
    NowFullscreen,
    Search,
    Settings,
    PlayPause,
    Next,
    Previous,
    Shuffle,
    ShuffleLiked,
    Repeat,
    VolumeUp,
    VolumeDown,
    Like,
    Theme(usize),
    CoverColors,
    FindDuplicates,
    SmartPlaylists,
    CheckUpdates,
    /// Opens the window that imports a theme from a link.
    ImportTheme,
    /// Imports the theme at this address right away.
    ImportThemeFrom(String),
    /// Opens the settings at the account section, ready to confirm the logout.
    LogOut,
    /// A command of the plugin with this name.
    Plugin { plugin: String, command: String },
}

#[derive(Debug, Clone)]
pub(super) struct Entry {
    pub cmd: Cmd,
    pub title: String,
}

pub(super) struct Palette {
    query: String,
    selected: usize,
}

const VISIBLE: usize = 9;

/// How well `query` fits `title`: `None` when the letters do not all appear in order, else a
/// score where more is better. Matches at the start of a word and in a row count extra.
pub(super) fn fuzzy(query: &str, title: &str) -> Option<i32> {
    let title: Vec<char> = title.chars().flat_map(|c| c.to_lowercase()).collect();
    let mut score = 0;
    let mut at = 0;
    let mut previous: Option<usize> = None;
    for q in query.chars().flat_map(|c| c.to_lowercase()).filter(|c| !c.is_whitespace()) {
        let found = (at..title.len()).find(|&i| title[i] == q)?;
        score += 10;
        if previous == Some(found.wrapping_sub(1)) {
            score += 8;
        }
        if found == 0 || !title[found - 1].is_alphanumeric() {
            score += 6;
        }
        // The earlier in the title, the better.
        score -= (found as i32).min(20) / 4;
        previous = Some(found);
        at = found + 1;
    }
    Some(score)
}

/// The entries that fit `query`, best first. An empty query keeps the given order.
pub(super) fn filter(entries: &[Entry], query: &str) -> Vec<Entry> {
    if query.trim().is_empty() {
        return entries.to_vec();
    }
    let mut scored: Vec<(i32, usize)> = entries.iter().enumerate().filter_map(|(i, e)| Some((fuzzy(query, &e.title)?, i))).collect();
    // Higher scores first, equal ones keep their order.
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, i)| entries[i].clone()).collect()
}

impl GuiApp {
    pub(super) fn toggle_palette(&mut self) {
        self.palette = match self.palette {
            Some(_) => None,
            None => Some(Palette { query: String::new(), selected: 0 }),
        };
    }

    /// Everything the palette can do right now.
    pub(super) fn palette_entries(&self) -> Vec<Entry> {
        let mut out = Vec::new();
        let mut add = |cmd: Cmd, title: &str| out.push(Entry { cmd, title: title.to_owned() });
        add(Cmd::Home, "Go to Home");
        add(Cmd::Library, "Go to Your Library");
        add(Cmd::LikedSongs, "Go to Liked Songs");
        add(Cmd::Queue, "Show or hide the Queue");
        add(Cmd::Mini, if self.mini { "Back to the full window" } else { "Switch to the mini player" });
        add(Cmd::Stats, "Open Stats and history");
        add(Cmd::Releases, "Open New releases of followed artists");
        add(Cmd::SpotifyLists, "Spotify's own playlists (Discover Weekly, Daily Mixes)");
        add(Cmd::Dj, "Start Spotify DJ (experimental, plays on the Spotify app)");
        match self.sleep_at {
            Some(at) => {
                let left = at.saturating_duration_since(Instant::now()).as_secs().div_ceil(60);
                add(Cmd::Sleep(0), &format!("Sleep timer: turn off ({left} min left)"));
            }
            None => {
                for minutes in [15, 30, 60] {
                    add(Cmd::Sleep(minutes), &format!("Sleep timer: pause in {minutes} minutes"));
                }
            }
        }
        add(Cmd::Lyrics, "Show Lyrics");
        add(Cmd::NowPlaying, "Show Now Playing");
        add(Cmd::NowFullscreen, "Now Playing in fullscreen");
        add(Cmd::Search, "Search");
        add(Cmd::Settings, "Open Settings");
        add(Cmd::PlayPause, "Play or pause");
        add(Cmd::Next, "Next song");
        add(Cmd::Previous, "Previous song");
        add(Cmd::Shuffle, "Toggle shuffle");
        add(Cmd::ShuffleLiked, "Shuffle Liked Songs, artists apart");
        add(Cmd::Repeat, "Change repeat mode");
        add(Cmd::VolumeUp, "Volume up");
        add(Cmd::VolumeDown, "Volume down");
        add(Cmd::Like, "Like or unlike the playing song");
        add(Cmd::CoverColors, if self.cover_colors_on { "Colors from the cover: turn off" } else { "Colors from the cover: turn on" });
        add(Cmd::SmartPlaylists, "Smart playlists...");
        add(Cmd::CheckUpdates, "Check for updates");
        add(Cmd::ImportTheme, "Import a theme from a link...");
        add(Cmd::LogOut, "Log out");
        if let Some(view) = self.app.detail_view()
            && view.tab != Tab::Albums
        {
            add(Cmd::FindDuplicates, "Clean up this playlist (duplicates, sorting)");
        }
        for (i, source) in self.sources.iter().enumerate() {
            out.push(Entry { cmd: Cmd::Theme(i), title: format!("Theme: {}", source.name) });
        }
        for (plugin, command, title) in self.plugin_commands() {
            out.push(Entry { cmd: Cmd::Plugin { plugin, command }, title });
        }
        out
    }

    pub(super) fn run_command(&mut self, cmd: Cmd) {
        let mut actions = Vec::new();
        match cmd {
            Cmd::Home => {
                self.close_overlays();
                actions.extend(self.app.switch_tab(Tab::Playing));
            }
            Cmd::Library => {
                self.close_overlays();
                actions.extend(self.app.switch_tab(self.library_tab));
            }
            Cmd::LikedSongs => {
                self.close_overlays();
                actions.extend(self.app.switch_tab(Tab::Liked));
            }
            Cmd::Queue => self.toggle_queue(),
            Cmd::Mini => self.toggle_mini(),
            Cmd::Stats => self.open_stats(),
            Cmd::Releases => self.open_releases(),
            Cmd::SpotifyLists => self.open_site_page(),
            Cmd::Dj => actions.push(Action::StartDj),
            Cmd::Sleep(0) => {
                self.sleep_at = None;
                self.app.apply(Msg::Notice("Sleep timer is off".into()));
            }
            Cmd::Sleep(minutes) => {
                self.sleep_at = Some(Instant::now() + Duration::from_secs(u64::from(minutes) * 60));
                self.app.apply(Msg::Notice(format!("Pausing in {minutes} minutes")));
            }
            Cmd::Lyrics => {
                if !self.show_lyrics {
                    self.close_overlays();
                    self.toggle_lyrics();
                }
            }
            Cmd::NowPlaying => {
                if !self.show_now {
                    self.toggle_now(false);
                }
            }
            Cmd::NowFullscreen => {
                if !self.show_now {
                    self.toggle_now(true);
                } else {
                    self.set_now_fullscreen(true);
                }
            }
            Cmd::Search => self.search.focus = true,
            Cmd::Settings => {
                if !self.show_settings {
                    self.toggle_settings();
                }
            }
            Cmd::PlayPause => actions.extend(self.app.toggle_play()),
            Cmd::Next => actions.push(Action::Next),
            Cmd::Previous => actions.push(Action::Previous),
            Cmd::Shuffle => actions.extend(self.app.toggle_shuffle()),
            Cmd::ShuffleLiked => actions.push(Action::PlaySpread { source: crate::shuffle::Source::Liked, name: "Liked Songs".into() }),
            Cmd::Repeat => actions.extend(self.app.cycle_repeat()),
            Cmd::VolumeUp => actions.extend(self.app.change_volume(10)),
            Cmd::VolumeDown => actions.extend(self.app.change_volume(-10)),
            Cmd::Like => actions.extend(self.app.toggle_like_current()),
            Cmd::Theme(i) => {
                self.set_theme(i);
                if let Some(source) = self.sources.get(i) {
                    save_theme(&source.name);
                }
            }
            Cmd::CoverColors => {
                self.cover_colors_on = !self.cover_colors_on;
                save_cover_colors(self.cover_colors_on);
                self.set_theme(self.source);
            }
            Cmd::FindDuplicates => {
                if let Some(view) = self.app.detail_view().cloned() {
                    self.start_dedup(&view.uri, &view.name);
                }
            }
            Cmd::SmartPlaylists => self.show_smart = true,
            Cmd::CheckUpdates => self.start_update_check(true),
            Cmd::ImportTheme => self.open_theme_import(),
            Cmd::ImportThemeFrom(url) => self.start_theme_import(&url),
            Cmd::LogOut => {
                if !self.show_settings {
                    self.toggle_settings();
                }
                self.confirm_logout = true;
            }
            Cmd::Plugin { plugin, command } => self.run_plugin_command(&plugin, &command),
        }
        self.run(actions);
    }

    pub(super) fn draw_palette(&mut self, ctx: &egui::Context) {
        let Some(palette) = &self.palette else { return };
        let (mut query, mut selected) = (palette.query.clone(), palette.selected);
        let mut entries = filter(&self.palette_entries(), &query);
        // A pasted address is offered as a theme to import, at the top.
        let typed = query.trim();
        if typed.starts_with("http") && typed.contains("://") {
            entries.insert(0, Entry { cmd: Cmd::ImportThemeFrom(typed.to_owned()), title: format!("Import theme from {typed}") });
        }
        let last = entries.len().saturating_sub(1);

        // Keys first, so the text box does not use the arrows for the cursor.
        let (down, up, enter, escape) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
            )
        });
        if down {
            selected = (selected + 1).min(last);
        }
        if up {
            selected = selected.saturating_sub(1);
        }
        selected = selected.min(last);

        let th = self.theme.clone();
        let popup = th.style(&["popup"], false);
        let fill = popup.background.map_or(Color32::from_rgb(40, 40, 40), Fill::color);
        let text = th.color(&["body"], Color32::WHITE);
        let muted = th.color(&["muted"], Color32::GRAY);
        let accent = th.color(&["accent"], Color32::GREEN);
        let mut chosen = None;

        let screen = ctx.content_rect();
        let width = (screen.width() - 40.0).clamp(300.0, 560.0);
        egui::Area::new(egui::Id::NULL.with("palette"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos2(screen.center().x - width / 2.0, screen.top() + 80.0))
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(over(Color32::from_rgb(20, 20, 20), fill).gamma_multiply(1.0))
                    .corner_radius(10.0)
                    .stroke(Stroke::new(1.0, Color32::from_white_alpha(36)))
                    .inner_margin(10.0)
                    .shadow(egui::epaint::Shadow { offset: [0, 10], blur: 30, spread: 0, color: Color32::from_black_alpha(120) })
                    .show(ui, |ui| {
                        ui.set_width(width - 20.0);
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut query)
                                .hint_text("Type a command")
                                .desired_width(f32::INFINITY)
                                .font(FontId::proportional(16.0)),
                        );
                        edit.request_focus();
                        ui.add_space(6.0);
                        if entries.is_empty() {
                            ui.label(rich("Nothing fits", 13.0, muted));
                        }
                        // The window of rows around the selection.
                        let first = selected.saturating_sub(VISIBLE - 1).min(entries.len().saturating_sub(VISIBLE));
                        for (i, entry) in entries.iter().enumerate().skip(first).take(VISIBLE) {
                            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
                            let hot = i == selected;
                            if hot || resp.hovered() {
                                ui.painter().rect_filled(rect, 6.0, if hot { accent.gamma_multiply(0.30) } else { Color32::from_white_alpha(14) });
                            }
                            ui.painter().text(pos2(rect.left() + 10.0, rect.center().y), Align2::LEFT_CENTER, &entry.title, FontId::proportional(14.0), text);
                            if resp.clicked() {
                                chosen = Some(entry.cmd.clone());
                            }
                        }
                    });
            });

        if enter && let Some(entry) = entries.get(selected) {
            chosen = Some(entry.cmd.clone());
        }
        match (chosen, escape) {
            (Some(cmd), _) => {
                self.palette = None;
                self.run_command(cmd);
            }
            (None, true) => self.palette = None,
            (None, false) => {
                // A new text starts at the top of the list again.
                let moved = self.palette.as_ref().is_some_and(|p| p.query != query);
                self.palette = Some(Palette { query, selected: if moved { 0 } else { selected } });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(title: &str) -> Entry {
        Entry { cmd: Cmd::Home, title: title.into() }
    }

    #[test]
    fn letters_must_appear_in_order() {
        assert!(fuzzy("tgl", "Toggle shuffle").is_some());
        assert!(fuzzy("glt", "Toggle shuffle").is_none());
        assert!(fuzzy("", "Anything").is_some());
        assert!(fuzzy("x", "abc").is_none());
    }

    #[test]
    fn word_starts_and_runs_score_higher() {
        let word_start = fuzzy("sh", "Toggle shuffle").unwrap();
        let scattered = fuzzy("sh", "Show the queue").unwrap();
        let inside = fuzzy("uf", "Toggle shuffle").unwrap();
        assert!(word_start > inside, "{word_start} {inside}");
        assert!(scattered > 0);
    }

    #[test]
    fn filtering_sorts_by_score_and_drops_misses() {
        let list = [entry("Go to Home"), entry("Open Settings"), entry("Theme: synthwave"), entry("Search")];
        let found = filter(&list, "se");
        let titles: Vec<&str> = found.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(titles[0], "Search", "{titles:?}");
        assert!(titles.contains(&"Open Settings"));
        assert!(!titles.contains(&"Go to Home") || titles.len() > 1);
        assert_eq!(filter(&list, "  ").len(), 4, "a blank query keeps everything");
        assert!(filter(&list, "zzz").is_empty());
    }

    #[test]
    fn case_does_not_matter() {
        assert!(fuzzy("THEME", "Theme: glass").is_some());
        assert!(fuzzy("glass", "THEME: GLASS").is_some());
    }
}
