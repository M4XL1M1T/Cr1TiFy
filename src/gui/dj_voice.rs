//! A voice for the DJ. The Web API starts Spotify's DJ playlist but not its voice, so the
//! window announces the songs itself: a greeting when the DJ starts, then the title and
//! the artist of every new song. It speaks with Piper (a free voice that runs on the
//! computer, its folder is set in the menu of the DJ) or else with the voice of Windows.
//! German when the voice is German, else English. The music can be turned down meanwhile.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
};

/// File in the config folder: "on" or "off".
const VOICE_FILE: &str = "gui-dj-voice.txt";
/// File in the config folder: the name the DJ greets with. Empty: no name.
const NAME_FILE: &str = "gui-dj-name.txt";
/// File in the config folder: the volume of the voice, 0 to 100.
const VOLUME_FILE: &str = "gui-dj-volume.txt";
/// File in the config folder: "on" turns the music down while the DJ speaks.
const DUCK_FILE: &str = "gui-dj-duck.txt";
/// File in the config folder: the folder with piper.exe and a voice (.onnx).
const PIPER_FILE: &str = "gui-dj-piper.txt";

/// How loud the music plays while the DJ speaks, as a share of its volume.
const DUCKED: f32 = 0.35;

/// What the voice says next.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Line {
    pub title: String,
    pub artist: String,
    /// The first song since the DJ started: the DJ greets.
    pub first: bool,
    pub name: String,
}

/// One announcement for the speaking thread.
struct Job {
    line: Line,
    n: usize,
    volume: f32,
    piper: Option<PathBuf>,
}

/// Watches the playing song and hands new ones to the speaking thread.
pub(super) struct DjVoice {
    pub on: bool,
    pub name: String,
    /// 0 to 100.
    pub volume: u8,
    pub duck: bool,
    /// The folder of Piper, empty for the voice of Windows.
    pub piper: String,
    /// The song that was announced last, `None` while the DJ does not play.
    last: Option<String>,
    /// Count of songs announced since the DJ started, to vary the words.
    count: usize,
    tx: Option<Sender<Job>>,
    /// Set by the speaking thread while it speaks.
    speaking: Arc<AtomicBool>,
    /// The volume of the music before it was turned down.
    ducked_from: Option<u8>,
}

impl DjVoice {
    pub(super) fn load() -> Self {
        let read = |file: &str| if cfg!(test) { None } else { crate::equalizer::config_dir().and_then(|d| std::fs::read_to_string(d.join(file)).ok()).map(|t| t.trim().to_owned()) };
        Self {
            on: read(VOICE_FILE).is_none_or(|t| t != "off"),
            name: read(NAME_FILE).unwrap_or_default(),
            volume: read(VOLUME_FILE).and_then(|t| t.parse().ok()).unwrap_or(50).min(100),
            duck: read(DUCK_FILE).is_none_or(|t| t != "off"),
            piper: read(PIPER_FILE).unwrap_or_default(),
            last: None,
            count: 0,
            tx: None,
            speaking: Arc::default(),
            ducked_from: None,
        }
    }

    pub(super) fn save(&self) {
        if cfg!(test) {
            return;
        }
        if let Some(dir) = crate::equalizer::config_dir() {
            let _ = std::fs::create_dir_all(&dir);
            let on_off = |b: bool| if b { "on" } else { "off" };
            let _ = std::fs::write(dir.join(VOICE_FILE), on_off(self.on));
            let _ = std::fs::write(dir.join(NAME_FILE), self.name.trim());
            let _ = std::fs::write(dir.join(VOLUME_FILE), self.volume.to_string());
            let _ = std::fs::write(dir.join(DUCK_FILE), on_off(self.duck));
            let _ = std::fs::write(dir.join(PIPER_FILE), self.piper.trim());
        }
    }

    /// Whether the folder of Piper holds what it needs (shown in the menu).
    pub(super) fn piper_ready(&self) -> Option<bool> {
        let folder = self.piper.trim();
        (!folder.is_empty()).then(|| piper_files(Path::new(folder)).is_some())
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

    /// The volume to give the music now: lower when the DJ starts to speak, the old one
    /// when it stops. `music` is the volume of the music right now.
    pub(super) fn duck_volume(&mut self, music: Option<u32>) -> Option<u8> {
        self.duck_step(self.speaking.load(Ordering::SeqCst), music)
    }

    fn duck_step(&mut self, speaking: bool, music: Option<u32>) -> Option<u8> {
        match (speaking && self.duck, self.ducked_from) {
            (true, None) => {
                let from = music? as u8;
                self.ducked_from = Some(from);
                Some((from as f32 * DUCKED).round() as u8)
            }
            (false, Some(from)) => {
                self.ducked_from = None;
                Some(from)
            }
            _ => None,
        }
    }

    fn say(&mut self, line: &Line) {
        if cfg!(test) {
            return;
        }
        let speaking = self.speaking.clone();
        let tx = self.tx.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || speaker(rx, speaking));
            tx
        });
        let piper = Some(PathBuf::from(self.piper.trim())).filter(|p| !p.as_os_str().is_empty());
        let _ = tx.send(Job { line: line.clone(), n: self.count, volume: self.volume as f32 / 100.0, piper });
    }
}

