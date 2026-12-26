# mimium-audio-plugin

These are CLAP plugins built with Rust, Clack, and Wry. You edit mimium source code in a Monaco editor running in a webview, then compile and run it on the audio thread via the mimium-rs Wasm JIT backend.

## Plugins

One binary has two plugins, so every format and installer has both. They differ only in their ports, start program and examples (`plugin/src/entry.rs`):

| | Mimium Audio Plugin | Mimium Audio Plugin FX |
|---|---|---|
| Use | Instrument | Audio effect |
| Input | Notes, see `midi_note_mono!` | Stereo audio, as `dsp(input:(float,float))` |
| ID | `org.mimium.mimium-audio-plugin` | `org.mimium.mimium-audio-plugin-fx` |
| Audio Unit | `aumu Mclp Mimi` | `aufx Mcfx Mimi` |

A program for the other plugin compiles too, but gets silence, or no notes.

## Structure

- `plugin/`: CLAP plugin implementation (Rust)
- `webview/`: UI built with Vite + React + Monaco
- `xtask/`: helper command for building packaged plugin artifacts
- `packaging/clap-wrapper/`: CMake configuration for clap-wrapper
- `packaging/installer.ts`: definition of the Windows and macOS installers, for [Kompou](https://github.com/cocotone/kompou)

## Development

1. Start the webview dev server:
   - `cd webview && pnpm dev`
2. Build the Rust side:
   - `cargo build`

In debug builds, the GUI points to `http://localhost:5173`.

### mimium standard library

The plugin embeds the mimium standard library and writes it to `~/.mimium/lib` when that folder is missing or empty. `plugin/build.rs` fetches it with `git` from the `mimium-rs` tag of the `mimium-lang` version in `Cargo.lock`, so the first build needs a network connection. To build offline, or with a library of your own, set `MIMIUM_LIB_DIR` to a local copy of the `lib` folder of `mimium-rs`.

### Knobs

`Control!("name", initial_value)` reads one of the 8 knobs, which the host can automate. The initial value is a constant. A knob goes from 0 to 1 when the initial value is at least 0 and below 1. Other ranges are those of `mimium-guitools`: the initial value plus or minus its size, at least 1, so `220.0` goes from 0 to 440.

### Notes from the host

In the instrument, `midi_note_mono!(channel, default_pitch, default_velocity)` returns the current note of a MIDI channel (0 to 15) as a record `{pitch, velocity}`, both from 0 to 127. The arguments are number literals. The interface is that of `mimium-midi`, so programs for the `mimium` command work here too; `set_midi_port` does nothing, since the host chooses the port.

Each channel has one note at a time: the last key pressed sounds, and the velocity becomes 0 when that key is released. See `plugin/examples/instrument/midi_synth.mmm`.

## Packaging

Build `.clap`:

- `cargo run -p xtask -- package --release`

The output is placed at `target/package/release/Mimium Audio Plugin.clap`. On Windows, keep `mimium-compiler-worker.exe` in the same folder as the `.clap`.

Build `.vst3` via `clap-wrapper`:

- `cargo run -p xtask -- package --release --format vst3`

Build `.component` (AUv2) on macOS:

- `cargo run -p xtask -- package --release --format au`

Build `.clap` and `.vst3` together:

- `cargo run -p xtask -- package --release --all-formats`

On macOS, `--all-formats` builds `.clap`, `.vst3`, and `.component` together.

### clap-wrapper location

`xtask` looks for `clap-wrapper` in this order:

1. Environment variable `CLAP_WRAPPER_ROOT`
2. `third_party/clap-wrapper`

Example:

- `export CLAP_WRAPPER_ROOT=/path/to/clap-wrapper`

Use the commit in `CLAP_WRAPPER_COMMIT` in [package-installers.yml](.github/workflows/package-installers.yml). CMake corrects a source file of clap-wrapper, and stops if that part of the file has changed.

### Notes for loading in clap-host

- `clap-host` can load CLAP format only (not VST3).
- Use `target/package/release/Mimium Audio Plugin.clap` as the file to load.
- `target/wrapper-stage/release/Mimium Audio Plugin.clap` is an internal staging bundle for clap-wrapper. Passing it to `clap-host` can cause `The shared library was not found.`.

## GitHub Actions Packaging

The installer build workflow is defined in [package-installers.yml](.github/workflows/package-installers.yml).

- Windows: builds `.msi` and installs into `Common Files\CLAP\Mimium Audio Plugin` and `Common Files\VST3`. The VST3 loads the installed CLAP, so the CLAP is always installed.
- macOS (Apple silicon only): builds `.pkg`, and a package that uninstalls it. It installs into `/Library/Audio/Plug-Ins/CLAP`, `/Library/Audio/Plug-Ins/VST3`, and `/Library/Audio/Plug-Ins/Components`
- The macOS workflow signs when Apple certificates are provided. Without certificates the bundles are signed ad hoc
- Only releases are notarized and stapled, when the notarization secrets are configured. macOS blocks the packages of other runs after a download, until you allow them in System Settings > Privacy & Security

### Making a release

1. Set the new version in `plugin/Cargo.toml` and merge it into `main`
2. Tag that commit on `main` with `v` and the version, and push the tag: `git tag v0.1.0 && git push origin v0.1.0`
3. The workflow builds and notarizes the installers, and puts them into a draft release. Look through it and publish it on GitHub

The workflow stops at once if the tag and the version differ. If Apple does not answer in time, the macOS job fails: use "Re-run failed jobs" later, which also makes the draft. A tag that is not on `main` builds installers without a release.

### Building an installer locally

To build an installer locally, [install Kompou](https://github.com/cocotone/kompou/blob/main/docs/install.md) and run, after `xtask package --release --all-formats`:

- macOS: `MIMIUM_PLUGIN_VERSION=0.1.0 kompou build packaging/installer.ts --target pkg -o plugin.pkg`
- Windows (PowerShell): `$env:MIMIUM_PLUGIN_VERSION = "0.1.0"; kompou build packaging/installer.ts -o plugin.msi`

### Secrets

Secrets used for macOS signing and notarization:

- `APPLE_CERTIFICATES_P12_BASE64`
- `APPLE_CERTIFICATES_P12_PASSWORD`
- `APPLE_APPLICATION_SIGNING_IDENTITY`
- `APPLE_INSTALLER_SIGNING_IDENTITY`
- `APPLE_NOTARY_APPLE_ID`
- `APPLE_NOTARY_TEAM_ID`
- `APPLE_NOTARY_PASSWORD`

The Apple `.p12` is expected to include both `Developer ID Application` and `Developer ID Installer` certificates.