use crate::entry::PluginKind;
use crate::gui::{
    queue_compile_result, queue_external_source, queue_knob_state, queue_session_report, queue_transport, MimiumPluginGui,
};
use crate::live_session::{CompileState, KnobStatus, LiveSession, PluginStatus, SessionCommand, SessionReport, Ticker};
use crate::mimium::{compile_program, CompileFeedback};
use crate::notes::NoteBank;
use crate::params::{scale, KnobBank};
use crate::processor::MimiumPluginAudioProcessor;
use crate::settings::{ensure_default_library, load_global_settings};
use crate::swap::Programs;
use clack_extensions::audio_ports::{
    AudioPortFlags, AudioPortInfo, AudioPortInfoWriter, AudioPortType, PluginAudioPorts,
    PluginAudioPortsImpl,
};
use clack_extensions::gui::PluginGui;
use clack_extensions::note_ports::PluginNotePorts;
use clack_extensions::params::{HostParams, ParamRescanFlags, PluginParams};
use clack_extensions::state::{HostState, PluginState, PluginStateImpl};
use clack_extensions::timer::{HostTimer, PluginTimer, PluginTimerImpl, TimerId};
use clack_plugin::prelude::*;
use clack_plugin::stream::{InputStream, OutputStream};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[cfg(target_os = "macos")]
mod command_keys;
mod entry;
mod examples;
mod gui;
mod live_session;
mod mimium;
mod notes;
mod params;
mod playback;
mod processor;
mod settings;
mod stdlib;
mod swap;
mod webview_gui;

const MAX_SOURCE_BYTES: usize = 512 * 1024;
const MAX_PERSISTED_STATE_BYTES: usize = 1024 * 1024;

pub struct MimiumPlugin;

impl Plugin for MimiumPlugin {
    type AudioProcessor<'a> = MimiumPluginAudioProcessor<'a>;
    type Shared<'a> = MimiumPluginShared;
    type MainThread<'a> = MimiumPluginMainThread<'a>;

    fn declare_extensions(
        builder: &mut PluginExtensions<Self>,
        shared: Option<&Self::Shared<'_>>,
    ) {
        builder
            .register::<PluginAudioPorts>()
            .register::<PluginGui>()
            .register::<PluginParams>()
            .register::<PluginState>()
            .register::<PluginTimer>();
        // Unknown before the initialization. An effect has no ports in any case.
        if shared.is_none_or(|shared| shared.kind == PluginKind::Instrument) {
            builder.register::<PluginNotePorts>();
        }
    }
}

impl MimiumPlugin {
    fn new_shared(kind: PluginKind) -> MimiumPluginShared {
        let knobs = Arc::new(KnobBank::new());
        let notes = Arc::new(NoteBank::new());
        let global_settings = load_global_settings();
        ensure_default_library();
        let source = kind.default_source().to_string();
        let (program, compile_feedback) = match compile_program(
            &source,
            Arc::clone(&knobs),
            Some(global_settings.library_path.as_str()),
        ) {
            Ok(program) => {
                knobs.assign(
                    &program.resolved_knob_names,
                    &program.resolved_knob_ranges,
                    &program.claimed_knobs,
                );
                (
                    Some(Arc::new(program)),
                    CompileFeedback::success("Compiled initial mimium program."),
                )
            }
            Err(error) => {
                eprintln!("failed to compile default mimium source: {error}");
                (
                    None,
                    CompileFeedback::failed_with("Initial program failed to compile", error),
                )
            }
        };

        let source_of_feedback = source.clone();
        MimiumPluginShared {
            kind,
            compiled_source: Arc::new(Mutex::new(source.clone())),
            current_source: Arc::new(Mutex::new(source)),
            finished_compile: Arc::new(Mutex::new((source_of_feedback, compile_feedback.clone()))),
            compile_feedback: Arc::new(Mutex::new(compile_feedback)),
            session_commands: Arc::new(Mutex::new(Vec::new())),
            knobs,
            notes,
            program: Arc::new(Mutex::new(program)),
            pending_compile_results: Arc::new(Mutex::new(Vec::new())),
            pending_ui_messages: Arc::new(Mutex::new(Vec::new())),
            pending_host_callback: Arc::new(AtomicBool::new(false)),
            state_dirty: Arc::new(AtomicBool::new(false)),
            playing: Arc::new(AtomicBool::new(false)),
            global_settings: Arc::new(Mutex::new(global_settings)),
        }
    }

