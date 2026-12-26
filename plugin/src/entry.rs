//! The two plugins in this binary: an instrument, which plays the notes of the host, and an effect, which processes
//! its audio.

use crate::MimiumPlugin;
use clack_plugin::entry::prelude::*;
use clack_plugin::factory::{FactoryImplementation, FactoryWrapper, RawFactoryPointer};
use clack_plugin::plugin::features::{AUDIO_EFFECT, INSTRUMENT, STEREO, SYNTHESIZER};
use std::ffi::{c_char, CStr};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginKind {
    Instrument,
    Effect,
}

impl PluginKind {
    /// In the order of the plugin indices.
    const ALL: [Self; 2] = [Self::Instrument, Self::Effect];

    /// Hosts find the plugins of a saved project by the ID here and by the codes in `audio_unit`, so neither may
    /// change after a release.
    fn descriptor(self) -> PluginDescriptor {
        let descriptor = match self {
            Self::Instrument => PluginDescriptor::new("org.mimium.mimium-audio-plugin", "Mimium Audio Plugin")
                .with_features([INSTRUMENT, SYNTHESIZER, STEREO]),
            Self::Effect => PluginDescriptor::new("org.mimium.mimium-audio-plugin-fx", "Mimium Audio Plugin FX")
                .with_features([AUDIO_EFFECT, STEREO]),
        };
        // The Audio Unit takes its vendor from xtask.
        descriptor
            .with_vendor("mimium development community")
            .with_version(env!("CARGO_PKG_VERSION"))
            .with_url("https://github.com/mimium-org/mimium-audio-plugin")
    }

    /// The type and subtype of the Audio Unit.
    fn audio_unit(self) -> ([u8; 4], [u8; 4]) {
        match self {
            Self::Instrument => (*b"aumu", *b"Mclp"),
            Self::Effect => (*b"aufx", *b"Mcfx"),
        }
    }

    /// The folder in `examples`.
    pub(crate) fn examples_folder(self) -> &'static str {
        match self {
            Self::Instrument => "instrument",
            Self::Effect => "effect",
        }
    }

    /// The program of a new instance.
    pub(crate) fn default_source(self) -> &'static str {
        match self {
            Self::Instrument => include_str!("../examples/instrument/midi_synth.mmm"),
            Self::Effect => include_str!("../examples/effect/gain.mmm"),
        }
    }
}

pub struct MimiumEntry {
    plugins: PluginFactoryWrapper<MimiumPluginFactory>,
    audio_units: AudioUnitFactoryWrapper,
}

impl Entry for MimiumEntry {
    fn new(_bundle_path: Option<&CStr>) -> Result<Self, EntryLoadError> {
        Ok(Self {
            plugins: PluginFactoryWrapper::new(MimiumPluginFactory {
                descriptors: PluginKind::ALL.map(PluginKind::descriptor),
            }),
            audio_units: AudioUnitFactoryWrapper(FactoryWrapper::new(RAW_AUDIO_UNIT_FACTORY, ())),
        })
    }

    fn declare_factories<'a>(&'a self, builder: &mut EntryFactories<'a>) {
        builder
            .register_factory(&self.plugins)
            .register_factory(&self.audio_units);
    }
}

struct MimiumPluginFactory {
    descriptors: [PluginDescriptor; PluginKind::ALL.len()],
}

impl PluginFactoryImpl for MimiumPluginFactory {
    fn plugin_count(&self) -> u32 {
        self.descriptors.len() as u32
    }

    fn plugin_descriptor(&self, index: u32) -> Option<&PluginDescriptor> {
        self.descriptors.get(index as usize)
    }

    fn create_plugin<'a>(&'a self, host_info: HostInfo<'a>, plugin_id: &CStr) -> Option<PluginInstance<'a>> {
        let (kind, descriptor) = PluginKind::ALL
            .into_iter()
            .zip(&self.descriptors)
            .find(|(_, descriptor)| descriptor.id() == Some(plugin_id))?;
        Some(PluginInstance::new::<MimiumPlugin>(
            host_info,
            descriptor,
            move |_host| Ok(MimiumPlugin::new_shared(kind)),
            |host, shared| Ok(MimiumPlugin::new_main_thread(host, shared)),
        ))
    }
}

/// `clap_plugin_info_as_auv2_t` in `clapwrapper/auv2.h` of clap-wrapper.
#[repr(C)]
struct RawAudioUnitInfo {
    au_type: [c_char; 5],
    au_subt: [c_char; 5],
}

/// `clap_plugin_factory_as_auv2_t`. The build of the Audio Unit wrapper reads the identity of each plugin from it.
#[repr(C)]
#[derive(Clone, Copy)]
struct RawAudioUnitFactory {
    manufacturer_code: *const c_char,
    manufacturer_name: *const c_char,
    get_auv2_info:
        Option<unsafe extern "C" fn(*const RawAudioUnitFactory, u32, *mut RawAudioUnitInfo) -> bool>,
}

// SAFETY: the pointers are to constants.
unsafe impl Send for RawAudioUnitFactory {}
unsafe impl Sync for RawAudioUnitFactory {}

const RAW_AUDIO_UNIT_FACTORY: RawAudioUnitFactory = RawAudioUnitFactory {
    manufacturer_code: c"Mimi".as_ptr(),
    manufacturer_name: c"Mimium".as_ptr(),
    get_auv2_info: Some(get_audio_unit_info),
};

unsafe extern "C" fn get_audio_unit_info(
    _factory: *const RawAudioUnitFactory,
    index: u32,
    info: *mut RawAudioUnitInfo,
) -> bool {
    let Some(kind) = PluginKind::ALL.get(index as usize) else {
        return false;
    };
    let terminated = |code: [u8; 4]| [code[0], code[1], code[2], code[3], 0].map(|byte| byte as c_char);
    let (au_type, au_subt) = kind.audio_unit();
    // SAFETY: the caller passes a valid pointer to an info that it owns.
    unsafe {
        info.write(RawAudioUnitInfo {
            au_type: terminated(au_type),
            au_subt: terminated(au_subt),
        });
    }
    true
}

#[derive(Clone, Copy)]
struct AudioUnitFactory<'a>(#[allow(dead_code)] RawFactoryPointer<'a, RawAudioUnitFactory>);

// SAFETY: the identifier and the raw type are those of clap-wrapper.
unsafe impl<'a> clack_plugin::factory::Factory<'a> for AudioUnitFactory<'a> {
    const IDENTIFIERS: &'static [&'static CStr] = &[c"clap.plugin-factory-info-as-auv2.draft0"];
    type Raw = RawAudioUnitFactory;

    unsafe fn from_raw(raw: RawFactoryPointer<'a, Self::Raw>) -> Self {
        Self(raw)
    }
}

struct AudioUnitFactoryWrapper(FactoryWrapper<RawAudioUnitFactory, ()>);

// SAFETY: RAW_AUDIO_UNIT_FACTORY implements the interface of clap-wrapper.
unsafe impl<'a> FactoryImplementation<'a> for AudioUnitFactoryWrapper {
    type Factory = AudioUnitFactory<'a>;
    type Wrapped = ();

    fn wrapper(&self) -> &FactoryWrapper<RawAudioUnitFactory, ()> {
        &self.0
    }
}

clack_plugin::clack_export_entry!(MimiumEntry);
