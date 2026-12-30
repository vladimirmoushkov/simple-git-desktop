//! `diff.ignoreSubmodules` in the global configuration: both engines report the whole status (`submodule_content`
//! true), where the configuration says Git's own answer is the one to read. Own test binary: libgit2's search paths
//! are process-wide, and `native_submodule_content.rs` uses a global file without a rule.

mod common;
mod submodule_fixture;

use common::Sandbox;
use submodule_fixture::{dirty, engines, open, superproject};

#[test]
fn with_a_global_ignore_rule_the_status_looks_into_the_submodules() {
    let sandbox = Sandbox::new("native_submodule_content_global_rule");
    let sup = superproject(&sandbox);
    dirty(&sandbox, &sup);
    let (gits, native) = engines(&sandbox, "[diff]\n\tignoreSubmodules = all\n");
    let expected = gits.status(&sup);
    let actual = native.status(&open(&native, &sup)).unwrap();
    assert!(expected.submodule_content, "Git reads the whole status with a rule");
    assert_eq!(actual.submodule_content, expected.submodule_content);
}
