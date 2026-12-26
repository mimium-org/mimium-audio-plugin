use crate::entry::PluginKind;
use crate::examples;
use crate::live_session::{SessionCommand, SessionReport};
use crate::mimium::CompileFeedback;
use crate::params::{KnobBank, KNOB_COUNT};
use crate::settings::{plugin_about_info, save_global_settings, AboutInfo, GlobalSettings};
use crate::webview_gui::{EmbeddedWebviewConfig, EmbeddedWebviewGui};
use crate::{MimiumPluginMainThread, MimiumPluginShared, MAX_SOURCE_BYTES};
use arboard::Clipboard;
use clack_extensions::gui::*;
use clack_plugin::prelude::*;
use serde::Serialize;
use std::sync::atomic::Ordering;
use std::sync::Arc;

const MAX_PENDING_UI_MESSAGES: usize = 512;

const GUI_CONFIG: EmbeddedWebviewConfig = EmbeddedWebviewConfig {
    width: 1180,
    height: 760,
    debug_url: "http://localhost:5173",
    release_html: include_str!("../../webview/dist/index.html"),
};

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum PluginMessage {
    EditorState {
        source: String,
        ok: bool,
        message: String,
    },
    /// Without the effect of `EditorState` on the text, since the user may have typed on.
    CompileResult {
        source: String,
        ok: bool,
        message: String,
    },
    Transport {
        playing: bool,
    },
    ClipboardReadResult {
        request_id: String,
        ok: bool,
        text: Option<String>,
        message: String,
    },
    KnobState {
        knobs: Vec<KnobUiState>,
    },
    GlobalSettings {
        settings: GlobalSettings,
    },
    SaveSettingsResult {
        ok: bool,
        message: String,
    },
    ExampleList {
        examples: Vec<ExampleSummary>,
    },
    AboutInfo {
        about: AboutInfo,
    },
    /// The program changed in the file of the session.
    ExternalSource {
        source: String,
        /// The text before. The editor refuses the change if it has another one by now.
        base: String,
        /// The user asked for this one, so the editor takes it in any case.
        chosen: bool,
    },
    AiSession {
        session: SessionReport,
    },
}

#[derive(Serialize)]
struct KnobUiState {
    index: usize,
    name: String,
    value: f64,
    min: f64,
    max: f64,
}

#[derive(Serialize)]
struct ExampleSummary {
    filename: String,
}

fn scaled_size(scale: f64) -> GuiSize {
    GuiSize {
        width: (GUI_CONFIG.width as f64 * scale).round() as u32,
        height: (GUI_CONFIG.height as f64 * scale).round() as u32,
    }
}

pub struct MimiumPluginGui {
    webview: EmbeddedWebviewGui,
}

