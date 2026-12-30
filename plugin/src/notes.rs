//! Notes from the host, for `midi_note_mono!` in mimium code.
//!
//! The audio thread feeds the events to [`NoteTracker`], which writes the current note of each channel to
//! [`NoteBank`]. The functions that the macro calls read it from there.

use crate::entry::PluginKind;
use crate::MimiumPluginMainThread;
use clack_extensions::note_ports::{
    NoteDialect, NoteDialects, NotePortInfo, NotePortInfoWriter, PluginNotePortsImpl,
};
use clack_plugin::events::spaces::CoreEventSpace;
use clack_plugin::events::{Match, Pckn};
use clack_plugin::prelude::ClapId;
use mimium_lang::runtime::wasm::{WasmPluginFn, WasmPluginFnMap};
use std::array;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const CHANNELS: usize = 16;

// The compiler worker declares these functions and generates the calls to them.
const GET_PITCH_FN: &str = "__get_midi_pitch";
const GET_VELOCITY_FN: &str = "__get_midi_velocity";
const SET_PORT_FN: &str = "set_midi_port";

/// The latest note of each channel. The values are NaN until the first one.
pub(crate) struct NoteBank {
    pitch: [AtomicU64; CHANNELS],
    velocity: [AtomicU64; CHANNELS],
}

impl NoteBank {
    pub(crate) fn new() -> Self {
        let empty = || array::from_fn(|_| AtomicU64::new(f64::NAN.to_bits()));
        Self {
            pitch: empty(),
            velocity: empty(),
        }
    }

    pub(crate) fn register_functions(self: &Arc<Self>, map: &mut WasmPluginFnMap) {
        let bank = Arc::clone(self);
        let get_pitch: WasmPluginFn = Arc::new(move |args| Some(read(&bank.pitch, args)));
        let bank = Arc::clone(self);
        let get_velocity: WasmPluginFn = Arc::new(move |args| Some(read(&bank.velocity, args)));
        map.insert(GET_PITCH_FN.to_string(), get_pitch);
        map.insert(GET_VELOCITY_FN.to_string(), get_velocity);
        // The host chooses the port here.
        map.insert(SET_PORT_FN.to_string(), Arc::new(|_| None));
    }
}

/// The value for the arguments (channel, default).
fn read(values: &[AtomicU64; CHANNELS], args: &[f64]) -> f64 {
    let channel = args.first().copied().unwrap_or_default() as usize;
    let default = args.get(1).copied().unwrap_or_default();
    match values.get(channel) {
        Some(value) => {
            let value = f64::from_bits(value.load(Ordering::Relaxed));
            if value.is_nan() {
                default
            } else {
                value
            }
        }
        None => default,
    }
}

/// Follows the notes of each channel, one at a time: the last one pressed sounds.
pub(crate) struct NoteTracker {
    bank: Arc<NoteBank>,
    sounding: [Option<u16>; CHANNELS],
}

impl NoteTracker {
    pub(crate) fn new(bank: Arc<NoteBank>) -> Self {
        let mut tracker = Self {
            bank,
            sounding: [None; CHANNELS],
        };
        // A note may have been held when the audio processor before this one was dropped.
        tracker.release_all();
        tracker
    }

    pub(crate) fn handle_event(&mut self, event: &CoreEventSpace) {
        match event {
            CoreEventSpace::NoteOn(note) => {
                if let Match::Specific(key) = note.pckn().key {
                    let channel = note.pckn().channel.into_specific().unwrap_or(0);
                    self.note_on(channel, key, note.velocity() * 127.0);
                }
            }
            CoreEventSpace::NoteOff(note) => self.note_off(&note.pckn()),
            CoreEventSpace::NoteChoke(note) => self.note_off(&note.pckn()),
            CoreEventSpace::Midi(midi) => self.handle_midi(midi.data()),
            _ => {}
        }
    }

    pub(crate) fn is_key_held(&self) -> bool {
        self.sounding.iter().any(Option::is_some)
    }

    /// Stops all notes. The pitches stay, for the release of the sounds.
    pub(crate) fn release_all(&mut self) {
        for channel in 0..CHANNELS {
            self.release(channel);
        }
    }

    fn handle_midi(&mut self, [status, data1, data2]: [u8; 3]) {
        let channel = u16::from(status & 0x0f);
        let key = u16::from(data1);
        match (status & 0xf0, data1, data2) {
            (0x90, _, 1..) => self.note_on(channel, key, f64::from(data2)),
            // A note on with velocity 0 is a note off.
            (0x80 | 0x90, _, _) => self.note_off(&Pckn::new(Match::All, channel, key, Match::All)),
            // All sound off, all notes off.
            (0xb0, 120 | 123, _) => self.release(usize::from(channel)),
            _ => {}
        }
    }

