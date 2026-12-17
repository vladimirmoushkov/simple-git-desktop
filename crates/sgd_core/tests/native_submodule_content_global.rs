//! `diff.ignoreSubmodules` in the global configuration: both engines report the whole status (`submodule_content`
//! true), where the configuration says Git's own answer is the one to read. Own test binary: libgit2's search paths
//! are process-wide, and `native_submodule_content.rs` uses a global file without a rule.

mod common;
mod submodule_fixture;

use common::Sandbox;
use submodule_fixture::{dirty, engines, open, superproject};

#[test]
fn a_global_ignore_rule_makes_the_built_in_status_report_the_whole_status_as_the_command_route_does() {
    let sandbox = Sandbox::new("native_submodule_content_global_rule");
    let sup = superproject(&sandbox);
    dirty(&sandbox, &sup);
    let (command, native) = engines(&sandbox, "[diff]\n\tignoreSubmodules = all\n");
    let expected = command.status_command(&open(&command, &sup)).unwrap();
    let actual = native.status(&open(&native, &sup)).unwrap();
    assert!(expected.submodule_content, "the command route reads Git's own answer with a rule");
    assert_eq!(actual.submodule_content, expected.submodule_content);
    assert!(native.cli_attempts().is_empty(), "{:?}", native.cli_attempts());
}
