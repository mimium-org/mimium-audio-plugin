//! The program of an instance as a file in `~/.mimium/sessions`, for AI agents and other editors.
//!
//! Each session has a folder with `main.mmm`, which follows the editor and the other way round, and `status.json`,
//! which says how the last change went. The guides for agents are next to these folders. The DAW project stays the
//! place where the program is saved: the folder goes away with the session.

use crate::entry::PluginKind;
use crate::examples;
use crate::settings::settings_root_dir;
use crate::MAX_SOURCE_BYTES;
use clack_plugin::host::HostSharedHandle;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::hash_map::RandomState;
use std::fs::{self, File};
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

const POLL_INTERVAL: Duration = Duration::from_millis(100);
/// How long an open editor may take to say whether it took a change of the file.
const EDITOR_ANSWER_TIMEOUT: Duration = Duration::from_secs(2);
/// Folders of hosts that crashed stay this long, since the program in them may be the only copy.
const KEEP_ABANDONED: Duration = Duration::from_secs(7 * 24 * 60 * 60);

const PROGRAM_FILE: &str = "main.mmm";
const STATUS_FILE: &str = "status.json";
/// Locked while the session runs.
const LOCK_FILE: &str = ".lock";

const GUIDES: [(&str, &str); 3] = [
    ("AGENTS.md", include_str!("../ai/AGENTS.md")),
    // Claude Code reads this name.
    ("CLAUDE.md", "@AGENTS.md\n"),
    ("coding-mimium.md", include_str!(concat!(env!("OUT_DIR"), "/coding-mimium.md"))),
];

/// What the editor asks for. The main thread carries it out, since only that has the session.
pub(crate) enum SessionCommand {
    Start,
    Stop,
    /// Send the state of the session to the editor.
    Report,
    /// The editor shows the change of the file.
    ChangeTaken,
    /// The user had typed on, so that the editor kept its own text.
    ChangeRefused,
    ResolveWithEditor,
    ResolveWithFile,
}

/// What the editor shows about the session.
#[derive(Clone, Default, PartialEq, Serialize)]
pub(crate) struct SessionReport {
    pub active: bool,
    pub program_path: String,
    pub prompt: String,
    pub conflict: bool,
    pub error: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CompileState {
    Ok,
    Error,
    Compiling,
    /// Typed in the editor while the host plays, and not applied yet.
    Waiting,
    Conflict,
}

#[derive(Serialize)]
pub(crate) struct KnobStatus {
    pub number: usize,
    pub name: String,
    pub value: f64,
    pub min: f64,
    pub max: f64,
}

/// What the plugin knows for `status.json`.
pub(crate) struct PluginStatus {
    pub kind: PluginKind,
    pub playing: bool,
    pub state: CompileState,
    pub message: Option<String>,
    pub knobs: Vec<KnobStatus>,
}

#[derive(Serialize)]
struct Status<'a> {
    help: &'static str,
    /// Of `main.mmm`, for the version that the rest of the status is about.
    source_sha256: &'a str,
    state: CompileState,
    message: Option<&'a str>,
    plugin: &'static str,
    playing: bool,
    knobs: &'a [KnobStatus],
}

#[derive(Debug, PartialEq)]
enum Step {
    Nothing,
    WriteFile,
    Apply(String),
}

/// Decides which of the two sides changed.
struct Sync {
    /// The text that both sides had last.
    common: String,
    /// The file at the last look. A change counts when it is there twice, since not every program writes at once.
    seen: Option<String>,
    conflict: bool,
    editor_answers_until: Option<Instant>,
}

impl Sync {
    fn new(source: String) -> Self {
        Self {
            seen: Some(source.clone()),
            common: source,
            conflict: false,
            editor_answers_until: None,
        }
    }

    fn step(&mut self, file: Option<String>, editor: &str, now: Instant) -> Step {
        let settled = file == self.seen;
        self.seen.clone_from(&file);
        if self.editor_answers_until.is_some_and(|until| now < until) || !settled {
            return Step::Nothing;
        }
        self.editor_answers_until = None;

        let Some(file) = file else {
            return Step::WriteFile;
        };
        if file == editor {
            self.common = file;
            self.conflict = false;
            return Step::Nothing;
        }
        if self.conflict {
            return Step::Nothing;
        }
        match (file != self.common, editor != self.common) {
            (true, false) => {
                self.common.clone_from(&file);
                Step::Apply(file)
            }
            (true, true) => {
                self.conflict = true;
                Step::Nothing
            }
            _ => Step::WriteFile,
        }
    }

