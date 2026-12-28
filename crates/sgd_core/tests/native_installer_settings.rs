//! What the installer of Git for Windows writes into the settings of the whole computer (`etc\gitconfig` of the
//! installation) stops nothing: with each choice of its pages, a repository is cloned over https, looked at, changed,
//! committed, switched, stashed, fetched, pulled and pushed. The settings are read as they are there, not as a test sets them:
//! on Windows from an installation at its usual place, and everywhere through `GIT_CONFIG_SYSTEM`.
//!
//! The table goes through one file, which is read anew each time: libgit2's search paths are fixed by the first engine of a
//! process. So there is one test here, and on Windows a second process for the other way.
//!
//! Gated by `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, on 127.0.0.1 only, like `native_transport.rs`.

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, Server, init, run_git};
use sgd_core::{Cancel, Git, GitAuthentication, GitAuthenticationKind, network_refused, unknown_host_key};
use std::path::{Path, PathBuf};

/// What it always writes, with the choice that it offers first on each page; `{git}` is the folder of the installation.
const USUAL: &str = r#"[diff "astextplain"]
	textconv = astextplain
[filter "lfs"]
	clean = git-lfs clean -- %f
	smudge = git-lfs smudge -- %f
	process = git-lfs filter-process
	required = true
[http]
	sslBackend = openssl
	sslCAInfo = {git}/ucrt64/etc/ssl/certs/ca-bundle.crt
[core]
	autocrlf = true
	fscache = true
	symlinks = false
	editor = \"C:\\Program Files\\Notepad++\\notepad++.exe\" -multiInst -notabbar -nosession -noPlugin
[pull]
	rebase = false
[credential]
	helper = manager
[credential "https://dev.azure.com"]
	useHttpPath = true
[init]
	defaultBranch = master
"#;

/// The other choices: a name, and what then stands in the file behind the usual ones (the last value counts).
const CHOICES: [(&str, &str); 23] = [
    ("the usual ones", ""),
    ("the list of an older version", "[http]\n\tsslCAInfo = {git}/mingw64/etc/ssl/certs/ca-bundle.crt\n"),
    ("the list before that", "[http]\n\tsslCAInfo = {git}/mingw64/ssl/certs/ca-bundle.crt\n"),
    ("the list of a still older version", "[http]\n\tsslCAInfo = {git}/usr/ssl/certs/ca-bundle.crt\n"),
    ("the list in Git's own place", "[http]\n\tsslCAInfo = %(prefix)/etc/ssl/certs/ca-bundle.crt\n"),
    ("schannel, and the list from before", "[http]\n\tsslBackend = schannel\n"),
    ("schannel", "[http]\n\tsslBackend = schannel\n\tsslCAInfo =\n"),
    ("autocrlf input", "[core]\n\tautocrlf = input\n"),
    ("autocrlf false", "[core]\n\tautocrlf = false\n"),
    ("symlinks", "[core]\n\tsymlinks = true\n"),
    ("no fscache", "[core]\n\tfscache = false\n"),
    ("fsmonitor", "[core]\n\tfsmonitor = true\n"),
    ("pull.rebase", "[pull]\n\trebase = true\n"),
    ("pull.ff only", "[pull]\n\tff = only\n"),
    ("the name main", "[init]\n\tdefaultBranch = main\n"),
    ("ssh.variant putty", "[ssh]\n\tvariant = putty\n"),
    ("ssh.variant tortoiseplink", "[ssh]\n\tvariant = tortoiseplink\n"),
    ("the editor vim", "[core]\n\teditor = vim\n"),
    ("the editor Code", "[core]\n\teditor = \\\"C:\\\\Users\\\\Ann Lee\\\\Code\\\\bin\\\\code\\\" --wait\n"),
    ("the editor WordPad", "[core]\n\teditor = '{git}/usr/bin/sh.exe' -c 'exec wordpad \\\"$1\\\"' --\n"),
    ("no helper for sign-ins", "[credential]\n\thelper =\n"),
    (
        "an older helper for sign-ins",
        "[credential]\n\thelper =\n\thelper = {git}/ucrt64/bin/git-credential-manager.exe\n",
    ),
    (
        "programs that are built in",
        "[add \"interactive\"]\n\tuseBuiltin = true\n[stash]\n\tuseBuiltin = true\n[rebase]\n\tuseBuiltin = true\n\
         [difftool]\n\tuseBuiltin = true\n",
    ),
];

