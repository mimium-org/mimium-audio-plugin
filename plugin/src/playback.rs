//! When the program runs, in step with the transport of the host.

use crate::entry::PluginKind;
use clack_plugin::events::event_types::{TransportEvent, TransportFlags};

/// How long a program that plays notes goes on after the last key, while the host is stopped. For releases and echoes.
const TAIL_SECONDS: f64 = 10.0;
const FADE_SECONDS: f64 = 0.01;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Policy {
    Always,
    WhilePlaying,
    /// Also for notes while the host is stopped. It sends them only when the user wants to hear the track.
    WhilePlayingOrNotes,
}

pub(crate) struct Playback {
    policy: Policy,
    sample_rate: f64,
    playing: bool,
    seconds_since_key: f64,
    gain: f64,
}

impl Playback {
    pub(crate) fn new(sample_rate: f64) -> Self {
        Self {
            policy: Policy::Always,
            sample_rate,
            playing: false,
            seconds_since_key: f64::INFINITY,
            gain: 0.0,
        }
    }

    pub(crate) fn set_program(&mut self, kind: PluginKind, plays_notes: bool) {
        self.policy = match (kind, plays_notes) {
            (PluginKind::Effect, _) => Policy::Always,
            (PluginKind::Instrument, true) => Policy::WhilePlayingOrNotes,
            (PluginKind::Instrument, false) => Policy::WhilePlaying,
        };
    }

    pub(crate) fn is_playing(&self) -> bool {
        self.playing
    }

    /// Whether the program has to start from the beginning. An effect goes on, so that its echoes do not stop.
    pub(crate) fn set_playing(&mut self, playing: bool) -> bool {
        let started = playing && !self.playing;
        if self.playing && !playing {
            self.seconds_since_key = 0.0;
        }
        self.playing = playing;
        started && self.policy != Policy::Always
    }

    /// The level of the next sample. Without one the program does not run.
    pub(crate) fn next_gain(&mut self, key_held: bool) -> Option<f64> {
        if key_held {
            self.seconds_since_key = 0.0;
        } else {
            self.seconds_since_key += 1.0 / self.sample_rate;
        }
        let runs = match self.policy {
            Policy::Always => true,
            Policy::WhilePlaying => self.playing,
            Policy::WhilePlayingOrNotes => self.playing || self.seconds_since_key < TAIL_SECONDS,
        };
        self.gain = if runs {
            1.0
        } else {
            (self.gain - 1.0 / (FADE_SECONDS * self.sample_rate)).max(0.0)
        };
        (self.gain > 0.0).then_some(self.gain)
    }
}

/// Whether the host plays. Programs always run in hosts that do not tell.
pub(crate) fn host_plays(transport: Option<&TransportEvent>) -> bool {
    transport.is_none_or(|transport| {
        // The wrappers for VST3 and Audio Units leave all flags out when their host does not tell.
        transport.flags.is_empty() || transport.flags.contains(TransportFlags::IS_PLAYING)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 1000.0;

    fn playback(kind: PluginKind, plays_notes: bool) -> Playback {
        let mut playback = Playback::new(RATE);
        playback.set_program(kind, plays_notes);
        playback
    }

    /// How many of the samples the program runs in.
    fn run(playback: &mut Playback, key_held: bool, seconds: f64) -> usize {
        (0..(seconds * RATE) as usize).filter(|_| playback.next_gain(key_held).is_some()).count()
    }

    #[test]
    fn a_program_that_sounds_by_itself_follows_the_host() {
        let mut playback = playback(PluginKind::Instrument, false);
        assert_eq!(run(&mut playback, true, 1.0), 0);
        assert!(playback.set_playing(true));
        assert!(!playback.set_playing(true));
        assert_eq!(playback.next_gain(false), Some(1.0));
        assert!(!playback.set_playing(false));
        // Only the fade.
        assert!(run(&mut playback, false, 1.0) <= 10);
        assert!(playback.set_playing(true));
    }

    #[test]
    fn notes_sound_while_the_host_is_stopped() {
        let mut playback = playback(PluginKind::Instrument, true);
        assert_eq!(run(&mut playback, false, 1.0), 0);
        assert_eq!(run(&mut playback, true, 1.0), 1000);
        let tail = run(&mut playback, false, 20.0);
        assert!((10_000..=10_011).contains(&tail), "{tail}");
    }

    #[test]
    fn an_effect_always_runs_and_never_starts_over() {
        let mut playback = playback(PluginKind::Effect, false);
        assert_eq!(run(&mut playback, false, 1.0), 1000);
        assert!(!playback.set_playing(true));
        assert!(!playback.set_playing(false));
        assert_eq!(run(&mut playback, false, 20.0), 20_000);
    }
}
