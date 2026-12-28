//! Local writes start Git for Windows' real binary; hooks must see exactly what the `cmd\git.exe` wrapper gives them.
//! Port of `WriteRouteTests.cs`.

mod common;

use common::{Sandbox, run};
use sgd_core::Cancel;
use std::path::Path;
use std::process::{Command, Stdio};

/// The hook's environment file without the variables that differ between runs. `MSYS` is left out because the
/// wrapper appends `disable_pcon` to an inherited value while the library keeps an inherited value as it is (the
/// process-runner agent's `wrapper_environment`); that matters only when the test runner itself sets `MSYS`.
fn read(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|line| {
            !line.starts_with("GIT_AUTHOR_DATE=")
                && !line.starts_with("_=")
                && !line.starts_with("MSYS=")
                && !line.starts_with("GIT_INDEX_FILE=")
        })
        .map(str::to_string)
        .collect()
}

#[test]
fn hooks_see_the_same_environment_as_through_the_wrapper() {
    let executable = common::git_executable();
    let wrapper = Path::new("cmd").join("git.exe");
    if !cfg!(windows)
        || !executable.to_string_lossy().to_ascii_lowercase().ends_with(&wrapper.to_string_lossy().to_ascii_lowercase())
    {
        eprintln!("Git for Windows' cmd\\git.exe wrapper is not the selected Git here.");
        return;
    }
    let sandbox = Sandbox::new("hooks_see_the_same_environment_as_through_the_wrapper");
    let repo = sandbox.init("repo");
    let output = sandbox.root.to_string_lossy().replace('\\', "/");
    // C# names each file by SIMPLE_GIT_DESKTOP_ROUTE, which it gives to the library per instance; here the hook numbers
    // its files in the order the commits run: the wrapper first, then the library.
    sandbox.write(
        &repo,
        ".git/hooks/pre-commit",
        &format!(
            "#!/bin/sh\nn=1\nwhile [ -e \"{output}/env-$n.txt\" ]; do n=$((n+1)); done\nenv | sort > \"{output}/env-$n.txt\"\n\
             for c in sh git gpg ssh ssh-keygen perl; do command -v $c >> \"{output}/env-$n.txt\"; done\n"
        ),
    );

    // Through the wrapper, as R32 did.
    let mut command = Command::new(&executable);
    command
        .current_dir(&repo)
        .args([
            "--no-pager",
            "-c",
            "color.ui=false",
            "-c",
            "core.quotepath=false",
            "commit",
            "--allow-empty",
            "--message",
            "wrapper",
        ])
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let result = command.output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));

    // Through the library (the real binary).
    let git = common::native([]);
    let location = git.open(&repo).unwrap();
    sandbox.write(&repo, "a.txt", "a\n");
    let status = git.status(&location).unwrap();
    assert_eq!(status.changes.len(), 1);
    git.stage(&location, &status.changes).unwrap();
    git.commit(&location, "library", None, None, &Cancel::new()).unwrap();

    assert_eq!(read(&sandbox.path(&["env-1.txt"])), read(&sandbox.path(&["env-2.txt"])));
    assert_eq!(run(&repo, &["log", "--format=%s"]).lines().collect::<Vec<_>>(), ["library", "wrapper"]);
}