/// The settings of the person, and nothing that the installer writes.
const PERSON: &str =
    "[user]\n\tname = Ann\n\temail = ann@example.com\n[gc]\n\tauto = 0\n[maintenance]\n\tauto = false\n";

/// An installation at one of its usual places, which holds the file, and the engine that finds it.
struct Installed {
    root: PathBuf,
    file: PathBuf,
    git: Git,
}

fn installed(scratch: &Scratch, through_the_variable: bool) -> Installed {
    let programs = scratch.path("Program Files");
    let root = programs.join("Git");
    for folder in ["etc", "bin", "ucrt64/etc/ssl/certs"] {
        std::fs::create_dir_all(root.join(folder)).unwrap();
    }
    std::fs::write(root.join("ucrt64/etc/ssl/certs/ca-bundle.crt"), "no list of anybody\n").unwrap();
    std::fs::write(root.join("etc/gitattributes"), "*.doc\tdiff=astextplain\n*.DOC\tdiff=astextplain\n").unwrap();
    let file = root.join("etc").join("gitconfig");
    std::fs::write(&file, "").unwrap();
    let person = scratch.path("person");
    std::fs::write(&person, PERSON).unwrap();
    let text = |path: &Path| path.to_str().unwrap().to_string();
    let mut variables = vec![
        ("ProgramFiles".to_string(), text(&programs)),
        ("LOCALAPPDATA".to_string(), text(&scratch.path("Local"))),
        ("GIT_CONFIG_NOSYSTEM".to_string(), "0".to_string()),
        ("GIT_CONFIG_GLOBAL".to_string(), text(&person)),
    ];
    if through_the_variable {
        variables.push(("GIT_CONFIG_SYSTEM".to_string(), text(&file)));
    }
    Installed { root, file, git: harness::git(variables) }
}

/// The repository every row has a copy of on the server: texts, a file for each filter, a link, and a second branch.
fn seed(scratch: &Scratch) -> PathBuf {
    let work = scratch.work("seed");
    for (name, content) in [
        (".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n*.doc diff=astextplain\n"),
        ("a.txt", "one\ntwo\n"),
        ("note.doc", "a note\n"),
        ("folder/b.txt", "b\n"),
    ] {
        std::fs::create_dir_all(work.join(name).parent().unwrap()).unwrap();
        std::fs::write(work.join(name), content).unwrap();
    }
    run_git(&work, &["add", "--", "."]);
    std::fs::write(work.join("target"), "a.txt").unwrap();
    let target = run_git(&work, &["hash-object", "-w", "--", "target"]);
    std::fs::remove_file(work.join("target")).unwrap();
    run_git(&work, &["update-index", "--add", "--cacheinfo", &format!("120000,{},link", target.trim())]);
    run_git(&work, &["commit", "--quiet", "-m", "seed"]);
    run_git(&work, &["branch", "side", "HEAD~1"]);
    let bare = scratch.path("seed.git");
    run_git(&work, &["clone", "--quiet", "--bare", work.to_str().unwrap(), bare.to_str().unwrap()]);
    bare
}

/// A commit on the server's `main`, which nobody here has.
fn commit_there(bare: &Path, message: &str) {
    let tree = run_git(bare, &["rev-parse", "main^{tree}"]);
    let id = run_git(bare, &["commit-tree", tree.trim(), "-p", "main", "-m", message]);
    run_git(bare, &["update-ref", "refs/heads/main", id.trim()]);
}

