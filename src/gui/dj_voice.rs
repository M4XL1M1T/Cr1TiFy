//! A voice for the DJ. The Web API starts Spotify's DJ playlist but not its voice, so the
//! window announces the songs itself with the speech of Windows: a greeting when the DJ
//! starts, then the title and the artist of every new song. The voice speaks German when
//! the voice of Windows is German, else English.

use std::sync::mpsc::{self, Receiver, Sender};

/// File in the config folder: "on" or "off".
const VOICE_FILE: &str = "gui-dj-voice.txt";
/// File in the config folder: the name the DJ greets with. Empty: no name.
const NAME_FILE: &str = "gui-dj-name.txt";

/// What the voice says next.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Line {
    pub title: String,
    pub artist: String,
    /// The first song since the DJ started: the DJ greets.
    pub first: bool,
    pub name: String,
}

/// Watches the playing song and hands new ones to the speaking thread.
pub(super) struct DjVoice {
    pub on: bool,
    pub name: String,
    /// The song that was announced last, `None` while the DJ does not play.
    last: Option<String>,
    /// Count of songs announced since the DJ started, to vary the words.
    count: usize,
    tx: Option<Sender<(Line, usize)>>,
}

impl DjVoice {
    pub(super) fn load() -> Self {
        let read = |file: &str| if cfg!(test) { None } else { crate::equalizer::config_dir().and_then(|d| std::fs::read_to_string(d.join(file)).ok()) };
        Self {
            on: read(VOICE_FILE).is_none_or(|t| t.trim() != "off"),
            name: read(NAME_FILE).map(|t| t.trim().to_owned()).unwrap_or_default(),
            last: None,
            count: 0,
            tx: None,
        }
    }

    pub(super) fn save(&self) {
        if cfg!(test) {
            return;
        }
        if let Some(dir) = crate::equalizer::config_dir() {
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(dir.join(VOICE_FILE), if self.on { "on" } else { "off" });
            let _ = std::fs::write(dir.join(NAME_FILE), self.name.trim());
        }
    }

    /// Called every frame with the state of the player. Returns the line to say, if a new
    /// song of the DJ started (also used by the tests).
    pub(super) fn observe(&mut self, dj: bool, playing: bool, song: Option<(&str, &str, &str)>) -> Option<Line> {
        if !dj {
            self.last = None;
            self.count = 0;
            return None;
        }
        let (id, title, artist) = song?;
        if !playing || self.last.as_deref() == Some(id) {
            return None;
        }
        self.last = Some(id.to_owned());
        self.count += 1;
        let line = Line { title: title.to_owned(), artist: artist.to_owned(), first: self.count == 1, name: self.name.clone() };
        if self.on {
            self.say(&line);
        }
        Some(line)
    }

    fn say(&mut self, line: &Line) {
        if cfg!(test) {
            return;
        }
        let tx = self.tx.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || speaker(rx));
            tx
        });
        let _ = tx.send((line.clone(), self.count));
    }
}

/// The words for a song. `n` varies them from song to song.
pub(super) fn words(line: &Line, n: usize, german: bool) -> String {
    let (t, a) = (&line.title, &line.artist);
    if line.first {
        return match (german, line.name.is_empty()) {
            (true, true) => format!("Hi, hier ist dein DJ. Wir starten mit {t} von {a}."),
            (true, false) => format!("Hi, {} hier, dein DJ. Wir starten mit {t} von {a}.", line.name),
            (false, true) => format!("Hey, it's your DJ. Let's start with {t} by {a}."),
            (false, false) => format!("Hey, {} here, your DJ. Let's start with {t} by {a}.", line.name),
        };
    }
    let german_lines = [format!("Als Nächstes: {t} von {a}."), format!("Jetzt kommt {a} mit {t}."), format!("Hier ist {t} von {a}."), format!("Weiter geht's mit {a}. {t}.")];
    let english_lines = [format!("Up next: {t} by {a}."), format!("Here comes {a} with {t}."), format!("This is {t} by {a}."), format!("Keeping it going with {a}. {t}.")];
    let lines = if german { german_lines } else { english_lines };
    lines[n % lines.len()].clone()
}

/// Speaks what arrives, one text at a time. A new text cuts the one being spoken, so a
/// skipped song is not announced to its end.
fn speaker(rx: Receiver<(Line, usize)>) {
    let german = speech::german();
    let mut next = None;
    loop {
        let Some((line, n)) = next.take().or_else(|| rx.recv().ok()) else { return };
        next = speech::speak(&words(&line, n, german), &rx);
    }
}

