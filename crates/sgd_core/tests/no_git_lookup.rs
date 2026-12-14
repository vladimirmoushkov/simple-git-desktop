//! No production source looks for a Git program or starts one by a path of its own: the app's Git is `Git::native`
//! (nogit lane rules, contract section 1). This reads the sources, so a new call fails here before it can ship.
//!
//! Allowed: the constructors' own file, the self-check fixtures and test support (`selfcheck/`, `test_support.rs`,
//! `test_host.rs`, `*_tests.rs`, `tests/`, `examples/`), and anything after a file's first `#[cfg(test)]`.

use std::path::{Path, PathBuf};

const FORBIDDEN: [&str; 4] = ["Git::find(", "Git::with_executable(", "Git::with_environment(", "Command::new(\"git\")"];

fn sources(directory: &Path, into: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(directory) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, into);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            into.push(path);
        }
    }
}

fn allowed(path: &Path) -> bool {
    let text = path.to_string_lossy().replace('\\', "/");
    let name = path.file_name().unwrap().to_string_lossy();
    text.ends_with("sgd_core/src/lib.rs") // the constructors
        || text.contains("/selfcheck/")
        || text.contains("/tests/")
        || text.contains("/examples/")
        || name.ends_with("_tests.rs")
        || name == "test_host.rs"
        || name == "test_support.rs"
}

#[test]
fn production_sources_never_look_for_or_start_a_git_program() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf();
    let mut files = Vec::new();
    for entry in std::fs::read_dir(&crates).unwrap().flatten() {
        sources(&entry.path().join("src"), &mut files);
    }
    assert!(files.len() > 100, "found only {} sources", files.len());
    let mut found = Vec::new();
    for file in files.into_iter().filter(|file| !allowed(file)) {
        let text = std::fs::read_to_string(&file).unwrap();
        let production = text.split("#[cfg(test)]").next().unwrap();
        for (number, line) in production.lines().enumerate() {
            let code = line.trim_start();
            if code.starts_with("//") {
                continue;
            }
            if let Some(pattern) = FORBIDDEN.iter().find(|pattern| line.contains(*pattern)) {
                found.push(format!("{}:{}: {pattern}", file.display(), number + 1));
            }
        }
    }
    assert!(found.is_empty(), "production code looks for or starts a Git program:\n{}", found.join("\n"));
}
