//! Whether Git has something to do for a file with `filter=<name>`. It runs the commands that the settings have for the name;
//! where there are none, the name says nothing and the file passes as it is, in both directions (`tests/native_filters.rs`). The
//! commands are programs of the person's, which are not run here: such a file is refused by name.
//!
//! `filter=lfs` is not asked about: such a file is one of Git LFS with and without its settings ([`crate::lfs::settings`]).

use crate::config_value;
use crate::lfs::settings::FILTER;
use crate::native_patch::attributes::{Resolved, Setting};
use git2::Config;

/// A command that is not empty. One that can't be read counts.
fn has_command(config: &Config, name: &str, key: &str) -> bool {
    match config_value::setting(config, &format!("filter.{name}.{key}")) {
        Ok(None) => false,
        // (without a value it stops Git)
        Ok(Some(set)) => set.value.as_deref() != Some(b""),
        Err(_) => true,
    }
}

/// Git stops at a file whose filter is required and has no command.
fn is_required(config: &Config, name: &str) -> bool {
    !matches!(config_value::flag(config, &format!("filter.{name}.required")), Ok(None | Some(false)))
}

/// Whether the filter does something to a file on its way into the repository, or stops Git there.
pub(crate) fn counts_on_the_way_in(config: &Config, name: &str) -> bool {
    // (the name of the attribute is not text, and has lost the bytes by which the settings know it)
    name.contains(char::REPLACEMENT_CHARACTER)
        || has_command(config, name, "clean")
        || has_command(config, name, "process")
        || is_required(config, name)
}

/// The same for either direction.
pub(crate) fn counts(config: &Config, name: &str) -> bool {
    counts_on_the_way_in(config, name) || has_command(config, name, "smudge")
}

/// `resolved` without a filter that does nothing.
pub(crate) fn without_idle(config: &Config, resolved: Resolved) -> Resolved {
    match resolved.get("filter") {
        Setting::Value(name) if name != FILTER && !counts(config, &name) => resolved.without("filter"),
        _ => resolved,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filter_counts_with_a_command_or_when_it_is_required() {
        let folder = std::env::temp_dir().join(format!("simplegit-filters-{}", crate::revisions::unique_name()));
        std::fs::create_dir_all(&folder).unwrap();
        let ask = |text: &str, name: &str| {
            let file = folder.join("config");
            std::fs::write(&file, text).unwrap();
            let config = Config::open(&file).unwrap();
            (counts_on_the_way_in(&config, name), counts(&config, name))
        };
        for (settings, answer) in [
            ("", (false, false)),
            ("clean =\n\tsmudge = \"\"\n\tprocess =", (false, false)),
            ("required = no", (false, false)),
            ("clean = x\n\tclean =", (false, false)),
            ("clean =\n\tclean = x", (true, true)),
            ("clean = \" \"", (true, true)),
            ("process = x", (true, true)),
            ("smudge = x", (false, true)),
            // (these three stop Git, whatever the direction)
            ("required", (true, true)),
            ("required = perhaps", (true, true)),
            ("clean", (true, true)),
        ] {
            assert_eq!(ask(&format!("[filter \"a.B c\"]\n\t{settings}\n"), "a.B c"), answer, "{settings}");
        }
        let other = "[filter \"A\"]\n\tclean = x\n[filter]\n\tclean = x\n[filter \"\"]\n\tsmudge = x\n";
        assert_eq!(ask(other, "a"), (false, false), "capitals count");
        assert_eq!(ask(other, ""), (false, true), "the filter without a name");
        assert_eq!(ask("", "caf\u{fffd}"), (true, true), "a name that is not text");
        let _ = std::fs::remove_dir_all(&folder);
    }
}
