# Changelog

What changes for users of the plugins in each version. Add new changes to the version at the top.

## 1.0.2 - 2026-12-31

With mimium 4.2.0.

- Compile errors are underlined in the code, with the message at the end of the line
- Copy, cut and paste work in the editor when the plugin is in an FX chain of REAPER on macOS. Before, Cmd+X cut the whole plugin
- Pasting into the search box of the editor no longer pastes into the code

### Changes for programs from 1.0.1

- Importing something that does not exist, such as `use osc::nothing`, is now an error. Before, it was ignored
- Names from `use` count only in the file or module that has the `use`. If a program used a name that only a library file imported, such as `phasor` after `use drive::*`, add `use osc::phasor`
- Imports from `drive`, such as `use drive::clamp`, now also work in programs without macros such as `Control!`. Before, they ended the compiler
- Leaving out a parameter without a default value in a call such as `f({a = 1.0, ..})` is now an error, and default values are filled in correctly

[mimium's own changelog](https://github.com/mimium-org/mimium-rs/blob/v4.2.0/CHANGELOG.md) lists all changes to the language.

## 1.0.1 - 2026-12-26

The first release, with mimium 4.1.5.

### Plugins

- Two plugins as VST3, CLAP and Audio Unit (macOS): **Mimium Audio Plugin** for instrument tracks, and **Mimium Audio Plugin FX** for effects
- Programs play the notes of your DAW with `midi_note_mono!`
- The sound follows the transport of your DAW. Effects always run, so that echoes can fade out
- Changes to the code take over without a gap in the sound. They compile while the DAW is stopped, or with Cmd+Enter (Ctrl+Enter on Windows) while it plays
- `Control!` connects a value to one of eight knobs, which start at the value in the code and can be automated
- Compile errors show the reason, and the line where mimium knows it
- **Edit with AI** shares the program as a file, so that AI agents and other editors can change it while it runs

### Installers

- A `.pkg` for macOS 13 or later on Apple silicon, with a package that uninstalls it. Intel Macs are not supported
- A `.msi` for 64-bit Windows
- The mimium library comes with the plugins

### Changes for programs from earlier builds

- mimium 4.1.5 reports a record field that does not exist, such as `note.pich`, as an error. Before, it read a wrong value
- `note.velocity > 0.0` and other direct comparisons of a field now give the right result
- Empty functions and unfinished code no longer end the compiler

[mimium's own changelog](https://github.com/mimium-org/mimium-rs/blob/v4.1.5/CHANGELOG.md) lists all changes to the language.