/// The words for a song. `n` varies them from song to song.
pub(super) fn words(line: &Line, n: usize, german: bool) -> String {
    // A line break would end the text for Piper too early.
    let clean = |s: &str| s.replace(['\r', '\n'], " ");
    let (t, a) = (clean(&line.title), clean(&line.artist));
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

/// piper.exe and the first voice (.onnx) in `folder`.
fn piper_files(folder: &Path) -> Option<(PathBuf, PathBuf)> {
    let exe = folder.join(if cfg!(windows) { "piper.exe" } else { "piper" });
    if !exe.is_file() {
        return None;
    }
    let mut models: Vec<PathBuf> = std::fs::read_dir(folder).ok()?.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "onnx")).collect();
    models.sort();
    Some((exe, models.into_iter().next()?))
}

/// Whether a voice of Piper speaks German, told by its file name (de_DE-...).
fn piper_german(model: &Path) -> bool {
    model.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.to_lowercase().starts_with("de"))
}

/// Piper, kept running so the voice is loaded only once.
struct Piper {
    folder: PathBuf,
    model: PathBuf,
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    stdout: std::io::BufReader<std::process::ChildStdout>,
}

impl Piper {
    fn start(folder: &Path) -> Option<Self> {
        use std::process::{Command, Stdio};
        let (exe, model) = piper_files(folder)?;
        let out = std::env::temp_dir().join("cr1tify-dj");
        std::fs::create_dir_all(&out).ok()?;
        let mut command = Command::new(exe);
        command.arg("--model").arg(&model).arg("--output_dir").arg(&out).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // No console window pops up.
            command.creation_flags(0x0800_0000);
        }
        let mut child = command.spawn().ok()?;
        let stdin = child.stdin.take()?;
        let stdout = std::io::BufReader::new(child.stdout.take()?);
        Some(Self { folder: folder.to_owned(), model, child, stdin, stdout })
    }

    /// Writes `text` as a sound file and returns its path.
    fn synth(&mut self, text: &str) -> Option<PathBuf> {
        use std::io::{BufRead, Write};
        writeln!(self.stdin, "{text}").ok()?;
        self.stdin.flush().ok()?;
        let mut path = String::new();
        self.stdout.read_line(&mut path).ok()?;
        let path = PathBuf::from(path.trim());
        path.is_file().then_some(path)
    }
}

impl Drop for Piper {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

/// Speaks what arrives, one line at a time. A new line cuts the one being spoken, so a
/// skipped song is not announced to its end.
fn speaker(rx: Receiver<Job>, speaking: Arc<AtomicBool>) {
    let mut piper: Option<Piper> = None;
    let mut next = None;
    loop {
        let Some(job) = next.take().or_else(|| rx.recv().ok()) else { return };
        if let Some(folder) = &job.piper {
            if piper.as_ref().is_none_or(|p| p.folder != *folder) {
                piper = Piper::start(folder);
            }
        } else {
            piper = None;
        }
        let sound = piper.as_mut().and_then(|p| p.synth(&words(&job.line, job.n, piper_german(&p.model))));
        if sound.is_none() {
            // Piper failed or stopped: the voice of Windows speaks, Piper starts again next time.
            piper = None;
        }
        speaking.store(true, Ordering::SeqCst);
        next = match &sound {
            Some(file) => speech::play_file(file, job.volume, &rx),
            None => speech::speak(&words(&job.line, job.n, speech::german()), job.volume, &rx),
        };
        speaking.store(false, Ordering::SeqCst);
        if let Some(file) = sound {
            let _ = std::fs::remove_file(file);
        }
    }
}

#[cfg(windows)]
mod speech {
    use std::{
        path::Path,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc::{Receiver, RecvTimeoutError},
        },
        time::Duration,
    };