    fn note_on(&mut self, channel: u16, key: u16, velocity: f64) {
        let channel = usize::from(channel);
        if channel >= CHANNELS {
            return;
        }
        self.sounding[channel] = Some(key);
        store(&self.bank.pitch[channel], f64::from(key));
        store(&self.bank.velocity[channel], velocity);
    }

    /// Only the end of the sounding note counts: with legato, the key before it is released later.
    fn note_off(&mut self, note: &Pckn) {
        for channel in 0..CHANNELS {
            let Some(key) = self.sounding[channel] else {
                continue;
            };
            if note.channel.matches(channel as u16) && note.key.matches(key) {
                self.release(channel);
            }
        }
    }

    fn release(&mut self, channel: usize) {
        self.sounding[channel] = None;
        let velocity = &self.bank.velocity[channel];
        // Without a note so far, the default velocity of the program stays.
        if !f64::from_bits(velocity.load(Ordering::Relaxed)).is_nan() {
            store(velocity, 0.0);
        }
    }
}

fn store(cell: &AtomicU64, value: f64) {
    cell.store(value.to_bits(), Ordering::Relaxed);
}

impl PluginNotePortsImpl for MimiumPluginMainThread<'_> {
    fn count(&mut self, is_input: bool) -> u32 {
        u32::from(is_input && self.shared.kind == PluginKind::Instrument)
    }

    fn get(&mut self, index: u32, is_input: bool, writer: &mut NotePortInfoWriter) {
        if index < self.count(is_input) {
            writer.set(&NotePortInfo {
                id: ClapId::new(0),
                name: b"notes",
                supported_dialects: NoteDialects::CLAP | NoteDialects::MIDI,
                preferred_dialect: Some(NoteDialect::Clap),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clack_plugin::events::event_types::{NoteOffEvent, NoteOnEvent};

    fn setup() -> (NoteTracker, WasmPluginFnMap) {
        let bank = Arc::new(NoteBank::new());
        let mut map = WasmPluginFnMap::new();
        bank.register_functions(&mut map);
        (NoteTracker::new(bank), map)
    }

    /// (pitch, velocity) as a program with `midi_note_mono!(channel, 69, 5)` reads them.
    fn note(map: &WasmPluginFnMap, channel: f64) -> (f64, f64) {
        (
            map.get(GET_PITCH_FN).unwrap()(&[channel, 69.0]).unwrap(),
            map.get(GET_VELOCITY_FN).unwrap()(&[channel, 5.0]).unwrap(),
        )
    }

    #[test]
    fn defaults_until_the_first_note() {
        let (mut tracker, map) = setup();
        assert_eq!(note(&map, 0.0), (69.0, 5.0));
        tracker.release_all();
        assert_eq!(note(&map, 0.0), (69.0, 5.0));
        tracker.handle_midi([0x90, 60, 100]);
        assert_eq!(note(&map, 0.0), (60.0, 100.0));
        assert_eq!(note(&map, 1.0), (69.0, 5.0));
        assert_eq!(note(&map, 16.0), (69.0, 5.0));
    }

    #[test]
    fn clap_notes() {
        let (mut tracker, map) = setup();
        let pckn = Pckn::new(0u16, 15u16, 72u16, 3u32);
        tracker.handle_event(&CoreEventSpace::NoteOn(&NoteOnEvent::new(0, pckn, 1.0)));
        assert_eq!(note(&map, 15.0), (72.0, 127.0));
        let all = Pckn::match_all();
        tracker.handle_event(&CoreEventSpace::NoteOff(&NoteOffEvent::new(0, all, 0.0)));
        assert_eq!(note(&map, 15.0), (72.0, 0.0));
    }

    #[test]
    fn legato_keeps_the_new_note() {
        let (mut tracker, map) = setup();
        tracker.handle_midi([0x90, 60, 100]);
        tracker.handle_midi([0x90, 64, 90]);
        tracker.handle_midi([0x80, 60, 0]);
        assert_eq!(note(&map, 0.0), (64.0, 90.0));
        tracker.handle_midi([0x90, 64, 0]);
        assert_eq!(note(&map, 0.0), (64.0, 0.0));
    }

    #[test]
    fn all_notes_off_is_per_channel() {
        let (mut tracker, map) = setup();
        tracker.handle_midi([0x90, 60, 100]);
        tracker.handle_midi([0x91, 62, 100]);
        tracker.handle_midi([0xb0, 123, 0]);
        assert_eq!(note(&map, 0.0), (60.0, 0.0));
        assert_eq!(note(&map, 1.0), (62.0, 100.0));
    }
}
