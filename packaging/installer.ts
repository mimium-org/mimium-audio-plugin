import { defineProduct, env, importDirectory, target, type DirectorySpec, type FeatureSpec, type ProductVersion } from "kompou";

// The installers of the plugin, built with Kompou (https://github.com/cocotone/kompou) from the output of
// `cargo run -p xtask -- package --release --all-formats`:
//
//   kompou build packaging/installer.ts --validate -o plugin.msi     Windows: VST3 and CLAP
//   kompou build packaging/installer.ts --target pkg -o plugin.pkg   macOS: VST3, Audio Unit and CLAP

const mac = target() !== "msi";
const NAME = "Mimium Audio Plugin";
const payload = env("MIMIUM_PACKAGE_DIR", "../target/package/release");

// The version of plugin/Cargo.toml, which the workflow reads.
const version = env("MIMIUM_PLUGIN_VERSION") as ProductVersion | undefined;
if (!version) {
  throw new Error("set MIMIUM_PLUGIN_VERSION to the version in plugin/Cargo.toml");
}

// VST3 is a bundle on both platforms. CLAP is a bundle on macOS, and a DLL on Windows.
const vst3 = importDirectory(`${payload}/${NAME}.vst3`, { directory: "VST3BUNDLE", feature: "VST3", prefix: "Vst3" });
const clap = mac
  ? importDirectory(`${payload}/${NAME}.clap`, { directory: "CLAPBUNDLE", feature: "CLAP", prefix: "Clap" })
  : undefined;
const au = mac
  ? importDirectory(`${payload}/${NAME}.component`, { directory: "AUBUNDLE", feature: "AU", prefix: "Au" })
  : undefined;

const directories: { [id: string]: DirectorySpec<string> } = mac
  ? {
      VST3BUNDLE: { parent: "MacVST3Folder", name: `${NAME}.vst3` },
      AUBUNDLE: { parent: "MacComponentsFolder", name: `${NAME}.component` },
      CLAPBUNDLE: { parent: "MacCLAPFolder", name: `${NAME}.clap` },
    }
  : {
      VST3FOLDER: { parent: "CommonFiles64Folder", name: "VST3" },
      VST3BUNDLE: { parent: "VST3FOLDER", name: `${NAME}.vst3` },
      // A folder of its own, since the compiler worker has to be next to the .clap. Hosts and the VST3 wrapper
      // search the subfolders of CLAP too.
      CLAPFOLDER: { parent: "CommonFiles64Folder", name: "CLAP" },
      CLAPPLUGIN: { parent: "CLAPFOLDER", name: NAME },
    };

const features: { [id: string]: FeatureSpec<string, string> } = mac
  ? {
      // Each bundle works alone: the VST3 and the Audio Unit have the CLAP inside.
      VST3: { title: "VST3" },
      AU: { title: "Audio Unit" },
      CLAP: { title: "CLAP" },
    }
  : {
      // On Windows the VST3 loads the installed CLAP, so that one is always installed.
      CLAP: { title: "CLAP", allowAbsent: false },
      VST3: { title: "VST3" },
    };

export default defineProduct({
  product: {
    name: NAME,
    manufacturer: "mimium development community",
    version,
    upgradeCode: "{3C77A038-8A37-4348-BB84-45A2C452A64B}",
    scope: "perMachine",
  },
  directories: { ...directories, ...vst3.directories, ...clap?.directories, ...au?.directories },
  features,
  components: {
    ...vst3.components,
    ...au?.components,
    ...(clap
      ? clap.components
      : {
          Clap: { directory: "CLAPPLUGIN", feature: "CLAP", file: `${payload}/${NAME}.clap` },
          CompilerWorker: { directory: "CLAPPLUGIN", feature: "CLAP", file: `${payload}/mimium-compiler-worker.exe` },
        }),
  },
  // Windows only: without dialogs the installer closes without saying that it is done.
  ui: {
    dialogs: "simple",
    exitText: "Rescan the plug-ins in your DAW to use [ProductName].",
  },
  macos: {
    pkg: {
      identifier: "org.mimium.mimium-audio-plugin",
      hostArchitectures: ["arm64"],
      minimumSystemVersion: "13.0",
    },
  },
});
