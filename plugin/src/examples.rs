use crate::entry::PluginKind;
use include_dir::{include_dir, Dir, File};

static EXAMPLES_DIR: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/examples");

fn example_files(kind: PluginKind) -> impl Iterator<Item = (&'static str, &'static File<'static>)> {
    EXAMPLES_DIR
        .get_dir(kind.examples_folder())
        .into_iter()
        .flat_map(|folder| folder.files())
        .filter_map(|file| Some((file.path().file_name()?.to_str()?, file)))
}

/// The filenames of the examples for a plugin.
pub(crate) fn builtin_examples(kind: PluginKind) -> Vec<String> {
    let mut filenames: Vec<_> = example_files(kind).map(|(name, _)| name.to_string()).collect();
    filenames.sort();
    filenames
}

pub(crate) fn find_example_source(kind: PluginKind, filename: &str) -> Option<&'static str> {
    example_files(kind)
        .find(|(name, _)| *name == filename)
        .and_then(|(_, file)| file.contents_utf8())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_plugin_has_its_own_examples() {
        assert_eq!(builtin_examples(PluginKind::Effect), ["echo.mmm", "gain.mmm"]);
        assert!(find_example_source(PluginKind::Instrument, "midi_synth.mmm").is_some());
        assert!(find_example_source(PluginKind::Effect, "midi_synth.mmm").is_none());
    }
}