    fn written(&mut self, source: &str) {
        self.common = source.to_string();
        self.seen = Some(source.to_string());
        self.conflict = false;
    }
}

pub(crate) struct LiveSession {
    folder: PathBuf,
    /// Taken out before the folder is removed, since Windows keeps open files.
    lock: Option<File>,
    sync: Sync,
    last_poll: Option<Instant>,
    file_sha256: String,
    last_status: String,
    error: Option<String>,
}

impl LiveSession {
    pub(crate) fn start(kind: PluginKind, source: &str) -> Result<Self, String> {
        let root = settings_root_dir().ok_or_else(|| "failed to locate the user home".to_string())?;
        Self::start_in(&root.join("sessions"), kind, source).map_err(|error| format!("Could not share the program: {error}"))
    }

    fn start_in(sessions: &Path, kind: PluginKind, source: &str) -> io::Result<Self> {
        fs::create_dir_all(sessions)?;
        remove_abandoned(sessions);
        write_guides(sessions)?;

        let folder = create_folder(sessions, kind)?;
        let lock = File::create(folder.join(LOCK_FILE))?;
        lock.try_lock()?;
        let session = Self {
            sync: Sync::new(source.to_string()),
            lock: Some(lock),
            last_poll: None,
            file_sha256: sha256(source.as_bytes()),
            last_status: String::new(),
            error: None,
            folder,
        };
        write_atomically(&session.program_path(), source)?;
        Ok(session)
    }

    fn program_path(&self) -> PathBuf {
        self.folder.join(PROGRAM_FILE)
    }

    /// Whether it is time to look at the file again.
    pub(crate) fn is_due(&mut self) -> bool {
        let now = Instant::now();
        // Callbacks do not come at exact times.
        let due = self.last_poll.is_none_or(|last| now - last >= POLL_INTERVAL * 9 / 10);
        if due {
            self.last_poll = Some(now);
        }
        due
    }

    /// Returns a new program from the file.
    pub(crate) fn poll(&mut self, editor: &str) -> Option<String> {
        let file = match read_program(&self.program_path()) {
            Ok(file) => file,
            Err(ReadError { message, sha256 }) => {
                if let Some(sha256) = sha256 {
                    self.file_sha256 = sha256;
                }
                self.error = Some(message);
                return None;
            }
        };
        self.error = None;
        let (source, sha256) = file.unzip();
        if let Some(sha256) = sha256 {
            self.file_sha256 = sha256;
        }
        match self.sync.step(source, editor, Instant::now()) {
            Step::Nothing => None,
            Step::WriteFile => {
                self.write_program(editor);
                None
            }
            Step::Apply(source) => Some(source),
        }
    }

    fn write_program(&mut self, editor: &str) {
        match write_atomically(&self.program_path(), editor) {
            Ok(()) => {
                self.sync.written(editor);
                self.file_sha256 = sha256(editor.as_bytes());
            }
            // The next look tries again.
            Err(error) => self.error = Some(format!("Could not write {PROGRAM_FILE}: {error}")),
        }
    }

    /// An open editor got the change, and says soon whether it took it.
    pub(crate) fn wait_for_editor(&mut self) {
        self.sync.editor_answers_until = Some(Instant::now() + EDITOR_ANSWER_TIMEOUT);
    }

    pub(crate) fn change_taken(&mut self) {
        self.sync.editor_answers_until = None;
    }

    pub(crate) fn change_refused(&mut self) {
        self.sync.editor_answers_until = None;
        self.sync.conflict = true;
    }

    pub(crate) fn resolve_with_editor(&mut self, editor: &str) {
        self.write_program(editor);
    }

    pub(crate) fn resolve_with_file(&mut self) -> Option<String> {
        let (source, _) = read_program(&self.program_path()).ok().flatten()?;
        self.sync.written(&source);
        Some(source)
    }

