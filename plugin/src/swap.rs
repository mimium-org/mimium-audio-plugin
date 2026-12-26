//! Prepares programs outside of the audio thread, in the way of the hot swap of the mimium command: the new engine is
//! loaded and initialized here, together with a plan of which state it takes over, so that the audio thread only has to
//! exchange the engines and to copy the state. The sound goes on without a gap.

use crate::mimium::{build_runtime, PreparedProgram, StateSkeleton};
use crate::notes::NoteBank;
use mimium_lang::runtime::wasm::engine::{WasmDspRuntime, WasmEngine};
use mimium_lang::runtime::{DspRuntime, ProgramPayload};
use state_tree::StateStoragePatchPlan;
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread;

#[derive(Default)]
struct Slot {
    /// The program in the audio thread, whose state the next one takes over.
    running: Option<Arc<PreparedProgram>>,
    next: Option<Swap>,
    /// A second instance of the running program, for when it has to start from the beginning.
    spare: Option<(Arc<PreparedProgram>, WasmDspRuntime)>,
}

struct Swap {
    program: Arc<PreparedProgram>,
    payload: ProgramPayload,
}

/// The programs on their way to one audio processor.
#[derive(Clone)]
pub(crate) struct Programs {
    slot: Arc<Mutex<Slot>>,
    notes: Arc<NoteBank>,
    sample_rate: f64,
}

struct Task {
    programs: Programs,
    program: Arc<PreparedProgram>,
    kind: TaskKind,
}

enum TaskKind {
    Swap,
    Spare,
}

impl Programs {
    /// Not for the audio thread. Also returns the runtime of the program to begin with.
    pub(crate) fn new(
        program: Option<&Arc<PreparedProgram>>,
        notes: &Arc<NoteBank>,
        sample_rate: f64,
    ) -> (Self, Option<WasmDspRuntime>) {
        let programs = Self {
            slot: Arc::default(),
            notes: Arc::clone(notes),
            sample_rate,
        };
        let Some(program) = program else {
            return (programs, None);
        };
        match programs.build(program) {
            Ok(runtime) => {
                if let Ok(mut slot) = programs.slot.lock() {
                    slot.running = Some(Arc::clone(program));
                }
                programs.request_spare(program);
                (programs, Some(runtime))
            }
            Err(error) => {
                eprintln!("[mimium] failed to build the program: {error}");
                (programs, None)
            }
        }
    }

    /// Prepares the program that replaces the running one, and any that is still waiting.
    pub(crate) fn request_swap(&self, program: &Arc<PreparedProgram>) {
        self.request(program, TaskKind::Swap);
    }

    pub(crate) fn request_spare(&self, program: &Arc<PreparedProgram>) {
        self.request(program, TaskKind::Spare);
    }

    /// Changes the runtime to the next program if that is ready. For the audio thread.
    pub(crate) fn try_swap(&self, runtime: &mut Option<WasmDspRuntime>) -> Option<Arc<PreparedProgram>> {
        let Swap { program, payload } = {
            let mut slot = self.slot.try_lock().ok()?;
            let swap = slot.next.take()?;
            slot.running = Some(Arc::clone(&swap.program));
            swap
        };
        let old = runtime.take();
        *runtime = match (old, payload) {
            (Some(mut old), payload) => {
                let same_channels = old.io_channels().map(|io| (io.input, io.output))
                    == program.io_channels.map(|io| (io.input, io.output));
                old.try_hot_swap(payload);
                Some(if same_channels {
                    old
                } else {
                    // A runtime keeps its channels in a swap.
                    wrap(old.into_engine(), &program, self.sample_rate)
                })
            }
            (None, ProgramPayload::WasmModule { prepared_engine, .. }) => {
                Some(wrap(*prepared_engine, &program, self.sample_rate))
            }
            (None, _) => None,
        };
        self.request_spare(&program);
        Some(program)
    }

    /// The program as it is at its beginning. For the audio thread, unless it asks again too soon.
    pub(crate) fn fresh_runtime(&self, program: &Arc<PreparedProgram>) -> Result<WasmDspRuntime, String> {
        let spare = self.slot.try_lock().ok().and_then(|mut slot| slot.spare.take());
        let runtime = match spare {
            Some((of, runtime)) if Arc::ptr_eq(&of, program) => Ok(runtime),
            _ => self.build(program),
        };
        self.request_spare(program);
        runtime
    }

