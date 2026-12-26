use crate::entry::PluginKind;
use crate::mimium;
use crate::notes::NoteTracker;
use crate::params::param_index_from_id;
use crate::playback::{host_plays, Playback};
use crate::swap::{self, Programs};
use crate::{MimiumPluginMainThread, MimiumPluginShared};
use clack_extensions::params::PluginAudioProcessorParams;
use clack_plugin::events::spaces::CoreEventSpace;
use clack_plugin::prelude::*;
use mimium_lang::runtime::wasm::engine::WasmDspRuntime;
use mimium_lang::runtime::{DspRuntime, Time};
use std::sync::atomic::Ordering;
use std::sync::Arc;

pub struct MimiumPluginAudioProcessor<'a> {
    shared: &'a MimiumPluginShared,
    host: HostAudioProcessorHandle<'a>,
    runtime: Option<WasmDspRuntime>,
    /// What `runtime` runs.
    program: Option<Arc<mimium::PreparedProgram>>,
    programs: Programs,
    playback: Playback,
    notes: NoteTracker,
    sample_time: u64,
    input_left_cache: Vec<f32>,
    input_right_cache: Vec<f32>,
}

impl<'a> PluginAudioProcessor<'a, MimiumPluginShared, MimiumPluginMainThread<'a>>
    for MimiumPluginAudioProcessor<'a>
{
    fn activate(
        host: HostAudioProcessorHandle<'a>,
        main_thread: &mut MimiumPluginMainThread<'a>,
        shared: &'a MimiumPluginShared,
        audio_config: PluginAudioConfiguration,
    ) -> Result<Self, PluginError> {
        let program = shared.program.lock().ok().and_then(|program| program.clone());
        let (programs, runtime) = Programs::new(program.as_ref(), &shared.notes, audio_config.sample_rate);
        main_thread.programs = Some(programs.clone());
        let mut playback = Playback::new(audio_config.sample_rate);
        if let Some(program) = &program {
            playback.set_program(shared.kind, program.plays_notes);
        }
        Ok(Self {
            shared,
            host,
            runtime,
            program,
            programs,
            playback,
            notes: NoteTracker::new(Arc::clone(&shared.notes)),
            sample_time: 0,
            input_left_cache: Vec::new(),
            input_right_cache: Vec::new(),
        })
    }

    fn deactivate(self, main_thread: &mut MimiumPluginMainThread<'a>) {
        main_thread.shared.playing.store(false, Ordering::SeqCst);
        main_thread.programs = None;
    }

    fn process(
        &mut self,
        process: Process,
        mut audio: Audio,
        events: Events,
    ) -> Result<ProcessStatus, PluginError> {
        self.try_swap_program();
        self.follow_host(host_plays(process.transport));

        if self
            .shared
            .pending_host_callback
            .swap(false, Ordering::SeqCst)
        {
            self.host.request_callback();
        }

        self.input_left_cache.clear();
        self.input_right_cache.clear();
        if let Some(input_port) = audio.input_port(0) {
            let input_channels = input_port
                .channels()?
                .into_f32()
                .ok_or(PluginError::Message("Expected f32 input"))?;

            if let Some(left) = input_channels.channel(0) {
                self.input_left_cache.extend_from_slice(left);
            }

            if let Some(right) = input_channels.channel(1) {
                self.input_right_cache.extend_from_slice(right);
            } else {
                self.input_right_cache
                    .extend_from_slice(&self.input_left_cache);
            }
        }

        let mut output_port = audio
            .output_port(0)
            .ok_or(PluginError::Message("No output port found"))?;
        let mut output_channels = output_port
            .channels()?
            .into_f32()
            .ok_or(PluginError::Message("Expected f32 output"))?;

        let (mut left_channels, mut right_channels) = output_channels.split_at_mut(1);
        let left = left_channels
            .channel_mut(0)
            .ok_or(PluginError::Message("Expected left channel"))?;
        let right = right_channels
            .channel_mut(0)
            .ok_or(PluginError::Message("Expected right channel"))?;

        let frames = left.len().min(right.len());
        let mut had_param_updates = false;
        // Each batch starts at the sample where its events take effect.
        for batch in events.input.batch() {
            for event in batch.events() {
                match event.as_core_event() {
                    Some(CoreEventSpace::ParamValue(value)) => {
                        if let Some(index) = value.param_id().and_then(param_index_from_id) {
                            self.shared.knobs.set_value(index, value.value());
                            had_param_updates = true;
                        }
                    }
                    Some(CoreEventSpace::Transport(transport)) => self.follow_host(host_plays(Some(transport))),
                    Some(event) => self.notes.handle_event(&event),
                    None => {}
                }
            }

            let end = batch.next_batch_first_sample().unwrap_or(frames).min(frames);
            for frame in batch.first_sample()..end {
                let in_left = self
                    .input_left_cache
                    .get(frame)
                    .copied()
                    .unwrap_or_default() as f64;
                let in_right = self
                    .input_right_cache
                    .get(frame)
                    .copied()
                    .unwrap_or_default() as f64;

                let gain = self.playback.next_gain(self.notes.is_key_held());
                let (out_left, out_right) = if let (Some(runtime), Some(gain)) = (self.runtime.as_mut(), gain) {
                    runtime.set_input(&[in_left, in_right]);
                    runtime.run_dsp(Time(self.sample_time));
                    self.sample_time = self.sample_time.saturating_add(1);

                    let output = runtime.get_output(2);
                    (
                        (output.get(0).copied().unwrap_or_default() * gain) as f32,
                        (output.get(1).copied().unwrap_or_default() * gain) as f32,
                    )
                } else {
                    (0.0, 0.0)
                };

                left[frame] = out_left;
                right[frame] = out_right;
            }
        }

        if had_param_updates {
            self.host.request_callback();
        }

        // An instrument is quiet until the host plays, and has to hear of that.
        Ok(match self.shared.kind {
            PluginKind::Instrument => ProcessStatus::Continue,
            PluginKind::Effect => ProcessStatus::ContinueIfNotQuiet,
        })
    }

    fn stop_processing(&mut self) {
        self.follow_host(false);
    }

    fn reset(&mut self) {
        self.notes.release_all();
    }
}

