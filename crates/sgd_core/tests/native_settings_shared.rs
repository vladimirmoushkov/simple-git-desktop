//! A pass over the settings and a snapshot hold the list that libgit2 has read, and do not copy it (libgit2 patch 114). What they
//! show is what a copy showed: later writes and a changed file are not seen in them.

use git2::{Config, ConfigLevel};
use std::path::PathBuf;

const BEFORE: &str = "[one]\n\tvalue = first\n\tvalue = second\n[none]\n\tempty\n[branch \"b\"]\n\tremote = old\n";

fn file(name: &str, text: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("sgd-settings-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("config"), text).unwrap();
    folder.join("config")
}

/// A second `Config` over the same file object of libgit2: what is written through the one is seen by the other.
fn same_object(config: &Config) -> Config {
    config.open_level(ConfigLevel::Local).unwrap()
}

/// Every setting that a pass gives, with where its name is in memory; `during` is called after the first one.
fn pass(config: &Config, mut during: impl FnMut()) -> Vec<(String, Option<String>, usize)> {
    let mut entries = config.entries(None).unwrap();
    let mut found = Vec::new();
    while let Some(entry) = entries.next() {
        let entry = entry.unwrap();
        let value = entry.has_value().then(|| entry.value().unwrap().to_string());
        found.push((entry.name().unwrap().to_string(), value, entry.name_bytes().as_ptr() as usize));
        if found.len() == 1 {
            during();
        }
    }
    found
}

fn shown(pass: &[(String, Option<String>, usize)]) -> Vec<String> {
    pass.iter().map(|(name, value, _)| format!("{name}={}", value.as_deref().unwrap_or("(none)"))).collect()
}

const OLD: [&str; 4] = ["one.value=first", "one.value=second", "none.empty=(none)", "branch.b.remote=old"];

#[test]
fn a_pass_shows_the_settings_from_its_beginning() {
    let file = file("pass", BEFORE);
    let config = Config::open(&file).unwrap();
    let mut other = same_object(&config);
    let seen = pass(&config, || {
        other.set_str("branch.b.remote", "new").unwrap();
        other.remove_multivar("one.value", "first").unwrap();
        // (another program, and the question that makes the file be read again)
        std::fs::write(&file, "[changed]\n\toutside = yes, and of another length\n").unwrap();
        assert_eq!(other.get_string("changed.outside").unwrap(), "yes, and of another length");
    });
    assert_eq!(shown(&seen), OLD);
    assert_eq!(shown(&pass(&config, || ())), ["changed.outside=yes, and of another length"]);
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}

#[test]
fn a_snapshot_stays_as_it_was_made() {
    let file = file("snapshot", BEFORE);
    let mut config = Config::open(&file).unwrap();
    let mut first = config.snapshot().unwrap();
    let of_first = first.snapshot().unwrap();
    config.set_str("branch.b.remote", "new").unwrap();
    config.set_str("more.value", "set").unwrap();
    config.remove("none.empty").unwrap();
    let second = config.snapshot().unwrap();
    std::fs::write(&file, "[changed]\n\toutside = yes, and of another length\n").unwrap();
    assert_eq!(config.get_string("changed.outside").unwrap(), "yes, and of another length");
    let now = ["one.value=first", "one.value=second", "branch.b.remote=new", "more.value=set"];
    assert_eq!(
        (shown(&pass(&first, || ())), shown(&pass(&second, || ()))),
        (OLD.map(String::from).into(), now.map(String::from).into())
    );
    assert_eq!(first.get_string("branch.b.remote").unwrap(), "old");
    assert!(first.get_entry("changed.outside").is_err() && second.get_entry("none.empty").is_err());
    // they need nothing of what they were made from
    drop(config);
    drop(first);
    assert_eq!(shown(&pass(&of_first, || ())), OLD);
    drop(of_first);
    assert_eq!(shown(&pass(&second, || ())), now);
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}

/// The settings of a file with thousands of branches are copied for no pass and no snapshot: a name is where it was read.
#[test]
fn no_pass_and_no_snapshot_copies_the_settings() {
    let file = file("copies", BEFORE);
    let mut config = Config::open(&file).unwrap();
    let mut snapshot = config.snapshot().unwrap();
    let of_snapshot = snapshot.snapshot().unwrap();
    let read = pass(&config, || ());
    // (all are alive, so that no copy can be where another one was)
    let mut open = config.entries(None).unwrap();
    let name = open.next().unwrap().unwrap().name_bytes().as_ptr() as usize;
    assert_eq!(name, read[0].2, "a second pass");
    for (what, config) in [("a snapshot", &snapshot), ("a snapshot of a snapshot", &of_snapshot)] {
        assert_eq!(pass(config, || ()), read, "{what}");
    }
    drop(open);
    // what is written makes a new list, and only that
    let mut other = same_object(&config);
    other.set_str("branch.b.remote", "new").unwrap();
    assert_ne!(pass(&config, || ())[0].2, read[0].2);
    assert_eq!(pass(&snapshot, || ()), read);
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}