impl MimiumPluginGui {
    pub fn new(
        parent: Window<'_>,
        size: GuiSize,
        shared: &MimiumPluginShared,
    ) -> Result<Self, PluginError> {
        let current_source = Arc::clone(&shared.current_source);
        let compile_feedback = Arc::clone(&shared.compile_feedback);
        let compiler = shared.clone();
        let pending_ui_messages = Arc::clone(&shared.pending_ui_messages);
        let pending_host_callback = Arc::clone(&shared.pending_host_callback);
        let state_dirty = Arc::clone(&shared.state_dirty);
        let knobs = Arc::clone(&shared.knobs);
        let global_settings = Arc::clone(&shared.global_settings);
        let kind = shared.kind;
        let request_session = {
            let commands = Arc::clone(&shared.session_commands);
            let pending_host_callback = Arc::clone(&shared.pending_host_callback);
            move |command| {
                if let Ok(mut commands) = commands.lock() {
                    commands.push(command);
                }
                request_host_callback(&pending_host_callback);
            }
        };

        let webview = EmbeddedWebviewGui::new(parent, &GUI_CONFIG, size, Arc::clone(&shared.pending_ui_messages), move |msg| {
            match msg.get("type").and_then(|value| value.as_str()) {
                Some("set_source") => {
                    eprintln!("[mimium] IPC set_source received");
                    let source = msg
                        .get("source")
                        .and_then(|value| value.as_str())
                        .unwrap_or_default()
                        .to_string();

                    if source.len() > MAX_SOURCE_BYTES {
                        let feedback = CompileFeedback::error(format!(
                            "Source is too large ({} bytes, limit {} bytes).",
                            source.len(),
                            MAX_SOURCE_BYTES
                        ));
                        if let Ok(mut state) = compile_feedback.lock() {
                            *state = feedback.clone();
                        }
                        queue_editor_state(&pending_ui_messages, "", &feedback);
                        request_host_callback(&pending_host_callback);
                        return;
                    }

                    let mut changed = false;
                    if let Ok(mut current) = current_source.lock() {
                        if *current != source {
                            *current = source;
                            changed = true;
                        }
                    }

                    if !changed {
                        return;
                    }

                    state_dirty.store(true, Ordering::SeqCst);
                }
                Some("compile_source") => {
                    // "automatic" when the user has only stopped typing.
                    if msg.get("automatic").and_then(|value| value.as_bool()).unwrap_or(false) {
                        compiler.compile_changes_while_stopped();
                    } else {
                        compiler.compile_current_source();
                    }
                    request_host_callback(&pending_host_callback);
                }
                Some("request_state") => {
                    let source = current_source.lock().map(|value| value.clone()).unwrap_or_default();
                    let feedback = compile_feedback
                        .lock()
                        .map(|value| value.clone())
                        .unwrap_or_else(|_| {
                            CompileFeedback::error("Failed to read plugin state.".to_string())
                        });
                    queue_editor_state(&pending_ui_messages, &source, &feedback);
                    queue_transport(&pending_ui_messages, compiler.playing.load(Ordering::SeqCst));
                    queue_knob_state(&pending_ui_messages, &knobs);
                    queue_global_settings(&pending_ui_messages, &global_settings);
                    queue_example_list(&pending_ui_messages, kind);
                    queue_about_info(&pending_ui_messages);
                    request_session(SessionCommand::Report);
                }
                Some("start_ai_session") => request_session(SessionCommand::Start),
                Some("stop_ai_session") => request_session(SessionCommand::Stop),
                Some("external_source_taken") => request_session(SessionCommand::ChangeTaken),
                // The text of the editor comes before, with "set_source".
                Some("external_source_refused") => request_session(SessionCommand::ChangeRefused),
                Some("resolve_conflict") => {
                    let use_file = msg.get("use_file").and_then(|value| value.as_bool()).unwrap_or(false);
                    request_session(if use_file {
                        SessionCommand::ResolveWithFile
                    } else {
                        SessionCommand::ResolveWithEditor
                    });
                }
                Some("set_knob") => {
                    let index = msg
                        .get("index")
                        .and_then(|value| value.as_u64())
                        .map(|value| value as usize)
                        .unwrap_or(usize::MAX);

                    if index >= KNOB_COUNT {
                        return;
                    }

                    if let Some(name) = msg.get("name").and_then(|value| value.as_str()) {
                        knobs.set_name(index, name.to_string());
                    }

                    if let Some(value) = msg.get("value").and_then(|value| value.as_f64()) {
                        knobs.set_value(index, value);
                    }

                    state_dirty.store(true, Ordering::SeqCst);
                    queue_knob_state(&pending_ui_messages, &knobs);
                    request_host_callback(&pending_host_callback);
                }
                Some("request_global_settings") => {
                    queue_global_settings(&pending_ui_messages, &global_settings);
                    queue_about_info(&pending_ui_messages);
                    request_host_callback(&pending_host_callback);
                }
                Some("save_global_settings") => {
                    let library_path = msg
                        .get("library_path")
                        .and_then(|value| value.as_str())
                        .map(|value| value.trim().to_string())
                        .unwrap_or_default();

                    let result = if library_path.is_empty() {
                        Err("Library path must not be empty.".to_string())
                    } else {
                        let mut next = global_settings
                            .lock()
                            .map(|settings| settings.clone())
                            .unwrap_or_default();
                        next.library_path = library_path;
                        match save_global_settings(&next) {
                            Ok(()) => {
                                if let Ok(mut settings) = global_settings.lock() {
                                    *settings = next;
                                }
                                Ok(())
                            }
                            Err(error) => Err(error),
                        }
                    };

                    queue_save_settings_result(
                        &pending_ui_messages,
                        result.is_ok(),
                        result
                            .err()
                            .unwrap_or_else(|| "Saved global settings.".to_string())
                            .as_str(),
                    );
                    queue_global_settings(&pending_ui_messages, &global_settings);
                    request_host_callback(&pending_host_callback);
                }
                Some("request_examples") => {
                    queue_example_list(&pending_ui_messages, kind);
                    request_host_callback(&pending_host_callback);
                }
                Some("load_example") => {
                    let Some(filename) = msg.get("filename").and_then(|value| value.as_str()) else {
                        return;
                    };

                    let Some(source) =
                        examples::find_example_source(kind, filename).map(|value| value.to_string())
                    else {
                        return;
                    };

                    if let Ok(mut current) = current_source.lock() {
                        *current = source.clone();
                    }

                    state_dirty.store(true, Ordering::SeqCst);

                    let feedback = CompileFeedback::success(
                        "Loaded example source.",
                    );

                    if let Ok(mut state) = compile_feedback.lock() {
                        *state = feedback.clone();
                    }

                    queue_editor_state(&pending_ui_messages, &source, &feedback);
                    queue_knob_state(&pending_ui_messages, &knobs);
                    queue_example_list(&pending_ui_messages, kind);
                    compiler.compile_current_source();
                    request_host_callback(&pending_host_callback);
                }
                Some("clipboard_write") => {
                    let text = msg
                        .get("text")
                        .and_then(|value| value.as_str())
                        .unwrap_or_default()
                        .to_string();

                    if let Ok(mut clipboard) = Clipboard::new() {
                        let _ = clipboard.set_text(text);
                    }
                }
                Some("clipboard_read") => {
                    let request_id = msg
                        .get("request_id")
                        .and_then(|value| value.as_str())
                        .unwrap_or_default()
                        .to_string();

                    let result = Clipboard::new()
                        .and_then(|mut clipboard| clipboard.get_text())
                        .map(|text| (true, Some(text), "Clipboard read succeeded.".to_string()))
                        .unwrap_or_else(|error| {
                            (false, None, format!("Clipboard read failed: {error}"))
                        });

                    queue_clipboard_read_result(
                        &pending_ui_messages,
                        &request_id,
                        result.0,
                        result.1,
                        &result.2,
                    );
                    request_host_callback(&pending_host_callback);
                }
                _ => {}
            }
        })?;

        Ok(Self { webview })
    }

