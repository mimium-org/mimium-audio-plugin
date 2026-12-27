mod errors;
mod midi;

use crate::errors::{CompileError, Marker};
use crate::midi::{float, number, MidiSystemPlugin};
use base64::Engine;
use mimium_lang::ast::Expr;
use mimium_lang::compiler::{EvalStage, IoChannelInfo};
use mimium_lang::function;
use mimium_lang::interner::{ToSymbol, TypeNodeId};
use mimium_lang::interpreter::Value;
use mimium_lang::numeric;
use mimium_lang::plugin::{SysPluginSignature, SystemPlugin, SystemPluginFnType, SystemPluginMacroType};
use mimium_lang::string_t;
use mimium_lang::types::{Type, TypeSchemeId};
use mimium_lang::{Config, ExecContext};
use mimium_plugin_macros::mimium_plugin_fn;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};

const GET_SLIDER_FN: &str = "__get_slider";
const KNOB_COUNT: usize = 8;

#[derive(Deserialize)]
struct CompileRequest {
    source: String,
    library_path: Option<String>,
    initial_knob_names: Vec<String>,
}

#[derive(Serialize)]
struct CompileResponse {
    ok: bool,
    message: String,
    /// The places of the errors in the source.
    markers: Vec<Marker>,
    wasm_base64: Option<String>,
    io_channels: Option<SerializableIoChannelInfo>,
    ext_fns: Vec<SerializableExtFunTypeInfo>,
    resolved_knob_names: Vec<String>,
    resolved_knob_ranges: Vec<KnobRange>,
    /// The knobs that the program has a `Control!` for.
    claimed_knobs: Vec<bool>,
    plays_notes: bool,
    /// Which state the program keeps, in the encoding of `state_tree::codec`.
    state_skeleton: Option<Vec<u8>>,
}

/// What the positions 0 and 1 of a knob mean, and the position it starts at.
#[derive(Clone, Copy, Serialize)]
struct KnobRange {
    min: f64,
    max: f64,
    initial: f64,
}

impl KnobRange {
    const UNUSED: Self = Self { min: 0.0, max: 1.0, initial: 0.5 };