    fn new_main_thread<'a>(
        host: HostMainThreadHandle<'a>,
        shared: &'a MimiumPluginShared,
    ) -> MimiumPluginMainThread<'a> {
        let host_params = host.get_extension::<HostParams>();
        let host_state = host.get_extension::<HostState>();
        let host_timer = host.get_extension::<HostTimer>();
        MimiumPluginMainThread {
            shared,
            gui: None,
            host,
            host_params,
            host_state,
            host_timer,
            ui_timer_id: None,
            gui_scale: 1.0,
            was_playing: false,
            programs: None,
            session: None,
            ticker: None,
            session_error: None,
            session_report: SessionReport::default(),
        }
    }
}

#[derive(Clone)]
pub struct MimiumPluginShared {
    pub(crate) kind: PluginKind,
    pub(crate) current_source: Arc<Mutex<String>>,
    /// The last source that went to the compiler, also if it had errors.
    pub(crate) compiled_source: Arc<Mutex<String>>,
    pub(crate) compile_feedback: Arc<Mutex<CompileFeedback>>,
    /// The last source that came back from the compiler, with the result.
    finished_compile: Arc<Mutex<(String, CompileFeedback)>>,
    pub(crate) session_commands: Arc<Mutex<Vec<SessionCommand>>>,
    pub(crate) knobs: Arc<KnobBank>,
    pub(crate) notes: Arc<NoteBank>,
    /// The last one that compiled.
    pub(crate) program: Arc<Mutex<Option<Arc<mimium::PreparedProgram>>>>,
    pub(crate) pending_compile_results: Arc<Mutex<Vec<mimium::CompileTaskResult>>>,
    pub(crate) pending_ui_messages: Arc<Mutex<Vec<String>>>,
    pub(crate) pending_host_callback: Arc<AtomicBool>,
    pub(crate) state_dirty: Arc<AtomicBool>,
    /// Whether the host plays, from the audio thread.
    pub(crate) playing: Arc<AtomicBool>,
    pub(crate) global_settings: Arc<Mutex<settings::GlobalSettings>>,
}

impl PluginShared<'_> for MimiumPluginShared {}

impl MimiumPluginShared {
    /// Compiles the code in the editor. The result comes to `on_main_thread`.
    pub(crate) fn compile_current_source(&self) {
        let source = self.current_source.lock().map(|source| source.clone()).unwrap_or_default();
        if let Ok(mut compiled) = self.compiled_source.lock() {
            compiled.clone_from(&source);
        }
        let library_path = self
            .global_settings
            .lock()
            .map(|settings| settings.library_path.clone())
            .unwrap_or_default();
        let queued = if source.len() > MAX_SOURCE_BYTES {
            Err(format!(
                "Source is too large ({} bytes, limit {MAX_SOURCE_BYTES} bytes).",
                source.len()
            ))
        } else {
            mimium::enqueue_compile_task(
                source.clone(),
                Arc::clone(&self.knobs),
                Some(library_path),
                Arc::clone(&self.pending_compile_results),
                Arc::clone(&self.pending_host_callback),
            )
        };
        if let Err(error) = queued {
            let feedback = CompileFeedback::error(error);
            self.finish_compile(&source, &feedback);
            queue_compile_result(&self.pending_ui_messages, &source, &feedback);
            self.pending_host_callback.store(true, Ordering::SeqCst);
        }
    }

    fn finish_compile(&self, source: &str, feedback: &CompileFeedback) {
        if let Ok(mut current) = self.compile_feedback.lock() {
            *current = feedback.clone();
        }
        if let Ok(mut finished) = self.finished_compile.lock() {
            *finished = (source.to_string(), feedback.clone());
        }
    }

    /// The last result, to show it with `source`. The places of its errors are only right in the code that it is about.
    pub(crate) fn feedback_for(&self, source: &str) -> CompileFeedback {
        let mut feedback = self
            .compile_feedback
            .lock()
            .map(|feedback| feedback.clone())
            .unwrap_or_else(|_| CompileFeedback::error("Failed to read plugin state."));
        if !self.finished_compile.lock().is_ok_and(|finished| finished.0 == source) {
            feedback.markers.clear();
        }
        feedback
    }