    pub fn resize(&self, size: GuiSize) {
        self.webview.resize(size);
    }

    pub fn send_raw_message(&self, json: &str) {
        self.webview.send_message(json);
    }

    pub fn send_editor_state(&self, source: &str, feedback: &CompileFeedback) {
        if let Ok(json) = serde_json::to_string(&PluginMessage::EditorState {
            source: source.to_string(),
            ok: feedback.ok,
            message: feedback.message.clone(),
        }) {
            self.send_raw_message(&json);
        }
    }

    pub fn send_knob_state(&self, shared: &MimiumPluginShared) {
        if let Ok(json) = serde_json::to_string(&PluginMessage::KnobState {
            knobs: snapshot_knobs(&shared.knobs),
        }) {
            self.send_raw_message(&json);
        }
    }

    pub fn send_global_settings(&self, shared: &MimiumPluginShared) {
        if let Ok(settings) = shared.global_settings.lock() {
            if let Ok(json) = serde_json::to_string(&PluginMessage::GlobalSettings {
                settings: settings.clone(),
            }) {
                self.send_raw_message(&json);
            }
        }
    }

    pub fn send_example_list(&self, kind: PluginKind) {
        if let Ok(json) = serde_json::to_string(&PluginMessage::ExampleList {
            examples: snapshot_examples(kind),
        }) {
            self.send_raw_message(&json);
        }
    }

    pub fn send_about_info(&self) {
        if let Ok(json) = serde_json::to_string(&PluginMessage::AboutInfo {
            about: plugin_about_info(),
        }) {
            self.send_raw_message(&json);
        }
    }
}

pub(crate) fn queue_clipboard_read_result(
    queue: &std::sync::Mutex<Vec<String>>,
    request_id: &str,
    ok: bool,
    text: Option<String>,
    message: &str,
) {
    if let Ok(json) = serde_json::to_string(&PluginMessage::ClipboardReadResult {
        request_id: request_id.to_string(),
        ok,
        text,
        message: message.to_string(),
    }) {
        push_ui_message(queue, json);
    }
}