    /// From 0 to 1 for an initial value in there. Else as in mimium-guitools, around the initial value.
    fn of_control(value: f64) -> Self {
        if (0.0..1.0).contains(&value) {
            return Self { min: 0.0, max: 1.0, initial: value };
        }
        let span = value.abs().max(1.0);
        Self { min: value - span, max: value + span, initial: 0.5 }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct SerializableIoChannelInfo {
    input: u32,
    output: u32,
}

#[derive(Clone, Serialize, Deserialize)]
struct SerializableExtFunTypeInfo {
    name: String,
    stage: EvalStage,
    params: Vec<SerializableWasmValType>,
    returns: Vec<SerializableWasmValType>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
enum SerializableWasmValType {
    I32,
    I64,
    F32,
    F64,
}

#[derive(Clone)]
struct ControlCompileResult {
    slot_names: [String; KNOB_COUNT],
    ranges: [KnobRange; KNOB_COUNT],
    claimed: [bool; KNOB_COUNT],
    overflow_labels: Vec<String>,
    invalid_labels: Vec<String>,
}

struct ControlSystemPlugin {
    slot_names: [String; KNOB_COUNT],
    ranges: [KnobRange; KNOB_COUNT],
    claimed_slots: HashSet<usize>,
    overflow_labels: HashSet<String>,
    invalid_labels: Vec<String>,
}

impl ControlSystemPlugin {
    fn new(slot_names: [String; KNOB_COUNT]) -> Self {
        Self {
            slot_names,
            ranges: [KnobRange::UNUSED; KNOB_COUNT],
            claimed_slots: HashSet::new(),
            overflow_labels: HashSet::new(),
            invalid_labels: Vec::new(),
        }
    }

    fn compile_result(&self) -> ControlCompileResult {
        let mut overflow_labels = self.overflow_labels.iter().cloned().collect::<Vec<_>>();
        overflow_labels.sort();

        ControlCompileResult {
            slot_names: self.slot_names.clone(),
            ranges: self.ranges,
            claimed: std::array::from_fn(|index| self.claimed_slots.contains(&index)),
            overflow_labels,
            invalid_labels: self.invalid_labels.clone(),
        }
    }

    fn claim_or_assign_slot(&mut self, label: &str) -> Option<usize> {
        if let Some(index) = self
            .slot_names
            .iter()
            .position(|name| name.eq_ignore_ascii_case(label))
        {
            self.claimed_slots.insert(index);
            return Some(index);
        }

        if let Some(index) = (0..KNOB_COUNT).find(|index| {
            !self.claimed_slots.contains(index)
                && self.slot_names[*index].starts_with("Knob ")
                && self.slot_names[*index]
                    .strip_prefix("Knob ")
                    .and_then(|raw| raw.parse::<usize>().ok())
                    == Some(*index + 1)
        }) {
            self.slot_names[index] = normalize_name(index, label);
            self.claimed_slots.insert(index);
            return Some(index);
        }

        if let Some(index) = (0..KNOB_COUNT).find(|index| !self.claimed_slots.contains(index)) {
            self.slot_names[index] = normalize_name(index, label);
            self.claimed_slots.insert(index);
            return Some(index);
        }

        self.overflow_labels.insert(label.to_string());
        None
    }

    /// The range is part of the call: the knobs themselves go from 0 to 1.
    fn slider_expr(index: usize, range: KnobRange) -> mimium_lang::interner::ExprNodeId {
        Expr::Apply(
            Expr::Var(GET_SLIDER_FN.to_symbol()).into_id_without_span(),
            vec![float(index as f64), float(range.min), float(range.max)],
        )
        .into_id_without_span()
    }

    fn make_control(&mut self, values: &[(Value, TypeNodeId)]) -> Value {
        let Some((Value::String(label), _)) = values.first() else {
            return Value::Code(Self::slider_expr(0, KnobRange::UNUSED));
        };

        let init = values.get(1).and_then(|(value, _)| number(value)).unwrap_or_else(|| {
            self.invalid_labels.push(label.as_str().to_string());
            0.0
        });
        let range = KnobRange::of_control(init);
        let index = self.claim_or_assign_slot(label.as_str()).unwrap_or(KNOB_COUNT - 1);
        self.ranges[index] = range;
        Value::Code(Self::slider_expr(index, range))
    }

    #[mimium_plugin_fn]
    fn get_slider(&mut self, _slider_idx: f64, min: f64, _max: f64) -> f64 {
        min
    }
}

impl SystemPlugin for ControlSystemPlugin {
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn gen_interfaces(&self) -> Vec<SysPluginSignature> {
        let controlf: SystemPluginMacroType<Self> = Self::make_control;
        let generic_type = Type::TypeScheme(TypeSchemeId(10)).into_id();
        let make_control = SysPluginSignature::new_macro(
            "Control",
            controlf,
            function!(vec![string_t!(), generic_type], mimium_lang::code!(generic_type)),
        );

        let get_sliderf: SystemPluginFnType<Self> = Self::get_slider;
        let get_slider = SysPluginSignature::new(
            GET_SLIDER_FN,
            get_sliderf,
            function!(vec![numeric!(), numeric!(), numeric!()], numeric!()),
        );

        vec![make_control, get_slider]
    }
}

fn normalize_name(index: usize, name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return format!("Knob {}", index + 1);
    }

    let mut normalized = String::new();
    let mut prev_space = false;

    for ch in trimmed.chars() {
        if ch.is_ascii_control() {
            continue;
        }

        let next = if ch.is_whitespace() { ' ' } else { ch };
        if next == ' ' {
            if prev_space {
                continue;
            }
            prev_space = true;
        } else {
            prev_space = false;
        }
        normalized.push(next);
    }

    let final_name = normalized.trim();
    if final_name.is_empty() {
        format!("Knob {}", index + 1)
    } else {
        final_name.to_string()
    }
}

fn validate_channels(io: Option<IoChannelInfo>) -> Result<(), String> {
    let Some(info) = io else {
        return Err("mimium source must define dsp() with stereo output".to_string());
    };

    if (info.input != 0 && info.input != 2) || info.output != 2 {
        return Err(format!(
            "dsp() must expose 0 or 2 input / 2 output channels, but got {} input / {} output",
            info.input, info.output
        ));
    }

    Ok(())
}

fn ext_type_to_signature(
    info: &mimium_lang::plugin::ExtFunTypeInfo,
) -> (Vec<SerializableWasmValType>, Vec<SerializableWasmValType>) {
    let fn_ty = info.ty.to_type();
    let Type::Function { arg, ret } = fn_ty else {
        return (Vec::new(), Vec::new());
    };

    let params = match arg.to_type() {
        Type::Primitive(mimium_lang::types::PType::Unit) => Vec::new(),
        Type::Tuple(elements) => elements
            .iter()
            .map(|item| mimium_type_to_wire_valtype(&item.to_type()))
            .collect(),
        single => vec![mimium_type_to_wire_valtype(&single)],
    };

    let returns = match ret.to_type() {
        Type::Primitive(mimium_lang::types::PType::Unit) => Vec::new(),
        Type::Tuple(elements) => elements
            .iter()
            .map(|item| mimium_type_to_wire_valtype(&item.to_type()))
            .collect(),
        single => vec![mimium_type_to_wire_valtype(&single)],
    };

    (params, returns)
}

fn mimium_type_to_wire_valtype(ty: &Type) -> SerializableWasmValType {
    use mimium_lang::types::PType;

    match ty {
        Type::Primitive(PType::Numeric) => SerializableWasmValType::F64,
        Type::Primitive(PType::Int) => SerializableWasmValType::I64,
        Type::Primitive(PType::String) => SerializableWasmValType::I64,
        Type::Primitive(PType::Unit) => SerializableWasmValType::I64,
        Type::Function { .. } => SerializableWasmValType::I64,
        Type::Record(fields) if fields.len() == 1 => {
            mimium_type_to_wire_valtype(&fields[0].ty.to_type())
        }
        Type::Tuple(elems) if elems.len() == 1 => {
            mimium_type_to_wire_valtype(&elems[0].to_type())
        }
        Type::Tuple(_) | Type::Record(_) => SerializableWasmValType::I64,
        Type::Array(_) => SerializableWasmValType::I64,
        Type::Union(_) | Type::UserSum { .. } => SerializableWasmValType::I64,
        Type::Ref(_) => SerializableWasmValType::I64,
        Type::Boxed(_) => SerializableWasmValType::I64,
        Type::Code(_) => SerializableWasmValType::I64,
        Type::Intermediate(cell) => {
            let tv = cell.read().unwrap();
            tv.parent.as_ref().map_or(SerializableWasmValType::I64, |parent| {
                mimium_type_to_wire_valtype(&parent.to_type())
            })
        }
        _ => SerializableWasmValType::I64,
    }
}

fn compile(req: CompileRequest) -> Result<CompileResponse, CompileError> {
    let _lib_path_guard = EnvVarGuard::set("MIMIUM_LIB_PATH", req.library_path.as_deref());

    let mut initial_names = req.initial_knob_names;
    initial_names.resize_with(KNOB_COUNT, || "".to_string());
    let initial_names: [String; KNOB_COUNT] = initial_names
        .into_iter()
        .take(KNOB_COUNT)
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| "invalid initial knob name count".to_string())?;

    let mut ctx = ExecContext::new([].into_iter(), None, Config::default());
    ctx.add_system_plugin(ControlSystemPlugin::new(initial_names));
    ctx.add_system_plugin(MidiSystemPlugin::default());
    ctx.prepare_compiler();

    let compiler = ctx
        .get_compiler()
        .ok_or_else(|| "mimium compiler initialization failed".to_string())?;
    let wasm_output = compiler
        .emit_wasm(&req.source)
        .map_err(|errors| errors::describe(&req.source, &errors))?;

    validate_channels(wasm_output.io_channels)?;

    let compile_result = ctx
        .get_system_plugins_mut()
        .find_map(|plugin| {
            let mut plugin_ref = plugin.borrow_inner_mut();
            plugin_ref
                .as_any_mut()
                .downcast_mut::<ControlSystemPlugin>()
                .map(|control| control.compile_result())
        })
        .ok_or_else(|| "failed to read Control! compile result".to_string())?;

    if !compile_result.overflow_labels.is_empty() {
        return Err(format!(
            "Control! labels exceeded {} knobs: {}",
            KNOB_COUNT,
            compile_result.overflow_labels.join(", ")
        )
        .into());
    }

    if !compile_result.invalid_labels.is_empty() {
        return Err(format!(
            "Control! takes a constant number as its initial value: {}",
            compile_result.invalid_labels.join(", ")
        )
        .into());
    }

    let (midi_errors, plays_notes) = ctx
        .get_system_plugins_mut()
        .find_map(|plugin| {
            let mut plugin_ref = plugin.borrow_inner_mut();
            plugin_ref
                .as_any_mut()
                .downcast_mut::<MidiSystemPlugin>()
                .map(|midi| (midi.errors().join("\n"), midi.plays_notes()))
        })
        .unwrap_or_default();
    if !midi_errors.is_empty() {
        return Err(midi_errors.into());
    }

    let ext_fns = wasm_output
        .ext_fns
        .into_iter()
        .map(|info| {
            let (params, returns) = ext_type_to_signature(&info);
            SerializableExtFunTypeInfo {
                name: info.name.as_str().to_string(),
                stage: info.stage,
                params,
                returns,
            }
        })
        .collect::<Vec<_>>();

    Ok(CompileResponse {
        ok: true,
        message: "Compiled in isolated process.".to_string(),
        markers: Vec::new(),
        wasm_base64: Some(base64::engine::general_purpose::STANDARD.encode(wasm_output.bytes)),
        io_channels: wasm_output.io_channels.map(|io| SerializableIoChannelInfo {
            input: io.input,
            output: io.output,
        }),
        ext_fns,
        resolved_knob_names: compile_result.slot_names.to_vec(),
        resolved_knob_ranges: compile_result.ranges.to_vec(),
        claimed_knobs: compile_result.claimed.to_vec(),
        plays_notes,
        state_skeleton: wasm_output.dsp_state_skeleton.as_ref().map(state_tree::codec::encode),
    })
}

impl CompileResponse {
    fn error(error: impl Into<CompileError>) -> Self {
        let CompileError { message, markers } = error.into();
        Self {
            ok: false,
            message,
            markers,
            wasm_base64: None,
            io_channels: None,
            ext_fns: Vec::new(),
            resolved_knob_names: Vec::new(),
            resolved_knob_ranges: Vec::new(),
            claimed_knobs: Vec::new(),
            plays_notes: false,
            state_skeleton: None,
        }
    }
}

const COMPILER_FAILED: &str = "mimium could not compile this code and gave no reason. Check the last change.";

fn main() {
    let stdin = std::io::stdin();
    let mut lines = BufReader::new(stdin.lock()).lines();

    while let Some(line_result) = lines.next() {
        let Ok(line) = line_result else {
            let _ = write_response(CompileResponse::error("failed to read compile request".to_string()));
            break;
        };

        if line.trim().is_empty() {
            continue;
        }

        let request = serde_json::from_str::<CompileRequest>(&line);
        let response = match request {
            Ok(req) => match catch_unwind(AssertUnwindSafe(|| compile(req))) {
                Ok(Ok(ok)) => ok,
                Ok(Err(error)) => CompileResponse::error(error),
                Err(_) => {
                    // Code that is half typed can break mimium itself. The plugin starts a new worker, since this
                    // one may be left in a bad state.
                    let _ = write_response(CompileResponse::error(COMPILER_FAILED.to_string()));
                    break;
                }
            },
            Err(error) => CompileResponse::error(format!("invalid compile request: {error}")),
        };

        if write_response(response).is_err() {
            break;
        }
    }
}

fn write_response(response: CompileResponse) -> Result<(), String> {
    let serialized = serde_json::to_string(&response)
        .map_err(|error| format!("failed to serialize response: {error}"))?;
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(serialized.as_bytes())
        .map_err(|error| format!("failed to write response: {error}"))?;
    stdout
        .write_all(b"\n")
        .map_err(|error| format!("failed to terminate response line: {error}"))?;
    stdout
        .flush()
        .map_err(|error| format!("failed to flush response: {error}"))
}

struct EnvVarGuard {
    key: &'static str,
    previous: Option<std::ffi::OsString>,
}

impl EnvVarGuard {
    fn set(key: &'static str, value: Option<&str>) -> Self {
        let previous = std::env::var_os(key);
        match value.map(str::trim).filter(|value| !value.is_empty()) {
            Some(next) => std::env::set_var(key, next),
            None => std::env::remove_var(key),
        }
        Self { key, previous }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        if let Some(previous) = self.previous.clone() {
            std::env::set_var(self.key, previous);
        } else {
            std::env::remove_var(self.key);
        }
    }
}
