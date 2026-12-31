# Developing mimium-audio-plugin

These are CLAP plugins built with Rust, Clack, and Wry. The editor is Monaco in a webview, and programs run on the audio thread via the mimium-rs Wasm JIT backend. clap-wrapper makes the VST3 and the Audio Unit from the CLAP.

## Plugins

One binary has two plugins, so every format and installer has both. They differ only in their ports, start program and examples (`plugin/src/entry.rs`):

| | Mimium Audio Plugin | Mimium Audio Plugin FX |
|---|---|---|
| ID | `org.mimium.mimium-audio-plugin` | `org.mimium.mimium-audio-plugin-fx` |
| Audio Unit | `aumu Mclp Mimi` | `aufx Mcfx Mimi` |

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

### Sessions for AI agents

`plugin/src/live_session.rs` shares the program of an instance in `~/.mimium/sessions/<plugin>-<id>`. The main thread compares `main.mmm` with the editor every 100 ms and writes `status.json`. A thread only asks the host for these callbacks, since hosts such as the Audio Unit wrapper have no timers.

The guides for agents are in the folder above. `plugin/ai/AGENTS.md` is about the plugin. `coding-mimium.md` is about the language, and `plugin/build.rs` takes it from the same `mimium-rs` tag as the library, so correct the language part there. With `MIMIUM_LIB_DIR`, it comes from `.github/skills` next to that folder. After an update of mimium, check that the examples in `plugin/ai/AGENTS.md` still compile, and whether its notes on the limits of mimium still apply.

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

Use the commit in `CLAP_WRAPPER_COMMIT` in [package-installers.yml](../.github/workflows/package-installers.yml). CMake corrects a source file of clap-wrapper, and stops if that part of the file has changed.

### Notes for loading in clap-host

- `clap-host` can load CLAP format only (not VST3).
- Use `target/package/release/Mimium Audio Plugin.clap` as the file to load.
- `target/wrapper-stage/release/Mimium Audio Plugin.clap` is an internal staging bundle for clap-wrapper. Passing it to `clap-host` can cause `The shared library was not found.`.

## Tests

- `cargo test --workspace`, after `pnpm build` in `webview`, since the plugin includes the page

[test.yml](../.github/workflows/test.yml) runs these on macOS and Windows for every pull request. The tests that open the editor in a window on Windows need a release build, so only the packaging workflow runs them.

## GitHub Actions Packaging

The installer build workflow is defined in [package-installers.yml](../.github/workflows/package-installers.yml).

- Windows: builds `.msi` and installs into `Common Files\CLAP\Mimium Audio Plugin` and `Common Files\VST3`. The VST3 loads the installed CLAP, so the CLAP is always installed.
- macOS (Apple silicon only): builds `.pkg`, and a package that uninstalls it. It installs into `/Library/Audio/Plug-Ins/CLAP`, `/Library/Audio/Plug-Ins/VST3`, and `/Library/Audio/Plug-Ins/Components`
- The macOS workflow signs when Apple certificates are provided. Without certificates the bundles are signed ad hoc
- Only releases are notarized and stapled, when the notarization secrets are configured. macOS blocks the packages of other runs after a download, until you allow them in System Settings > Privacy & Security

### Making a release

1. Set the new version in `Cargo.toml`, replace `Unreleased` with the date in [CHANGELOG.md](../CHANGELOG.md), and merge both into `main`
2. Run the [Release](https://github.com/mimium-org/mimium-audio-plugin/actions/workflows/release.yml) workflow on `main`. It tags the latest commit with `v` and the version, and starts the packaging workflow on the tag. Pushing the tag yourself does the same: `git tag v1.0.2 && git push origin v1.0.2`
3. The packaging workflow builds and notarizes the installers, and puts them into a draft release, with the text of the version in the changelog as its notes. Look through it and publish it on GitHub

The packaging workflow stops at once if the tag and the version differ. If Apple does not answer in time, the macOS job fails: use "Re-run failed jobs" later, which also makes the draft. If a tag exists but its build did not start, run the packaging workflow on the tag. A tag that is not on `main` builds installers without a release.

### Building an installer locally

To build an installer locally, [install Kompou](https://github.com/cocotone/kompou/blob/main/docs/install.md) and run, after `xtask package --release --all-formats`:

- macOS: `MIMIUM_PLUGIN_VERSION=1.0.2 kompou build packaging/installer.ts --target pkg -o plugin.pkg`
- Windows (PowerShell): `$env:MIMIUM_PLUGIN_VERSION = "1.0.2"; kompou build packaging/installer.ts -o plugin.msi`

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
