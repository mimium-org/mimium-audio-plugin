# Programs that run in the Mimium Audio Plugin

You edit a synth or an effect while it runs in a DAW. It is written in mimium, a small language for sound. The user hears a change as soon as you save it.

## Files

Each folder next to this file, such as `instrument-a3f2`, is one plugin in the DAW. If the user did not name one and there are several, ask which one they mean.

- `main.mmm`: the program. Edit this file. It also changes when the user types in the plugin window, so read it again before each edit
- `status.json`: the result, written by the plugin. Do not edit it

For all plugins:

- `coding-mimium.md`: the syntax of mimium. Read it before you write code
- `examples/instrument` and `examples/effect`: complete programs that work. Begin with one that is close to what you need
- `../lib`: the source of the library. Look up the names and arguments of functions there, do not guess them. The user can choose another folder in the settings of the plugin

These folders go away when the plugin or the DAW closes. The program itself is saved in the DAW project.

## How to make a change

1. Read `main.mmm` and `status.json`. `plugin` in the status tells whether it is an `instrument` or an `effect`
2. Save the whole change at once: each time you save, the program compiles and takes over the sound
3. Wait until `source_sha256` in `status.json` is the SHA-256 of `main.mmm` and `state` is not `compiling`. Before that, the status is about an older version. In the folder of the plugin, this does it on macOS:

   ```sh
   hash=$(shasum -a 256 main.mmm | cut -d ' ' -f 1); for i in $(seq 50); do grep -q $hash status.json && ! grep -q '"compiling"' status.json && break; sleep 0.2; done; cat status.json
   ```

   If the hash does not come within some seconds, the plugin is probably closed. Tell the user.
4. Look at `state`:

| `state` | Meaning |
|---|---|
| `ok` | The program compiled and runs. This does not tell how it sounds: ask the user |
| `error` | `message` has the reason, often with the line. The last working program keeps playing. Correct the error and save again |
| `waiting` | The user typed something that is not applied yet. A save of yours applies it too |
| `conflict` | The user typed at the same time. Stop and ask them to choose a version in the plugin window |

`knobs` has the position of each knob in the units of the program. You cannot turn knobs from here. The user can.

## Take care of the ears

The user may be wearing headphones or playing for an audience.

- Keep the output between -1 and 1, and new sounds at about 0.3 or below
- Keep feedback below 1
- Do not remove a gain knob, and do not make a sound much louder without a word to the user

## The program

`dsp` runs once for every sample and returns the left and the right output. There is no `let mut`.

An instrument has no audio input:

```rust
use osc::saw
use env::adsr
use filter::lowpass
use core::midi_to_hz

fn dsp() {
  let cutoff = Control!("Cutoff", 2000.0)
  let gain = Control!("Gain", 0.3)

  let note = midi_note_mono!(0.0, 69.0, 0.0)
  let gate = if (note.velocity > 0.0) 1.0 else 0.0
  let amp = adsr(0.01, 0.2, 0.7, 0.3, gate) * gain

  let out = lowpass(saw(midi_to_hz(note.pitch), 0.0), cutoff, 1.0) * amp
  (out, out)
}
```

An effect gets the input as a pair:

```rust
fn dsp(input:(float,float)) {
  let gain = Control!("Gain", 0.5)
  let (left, right) = input
  (left * gain, right * gain)
}
```

### State

There are no mutable variables that last between samples. These keep state instead:

- `self` is what the function returned one sample ago. It starts at 0
- `delay(max_samples, input, samples)` is the input some samples ago. The first argument has to be a number, such as `48000.0`: a name or a calculation there ends the compiler without a reason
- `mem(x)` is `x` one sample ago

Each place that calls such a function has its own state. `samplerate` is the number of samples per second, and `now` counts the samples.

```rust
fn phasor(freq: float) {
  (self + freq / samplerate) % 1.0
}

fn echo(input: float, seconds: float, feedback: float) {
  delay(192000.0, input + self * feedback, seconds * samplerate)
}

fn dsp() {
  let out = echo(sin(phasor(220.0) * 6.283185307179586) * 0.1, 0.3, 0.4) + mem(now) * 0.0
  (out, out)
}
```

### Notes and knobs

- `midi_note_mono!(channel, pitch, velocity)` is the note that is playing on a MIDI channel, counted from 0. The other two apply until the first note. `note.pitch` and `note.velocity` go from 0 to 127, and the velocity is 0 when no key is down. It plays one note at a time
- `Control!("Name", start)` is one of at most eight knobs. Write the start value as a number, not as a calculation. It also sets the range: a start from 0 up to, but not including, 1 gives 0 to 1. A start of 1 or more gives 0 to twice the start
- Keep the names of knobs that the user has, since a knob keeps its position by its name

### Library

`use osc::saw` takes one function from `../lib/osc.mmm`. The modules that you need most:

| Module | Has |
|---|---|
| `osc` | `phasor`, `saw`, `tri`, `rect`, `sinwave`, and slow ones such as `lfsinwave` |
| `env` | `adsr`, `hold` |
| `filter` | `lowpass`, `highpass`, `bandpass`, `onepole`, `smooth` |
| `delay` | `fbdelay`, `stereo_delay`, `pingpong_delay` |
| `reverb` | `jcrev`, `freeverb_mono`, `freeverb_stereo` |
| `noise` | `noise` |
| `core` | `midi_to_hz`, `dbtolinear`, `scale`, `mix` |

Functions under `#stage(macro)` in these files are macros: call them with `!`, as in `name!(x)`.

If the message is that mimium gave no reason, take back the last change and make it in smaller steps. Loading a module can also be the cause, as with `drive` in mimium 4.1.5: write such a function yourself.
