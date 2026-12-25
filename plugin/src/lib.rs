use crate::gui::{queue_editor_state, queue_knob_state, MimiumPluginGui};
use crate::mimium::{compile_program, CompileFeedback};
use crate::notes::NoteBank;
use crate::params::KnobBank;
use crate::processor::MimiumPluginAudioProcessor;
use crate::settings::{ensure_default_library, load_global_settings};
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

mod examples;
mod gui;
mod mimium;
mod notes;
mod params;
mod processor;
mod settings;
mod stdlib;
mod webview_gui;

const MAX_PERSISTED_STATE_BYTES: usize = 1024 * 1024;

pub struct MimiumPlugin;

impl Plugin for MimiumPlugin {
    type AudioProcessor<'a> = MimiumPluginAudioProcessor<'a>;
    type Shared<'a> = MimiumPluginShared;
    type MainThread<'a> = MimiumPluginMainThread<'a>;

    fn declare_extensions(
        builder: &mut PluginExtensions<Self>,
        _shared: Option<&Self::Shared<'_>>,
    ) {
        builder
            .register::<PluginAudioPorts>()
            .register::<PluginGui>()
            .register::<PluginNotePorts>()
            .register::<PluginParams>()
            .register::<PluginState>()
            .register::<PluginTimer>();
    }
}

impl DefaultPluginFactory for MimiumPlugin {
    fn get_descriptor() -> PluginDescriptor {
        use clack_plugin::plugin::features::*;

        PluginDescriptor::new("org.mimium.mimium-audio-plugin", "Mimium Audio Plugin")
            .with_features([SYNTHESIZER, STEREO, INSTRUMENT])
    }

    fn new_shared(_host: HostSharedHandle<'_>) -> Result<Self::Shared<'_>, PluginError> {
        let knobs = Arc::new(KnobBank::new());
        let notes = Arc::new(NoteBank::new());
        let global_settings = load_global_settings();
        ensure_default_library();
        let source = mimium::DEFAULT_SOURCE.to_string();
        let (pending_program, compile_feedback) = match compile_program(
            &source,
            Arc::clone(&knobs),
            Some(global_settings.library_path.as_str()),
        ) {
            Ok(program) => {
                knobs.assign(&program.resolved_knob_names, &program.resolved_knob_ranges);
                (
                    Some(program),
                    CompileFeedback::success("Compiled initial mimium program."),
                )
            }
            Err(error) => {
                eprintln!("failed to compile default mimium source: {error}");
                (
                    None,
                    CompileFeedback::error(format!(
                        "Initial program failed to compile: {error}"
                    )),
                )
            }
        };

        Ok(MimiumPluginShared {
            current_source: Arc::new(Mutex::new(source)),
            compile_feedback: Arc::new(Mutex::new(compile_feedback)),
            knobs,
            notes,
            pending_program: Arc::new(Mutex::new(pending_program)),
            pending_compile_results: Arc::new(Mutex::new(Vec::new())),
            pending_ui_messages: Arc::new(Mutex::new(Vec::new())),
            pending_host_callback: Arc::new(AtomicBool::new(false)),
            state_dirty: Arc::new(AtomicBool::new(false)),
            global_settings: Arc::new(Mutex::new(global_settings)),
        })
    }

    fn new_main_thread<'a>(
        host: HostMainThreadHandle<'a>,
        shared: &'a Self::Shared<'a>,
    ) -> Result<Self::MainThread<'a>, PluginError> {
        let host_params = host.get_extension::<HostParams>();
        let host_state = host.get_extension::<HostState>();
        let host_timer = host.get_extension::<HostTimer>();
        Ok(MimiumPluginMainThread {
            shared,
            gui: None,
            host,
            host_params,
            host_state,
            host_timer,
            ui_timer_id: None,
        })
    }
}

pub struct MimiumPluginShared {
    pub(crate) current_source: Arc<Mutex<String>>,
    pub(crate) compile_feedback: Arc<Mutex<CompileFeedback>>,
    pub(crate) knobs: Arc<KnobBank>,
    pub(crate) notes: Arc<NoteBank>,
    pub(crate) pending_program: Arc<Mutex<Option<mimium::PreparedProgram>>>,
    pub(crate) pending_compile_results: Arc<Mutex<Vec<mimium::CompileTaskResult>>>,
    pub(crate) pending_ui_messages: Arc<Mutex<Vec<String>>>,
    pub(crate) pending_host_callback: Arc<AtomicBool>,
    pub(crate) state_dirty: Arc<AtomicBool>,
    pub(crate) global_settings: Arc<Mutex<settings::GlobalSettings>>,
}

impl PluginShared<'_> for MimiumPluginShared {}

pub struct MimiumPluginMainThread<'a> {
    pub(crate) shared: &'a MimiumPluginShared,
    pub(crate) gui: Option<MimiumPluginGui>,
    pub(crate) host: HostMainThreadHandle<'a>,
    pub(crate) host_params: Option<HostParams>,
    pub(crate) host_state: Option<HostState>,
    pub(crate) host_timer: Option<HostTimer>,
    pub(crate) ui_timer_id: Option<TimerId>,
}

impl<'a> PluginMainThread<'a, MimiumPluginShared> for MimiumPluginMainThread<'a> {
    fn on_main_thread(&mut self) {
        if let Ok(mut results) = self.shared.pending_compile_results.lock() {
            for result in results.drain(..) {
                if let Some(program) = result.program {
                    self.shared
                        .knobs
                        .assign(&program.resolved_knob_names, &program.resolved_knob_ranges);
                    if let Some(params) = self.host_params {
                        params.rescan(
                            &mut self.host,
                            ParamRescanFlags::INFO | ParamRescanFlags::VALUES | ParamRescanFlags::TEXT,
                        );
                    }
                    if let Ok(mut pending) = self.shared.pending_program.lock() {
                        *pending = Some(program);
                    }
                }

                if let Ok(mut feedback) = self.shared.compile_feedback.lock() {
                    *feedback = result.feedback.clone();
                }

                queue_editor_state(&self.shared.pending_ui_messages, &result.source, &result.feedback);
                queue_knob_state(&self.shared.pending_ui_messages, &self.shared.knobs);
            }
        }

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
                    .assign(&program.resolved_knob_names, &program.resolved_knob_ranges);
                if let Ok(mut pending) = self.shared.pending_program.lock() {
                    *pending = Some(program);
                }
                CompileFeedback::success("Loaded and compiled saved state.")
            }
            Err(error) => CompileFeedback::error(format!(
                "Loaded source from saved state, but compilation failed: {error}"
            )),
        };

        if let Ok(mut state) = self.shared.compile_feedback.lock() {
            *state = feedback.clone();
        }

        if let Some(gui) = &self.gui {
            gui.send_editor_state(&source, &feedback);
        }

        Ok(())
    }
}

impl PluginAudioPortsImpl for MimiumPluginMainThread<'_> {
    fn count(&mut self, is_input: bool) -> u32 {
        if is_input { 1 } else { 1 }
    }

    fn get(&mut self, index: u32, _is_input: bool, writer: &mut AudioPortInfoWriter) {
        if index == 0 {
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

clack_export_entry!(SinglePluginEntry<MimiumPlugin>);