    pub(crate) fn source(&self) -> String {
        self.current_source.lock().map(|source| source.clone()).unwrap_or_default()
    }

    fn status(&self, source: &str) -> PluginStatus {
        let (state, message) = match (self.finished_compile.lock(), self.compiled_source.lock()) {
            (Ok(finished), _) if finished.0 == source && finished.1.ok => (CompileState::Ok, None),
            (Ok(finished), _) if finished.0 == source => (CompileState::Error, Some(finished.1.message.clone())),
            (_, Ok(compiled)) if *compiled == source => (CompileState::Compiling, None),
            _ => (CompileState::Waiting, None),
        };
        let claimed = self
            .program
            .lock()
            .ok()
            .and_then(|program| program.as_ref().map(|program| program.claimed_knobs))
            .unwrap_or_default();
        let knobs = claimed
            .iter()
            .enumerate()
            .filter(|(_, claimed)| **claimed)
            .map(|(index, _)| {
                let range = self.knobs.range(index);
                KnobStatus {
                    number: index + 1,
                    name: self.knobs.name(index),
                    value: scale(self.knobs.value(index), range.min, range.max),
                    min: range.min,
                    max: range.max,
                }
            })
            .collect();
        PluginStatus {
            kind: self.kind,
            playing: self.playing.load(Ordering::SeqCst),
            state,
            message,
            knobs,
        }
    }

    /// Compiles changes of the code, but not while the host plays: they could be half done.
    pub(crate) fn compile_changes_while_stopped(&self) {
        let changed = match (self.current_source.lock(), self.compiled_source.lock()) {
            (Ok(current), Ok(compiled)) => *current != *compiled,
            _ => false,
        };
        if changed && !self.playing.load(Ordering::SeqCst) {
            self.compile_current_source();
        }
    }
}

pub struct MimiumPluginMainThread<'a> {
    pub(crate) shared: &'a MimiumPluginShared,
    pub(crate) gui: Option<MimiumPluginGui>,
    pub(crate) host: HostMainThreadHandle<'a>,
    pub(crate) host_params: Option<HostParams>,
    pub(crate) host_state: Option<HostState>,
    pub(crate) host_timer: Option<HostTimer>,
    pub(crate) ui_timer_id: Option<TimerId>,
    pub(crate) gui_scale: f64,
    was_playing: bool,
    /// While the plugin is active.
    pub(crate) programs: Option<Programs>,
    session: Option<LiveSession>,
    /// While something needs callbacks that the host may not give by itself.
    ticker: Option<Ticker>,
    /// Why there is no session.
    session_error: Option<String>,
    /// The last one that the editor got.
    session_report: SessionReport,
}

