use crate::MimiumPluginMainThread;
use clack_extensions::params::{
    ParamDisplayWriter, ParamInfo, ParamInfoFlags, ParamInfoWriter, PluginMainThreadParams,
};
use clack_plugin::events::event_types::ParamValueEvent;
use clack_plugin::events::io::OutputEvents;
use clack_plugin::events::spaces::CoreEventSpace;
use clack_plugin::prelude::ClapId;
use serde::Deserialize;
use std::array;
use std::ffi::CStr;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

pub const KNOB_COUNT: usize = 8;
pub const KNOB_MIN_VALUE: f64 = 0.0;
pub const KNOB_MAX_VALUE: f64 = 1.0;

/// What the positions 0 and 1 of a knob mean, and the position it starts at.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
pub struct KnobRange {
    pub min: f64,
    pub max: f64,
    pub initial: f64,
}

impl KnobRange {
    const UNUSED: Self = Self {
        min: KNOB_MIN_VALUE,
        max: KNOB_MAX_VALUE,
        initial: 0.5,
    };
}

pub struct KnobBank {
    values: [AtomicU64; KNOB_COUNT],
    names: Mutex<[String; KNOB_COUNT]>,
    /// Of the current program, which has the limits in its code too.
    ranges: Mutex<[KnobRange; KNOB_COUNT]>,
    /// The knobs with a name from the current program, and not from the user.
    claimed: Mutex<[bool; KNOB_COUNT]>,
}

impl KnobBank {
    pub fn new() -> Self {
        Self {
            values: array::from_fn(|_| AtomicU64::new(KnobRange::UNUSED.initial.to_bits())),
            names: Mutex::new(array::from_fn(|index| format!("Knob {}", index + 1))),
            ranges: Mutex::new([KnobRange::UNUSED; KNOB_COUNT]),
            claimed: Mutex::new([false; KNOB_COUNT]),
        }
    }

    pub fn snapshot_values(&self) -> [f64; KNOB_COUNT] {
        array::from_fn(|index| self.value(index))
    }

    pub fn snapshot_names(&self) -> [String; KNOB_COUNT] {
        self.names
            .lock()
            .map(|names| names.clone())
            .unwrap_or_else(|_| array::from_fn(|index| format!("Knob {}", index + 1)))
    }

    pub fn set_names(&self, names: [String; KNOB_COUNT]) {
        if let Ok(mut current) = self.names.lock() {
            *current = names;
        }
    }

    /// Takes the controls of a compiled program. A knob starts at the initial value when it gets another control,
    /// and follows a change of the initial value as long as nobody has moved it. A knob that the program before had,
    /// but not this one, loses its name.
    pub fn assign(
        &self,
        names: &[String; KNOB_COUNT],
        ranges: &[KnobRange; KNOB_COUNT],
        claimed: &[bool; KNOB_COUNT],
    ) {
        let current = self.snapshot_names();
        let mut names = names.clone();
        if let Ok(mut before) = self.claimed.lock() {
            for index in 0..KNOB_COUNT {
                if before[index] && !claimed[index] {
                    names[index] = normalize_name(index, "");
                }
            }
            *before = *claimed;
        }
        for index in 0..KNOB_COUNT {
            let same_control = current[index].eq_ignore_ascii_case(&names[index]);
            if !same_control || self.value(index) == self.range(index).initial {
                self.set_value(index, ranges[index].initial);
            }
        }
        self.set_names(names);
        if let Ok(mut current) = self.ranges.lock() {
            *current = *ranges;
        }
    }

    /// Sets the knobs of a saved state. They stay where they are when its program is assigned.
    pub fn restore_values(&self, values: &[f64]) {
        for (index, value) in values.iter().enumerate() {
            self.set_value(index, *value);
        }
        if let Ok(mut ranges) = self.ranges.lock() {
            for range in ranges.iter_mut() {
                range.initial = f64::NAN;
            }
        }
    }

    pub fn range(&self, index: usize) -> KnobRange {
        self.ranges
            .lock()
            .ok()
            .and_then(|ranges| ranges.get(index).copied())
            .unwrap_or(KnobRange::UNUSED)
    }

    pub fn set_name(&self, index: usize, name: String) {
        if index >= KNOB_COUNT {
            return;
        }

        if let Ok(mut names) = self.names.lock() {
            names[index] = normalize_name(index, &name);
        }
        if let Ok(mut claimed) = self.claimed.lock() {
            claimed[index] = false;
        }
    }

    pub fn name(&self, index: usize) -> String {
        if index >= KNOB_COUNT {
            return String::new();
        }

        self.names
            .lock()
            .map(|names| names[index].clone())
            .unwrap_or_else(|_| format!("Knob {}", index + 1))
    }

    pub fn set_value(&self, index: usize, value: f64) {
        if index >= KNOB_COUNT {
            return;
        }

        let clamped = value.clamp(KNOB_MIN_VALUE, KNOB_MAX_VALUE);
        self.values[index].store(clamped.to_bits(), Ordering::Relaxed);
    }

    pub fn value(&self, index: usize) -> f64 {
        if index >= KNOB_COUNT {
            return 0.0;
        }

        f64::from_bits(self.values[index].load(Ordering::Relaxed))
    }

