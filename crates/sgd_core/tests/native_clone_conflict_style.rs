//! A clone writes no conflicts: a `merge.conflictStyle` that is no style does not stop it, as with Git.
//! (One test: a process has one global configuration.)
#[path = "common/mod.rs"]
mod common;

use sgd_core::Cancel;

#[test]
fn a_clone_does_not_ask_for_the_conflict_style() {
    let sb = common::Sandbox::new("clone-style");
    let global = sb.path(&["global"]);
    let git = |dir: &std::path::Path, args: &[&str]| {
        let out = common::command().current_dir(dir).args(args).env("GIT_CONFIG_GLOBAL", &global).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    };
    std::fs::write(&global, "[user]\n\tname = A\n\temail = a@example.com\n").unwrap();
    let source = sb.path(&["source"]);
    git(&sb.root, &["init", "-q", "source"]);
    std::fs::write(source.join("a.txt"), "one\n").unwrap();
    git(&source, &["add", "-A"]);
    git(&source, &["commit", "-q", "-m", "one"]);
    let engine = common::native(vec![("GIT_CONFIG_GLOBAL".to_string(), global.display().to_string())]);
    for (n, style) in ["conflictstyle = nonsense", "conflictstyle = diff3"].iter().enumerate() {
        std::fs::write(&global, format!("[merge]\n\t{style}\n")).unwrap();
        let (theirs, ours) = (sb.path(&[&format!("git{n}")]), sb.path(&[&format!("ours{n}")]));
        git(&sb.root, &["clone", "-q", &source.display().to_string(), &theirs.display().to_string()]);
        engine.clone_repository(&source.display().to_string(), &ours, &Cancel::new(), None).expect(style);
        for folder in [theirs, ours] {
            assert_eq!(std::fs::read_to_string(folder.join("a.txt")).unwrap(), "one\n", "{style}");
        }
    }
}
