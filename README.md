# Mimium Audio Plugin

Write your own synths and effects in your DAW, with [mimium](https://mimium.org/en), a programming language for sound and music. Type the code in the plugin window, press ▶, and hear it.

![The plugin window with the code of a synth above eight knobs](docs/images/instrument.png)

You get two plugins, as VST3, CLAP and Audio Unit (macOS):

| Plugin | Use it on | What it does at first |
|---|---|---|
| **Mimium Audio Plugin** | an instrument track | plays a simple synth from MIDI notes |
| **Mimium Audio Plugin FX** | an audio track, as an insert effect | passes the sound through, with a gain knob |

## Install

Download the installer from [Releases](https://github.com/mimium-org/mimium-audio-plugin/releases), run it, and rescan the plug-ins in your DAW.

| | Needs | Installer | To uninstall |
|---|---|---|---|
| **macOS** | macOS 13 or later on Apple silicon | `.pkg` | Run the `Uninstall` package from the same release |
| **Windows** | 64-bit Windows | `.msi` | Settings > Apps |

Intel Macs are not supported.

## First steps

1. Put **Mimium Audio Plugin** on an instrument track and open its window
2. Play some notes. You hear the synth whose code is in the editor
3. Click **☰** and choose another example
4. Press **▶** to run it. Changes to the code, and examples you choose, only sound after you press ▶
5. Turn the knobs at the bottom, or automate them in your DAW

| Button | |
|---|---|
| **☰** | Examples |
| **▶** | Compile the code and run it |
| **⚙** | Settings, with the folder of the mimium library, and the version |
| **▼** | Hide or show the knobs |

If the code has a mistake, a message appears at the top right and the last working program keeps playing. Your code and knobs are saved with the DAW project.

## Write a synth

`dsp` runs for every sample and returns the left and right output. This is the synth in the picture above:

```rust
use osc::saw
use env::adsr
use filter::lowpass
use core::midi_to_hz

fn dsp() {
  let cutoff = Control!("Cutoff", 2000.0)
  let release = Control!("Release", 0.3)
  let gain = Control!("Gain", 0.3)

  let note = midi_note_mono!(0.0, 69.0, 0.0)
  let velocity = note.velocity
  let gate = if (velocity > 0.0) 1.0 else 0.0
  let amp = adsr(0.01, 0.2, 0.7, release, gate) * gain

  let out = lowpass(saw(midi_to_hz(note.pitch), 0.0), cutoff, 1.0) * amp
  (out, out)
}
```

- `midi_note_mono!(channel, pitch, velocity)` gives the note that is playing on a MIDI channel, counted from 0. The other two numbers apply until the first note. `note.pitch` and `note.velocity` go from 0 to 127, and the velocity is 0 when no key is down. It plays one note at a time: the last key pressed.
- Give `note.velocity` a name with `let` before you compare it, as above. With mimium 4.1.1, `note.velocity > 0.0` gives a wrong result.
- Programs for the `mimium` command work here too. `set_midi_port` does nothing, since your DAW sends the notes.
- `use` takes functions from the [mimium library](https://mimium.org/en/docs/user_guide/library/), which comes with the plugin.

## Write an effect

In **Mimium Audio Plugin FX**, `dsp` also receives the left and right input:

```rust
fn dsp(input:(float,float)) {
  let gain = Control!("Gain", 0.5)
  let (left, right) = input
  (left * gain, right * gain)
}
```

Code for a synth is silent here when it waits for notes, and code for an effect is silent in the instrument, which has no audio input.

The `echo` example goes further:

![The effect plugin with the code of an echo](docs/images/effect.png)

## Add knobs

`Control!("name", start)` connects a value in your code to one of the eight knobs. The start value also sets the range:

| Start value | Range | Example |
|---|---|---|
| From 0 up to, but not including, 1 | 0 to 1 | `Control!("Gain", 0.3)` |
| 1 or more | 0 to twice the start value | `Control!("Cutoff", 2000.0)` goes from 0 to 4000 |

A negative start value goes as far down as up: `-2.0` goes from -4 to 0, and the distance is at least 1. Write the start value as a number, not as a calculation.

## Learn more

- [Learn mimium](https://mimium.org/en/docs/): the language and its library
- [Report a problem](https://github.com/mimium-org/mimium-audio-plugin/issues)
- [Build the plugin yourself](docs/development.md): for developers

## License

[Mozilla Public License 2.0](LICENSE)