impl MimiumPluginMainThread<'_> {
    fn run_program(&self, program: mimium::PreparedProgram) {
        let program = Arc::new(program);
        if let Some(programs) = &self.programs {
            programs.request_swap(&program);
        }
        if let Ok(mut current) = self.shared.program.lock() {
            *current = Some(program);
        }
    }

    fn follow_session(&mut self) {
        let commands = self
            .shared
            .session_commands
            .lock()
            .map(|mut commands| std::mem::take(&mut *commands))
            .unwrap_or_default();
        let mut report_again = false;
        for command in commands {
            match (command, &mut self.session) {
                (SessionCommand::Report, _) => report_again = true,
                (SessionCommand::Start, None) => {
                    report_again = true;
                    self.session_error = self.start_session().err();
                }
                (SessionCommand::Start, Some(_)) => report_again = true,
                (SessionCommand::Stop, _) => {
                    self.session = None;
                    let _ = self.update_ticker();
                    self.session_error = None;
                }
                (SessionCommand::ChangeTaken, Some(session)) => session.change_taken(),
                (SessionCommand::ChangeRefused, Some(session)) => session.change_refused(),
                (SessionCommand::ResolveWithEditor, Some(session)) => session.resolve_with_editor(&self.shared.source()),
                (SessionCommand::ResolveWithFile, Some(session)) => {
                    if let Some(source) = session.resolve_with_file() {
                        self.apply_external_source(source, true);
                    }
                }
                (_, None) => {}
            }
        }

        if self.session.as_mut().is_some_and(LiveSession::is_due) {
            let editor = self.shared.source();
            if let Some(source) = self.session.as_mut().and_then(|session| session.poll(&editor)) {
                self.apply_external_source(source, false);
            }
            let source = self.shared.source();
            let status = self.shared.status(&source);
            if let Some(session) = &mut self.session {
                session.update_status(&source, &status);
            }
        }

        let report = match &self.session {
            Some(session) => session.report(),
            None => SessionReport { error: self.session_error.clone(), ..SessionReport::default() },
        };
        if self.gui.is_some() && (report_again || report != self.session_report) {
            queue_session_report(&self.shared.pending_ui_messages, &report);
            self.session_report = report;
        }
    }

    fn start_session(&mut self) -> Result<(), String> {
        let session = LiveSession::start(self.shared.kind, &self.shared.source())?;
        self.session = Some(session);
        self.update_ticker().map_err(|error| {
            self.session = None;
            format!("Could not follow the shared program: {error}")
        })
    }

    /// The session needs callbacks also without a window, and the window needs them where the host has no timers.
    pub(crate) fn update_ticker(&mut self) -> std::io::Result<()> {
        let is_needed = self.session.is_some() || (self.gui.is_some() && self.ui_timer_id.is_none());
        if !is_needed {
            self.ticker = None;
        } else if self.ticker.is_none() {
            // SAFETY: the ticker is a field of the main thread, which goes before the host.
            self.ticker = Some(unsafe { Ticker::start(self.host.shared()) }?);
        }
        Ok(())
    }

    /// Someone saved the file on purpose, so this compiles also while the host plays.
    fn apply_external_source(&mut self, source: String, chosen: bool) {
        let Ok(mut current) = self.shared.current_source.lock() else {
            return;
        };
        let base = std::mem::replace(&mut *current, source.clone());
        drop(current);
        if self.gui.is_some() {
            queue_external_source(&self.shared.pending_ui_messages, &source, &base, chosen);
            if let Some(session) = self.session.as_mut().filter(|_| !chosen) {
                session.wait_for_editor();
            }
        }
        self.shared.state_dirty.store(true, Ordering::SeqCst);
        self.shared.compile_current_source();
    }
}

impl<'a> PluginMainThread<'a, MimiumPluginShared> for MimiumPluginMainThread<'a> {
    fn on_main_thread(&mut self) {
        let playing = self.shared.playing.load(Ordering::SeqCst);
        if playing != self.was_playing {
            self.was_playing = playing;
            queue_transport(&self.shared.pending_ui_messages, playing);
            self.shared.compile_changes_while_stopped();
        }

        if let Ok(mut results) = self.shared.pending_compile_results.lock() {
            for result in results.drain(..) {
                if let Some(program) = result.program {
                    self.shared
                        .knobs
                        .assign(&program.resolved_knob_names, &program.resolved_knob_ranges, &program.claimed_knobs);
                    if let Some(params) = self.host_params {
                        params.rescan(
                            &mut self.host,
                            ParamRescanFlags::INFO | ParamRescanFlags::VALUES | ParamRescanFlags::TEXT,
                        );
                    }
                    self.run_program(program);
                }

                self.shared.finish_compile(&result.source, &result.feedback);
                queue_compile_result(&self.shared.pending_ui_messages, &result.source, &result.feedback);
                queue_knob_state(&self.shared.pending_ui_messages, &self.shared.knobs);
            }
        }

        self.follow_session();

        if self.shared.state_dirty.swap(false, Ordering::SeqCst) {
            if let Some(mut state) = self.host_state {
                eprintln!("[mimium] mark_dirty requested");
                state.mark_dirty(&self.host);
            } else {
                eprintln!("[mimium] host does not provide HostState extension; dirty mark skipped");
            }
        }

        if let Some(gui) = &self.gui {
            if let Ok(mut queue) = self.shared.pending_ui_messages.lock() {
                if !queue.is_empty() {
                    eprintln!("[mimium] on_main_thread draining {} ui message(s)", queue.len());
                }
                for message in queue.drain(..) {
                    gui.send_raw_message(&message);
                }
            }
        }
    }
}

