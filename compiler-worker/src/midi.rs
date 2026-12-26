//! `midi_note_mono!` and `set_midi_port`, with the interface of mimium-midi, so that the same programs run in
//! the mimium command and in the plugin. Only the declarations are here: the plugin (`plugin/src/notes.rs`)
//! has the functions that run.

use mimium_lang::ast::{Expr, Literal, RecordField};
use mimium_lang::interner::{ExprNodeId, ToSymbol, TypeNodeId};
use mimium_lang::interpreter::Value;
use mimium_lang::plugin::{SysPluginSignature, SystemPlugin, SystemPluginFnType, SystemPluginMacroType};
use mimium_lang::runtime::vm;
use mimium_lang::types::{RecordTypeField, Type};
use mimium_lang::{function, numeric, string_t, unit};
use mimium_plugin_macros::mimium_plugin_fn;

const GET_PITCH_FN: &str = "__get_midi_pitch";
const GET_VELOCITY_FN: &str = "__get_midi_velocity";

#[derive(Default)]
pub(crate) struct MidiSystemPlugin {
    errors: Vec<String>,
    plays_notes: bool,
}

impl MidiSystemPlugin {
    pub(crate) fn errors(&self) -> &[String] {
        &self.errors
    }

    /// Whether the program has a `midi_note_mono!`.
    pub(crate) fn plays_notes(&self) -> bool {
        self.plays_notes
    }

    /// `midi_note_mono!(channel, default_pitch, default_velocity)` becomes a record of the two calls: a function
    /// of the plugin can return only one number.
    fn midi_note_mono(&mut self, args: &[(Value, TypeNodeId)]) -> Value {
        self.plays_notes = true;
        let numbers = args.iter().map(|(value, _)| number(value)).collect::<Option<Vec<_>>>();
        let (channel, pitch, velocity) = match numbers.as_deref() {
            Some([channel, pitch, velocity]) if (0.0..16.0).contains(channel) => {
                (channel.trunc(), *pitch, *velocity)
            }
            _ => {
                self.errors.push(
                    "midi_note_mono! takes three number literals: channel (0 to 15), default pitch, default velocity"
                        .to_string(),
                );
                (0.0, 0.0, 0.0)
            }
        };
        let field = |name: &str, function: &str, default: f64| RecordField {
            name: name.to_symbol(),
            expr: Expr::Apply(
                Expr::Var(function.to_symbol()).into_id_without_span(),
                vec![float(channel), float(default)],
            )
            .into_id_without_span(),
        };
        Value::Code(
            Expr::RecordLiteral(vec![
                field("pitch", GET_PITCH_FN, pitch),
                field("velocity", GET_VELOCITY_FN, velocity),
            ])
            .into_id_without_span(),
        )
    }

    #[mimium_plugin_fn]
    fn get_midi_pitch(&mut self, _channel: f64, default: f64) -> f64 {
        default
    }

    #[mimium_plugin_fn]
    fn get_midi_velocity(&mut self, _channel: f64, default: f64) -> f64 {
        default
    }

    fn set_midi_port(&mut self, _machine: &mut vm::Machine) -> vm::ReturnCode {
        0
    }
}

/// The value of a number literal.
pub(crate) fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => Some(*number),
        Value::Code(expr) => match expr.to_expr() {
            Expr::Literal(Literal::Float(raw)) => raw.as_str().parse().ok(),
            Expr::Literal(Literal::Int(raw)) => Some(raw as f64),
            _ => None,
        },
        _ => None,
    }
}

pub(crate) fn float(value: f64) -> ExprNodeId {
    Expr::Literal(Literal::Float(value.to_string().to_symbol())).into_id_without_span()
}

impl SystemPlugin for MidiSystemPlugin {
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn gen_interfaces(&self) -> Vec<SysPluginSignature> {
        let note = Type::Record(vec![
            RecordTypeField::new("pitch".to_symbol(), numeric!(), false),
            RecordTypeField::new("velocity".to_symbol(), numeric!(), false),
        ])
        .into_id();
        let midi_note_mono: SystemPluginMacroType<Self> = Self::midi_note_mono;
        let get_pitch: SystemPluginFnType<Self> = Self::get_midi_pitch;
        let get_velocity: SystemPluginFnType<Self> = Self::get_midi_velocity;
        let set_midi_port: SystemPluginFnType<Self> = Self::set_midi_port;
        vec![
            SysPluginSignature::new_macro(
                "midi_note_mono",
                midi_note_mono,
                function!(vec![numeric!(), numeric!(), numeric!()], Type::Code(note).into_id()),
            ),
            SysPluginSignature::new(GET_PITCH_FN, get_pitch, function!(vec![numeric!(), numeric!()], numeric!())),
            SysPluginSignature::new(GET_VELOCITY_FN, get_velocity, function!(vec![numeric!(), numeric!()], numeric!())),
            SysPluginSignature::new("set_midi_port", set_midi_port, function!(vec![string_t!()], unit!())),
        ]
    }
}