pub(crate) fn queue_editor_state(
    queue: &std::sync::Mutex<Vec<String>>,
    source: &str,
    feedback: &CompileFeedback,
) {
    if let Ok(json) = serde_json::to_string(&PluginMessage::EditorState {
        source: source.to_string(),
        ok: feedback.ok,
        message: feedback.message.clone(),
    }) {
        push_ui_message(queue, json);
    }
}

pub(crate) fn queue_compile_result(
    queue: &std::sync::Mutex<Vec<String>>,
    source: &str,
    feedback: &CompileFeedback,
) {
    if let Ok(json) = serde_json::to_string(&PluginMessage::CompileResult {
        source: source.to_string(),
        ok: feedback.ok,
        message: feedback.message.clone(),
    }) {
        push_ui_message(queue, json);
    }
}

pub(crate) fn queue_external_source(queue: &std::sync::Mutex<Vec<String>>, source: &str, base: &str, chosen: bool) {
    if let Ok(json) = serde_json::to_string(&PluginMessage::ExternalSource {
        source: source.to_string(),
        base: base.to_string(),
        chosen,
    }) {
        push_ui_message(queue, json);
    }
}

pub(crate) fn queue_session_report(queue: &std::sync::Mutex<Vec<String>>, report: &SessionReport) {
    if let Ok(json) = serde_json::to_string(&PluginMessage::AiSession { session: report.clone() }) {
        push_ui_message(queue, json);
    }
}

pub(crate) fn queue_transport(queue: &std::sync::Mutex<Vec<String>>, playing: bool) {
    if let Ok(json) = serde_json::to_string(&PluginMessage::Transport { playing }) {
        push_ui_message(queue, json);
    }
}

pub(crate) fn queue_knob_state(queue: &std::sync::Mutex<Vec<String>>, knobs: &KnobBank) {
    if let Ok(json) = serde_json::to_string(&PluginMessage::KnobState {
        knobs: snapshot_knobs(knobs),
    }) {
        push_ui_message(queue, json);
    }
}

pub(crate) fn queue_global_settings(
    queue: &std::sync::Mutex<Vec<String>>,
    settings: &Arc<std::sync::Mutex<GlobalSettings>>,
) {
    if let Ok(settings) = settings.lock() {
        if let Ok(json) = serde_json::to_string(&PluginMessage::GlobalSettings {
            settings: settings.clone(),
        }) {
            push_ui_message(queue, json);
        }
    }
}

pub(crate) fn queue_save_settings_result(
    queue: &std::sync::Mutex<Vec<String>>,
    ok: bool,
    message: &str,
) {
    if let Ok(json) = serde_json::to_string(&PluginMessage::SaveSettingsResult {
        ok,
        message: message.to_string(),
    }) {
        push_ui_message(queue, json);
    }
}

pub(crate) fn queue_example_list(queue: &std::sync::Mutex<Vec<String>>, kind: PluginKind) {
    if let Ok(json) = serde_json::to_string(&PluginMessage::ExampleList {
        examples: snapshot_examples(kind),
    }) {
        push_ui_message(queue, json);
    }
}

pub(crate) fn queue_about_info(queue: &std::sync::Mutex<Vec<String>>) {
    if let Ok(json) = serde_json::to_string(&PluginMessage::AboutInfo {
        about: plugin_about_info(),
    }) {
        push_ui_message(queue, json);
    }
}

fn push_ui_message(queue: &std::sync::Mutex<Vec<String>>, json: String) {
    if let Ok(mut queue) = queue.lock() {
        if queue.len() >= MAX_PENDING_UI_MESSAGES {
            let drop_count = queue.len() - MAX_PENDING_UI_MESSAGES + 1;
            queue.drain(0..drop_count);
            eprintln!("[mimium] pending_ui_messages overflow; dropped {drop_count} old message(s)");
        }
        queue.push(json);
    }
}

fn snapshot_knobs(knobs: &KnobBank) -> Vec<KnobUiState> {
    let names = knobs.snapshot_names();
    (0..KNOB_COUNT)
        .map(|index| {
            let range = knobs.range(index);
            KnobUiState {
                index,
                name: names[index].clone(),
                value: knobs.value(index),
                min: range.min,
                max: range.max,
            }
        })
        .collect()
}

