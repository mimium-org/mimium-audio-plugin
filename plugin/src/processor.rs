use crate::mimium;
use crate::notes::NoteTracker;
use crate::params::param_index_from_id;
use crate::{MimiumPluginMainThread, MimiumPluginShared};
use clack_extensions::params::PluginAudioProcessorParams;
use clack_plugin::events::spaces::CoreEventSpace;
use clack_plugin::prelude::*;
use mimium_lang::runtime::wasm::engine::WasmDspRuntime;
use mimium_lang::runtime::{DspRuntime, Time};
use std::sync::Arc;

pub struct MimiumPluginAudioProcessor<'a> {
    shared: &'a MimiumPluginShared,
    host: HostAudioProcessorHandle<'a>,
    runtime: Option<WasmDspRuntime>,
    /// What `runtime` was built from.
    program: Option<mimium::PreparedProgram>,
    notes: NoteTracker,
    sample_time: u64,
    sample_rate: f64,
    input_left_cache: Vec<f32>,
    input_right_cache: Vec<f32>,
}

impl<'a> PluginAudioProcessor<'a, MimiumPluginShared, MimiumPluginMainThread<'a>>
    for MimiumPluginAudioProcessor<'a>
{
    fn activate(
        host: HostAudioProcessorHandle<'a>,
        _main_thread: &mut MimiumPluginMainThread<'a>,
        shared: &'a MimiumPluginShared,
        audio_config: PluginAudioConfiguration,
    ) -> Result<Self, PluginError> {
        let mut processor = Self {
            shared,
            host,
            runtime: None,
            program: None,
            notes: NoteTracker::new(Arc::clone(&shared.notes)),
            sample_time: 0,
            sample_rate: audio_config.sample_rate,
            input_left_cache: Vec::new(),
            input_right_cache: Vec::new(),
        };
        processor.try_swap_runtime();
        Ok(processor)
    }

    /// Hands the program to the next audio processor. Hosts deactivate and activate the plugin again, for example to
    /// change the sample rate.
    fn deactivate(self, main_thread: &mut MimiumPluginMainThread<'a>) {
        if let Ok(mut pending) = main_thread.shared.pending_program.lock() {
            if pending.is_none() {
                *pending = self.program;
            }
        }
    }

    fn process(
        &mut self,
        _process: Process,
        mut audio: Audio,
        events: Events,
    ) -> Result<ProcessStatus, PluginError> {
        self.try_swap_runtime();

        if self
            .shared
            .pending_host_callback
            .swap(false, std::sync::atomic::Ordering::SeqCst)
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

                let (out_left, out_right) = if let Some(runtime) = self.runtime.as_mut() {
                    runtime.set_input(&[in_left, in_right]);
                    runtime.run_dsp(Time(self.sample_time));
                    self.sample_time = self.sample_time.saturating_add(1);

                    let output = runtime.get_output(2);
                    (
                        output.get(0).copied().unwrap_or_default() as f32,
                        output.get(1).copied().unwrap_or_default() as f32,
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

        Ok(ProcessStatus::ContinueIfNotQuiet)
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
    fn try_swap_runtime(&mut self) {
        let Some(program) = self.take_pending_program() else {
            return;
        };

        match mimium::build_runtime(&program, &self.shared.notes, self.sample_rate) {
            Ok(runtime) => {
                self.runtime = Some(runtime);
                self.program = Some(program);
                self.sample_time = 0;
            }
            Err(error) => {
                eprintln!("failed to build mimium runtime: {error}");
            }
        }
    }

    fn take_pending_program(&self) -> Option<mimium::PreparedProgram> {
        self.shared
            .pending_program
            .try_lock()
            .ok()
            .and_then(|mut pending| pending.take())
    }
}