type Done = Vec<(&'static str, anyhow::Result<()>)>;

/// Everything a day with a repository has, one after the other.
fn a_day(git: &Git, scratch: &Scratch, server: &Server, number: usize) -> Done {
    let mut done: Done = Vec::new();
    let cancel = Cancel::new();
    let bare = server.root.join(format!("r{number}.git"));
    let folder = scratch.path(&format!("clone-{number}"));
    let address = format!("https://127.0.0.1:{}/r{number}.git", server.port);
    let cloned = git.clone_repository(&address, &folder, &cancel, None);
    let failed = cloned.is_err();
    done.push(("clone", cloned.map(drop)));
    if failed {
        return done;
    }
    let at = match git.open(&folder) {
        Ok(at) => at,
        Err(error) => {
            done.push(("open", Err(error)));
            return done;
        }
    };
    done.push(("open", Ok(())));
    let changes = || git.status(&at).map(|status| status.changes);
    let clean = |what: &str| {
        let changes = changes()?;
        anyhow::ensure!(changes.is_empty(), "{what}: {changes:?}");
        Ok(())
    };
    done.push(("status", clean("after the clone")));
    std::fs::write(folder.join("a.txt"), "one\r\nthree\r\n").unwrap();
    std::fs::write(folder.join("new.txt"), "new\n").unwrap();
    done.push(("stage", changes().and_then(|changes| git.stage(&at, &changes))));
    done.push(("commit", git.commit(&at, "changed", None, None, &cancel).and_then(|()| clean("after the commit"))));
    let there = || run_git(&bare, &["rev-parse", "main"]);
    let here = || run_git(&folder, &["rev-parse", "main"]);
    let is_there = || {
        anyhow::ensure!(here() == there(), "the push did not arrive");
        Ok(())
    };
    done.push(("push", git.push(&at, "main", None, None).and_then(|()| is_there())));
    run_git(&folder, &["branch", "--quiet", "other", "HEAD~1"]);
    let there_and_back = git.switch(&at, "other", None, &cancel).and_then(|()| git.switch(&at, "main", None, &cancel));
    done.push(("switch", there_and_back.and_then(|()| clean("after the switch"))));
    std::fs::write(folder.join("a.txt"), "stashed\n").unwrap();
    done.push(("stash", git.stash(&at, None, true, &cancel).map(drop).and_then(|()| clean("after the stash"))));
    commit_there(&bare, "fetched");
    done.push(("fetch", git.fetch(&at, &cancel, None)));
    commit_there(&bare, "pulled");
    done.push(("pull", git.pull(&at, None).and_then(|()| is_there())));
    let new = scratch.path(&format!("new-{number}"));
    std::fs::create_dir_all(&new).unwrap();
    done.push(("new repository", git.initialize(&new).map(drop)));
    // (this server has no large files, so the push ends at its answer: the connection for them was made)
    std::fs::write(folder.join("large.bin"), vec![7; 5000]).unwrap();
    let staged = changes().and_then(|changes| git.stage(&at, &changes));
    let committed = staged.and_then(|()| git.commit(&at, "a large file", None, None, &cancel));
    done.push(("large file", committed));
    done.push(("push of a large file", git.push(&at, "main", None, None)));
    // now each side has a commit that the other has not
    commit_there(&bare, "on the other side");
    done.push(("pull, both sides", git.pull(&at, None)));
    done
}

/// A clone over SSH, for the settings that say how its program is called.
fn over_ssh(git: &Git, scratch: &Scratch, bare: &Path, number: usize) -> anyhow::Result<()> {
    if harness::pageant_is_running() {
        println!("SKIPPED: a Pageant window exists, and an SSH test could reach it");
        return Ok(());
    }
    let server = &init().servers.ssh_ed25519;
    harness::copy_all(bare, &server.root.join(format!("installer-{number}.git")));
    let address = format!("ssh://git@127.0.0.1:{}/installer-{number}.git", server.port);
    let profile = GitAuthentication {
        kind: GitAuthenticationKind::OpenSshKey,
        client_path: None,
        key_path: Some(init().servers.keys.ed25519.to_string_lossy().into_owned()),
    };
    let target = scratch.path(&format!("ssh-{number}"));
    let clone = || git.clone_repository(&address, &target, &Cancel::new(), Some(&profile)).map(drop);
    match clone() {
        Err(error) if unknown_host_key(&error).is_some() => {
            git.trust_host_key(unknown_host_key(&error).unwrap())?;
            clone()
        }
        done => done,
    }
}

fn the_table(through_the_variable: bool) {
    let scratch = Scratch::new("installer");
    let made = installed(&scratch, through_the_variable);
    let tls = init().root.join("tls");
    let (cert, key) = (tls.join("cert.pem"), tls.join("key.pem"));
    let server =
        harness::backend("installer", &["--tls-cert", cert.to_str().unwrap(), "--tls-key", key.to_str().unwrap()]);
    made.git.trust_certificate("127.0.0.1", server.port, &harness::der_of(&cert));
    let seed = seed(&scratch);
    let place = made.root.to_str().unwrap().replace('\\', "/");
    let mut wrong = Vec::new();
    for (number, (choice, text)) in CHOICES.iter().enumerate() {
        std::fs::write(&made.file, format!("{USUAL}{text}").replace("{git}", &place)).unwrap();
        harness::copy_all(&seed, &server.root.join(format!("r{number}.git")));
        let mut done = a_day(&made.git, &scratch, &server, number);
        if choice.starts_with("ssh.variant") {
            done.push(("clone over ssh", over_ssh(&made.git, &scratch, &seed, number)));
        }
        // (they were read: a clone has the line ends the row says)
        let clone = scratch.path(&format!("clone-{number}"));
        let ends = std::fs::read(clone.join("folder/b.txt")).unwrap_or_default();
        let wanted: &[u8] = if choice.starts_with("autocrlf") { b"b\n" } else { b"b\r\n" };
        if ends != wanted {
            wrong.push(format!("{choice}: the line ends are {ends:?}"));
        }
        // (the app names the first branch itself, so that `init.defaultBranch` does not count)
        let head =
            std::fs::read_to_string(scratch.path(&format!("new-{number}")).join(".git/HEAD")).unwrap_or_default();
        if head.trim() != "ref: refs/heads/main" {
            wrong.push(format!("{choice}: a new repository begins with {head}"));
        }
        println!(
            "EVIDENCE|installer|{choice}|{} of {} went",
            done.iter().filter(|(_, done)| done.is_ok()).count(),
            done.len()
        );
        for (what, result) in done {
            let Err(error) = result else { continue };
            let said = format!("{error:#}");
            println!("EVIDENCE|installer|{choice}|{what}|{said}");
            // The two that go no further with any settings: a pull only goes forward, and this server takes no large files.
            let known = match what {
                "pull, both sides" => network_refused(&error).is_none(),
                "push of a large file" => {
                    let asked = |line: &String| line.contains(&format!("r{number}.git/info/lfs/objects/batch"));
                    network_refused(&error).is_none() && server.header_log().iter().any(asked)
                }
                _ => false,
            };
            if !known {
                wrong.push(format!("{choice}, {what}: {said}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

const OTHER_WAY: &str = "SIMPLE_GIT_DESKTOP_INSTALLER_BY_VARIABLE";

#[test]
fn what_the_installer_of_git_for_windows_writes_stops_nothing() {
    if !harness::enabled() {
        println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
        return;
    }
    let by_variable = std::env::var_os(OTHER_WAY).is_some();
    the_table(by_variable || !cfg!(windows));
    if cfg!(windows) && !by_variable {
        let me = std::env::current_exe().unwrap();
        let done = std::process::Command::new(me).arg("--nocapture").env(OTHER_WAY, "1").output().unwrap();
        println!("{}", String::from_utf8_lossy(&done.stdout));
        assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    }
}