fn snapshot_examples(kind: PluginKind) -> Vec<ExampleSummary> {
    examples::builtin_examples(kind)
        .into_iter()
        .map(|filename| ExampleSummary { filename })
        .collect()
}

fn request_host_callback(pending_host_callback: &Arc<std::sync::atomic::AtomicBool>) {
    pending_host_callback.store(true, Ordering::SeqCst);
}

impl<'a> PluginGuiImpl for MimiumPluginMainThread<'a> {
    fn is_api_supported(&mut self, configuration: GuiConfiguration) -> bool {
        configuration.api_type
            == GuiApiType::default_for_current_platform().expect("Unsupported platform")
            && !configuration.is_floating
    }

    fn get_preferred_api(&mut self) -> Option<GuiConfiguration<'_>> {
        Some(GuiConfiguration {
            api_type: GuiApiType::default_for_current_platform()?,
            is_floating: false,
        })
    }

    fn create(&mut self, configuration: GuiConfiguration) -> Result<(), PluginError> {
        if configuration.is_floating {
            return Err(PluginError::Message("Floating windows are not supported"));
        }
        Ok(())
    }

    fn destroy(&mut self) {
        if let (Some(timer_ext), Some(timer_id)) = (self.host_timer, self.ui_timer_id.take()) {
            if let Err(error) = timer_ext.unregister_timer(&mut self.host, timer_id) {
                eprintln!("[mimium] failed to unregister UI timer: {error:?}");
            }
        }
        self.gui = None;
        let _ = self.update_ticker();
    }

    /// Hosts give a scale where sizes are physical pixels, as on Windows. Some give it after they opened the window.
    fn set_scale(&mut self, scale: f64) -> Result<(), PluginError> {
        if cfg!(target_os = "macos") || !(0.5..=8.0).contains(&scale) || scale == self.gui_scale {
            return Ok(());
        }
        self.gui_scale = scale;
        if let Some(gui) = &self.gui {
            let size = scaled_size(scale);
            gui.resize(size);
            if let Some(host_gui) = self.host.get_extension::<HostGui>() {
                if let Err(error) = host_gui.request_resize(&self.host.shared(), size.width, size.height) {
                    eprintln!("[mimium] the host did not resize the window: {error}");
                }
            }
        }
        Ok(())
    }

    fn get_size(&mut self) -> Option<GuiSize> {
        Some(scaled_size(self.gui_scale))
    }

    fn set_size(&mut self, size: GuiSize) -> Result<(), PluginError> {
        if let Some(gui) = &self.gui {
            gui.resize(size);
        }
        Ok(())
    }

    fn set_parent(&mut self, window: Window) -> Result<(), PluginError> {
        // Messages from while the window was closed. The new one gets the state as it is now.
        if let Ok(mut messages) = self.shared.pending_ui_messages.lock() {
            messages.clear();
        }
        self.gui = Some(MimiumPluginGui::new(window, scaled_size(self.gui_scale), self.shared)?);

        if self.ui_timer_id.is_none() {
            if let Some(timer_ext) = self.host_timer {
                match timer_ext.register_timer(&mut self.host, 33) {
                    Ok(timer_id) => {
                        self.ui_timer_id = Some(timer_id);
                    }
                    Err(error) => {
                        eprintln!("[mimium] failed to register UI timer: {error:?}");
                    }
                }
            }
        }

        if let Err(error) = self.update_ticker() {
            eprintln!("[mimium] failed to keep the window up to date: {error}");
        }

        if let Some(gui) = &self.gui {
            let source = self
                .shared
                .current_source
                .lock()
                .map(|value| value.clone())
                .unwrap_or_default();
            let feedback = self
                .shared
                .compile_feedback
                .lock()
                .map(|value| value.clone())
                .unwrap_or_else(|_| CompileFeedback::error("Failed to read plugin state."));
            gui.send_editor_state(&source, &feedback);
            gui.send_knob_state(self.shared);
            gui.send_global_settings(self.shared);
            gui.send_example_list(self.shared.kind);
            gui.send_about_info();
        }

        Ok(())
    }

    fn set_transient(&mut self, _window: Window) -> Result<(), PluginError> {
        Ok(())
    }

    fn show(&mut self) -> Result<(), PluginError> {
        Ok(())
    }

    fn hide(&mut self) -> Result<(), PluginError> {
        Ok(())
    }
}
