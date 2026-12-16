//! The global scope of `set_config` and `get_config`, read back by Git. A binary of its own: the global file is the
//! one the whole process shares (`GIT_CONFIG_GLOBAL`), and a write replaces it by a rename, which on Windows makes a
//! Git process of another test that reads it at that moment fail with "Permission denied". Here nothing else reads it.

mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write::{ConfigScope, get_config, init, set_config};
use support::*;

#[test]
fn config_is_written_in_the_global_scope_and_read_back_by_git() {
    let sb = Sandbox::new("config_global");
    let location = init(&native(), &sb.path("r"), "main").unwrap();
    let dir = sb.path("r");
    let values = [
        ("plain", "Ada Lovelace"),
        ("hash", "a # not a comment"),
        ("semi", "a ; not a comment"),
        ("quote", "she said \"hi\""),
        ("backslash", "C:\\dev\\x"),
        ("spaces", "  padded  "),
        ("newline", "line1\nline2"),
        ("tab", "a\tb"),
        ("empty", ""),
    ];
    for (name, value) in values {
        let key = format!("test.{name}");
        set_config(&native(), None, ConfigScope::Global, &key, Some(value)).unwrap();
        let global = git_try(&dir, &["config", "--global", "--get", &key]);
        assert!(global.ok(), "{name}: {}", global.text());
        assert_eq!(global.stdout.trim_end_matches('\n'), value, "global value {name:?}");
        assert_eq!(get_config(&native(), None, ConfigScope::Global, &key).unwrap().as_deref(), Some(value));
    }
    // a local value stays out of the global file
    set_config(&native(), Some(&location), ConfigScope::Local, "only.local", Some("1")).unwrap();
    assert!(!git_try(&dir, &["config", "--global", "--get", "only.local"]).ok());
    // the global file is the one named by GIT_CONFIG_GLOBAL
    assert!(read(&environment().home, "global.gitconfig").contains("[test]"));
}
