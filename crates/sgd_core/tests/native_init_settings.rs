//! The settings that give a new repository another format: Git follows them; the engine makes SHA-1 names and references in
//! files only, so it makes none and names the setting. A clone has the object format of its source, whatever they say. A program of its own with a single test, because it writes the
//! user's configuration file.
//! With `SGD_GIT_NEWER=<a Git 2.98.0>` that Git is the oracle for its own name of a setting.

mod common;

use common::{Sandbox, native, run};

#[test]
fn a_format_that_a_setting_asks_for_is_refused_by_name() {
    let sandbox = Sandbox::new("init_settings");
    let old = sandbox.init("old");
    let folder = std::path::PathBuf::from(std::env::var_os("XDG_CONFIG_HOME").unwrap()).join("git");
    std::fs::create_dir_all(&folder).unwrap();
    // the file, the setting that decides, and whether the engine makes the repository
    let cases = [
        ("", "", true),
        ("[init]\ndefaultObjectFormat = sha1\ndefaultRefFormat = files\n", "", true),
        ("[init]\ndefaultObjectFormat = sha256\n", "init.defaultObjectFormat", false),
        ("[init]\ndefaultObjectFormat = sha256\ndefaultObjectFormat = sha1\n", "", true),
        ("[init]\ndefaultObjectFormat = SHA256\n", "", true),
        ("[init]\ndefaultRefFormat = reftable\n", "init.defaultRefFormat", false),
        ("[init]\ndefaultRefFormat = zz\n", "", true),
        ("[feature]\nexperimental = true\n", "feature.experimental", false),
        ("[feature]\nexperimental\n", "feature.experimental", false),
        ("[feature]\nexperimental = false\n", "", true),
        ("[feature]\nexperimental = true\nexperimental = false\n", "feature.experimental", false),
        ("[feature]\nexperimental = true\n[init]\ndefaultRefFormat = files\n", "", true),
        ("[init]\ndefaultRefFormat = files\n[feature]\nexperimental = true\n", "", true),
        ("[init]\ndefaultObjectFormat\n", "init.defaultObjectFormat", false),
        ("[feature]\nexperimental = maybe\n", "feature.experimental", false),
        // the name of Git 2.98.0, which Git 2.56.1 does not know
        ("[init]\ndefaultRefStorageFormat = files\n", "", true),
        ("[init]\ndefaultRefStorageFormat = reftable\n", "init.defaultRefStorageFormat", false),
        ("[init]\ndefaultRefStorageFormat = zz\n", "", true),
        ("[init]\ndefaultRefStorageFormat\n", "init.defaultRefStorageFormat", false),
        ("[init]\ndefaultRefStorageFormat = files\n[feature]\nexperimental = true\n", "", true),
        ("[init]\ndefaultRefStorageFormat = zz\n[feature]\nexperimental = true\n", "feature.experimental", false),
        (
            "[init]\ndefaultRefFormat = files\ndefaultRefStorageFormat = reftable\n",
            "init.defaultRefStorageFormat",
            false,
        ),
    ];
    for (number, (text, setting, is_made)) in cases.into_iter().enumerate() {
        std::fs::write(folder.join("config"), text).unwrap();
        let (git, ours) = (sandbox.path(&[&format!("git{number}")]), sandbox.path(&[&format!("ours{number}")]));
        let is_newer = text.contains("defaultRefStorageFormat");
        let oracle = || if is_newer { common::newer_command() } else { Some(common::command()) };
        // (Git stops at a value it cannot use)
        if let Some(mut asked) = oracle() {
            let by_git = asked.current_dir(&sandbox.root).args(["init", "--quiet"]).arg(&git).output().unwrap();
            let same = by_git.status.success() && !run(&git, &["config", "--local", "--list"]).contains("extensions.");
            assert_eq!(same, is_made, "{text:?}: what Git makes");
        }
        let engine = native([]);
        let made = engine.initialize(&ours);
        assert_eq!(made.is_ok(), is_made, "{text:?}: {made:?}");
        assert_eq!(ours.exists(), is_made, "{text:?}: a folder was left or is missing");
        if let Err(error) = made {
            let asked = sgd_core::unsupported(&error).unwrap_or_else(|| panic!("{text:?}: {error:#}"));
            assert!(asked.requirement.to_lowercase().contains(&setting.to_lowercase()), "{text:?}: {asked:?}");
        }
        // a clone: the object format is the source's, and a setting for it only has to be readable
        let copies = (sandbox.path(&[&format!("git-copy{number}")]), sandbox.path(&[&format!("copy{number}")]));
        let is_cloned = is_made || text.contains("defaultObjectFormat = sha256");
        if let Some(mut clone) = oracle() {
            clone.current_dir(&sandbox.root).args(["clone", "--quiet"]).args([&old, &copies.0]);
            let by_git = clone.output().unwrap();
            let same =
                by_git.status.success() && !run(&copies.0, &["config", "--local", "--list"]).contains("extensions.");
            assert_eq!(same, is_cloned, "{text:?}: what Git clones");
        }
        let answer = engine.clone_repository(old.to_str().unwrap(), &copies.1, &sgd_core::Cancel::new(), None);
        assert_eq!(answer.is_ok(), is_cloned, "{text:?}: {answer:?}");
        assert_eq!(copies.1.exists(), is_cloned, "{text:?}: a clone's folder was left or is missing");
        if let Err(error) = answer {
            let asked = sgd_core::unsupported(&error).unwrap_or_else(|| panic!("{text:?}: {error:#}"));
            assert!(asked.requirement.to_lowercase().contains(&setting.to_lowercase()), "{text:?}: {asked:?}");
        }
        engine.initialize(&old).unwrap_or_else(|error| panic!("{text:?}, one that exists: {error:#}"));
    }
}