    #[cfg(test)]
    fn has_conflict(&self) -> bool {
        self.sync.conflict
    }

    /// Writes `status.json` when it says something new, but not while the two sides still differ.
    pub(crate) fn update_status(&mut self, editor: &str, status: &PluginStatus) {
        let settled = self.sync.conflict || self.error.is_some() || self.sync.seen.as_deref() == Some(editor);
        if !settled {
            return;
        }
        let (state, message) = if let Some(error) = &self.error {
            (CompileState::Error, Some(error.as_str()))
        } else if self.sync.conflict {
            (
                CompileState::Conflict,
                Some("The user changed the program in the editor at the same time. They choose in the plugin window which version stays."),
            )
        } else {
            (status.state, status.message.as_deref())
        };
        let text = serde_json::to_string_pretty(&Status {
            help: "Read ../AGENTS.md first.",
            source_sha256: &self.file_sha256,
            state,
            message,
            plugin: status.kind.examples_folder(),
            playing: status.playing,
            knobs: &status.knobs,
        });
        let Ok(text) = text else {
            return;
        };
        if text != self.last_status && write_atomically(&self.folder.join(STATUS_FILE), &text).is_ok() {
            self.last_status = text;
        }
    }

    pub(crate) fn report(&self) -> SessionReport {
        let program = self.program_path();
        let guide = self.folder.with_file_name("AGENTS.md");
        SessionReport {
            active: true,
            prompt: format!(
                "Edit the mimium program that is running in my DAW.\nFirst read {}\nThe program: {}\n\nWhat I want: ",
                guide.display(),
                program.display()
            ),
            program_path: program.display().to_string(),
            conflict: self.sync.conflict,
            error: self.error.clone(),
        }
    }
}

impl Drop for LiveSession {
    fn drop(&mut self) {
        self.lock = None;
        remove_session(&self.folder);
    }
}