    pub fn set_from_param_event(&self, event: &ParamValueEvent) -> bool {
        let Some(param_id) = event.param_id() else {
            return false;
        };

        let Some(index) = param_index_from_id(param_id) else {
            return false;
        };

        self.set_value(index, event.value());
        true
    }

}

pub fn normalize_name(index: usize, candidate: &str) -> String {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        format!("Knob {}", index + 1)
    } else {
        trimmed.to_string()
    }
}

/// The value of a knob in the range of its control.
pub fn scale(value: f64, min: f64, max: f64) -> f64 {
    min + value * (max - min)
}

pub fn param_id_for_index(index: usize) -> ClapId {
    ClapId::new((index + 1) as u32)
}

pub fn param_index_from_id(id: ClapId) -> Option<usize> {
    let raw = id.get();
    if raw == 0 || raw > KNOB_COUNT as u32 {
        None
    } else {
        Some((raw - 1) as usize)
    }
}

impl PluginMainThreadParams for MimiumPluginMainThread<'_> {
    fn count(&mut self) -> u32 {
        KNOB_COUNT as u32
    }

    fn get_info(&mut self, param_index: u32, info: &mut ParamInfoWriter) {
        let index = param_index as usize;
        if index >= KNOB_COUNT {
            return;
        }

        let name = self.shared.knobs.name(index);
        info.set(&ParamInfo {
            id: param_id_for_index(index),
            flags: ParamInfoFlags::IS_AUTOMATABLE,
            cookie: Default::default(),
            name: name.as_bytes(),
            module: b"Controls",
            min_value: KNOB_MIN_VALUE,
            max_value: KNOB_MAX_VALUE,
            default_value: self.shared.knobs.range(index).initial,
        });
    }

    fn get_value(&mut self, param_id: ClapId) -> Option<f64> {
        let index = param_index_from_id(param_id)?;
        Some(self.shared.knobs.value(index))
    }

    fn value_to_text(
        &mut self,
        param_id: ClapId,
        value: f64,
        writer: &mut ParamDisplayWriter,
    ) -> std::fmt::Result {
        let index = param_index_from_id(param_id).ok_or(std::fmt::Error)?;
        let range = self.shared.knobs.range(index);
        let value = scale(value, range.min, range.max);
        write!(writer, "{}: {:.3}", self.shared.knobs.name(index), value)
    }

    fn text_to_value(&mut self, param_id: ClapId, text: &CStr) -> Option<f64> {
        let range = self.shared.knobs.range(param_index_from_id(param_id)?);
        text.to_str()
            .ok()
            .and_then(|raw| raw.trim().parse::<f64>().ok())
            .map(|value| ((value - range.min) / (range.max - range.min)).clamp(KNOB_MIN_VALUE, KNOB_MAX_VALUE))
    }

    fn flush(
        &mut self,
        input_parameter_changes: &clack_plugin::events::io::InputEvents,
        _output_parameter_changes: &mut OutputEvents,
    ) {
        for event in input_parameter_changes {
            if let Some(CoreEventSpace::ParamValue(value)) = event.as_core_event() {
                let _ = self.shared.knobs.set_from_param_event(value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assign(knobs: &KnobBank, name: &str, max: f64, initial: f64) {
        let mut names = knobs.snapshot_names();
        let mut ranges = [KnobRange::UNUSED; KNOB_COUNT];
        names[0] = name.to_string();
        ranges[0] = KnobRange { min: 0.0, max, initial };
        let mut claimed = [false; KNOB_COUNT];
        claimed[0] = true;
        knobs.assign(&names, &ranges, &claimed);
    }

    #[test]
    fn a_knob_without_a_control_loses_its_name() {
        let knobs = KnobBank::new();
        assign(&knobs, "Gain", 1.0, 0.2);
        knobs.set_name(1, "Mine".to_string());
        let nothing = [KnobRange::UNUSED; KNOB_COUNT];
        knobs.assign(&knobs.snapshot_names(), &nothing, &[false; KNOB_COUNT]);
        assert_eq!((knobs.name(0).as_str(), knobs.value(0)), ("Knob 1", 0.5));
        assert_eq!(knobs.name(1), "Mine");
    }

    #[test]
    fn a_moved_knob_stays_until_it_gets_another_control() {
        let knobs = KnobBank::new();
        assign(&knobs, "Freq", 440.0, 0.5);
        assert_eq!(knobs.value(0), 0.5);
        knobs.set_value(0, 0.75);
        assign(&knobs, "Freq", 440.0, 0.5);
        assert_eq!(knobs.value(0), 0.75);
        assign(&knobs, "Gain", 1.0, 0.2);
        assert_eq!(knobs.value(0), 0.2);
    }

    #[test]
    fn an_unmoved_knob_follows_the_initial_value() {
        let knobs = KnobBank::new();
        assign(&knobs, "Gain", 1.0, 0.2);
        assign(&knobs, "Gain", 1.0, 0.3);
        assert_eq!(knobs.value(0), 0.3);
    }

    #[test]
    fn restored_values_stay() {
        let knobs = KnobBank::new();
        assign(&knobs, "Gain", 1.0, 0.2);
        // By chance the initial value of the program before.
        knobs.restore_values(&[0.2]);
        assign(&knobs, "Gain", 1.0, 0.3);
        assert_eq!(knobs.value(0), 0.2);
    }
}
