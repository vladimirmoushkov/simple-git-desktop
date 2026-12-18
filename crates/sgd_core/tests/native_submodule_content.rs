//! The built-in status reports `submodule_content` as the command route does (this binary: a private global
//! configuration without a submodule rule; `native_submodule_content_global.rs`: one with `diff.ignoreSubmodules`).

mod common;
mod submodule_fixture;

use common::{Sandbox, run};
use sgd_core::Cancel;
use submodule_fixture::{changes_of, dirty, engines, open, superproject};

/// `submodule_content` of the built-in status is the command route's, for the same checkout and configuration: false
/// (the content is read apart, a submodule is listed when its recorded commit moved) unless a configuration sets a
/// submodule ignore rule, then true. Without a rule the rows are the command route's too.
#[test]
fn the_built_in_status_reports_submodule_content_as_the_command_route_does() {
    let cases: [(&str, &[&str], &str); 3] = [
        ("no rule", &[], ""),
        ("a local submodule.<name>.ignore", &["config", "submodule.libs/lib-a.ignore", "dirty"], ""),
        ("an ignore line in .gitmodules", &[], "\tignore = dirty\n"),
    ];
    let mut failures = Vec::new();
    for (label, local, gitmodules_extra) in cases {
        let name = label.replace(|c: char| !c.is_alphanumeric(), "_");
        let sandbox = Sandbox::new(&format!("native_submodule_content_{name}"));
        let sup = superproject(&sandbox);
        if !local.is_empty() {
            run(&sup, local);
        }
        if !gitmodules_extra.is_empty() {
            let mut text = std::fs::read_to_string(sup.join(".gitmodules")).unwrap();
            // a rule of the first submodule: its section with the added line
            text = text.replacen("path = libs/lib-a\n", &format!("path = libs/lib-a\n{gitmodules_extra}"), 1);
            sandbox.write(&sup, ".gitmodules", &text);
        }
        dirty(&sandbox, &sup);
        let (command, native) = engines(&sandbox, "");
        let expected = command.status_command(&open(&command, &sup)).unwrap();
        let actual = native.status(&open(&native, &sup)).unwrap();
        if actual.submodule_content != expected.submodule_content {
            failures.push(format!(
                "{label}: submodule_content is {}, the command route says {}",
                actual.submodule_content, expected.submodule_content
            ));
        }
        if label == "no rule" && changes_of(&actual) != changes_of(&expected) {
            failures.push(format!(
                "{label}: rows differ\n  native  {:?}\n  command {:?}",
                changes_of(&actual),
                changes_of(&expected)
            ));
        }
        if !native.cli_attempts().is_empty() {
            failures.push(format!("{label}: a Git program was asked for: {:?}", native.cli_attempts()));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The list of submodules says how many files changed inside each: 2 for a submodule with an edited file and an
/// untracked one, from the built-in engine alone (the status leaves the content out, so the count is read apart).
#[test]
fn a_submodule_with_an_edited_and_an_untracked_file_counts_two_inside() {
    let sandbox = Sandbox::new("native_submodule_count_two");
    let sup = superproject(&sandbox);
    sandbox.write(&sup, "libs/lib-a/src/one.txt", "edited inside\n");
    sandbox.write(&sup, "libs/lib-a/new.txt", "new inside\n");
    let (_, native) = engines(&sandbox, "");
    let location = open(&native, &sup);
    let status = native.status(&location).unwrap();
    assert!(!status.submodule_content, "the content is left out, as on the command route");
    assert!(
        status.changes.iter().all(|change| change.path != "libs/lib-a"),
        "a submodule whose commit did not move is not listed: {:?}",
        status.changes
    );
    let submodules = native.list_submodule_checkouts(&location).unwrap();
    let lib_a = submodules.iter().find(|submodule| submodule.path == "libs/lib-a").unwrap();
    assert_eq!(native.count_changes_inside(lib_a, 100, &Cancel::new()).unwrap(), 2);
    assert!(native.cli_attempts().is_empty(), "{:?}", native.cli_attempts());
}