    fn build(&self, program: &PreparedProgram) -> Result<WasmDspRuntime, String> {
        build_runtime(program, &self.notes, self.sample_rate)
    }

    fn request(&self, program: &Arc<PreparedProgram>, kind: TaskKind) {
        static PREPARER: OnceLock<mpsc::Sender<Task>> = OnceLock::new();
        let preparer = PREPARER.get_or_init(|| {
            let (sender, receiver) = mpsc::channel::<Task>();
            let _ = thread::Builder::new()
                .name("mimium-program-preparer".to_string())
                .spawn(move || {
                    for task in receiver {
                        if let Err(error) = task.programs.prepare(task.program, task.kind) {
                            eprintln!("[mimium] failed to prepare the program: {error}");
                        }
                    }
                });
            sender
        });
        let _ = preparer.send(Task {
            programs: self.clone(),
            program: Arc::clone(program),
            kind,
        });
    }

    fn prepare(&self, program: Arc<PreparedProgram>, kind: TaskKind) -> Result<(), String> {
        let mut runtime = self.build(&program)?;
        // What the lock holds is dropped after it, to keep the audio thread waiting as little as possible.
        match kind {
            TaskKind::Spare => {
                let old = self.lock()?.spare.replace((program, runtime));
                drop(old);
            }
            TaskKind::Swap => {
                let mut state = runtime
                    .engine_mut()
                    .get_global_state_data()
                    .map(<[u64]>::to_vec)
                    .unwrap_or_default();
                let engine = Box::new(runtime.into_engine());
                let mut slot = self.lock()?;
                let running = slot.running.as_ref().and_then(|running| running.state_skeleton.as_ref());
                let plan = plan_state(running, program.state_skeleton.as_ref(), state.len());
                if state.len() < plan.total_size {
                    state.resize(plan.total_size, 0);
                }
                let old = slot.next.replace(Swap {
                    payload: ProgramPayload::WasmModule {
                        // Only the engine is used.
                        bytes: Vec::new(),
                        prepared_engine: engine,
                        dsp_state_skeleton: program.state_skeleton.clone(),
                        state_patch_plan: plan,
                        prewarmed_global_state: state,
                    },
                    program,
                });
                drop(slot);
                drop(old);
            }
        }
        Ok(())
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Slot>, String> {
        self.slot.lock().map_err(|_| "the program slot is poisoned".to_string())
    }
}

fn plan_state(
    running: Option<&StateSkeleton>,
    next: Option<&StateSkeleton>,
    initial_size: usize,
) -> StateStoragePatchPlan {
    match (running, next) {
        (Some(running), Some(next)) => state_tree::build_state_storage_patch_plan(running.clone(), next.clone())
            .unwrap_or_else(|| StateStoragePatchPlan::identity(next)),
        _ => StateStoragePatchPlan {
            total_size: initial_size,
            patches: Vec::new(),
            feed_patches: Vec::new(),
        },
    }
}

pub(crate) fn wrap(engine: WasmEngine, program: &PreparedProgram, sample_rate: f64) -> WasmDspRuntime {
    let mut runtime = WasmDspRuntime::new(engine, program.io_channels, program.state_skeleton.clone());
    runtime.set_engine_retire_sender(retired_engines().clone());
    runtime.set_sample_rate(sample_rate);
    runtime
}

/// Frees the runtime outside of the audio thread.
pub(crate) fn discard(runtime: WasmDspRuntime) {
    let _ = retired_engines().send(runtime.into_engine());
}

fn retired_engines() -> &'static mpsc::Sender<WasmEngine> {
    static RETIRED: OnceLock<mpsc::Sender<WasmEngine>> = OnceLock::new();
    RETIRED.get_or_init(|| {
        let (sender, receiver) = mpsc::channel();
        let _ = thread::Builder::new()
            .name("mimium-engine-drop".to_string())
            .spawn(move || receiver.into_iter().for_each(drop));
        sender
    })
}
