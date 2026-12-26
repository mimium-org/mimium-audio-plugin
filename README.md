# Mimium Audio Plugin

Write your own synths and effects in your DAW, with [mimium](https://mimium.org/en), a programming language for sound and music. Type the code in the plugin window and hear it, without a gap in the sound.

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
3. Click **☰** and choose another example. Examples that sound by themselves start when your DAW plays
4. Change the code. While your DAW is stopped, it compiles when you stop typing. While your DAW plays, press **⌘Enter** (**Ctrl+Enter** on Windows) to hear the change
5. Turn the knobs at the bottom, or automate them in your DAW

| Button | |
|---|---|
| **☰** | Examples |
| **✦** | Edit with AI |
| **⚙** | Settings, with the folder of the mimium library, and the version |
| **▼** | Hide or show the knobs |

If the code has a mistake, a message appears at the top right and the last working program keeps playing. Your code and knobs are saved with the DAW project.

### When it sounds

| Program | While the DAW plays | While the DAW is stopped |
|---|---|---|
| Synth that sounds by itself | Sounds, from the beginning each time you start | Silent |
| Synth with `midi_note_mono!` | Sounds, from the beginning each time you start | Sounds when your DAW sends notes, so when you monitor the track |
| Effect | Always runs | Always runs, so that echoes can fade out |

A changed program takes over the sound where the last one was: oscillators keep their phase and echoes go on, as with the `mimium` command.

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
  let gate = if (note.velocity > 0.0) 1.0 else 0.0
  let amp = adsr(0.01, 0.2, 0.7, release, gate) * gain

  let out = lowpass(saw(midi_to_hz(note.pitch), 0.0), cutoff, 1.0) * amp
  (out, out)
}
```

- `midi_note_mono!(channel, pitch, velocity)` gives the note that is playing on a MIDI channel, counted from 0. The other two numbers apply until the first note. `note.pitch` and `note.velocity` go from 0 to 127, and the velocity is 0 when no key is down. It plays one note at a time: the last key pressed.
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

## Edit with AI

An AI agent that can edit files on your computer, such as Claude Code, can change the program while it runs. You hear each change at once, also while your DAW plays.

1. Click **✦**, then **Share program and copy prompt**
2. Paste the prompt into the agent and add what you want, such as "make it sound darker"

The prompt leads the agent to a guide to mimium and to your program, which is now also a file: `main.mmm` in a folder in `~/.mimium/sessions`. The file and the editor follow each other, so you can use another editor too. The agent finds compile errors in `status.json` next to it. Press **⌘Z** (**Ctrl+Z** on Windows) in the plugin window to undo a change.

If you and the agent change the program at the same time, the plugin asks which version to keep. Sharing ends with **Stop sharing**, or when the plugin closes. The folder then goes away, while the program stays in your DAW project.

## Learn more

- [Learn mimium](https://mimium.org/en/docs/): the language and its library
- [Changes in each version](CHANGELOG.md)
- [Report a problem](https://github.com/mimium-org/mimium-audio-plugin/issues)
- [Build the plugin yourself](docs/development.md): for developers

## License

[Mozilla Public License 2.0](LICENSE)
