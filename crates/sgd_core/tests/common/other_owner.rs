//! For the tests of the engine and of the window, on Linux: the system itself names another owner (`other_owner.c`).

use std::path::PathBuf;

/// Runs the ignored tests of this program whose names contain `tests` again, `count` in all, where the system names another owner
/// for what [`others`] lists.
pub fn again(tests: &str, count: usize) {
    if std::env::var_os("SGD_OWNER").is_some() {
        return;
    }
    let folder = std::env::temp_dir().join(format!("sgd-other-owner-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let library = folder.join("other_owner.so");
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/../sgd_core/tests/common/other_owner.c");
    let mut compile = std::process::Command::new("cc");
    compile.args(["-shared", "-fPIC", "-w", "-o"]).arg(&library).args([source, "-ldl"]);
    let built = match compile.output() {
        Ok(built) => built,
        Err(error) => {
            return super::common::not_run(&format!(
                "another owner by the system: there is no C compiler `cc` ({error})"
            ));
        }
    };
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .env("LD_PRELOAD", &library)
        .env("SGD_OWNER", &folder)
        .args(["--nocapture", "--include-ignored", tests])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned();
    assert!(output.status.success() && said.contains(&format!(" {count} passed")), "{said}");
    let _ = std::fs::remove_dir_all(&folder);
}

/// The folder of the rig's own files.
pub fn folder() -> PathBuf {
    PathBuf::from(std::env::var_os("SGD_OWNER").expect("started by `again`"))
}

/// These belong to another user from now on: each path alone, and with a slash at its end all that is in it, too.
pub fn others(paths: &[String]) {
    let lines: String = paths.iter().map(|path| format!("{path}\n")).collect();
    std::fs::write(folder().join("others"), lines).unwrap();
}