/// Asks the host for callbacks on the main thread, since not every host has timers, and since neither the window nor
/// the audio may be active.
pub(crate) struct Ticker {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Ticker {
    /// # Safety
    ///
    /// The ticker has to be dropped, not leaked, before the host destroys the plugin.
    pub(crate) unsafe fn start(host: HostSharedHandle<'_>) -> io::Result<Self> {
        // SAFETY: the drop ends the thread, and comes before the end of the host by the contract of this function.
        let host = unsafe { std::mem::transmute::<HostSharedHandle<'_>, HostSharedHandle<'static>>(host) };
        let (stop, stopped) = mpsc::channel::<()>();
        let thread = thread::Builder::new()
            .name("mimium-ticker".to_string())
            .spawn(move || {
                while stopped.recv_timeout(POLL_INTERVAL) == Err(mpsc::RecvTimeoutError::Timeout) {
                    host.request_callback();
                }
            })?;
        Ok(Self {
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

impl Drop for Ticker {
    fn drop(&mut self) {
        self.stop = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct ReadError {
    message: String,
    sha256: Option<String>,
}

/// The text and the hash of the file, or nothing while there is no file.
fn read_program(path: &Path) -> Result<Option<(String, String)>, ReadError> {
    let failed = |error: io::Error| ReadError {
        message: format!("Could not read {PROGRAM_FILE}: {error}"),
        sha256: None,
    };
    let bytes = match fs::metadata(path) {
        Ok(metadata) if metadata.len() > MAX_SOURCE_BYTES as u64 => {
            return Err(ReadError {
                message: format!("{PROGRAM_FILE} is too large ({} bytes, limit {MAX_SOURCE_BYTES} bytes).", metadata.len()),
                sha256: None,
            })
        }
        Ok(_) => fs::read(path),
        Err(error) => Err(error),
    };
    let bytes = match bytes {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failed(error)),
    };
    let sha256 = sha256(&bytes);
    match String::from_utf8(bytes) {
        // Some editors on Windows begin a file with a byte order mark.
        Ok(text) => Ok(Some((text.strip_prefix('\u{feff}').map(str::to_string).unwrap_or(text), sha256))),
        Err(_) => Err(ReadError {
            message: format!("{PROGRAM_FILE} is not UTF-8."),
            sha256: Some(sha256),
        }),
    }
}

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Readers see the old or the new text, but no half of it.
fn write_atomically(path: &Path, text: &str) -> io::Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let staging = path.with_file_name(format!(".{name}-{:08x}", random()));
    let result = fs::write(&staging, text).and_then(|()| fs::rename(&staging, path));
    if result.is_err() {
        let _ = fs::remove_file(&staging);
    }
    result
}

fn write_guides(sessions: &Path) -> io::Result<()> {
    let mut files: Vec<_> = GUIDES.iter().map(|(name, text)| (sessions.join(name), *text)).collect();
    for kind in [PluginKind::Instrument, PluginKind::Effect] {
        let folder = sessions.join("examples").join(kind.examples_folder());
        fs::create_dir_all(&folder)?;
        for name in examples::builtin_examples(kind) {
            if let Some(source) = examples::find_example_source(kind, &name) {
                files.push((folder.join(name), source));
            }
        }
    }
    for (path, text) in files {
        if !fs::read_to_string(&path).is_ok_and(|current| current == text) {
            write_atomically(&path, text)?;
        }
    }
    Ok(())
}

fn create_folder(sessions: &Path, kind: PluginKind) -> io::Result<PathBuf> {
    loop {
        let folder = sessions.join(format!("{}-{:04x}", kind.examples_folder(), random() & 0xffff));
        match fs::create_dir(&folder) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            result => return result.map(|()| folder),
        }
    }
}

fn random() -> u32 {
    RandomState::new().build_hasher().finish() as u32
}

/// Only the files of the plugin, so that a folder where an agent left something of its own stays.
fn remove_session(folder: &Path) {
    for name in [PROGRAM_FILE, STATUS_FILE, LOCK_FILE] {
        let _ = fs::remove_file(folder.join(name));
    }
    let _ = fs::remove_dir(folder);
}

fn remove_abandoned(sessions: &Path) {
    let Ok(entries) = fs::read_dir(sessions) else {
        return;
    };
    for folder in entries.flatten().map(|entry| entry.path()) {
        let Ok(lock) = File::open(folder.join(LOCK_FILE)) else {
            continue;
        };
        let is_old = fs::metadata(folder.join(PROGRAM_FILE))
            .and_then(|metadata| metadata.modified())
            .is_ok_and(|modified| SystemTime::now().duration_since(modified).is_ok_and(|age| age > KEEP_ABANDONED));
        if is_old && lock.try_lock().is_ok() {
            drop(lock);
            remove_session(&folder);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("mimium-session-{:08x}", random()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn status(state: CompileState) -> PluginStatus {
        PluginStatus {
            kind: PluginKind::Effect,
            playing: true,
            state,
            message: None,
            knobs: Vec::new(),
        }
    }

    fn read_status(session: &LiveSession) -> serde_json::Value {
        serde_json::from_str(&fs::read_to_string(session.folder.join(STATUS_FILE)).unwrap()).unwrap()
    }

    #[test]
    fn a_change_of_the_file_comes_once_and_when_it_is_complete() {
        let root = TempDir::new();
        let mut session = LiveSession::start_in(&root.0, PluginKind::Effect, "old").unwrap();
        assert_eq!(session.poll("old"), None);
        fs::write(session.program_path(), "ne").unwrap();
        assert_eq!(session.poll("old"), None);
        fs::write(session.program_path(), "new").unwrap();
        assert_eq!(session.poll("old"), None);
        assert_eq!(session.poll("old").as_deref(), Some("new"));
        assert_eq!(session.poll("new"), None);
        assert!(!session.has_conflict());
    }

    #[test]
    fn a_change_in_the_editor_goes_to_the_file() {
        let root = TempDir::new();
        let mut session = LiveSession::start_in(&root.0, PluginKind::Effect, "old").unwrap();
        assert_eq!(session.poll("typed"), None);
        assert_eq!(fs::read_to_string(session.program_path()).unwrap(), "typed");
        // Some programs delete the file before they write it.
        fs::remove_file(session.program_path()).unwrap();
        session.poll("typed");
        assert!(!session.program_path().exists());
        session.poll("typed");
        assert_eq!(fs::read_to_string(session.program_path()).unwrap(), "typed");
    }

    #[test]
    fn changes_on_both_sides_wait_for_the_user() {
        let root = TempDir::new();
        let mut session = LiveSession::start_in(&root.0, PluginKind::Effect, "old").unwrap();
        fs::write(session.program_path(), "agent").unwrap();
        for _ in 0..3 {
            assert_eq!(session.poll("typed"), None);
        }
        assert!(session.has_conflict());
        assert_eq!(fs::read_to_string(session.program_path()).unwrap(), "agent");
        session.update_status("typed", &status(CompileState::Ok));
        assert_eq!(read_status(&session)["state"], "conflict");

        assert_eq!(session.resolve_with_file().as_deref(), Some("agent"));
        assert_eq!(session.poll("agent"), None);
        assert!(!session.has_conflict());

        session.change_refused();
        session.poll("typed");
        assert_eq!(fs::read_to_string(session.program_path()).unwrap(), "agent");
        session.resolve_with_editor("typed");
        assert_eq!(fs::read_to_string(session.program_path()).unwrap(), "typed");
        assert!(!session.has_conflict());
    }

    #[test]
    fn the_file_stays_until_the_editor_answers() {
        let mut sync = Sync::new("agent".to_string());
        let now = Instant::now();
        sync.editor_answers_until = Some(now + EDITOR_ANSWER_TIMEOUT);
        let file = Some("agent".to_string());
        assert_eq!(sync.step(file.clone(), "typed", now), Step::Nothing);
        assert_eq!(sync.step(file, "typed", now + EDITOR_ANSWER_TIMEOUT), Step::WriteFile);
    }

    #[test]
    fn the_status_is_about_the_file_with_its_hash() {
        let root = TempDir::new();
        let mut session = LiveSession::start_in(&root.0, PluginKind::Effect, "abc").unwrap();
        session.poll("abc");
        session.update_status("abc", &status(CompileState::Ok));
        let before = read_status(&session);
        assert_eq!(before["source_sha256"], "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!((&before["state"], &before["plugin"]), (&"ok".into(), &"effect".into()));

        // Not yet in the plugin.
        fs::write(session.program_path(), "new").unwrap();
        session.poll("abc");
        session.update_status("abc", &status(CompileState::Ok));
        assert_eq!(read_status(&session), before);

        fs::write(session.program_path(), [0xff, 0xfe]).unwrap();
        session.poll("abc");
        session.update_status("abc", &status(CompileState::Ok));
        assert_eq!(read_status(&session)["message"], "main.mmm is not UTF-8.");
    }

    #[test]
    fn the_folder_goes_but_not_the_files_of_others() {
        let root = TempDir::new();
        let first = LiveSession::start_in(&root.0, PluginKind::Effect, "a").unwrap();
        let second = LiveSession::start_in(&root.0, PluginKind::Effect, "b").unwrap();
        let (first_folder, second_folder) = (first.folder.clone(), second.folder.clone());
        assert_ne!(first_folder, second_folder);
        fs::write(second_folder.join("notes.txt"), "mine").unwrap();
        drop((first, second));
        assert!(!first_folder.exists());
        assert_eq!(fs::read_dir(&second_folder).unwrap().count(), 1);
        assert!(root.0.join("AGENTS.md").is_file());
        assert!(root.0.join("examples/effect/echo.mmm").is_file());
    }

    #[test]
    fn only_old_abandoned_folders_are_removed() {
        let root = TempDir::new();
        let running = LiveSession::start_in(&root.0, PluginKind::Effect, "a").unwrap();
        let old = SystemTime::now() - KEEP_ABANDONED * 2;
        let age = |folder: &Path| File::options().write(true).open(folder.join(PROGRAM_FILE)).unwrap().set_modified(old).unwrap();
        age(&running.folder);
        for name in ["crashed-new", "crashed-old"] {
            let folder = root.0.join(name);
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join(LOCK_FILE), "").unwrap();
            fs::write(folder.join(PROGRAM_FILE), "x").unwrap();
        }
        age(&root.0.join("crashed-old"));
        remove_abandoned(&root.0);
        assert!(running.program_path().exists());
        assert!(root.0.join("crashed-new").exists());
        assert!(!root.0.join("crashed-old").exists());
    }
}
