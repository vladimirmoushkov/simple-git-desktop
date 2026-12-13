//! Where the Git-locations cache is kept: next to the settings file when `SIMPLE_GIT_DESKTOP_SETTINGS_PATH` moves it,
//! so an isolated run writes nothing under the user's application data. The variable is passed the way Core passes
//! variables to Git (the resolver's environment map), never set on the test process. Port of
//! `GitLocationsCacheTests.cs`.

mod common;

use common::Sandbox;
use sgd_core::locations::{CACHE_FILE_NAME, GitLocationResolver, SETTINGS_PATH_VARIABLE, cache_path};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc;

#[test]
fn the_settings_variable_moves_the_cache_next_to_the_settings_file() {
    // The fallback path reads HOME on Unix. Wait for the shared test home before the first read.
    let sandbox = Sandbox::new("settings_cache_path");
    let settings = sandbox.path(&["settings", "settings.json"]);
    let standard = cache_path(&|_| None);

    assert_eq!(SETTINGS_PATH_VARIABLE, "SIMPLE_GIT_DESKTOP_SETTINGS_PATH");
    let named = settings.to_string_lossy().into_owned();
    assert_eq!(
        cache_path(&|name| (name == SETTINGS_PATH_VARIABLE).then(|| named.clone())),
        sandbox.path(&["settings", CACHE_FILE_NAME])
    );
    assert!(standard.ends_with(PathBuf::from("SimpleGitDesktop").join(CACHE_FILE_NAME)));
    // As for the settings themselves, a relative or blank path is ignored.
    assert_eq!(standard, cache_path(&|_| Some("settings.json".into())));
    assert_eq!(standard, cache_path(&|_| Some(" ".into())));
}

#[test]
fn an_isolated_run_writes_and_reads_the_cache_next_to_its_settings_file() {
    let sandbox = Sandbox::new("an_isolated_run_writes_and_reads_the_cache_next_to_its_settings_file");
    let settings = sandbox.path(&["settings", "settings.json"]);
    let environment = HashMap::from([(SETTINGS_PATH_VARIABLE.to_string(), settings.to_string_lossy().into_owned())]);
    // Never started: the answers below stand in for `git var -l` and `git version`.
    let git = sandbox.path(&["bin", if cfg!(windows) { "git.exe" } else { "git" }]);
    let etc = sandbox.path(&["etc"]);
    let home = sandbox.path(&["home"]);
    let answer = format!(
        "GIT_ATTR_SYSTEM={}\nGIT_ATTR_GLOBAL={}\nGIT_CONFIG_SYSTEM={}\nGIT_CONFIG_GLOBAL={}\nGIT_CONFIG_GLOBAL={}\n",
        etc.join("gitattributes").display(),
        home.join(".config").join("git").join("attributes").display(),
        etc.join("gitconfig").display(),
        home.join(".config").join("git").join("config").display(),
        home.join(".gitconfig").display(),
    );

    let first = GitLocationResolver::new(git.clone(), environment.clone(), move |_, args| {
        Some(if args[0] == "var" { answer.clone() } else { "git version 2.50.1".to_string() })
    });
    let confirmed = first.confirmed().expect("the confirmed locations");
    assert!(sandbox.path(&["settings", CACHE_FILE_NAME]).is_file());

    // The next run predicts from that file before Git answers.
    let (pending_sender, pending) = mpsc::channel::<()>();
    let pending = std::sync::Mutex::new(pending);
    let second = GitLocationResolver::new(git, environment, move |_, _| {
        let _ = pending.lock().unwrap().recv();
        None
    });
    let predicted = second.current().expect("the locations predicted from the cache");
    drop(pending_sender); // lets the background confirmation finish (it finds Git silent)
    assert_eq!(confirmed.config_system, predicted.config_system);
    assert_eq!(confirmed.config_global, predicted.config_global);
    assert_eq!(confirmed.attributes_global, predicted.attributes_global);
    assert_eq!(predicted.git_version, Some((2, 50, 1)));
    assert_eq!(second.confirmed(), None, "a Git that does not answer leaves the locations unknown");
}

#[test]
fn git_confirms_its_locations_into_the_cache_next_to_the_settings_file() {
    let sandbox = Sandbox::new("git_confirms_its_locations_into_the_cache_next_to_the_settings_file");
    let executable = common::git_executable();
    // The variable is given to the resolver like the C# test gives it to `GitRepository` (`Git::locations` has no
    // per-instance environment yet), and the resolver asks the test's own Git.
    let environment = HashMap::from([(
        SETTINGS_PATH_VARIABLE.to_string(),
        sandbox.path(&["settings", "settings.json"]).to_string_lossy().into_owned(),
    )]);
    let program = executable.clone();
    let resolver = GitLocationResolver::new(executable, environment, move |directory, args| {
        let output = std::process::Command::new(&program).current_dir(directory).args(args).output().ok()?;
        output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    });
    if resolver.confirmed().is_none() {
        eprintln!("This Git does not report its file locations (git var -l lists them from Git 2.42).");
        return;
    }
    assert!(sandbox.path(&["settings", CACHE_FILE_NAME]).is_file());
}