impl PluginAudioProcessorParams for MimiumPluginAudioProcessor<'_> {
    fn flush(
        &mut self,
        input_parameter_changes: &InputEvents,
        _output_parameter_changes: &mut OutputEvents,
    ) {
        let mut had_param_updates = false;

        for event in input_parameter_changes {
            if let Some(CoreEventSpace::ParamValue(value)) = event.as_core_event() {
                if let Some(param_id) = value.param_id() {
                    if let Some(index) = param_index_from_id(param_id) {
                        self.shared.knobs.set_value(index, value.value());
                        had_param_updates = true;
                    }
                }
            }
        }

        if had_param_updates {
            self.host.request_callback();
        }
    }
}

impl MimiumPluginAudioProcessor<'_> {
    fn try_swap_program(&mut self) {
        if let Some(program) = self.programs.try_swap(&mut self.runtime) {
            self.playback.set_program(self.shared.kind, program.plays_notes);
            self.program = Some(program);
        }
    }

    fn follow_host(&mut self, plays: bool) {
        if plays == self.playback.is_playing() {
            return;
        }
        let starts_over = self.playback.set_playing(plays);
        if starts_over && self.sample_time > 0 {
            self.start_over();
        }
        self.shared.playing.store(plays, Ordering::SeqCst);
        // Compiles changes that waited for the end, and tells the editor.
        self.host.request_callback();
    }

    fn start_over(&mut self) {
        let Some(program) = &self.program else {
            return;
        };
        match self.programs.fresh_runtime(program) {
            Ok(runtime) => {
                if let Some(old) = self.runtime.replace(runtime) {
                    swap::discard(old);
                }
                self.sample_time = 0;
            }
            Err(error) => eprintln!("[mimium] failed to start the program over: {error}"),
        }
    }
}