#[cfg(windows)]
mod speech {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc::{Receiver, RecvTimeoutError},
        },
        time::Duration,
    };

    use super::Line;
    use windows::{
        Foundation::TypedEventHandler,
        Media::{Core::MediaSource, Playback::MediaPlayer, SpeechSynthesis::SpeechSynthesizer},
        Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx},
        core::HSTRING,
    };

    /// Whether the voice of Windows speaks German.
    pub(super) fn german() -> bool {
        // SAFETY: plain COM initialization of the calling thread.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        SpeechSynthesizer::DefaultVoice().and_then(|v| v.Language()).is_ok_and(|l| l.to_string().to_lowercase().starts_with("de"))
    }

    /// Speaks `text` to its end, or until the next line arrives, which is returned.
    pub(super) fn speak(text: &str, rx: &Receiver<(Line, usize)>) -> Option<(Line, usize)> {
        match play(text, rx) {
            Ok(next) => next,
            Err(e) => {
                if std::env::var_os("CR1TIFY_DEBUG").is_some() {
                    eprintln!("dj voice: {e}");
                }
                None
            }
        }
    }

    fn play(text: &str, rx: &Receiver<(Line, usize)>) -> windows::core::Result<Option<(Line, usize)>> {
        // SAFETY: plain COM initialization of this thread.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let synth = SpeechSynthesizer::new()?;
        let stream = synth.SynthesizeTextToStreamAsync(&HSTRING::from(text))?.join()?;
        let player = MediaPlayer::new()?;
        let ended = Arc::new(AtomicBool::new(false));
        let flag = ended.clone();
        player.MediaEnded(&TypedEventHandler::new(move |_, _| {
            flag.store(true, Ordering::SeqCst);
            Ok(())
        }))?;
        player.SetSource(&MediaSource::CreateFromStream(&stream, &stream.ContentType()?)?)?;
        player.Play()?;
        // A long title takes some seconds; a minute is the limit if the end is never told.
        for _ in 0..600 {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(next) => {
                    let _ = player.Pause();
                    return Ok(Some(next));
                }
                Err(RecvTimeoutError::Disconnected) => return Ok(None),
                Err(RecvTimeoutError::Timeout) if ended.load(Ordering::SeqCst) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        Ok(None)
    }

    #[cfg(test)]
    mod tests {
        /// Speaks for real: run it by hand with `cargo test --features gui dj_voice -- --ignored`.
        #[test]
        #[ignore]
        fn the_voice_speaks() {
            let (_tx, rx) = std::sync::mpsc::channel();
            let line = super::Line { title: "Song".into(), artist: "Band".into(), first: true, name: "Ben".into() };
            let start = std::time::Instant::now();
            assert!(super::play(&super::super::words(&line, 1, super::german()), &rx).is_ok());
            // The end of the speech is told: it does not wait for the limit of a minute.
            assert!(start.elapsed() < std::time::Duration::from_secs(20), "{:?}", start.elapsed());
        }
    }
}

#[cfg(not(windows))]
mod speech {
    use std::sync::mpsc::Receiver;

    use super::Line;

    pub(super) fn german() -> bool {
        false
    }

    pub(super) fn speak(_text: &str, _rx: &Receiver<(Line, usize)>) -> Option<(Line, usize)> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_new_song_of_the_dj_is_announced_once() {
        let mut voice = DjVoice::load();
        let first = voice.observe(true, true, Some(("a", "Song A", "Artist A"))).unwrap();
        assert!(first.first);
        assert_eq!(voice.observe(true, true, Some(("a", "Song A", "Artist A"))), None);
        let second = voice.observe(true, true, Some(("b", "Song B", "Artist B"))).unwrap();
        assert!(!second.first);
        assert_eq!(second.title, "Song B");
    }

    #[test]
    fn nothing_is_said_without_the_dj_or_while_paused() {
        let mut voice = DjVoice::load();
        assert_eq!(voice.observe(false, true, Some(("a", "A", "B"))), None);
        assert_eq!(voice.observe(true, false, Some(("a", "A", "B"))), None);
        // After a pause the song is still new and the DJ greets.
        assert!(voice.observe(true, true, Some(("a", "A", "B"))).unwrap().first);
        // Leaving the DJ and coming back greets again.
        voice.observe(false, true, Some(("x", "X", "Y")));
        assert!(voice.observe(true, true, Some(("c", "C", "D"))).unwrap().first);
    }

    #[test]
    fn the_greeting_uses_the_name() {
        let line = Line { title: "Song".into(), artist: "Band".into(), first: true, name: "Ben".into() };
        assert_eq!(words(&line, 1, true), "Hi, Ben hier, dein DJ. Wir starten mit Song von Band.");
        let nameless = Line { name: String::new(), ..line.clone() };
        assert_eq!(words(&nameless, 1, false), "Hey, it's your DJ. Let's start with Song by Band.");
        let later = Line { first: false, ..line };
        assert_eq!(words(&later, 0, true), "Als Nächstes: Song von Band.");
    }
}