    use super::Job;
    use windows::{
        Foundation::{TypedEventHandler, Uri},
        Media::{Core::MediaSource, Playback::MediaPlayer, SpeechSynthesis::SpeechSynthesizer},
        Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx},
        core::HSTRING,
    };

    fn com() {
        // SAFETY: plain COM initialization of the calling thread.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    }

    /// Whether the voice of Windows speaks German.
    pub(super) fn german() -> bool {
        com();
        SpeechSynthesizer::DefaultVoice().and_then(|v| v.Language()).is_ok_and(|l| l.to_string().to_lowercase().starts_with("de"))
    }

    fn log(e: windows::core::Error) -> Option<Job> {
        if std::env::var_os("CR1TIFY_DEBUG").is_some() {
            eprintln!("dj voice: {e}");
        }
        None
    }

    /// Speaks `text` with the voice of Windows to its end, or until the next job arrives,
    /// which is returned.
    pub(super) fn speak(text: &str, volume: f32, rx: &Receiver<Job>) -> Option<Job> {
        let source = || -> windows::core::Result<MediaSource> {
            com();
            let stream = SpeechSynthesizer::new()?.SynthesizeTextToStreamAsync(&HSTRING::from(text))?.join()?;
            MediaSource::CreateFromStream(&stream, &stream.ContentType()?)
        };
        source().map_or_else(log, |s| play(&s, volume, rx).unwrap_or_else(log))
    }

    /// Plays a sound file (from Piper) like [`speak`].
    pub(super) fn play_file(file: &Path, volume: f32, rx: &Receiver<Job>) -> Option<Job> {
        let source = || -> windows::core::Result<MediaSource> {
            com();
            let path = file.to_string_lossy().replace('\\', "/").replace(' ', "%20");
            MediaSource::CreateFromUri(&Uri::CreateUri(&HSTRING::from(format!("file:///{path}")))?)
        };
        source().map_or_else(log, |s| play(&s, volume, rx).unwrap_or_else(log))
    }

    fn play(source: &MediaSource, volume: f32, rx: &Receiver<Job>) -> windows::core::Result<Option<Job>> {
        let player = MediaPlayer::new()?;
        let ended = Arc::new(AtomicBool::new(false));
        let flag = ended.clone();
        player.MediaEnded(&TypedEventHandler::new(move |_, _| {
            flag.store(true, Ordering::SeqCst);
            Ok(())
        }))?;
        let flag = ended.clone();
        player.MediaFailed(&TypedEventHandler::new(move |_, _| {
            flag.store(true, Ordering::SeqCst);
            Ok(())
        }))?;
        player.SetVolume(volume.clamp(0.0, 1.0) as f64)?;
        player.SetSource(source)?;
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
        use std::time::{Duration, Instant};

        fn line() -> super::super::Line {
            super::super::Line { title: "Song".into(), artist: "Band".into(), first: true, name: "Ben".into() }
        }

        /// Speaks for real: run it by hand with `cargo test --features gui dj_voice -- --ignored`.
        #[test]
        #[ignore]
        fn the_voice_of_windows_speaks() {
            let (_tx, rx) = std::sync::mpsc::channel();
            let start = Instant::now();
            assert!(super::speak(&super::super::words(&line(), 1, super::german()), 0.5, &rx).is_none());
            // The end of the speech is told: it does not wait for the limit of a minute.
            assert!(start.elapsed() < Duration::from_secs(20), "{:?}", start.elapsed());
        }

        /// Speaks with Piper from the folder in CR1TIFY_PIPER, when it is set.
        #[test]
        #[ignore]
        fn piper_speaks() {
            let Some(folder) = std::env::var_os("CR1TIFY_PIPER") else { return };
            let mut piper = super::super::Piper::start(std::path::Path::new(&folder)).expect("piper starts");
            let file = piper.synth(&super::super::words(&line(), 1, true)).expect("a sound file");
            let (_tx, rx) = std::sync::mpsc::channel();
            let start = Instant::now();
            assert!(super::play_file(&file, 0.5, &rx).is_none());
            assert!(start.elapsed() > Duration::from_secs(1) && start.elapsed() < Duration::from_secs(20), "{:?}", start.elapsed());
            let _ = std::fs::remove_file(file);
        }
    }
}

#[cfg(not(windows))]
mod speech {
    use std::{path::Path, sync::mpsc::Receiver};

    use super::Job;

    pub(super) fn german() -> bool {
        false
    }

    pub(super) fn speak(_text: &str, _volume: f32, _rx: &Receiver<Job>) -> Option<Job> {
        None
    }

    pub(super) fn play_file(_file: &Path, _volume: f32, _rx: &Receiver<Job>) -> Option<Job> {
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
        let later = Line { first: false, title: "Two\nLines".into(), ..line };
        assert_eq!(words(&later, 0, true), "Als Nächstes: Two Lines von Band.");
    }

    #[test]
    fn the_music_is_turned_down_while_the_dj_speaks() {
        let mut voice = DjVoice::load();
        assert_eq!(voice.duck_step(false, Some(80)), None);
        assert_eq!(voice.duck_step(true, Some(80)), Some(28));
        // While it speaks nothing changes, even with the lower volume read back.
        assert_eq!(voice.duck_step(true, Some(28)), None);
        assert_eq!(voice.duck_step(false, Some(28)), Some(80));
        assert_eq!(voice.duck_step(false, Some(80)), None);
        voice.duck = false;
        assert_eq!(voice.duck_step(true, Some(80)), None);
    }

    #[test]
    fn a_voice_of_piper_tells_its_language() {
        assert!(piper_german(Path::new("x/de_DE-thorsten-high.onnx")));
        assert!(!piper_german(Path::new("x/en_US-lessac-high.onnx")));
    }
}