impl PluginTimerImpl for MimiumPluginMainThread<'_> {
    fn on_timer(&mut self, timer_id: TimerId) {
        if self.ui_timer_id.is_some_and(|id| id == timer_id) {
            <Self as PluginMainThread<MimiumPluginShared>>::on_main_thread(self);
        }
    }
}

#[derive(Serialize, Deserialize)]
struct PersistedPluginState {
    version: u32,
    source: String,
    knob_names: Option<Vec<String>>,
    knob_values: Option<Vec<f64>>,
}

impl PluginStateImpl for MimiumPluginMainThread<'_> {
    fn save(&mut self, output: &mut OutputStream) -> Result<(), PluginError> {
        eprintln!("[mimium] PluginState::save called");
        let source = self
            .shared
            .current_source
            .lock()
            .map(|value| value.clone())
            .unwrap_or_default();

        let knob_names = self.shared.knobs.snapshot_names().to_vec();
        let knob_values = self.shared.knobs.snapshot_values().to_vec();

        let data = serde_json::to_vec(&PersistedPluginState {
            version: 2,
            source,
            knob_names: Some(knob_names),
            knob_values: Some(knob_values),
        })
            .map_err(|_| PluginError::Message("Failed to serialize plugin state."))?;

        output.write_all(&data)?;
        Ok(())
    }

    fn load(&mut self, input: &mut InputStream) -> Result<(), PluginError> {
        eprintln!("[mimium] PluginState::load called");
        let mut data = Vec::with_capacity(16 * 1024);
        let mut chunk = [0_u8; 8192];
        loop {
            let read = input.read(&mut chunk)?;
            if read == 0 {
                break;
            }

            if data.len().saturating_add(read) > MAX_PERSISTED_STATE_BYTES {
                return Err(PluginError::Message("Persisted state is too large."));
            }

            data.extend_from_slice(&chunk[..read]);
        }

        if data.is_empty() {
            return Ok(());
        }

        let state = serde_json::from_slice::<PersistedPluginState>(&data)
            .or_else(|_| {
                String::from_utf8(data)
                    .map(|source| PersistedPluginState {
                        version: 1,
                        source,
                        knob_names: None,
                        knob_values: None,
                    })
                    .map_err(|_| PluginError::Message("Invalid plugin state format."))
            })?;
        let source = state.source;

        if let Some(names) = state.knob_names {
            let mut next = self.shared.knobs.snapshot_names();
            for (index, name) in names.into_iter().take(next.len()).enumerate() {
                next[index] = name;
            }
            self.shared.knobs.set_names(next);
        }

        if let Some(values) = state.knob_values {
            self.shared.knobs.restore_values(&values);
        }

        if let Ok(mut current) = self.shared.current_source.lock() {
            *current = source.clone();
        }
        if let Ok(mut compiled) = self.shared.compiled_source.lock() {
            compiled.clone_from(&source);
        }

        let library_path = self
            .shared
            .global_settings
            .lock()
            .map(|settings| settings.library_path.clone())
            .unwrap_or_default();

        let feedback = match compile_program(
            &source,
            Arc::clone(&self.shared.knobs),
            Some(library_path.as_str()),
        ) {
            Ok(program) => {
                self.shared
                    .knobs
                    .assign(&program.resolved_knob_names, &program.resolved_knob_ranges, &program.claimed_knobs);
                self.run_program(program);
                CompileFeedback::success("Loaded and compiled saved state.")
            }
            Err(error) => CompileFeedback::failed_with("Loaded source from saved state, but compilation failed", error),
        };

        self.shared.finish_compile(&source, &feedback);

        if let Some(gui) = &self.gui {
            gui.send_editor_state(&source, &feedback);
        }

        Ok(())
    }
}

impl PluginAudioPortsImpl for MimiumPluginMainThread<'_> {
    fn count(&mut self, is_input: bool) -> u32 {
        u32::from(!is_input || self.shared.kind == PluginKind::Effect)
    }

    fn get(&mut self, index: u32, is_input: bool, writer: &mut AudioPortInfoWriter) {
        if index < self.count(is_input) {
            writer.set(&AudioPortInfo {
                id: ClapId::new(0),
                name: b"main",
                channel_count: 2,
                flags: AudioPortFlags::IS_MAIN,
                port_type: Some(AudioPortType::STEREO),
                in_place_pair: None,
            });
        }
    }
}

