//! The person's own ssh program as the transport, beside Git 2.56.1: which program is started for which setting, with which
//! arguments and variables, and that fetch, clone and push work through a real OpenSSH.
//!
//! No test starts the machine's `ssh` bare: `Client` gives it `-F` and the path of every key and known_hosts file, all made
//! for this run (see common/no_ssh.rs). Needs `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`; says `NOT RUN` without it. The
//! stand-ins are `sh` scripts, so the program runs on Linux and macOS only.
#![cfg(unix)]

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, commit, engine_variables, init, oracle_command, run_git, serial};
use sgd_core::{Cancel, Git, Progress, PushEnd, is_cancelled, network_refused, push_unsure};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

macro_rules! gated {
    () => {
        if !harness::enabled() {
            println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
            return;
        }
        let _serial = serial();
        reset_ssh_config("");
    };
}

fn script(file: &Path, text: &str) -> PathBuf {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
    file.to_path_buf()
}

/// The ssh_config of the test's home, which the engine reads. (OpenSSH does not: it is given a file with `-F`.)
fn reset_ssh_config(text: &str) {
    let folder = init().root.join("home").join(".ssh");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("config"), text).unwrap();
}

fn engine(variables: &[(&str, &str)]) -> Git {
    let mut all = engine_variables();
    all.extend(variables.iter().map(|(name, value)| (name.to_string(), value.to_string())));
    harness::git(all)
}

/// `PATH` with `folder` first.
fn path_with(folder: &Path) -> String {
    format!("{}:{}", folder.display(), std::env::var("PATH").unwrap())
}

// ---- what is started ---------------------------------------------------------------------------------------------

/// A program that writes down how it was started and fails. `$RECORD` names the file; asked with `-G` it answers 0 when
/// `$KNOWS_G` is set.
const RECORDER: &str = r#"#!/bin/sh
{
    printf 'program %s\n' "${0##*/}"
    for argument in "$@"; do printf 'argument [%s]\n' "$argument"; done
    printf 'folder %s\n' "$(pwd -P)"
    env | grep -E '^(GIT_DIR|GIT_WORK_TREE|GIT_INDEX_FILE|GIT_PREFIX|GIT_CONFIG_COUNT|GIT_CONFIG_PARAMETERS|GIT_PROTOCOL|LC_ALL)=' | sort
    echo end
} >> "$RECORD"
if [ "$1" = -G ] && [ -n "$KNOWS_G" ]; then exit 0; fi
echo "words of the program" >&2
exit 1
"#;

struct Case {
    what: &'static str,
    address: &'static str,
    settings: &'static [(&'static str, &'static str)],
    variables: &'static [(&'static str, &'static str)],
}

const PLAIN: &str = "ssh://git@example.invalid/a/b.git";

/// `@` is the folder with the recorders.
const CASES: &[Case] = &[
    Case { what: "GIT_SSH", address: PLAIN, settings: &[], variables: &[("GIT_SSH", "@/ssh")] },
    Case {
        what: "GIT_SSH is no command line",
        address: PLAIN,
        settings: &[],
        variables: &[("GIT_SSH", "@/a folder/ssh")],
    },
    Case { what: "core.sshCommand", address: PLAIN, settings: &[("core.sshCommand", "@/ssh -v")], variables: &[] },
    Case {
        what: "core.sshCommand comes before GIT_SSH",
        address: PLAIN,
        settings: &[("core.sshCommand", "@/ssh")],
        variables: &[("GIT_SSH", "@/plink")],
    },
    Case {
        what: "GIT_SSH_COMMAND comes before core.sshCommand",
        address: PLAIN,
        settings: &[("core.sshCommand", "@/ssh -v")],
        variables: &[("GIT_SSH_COMMAND", "@/plink")],
    },
    Case {
        what: "a command for the shell",
        address: PLAIN,
        settings: &[("core.sshCommand", "MORE='two words'; '@/a folder/ssh' -o \"$MORE\"")],
        variables: &[],
    },
    Case { what: "by name", address: PLAIN, settings: &[("core.sshCommand", "plink")], variables: &[] },
    Case {
        what: "a port",
        address: "ssh://git@example.invalid:2222/a.git",
        settings: &[("core.sshCommand", "@/ssh")],
        variables: &[],
    },
    Case {
        what: "a port with plink",
        address: "ssh://git@example.invalid:2222/a.git",
        settings: &[("core.sshCommand", "@/plink -batch")],
        variables: &[],
    },
    Case {
        what: "a port with tortoiseplink",
        address: "ssh://git@example.invalid:2222/a.git",
        settings: &[("core.sshCommand", "@/TortoisePlink.exe")],
        variables: &[],
    },
    Case {
        what: "a port with a simple program",
        address: "ssh://git@example.invalid:2222/a.git",
        settings: &[("core.sshCommand", "@/tool")],
        variables: &[],
    },
    Case { what: "a simple program", address: PLAIN, settings: &[("core.sshCommand", "@/tool")], variables: &[] },
    Case {
        what: "another name that is an OpenSSH",
        address: "ssh://git@example.invalid:2222/a.git",
        settings: &[("core.sshCommand", "@/tool")],
        variables: &[("KNOWS_G", "1")],
    },
    Case {
        what: "ssh.variant",
        address: "ssh://git@example.invalid:2222/a.git",
        settings: &[("core.sshCommand", "@/tool"), ("ssh.variant", "putty")],
        variables: &[],
    },
    Case {
        what: "GIT_SSH_VARIANT comes before ssh.variant",
        address: "ssh://git@example.invalid:2222/a.git",
        settings: &[("core.sshCommand", "@/tool"), ("ssh.variant", "putty")],
        variables: &[("GIT_SSH_VARIANT", "ssh")],
    },
    Case {
        what: "ssh.variant is simple, with a port",
        address: "ssh://git@example.invalid:2222/a.git",
        settings: &[("core.sshCommand", "@/ssh"), ("ssh.variant", "simple")],
        variables: &[],
    },
    Case {
        what: "a variant nobody knows",
        address: "ssh://git@example.invalid:2222/a.git",
        settings: &[("core.sshCommand", "@/tool"), ("ssh.variant", "other")],
        variables: &[],
    },
    Case {
        what: "the short form",
        address: "git@example.invalid:a/b.git",
        settings: &[("core.sshCommand", "@/ssh")],
        variables: &[],
    },
    Case {
        what: "the short form with a port in brackets",
        address: "[git@example.invalid:2222]:a/b.git",
        settings: &[("core.sshCommand", "@/ssh")],
        variables: &[],
    },
    Case {
        what: "a home folder",
        address: "ssh://example.invalid/~ann/b.git",
        settings: &[("core.sshCommand", "@/ssh")],
        variables: &[],
    },
    Case {
        what: "a path with quotes, blanks and encoded characters",
        address: "ssh://git@example.invalid/it's%20a!b%2Fc%C3%B6%FF.git",
        settings: &[("core.sshCommand", "@/ssh")],
        variables: &[],
    },
    Case {
        what: "an IPv6 host",
        address: "ssh://git@[::1]:2222/a.git",
        settings: &[("core.sshCommand", "@/ssh")],
        variables: &[],
    },
    Case {
        what: "an IPv6 host without a port",
        address: "ssh://[::1]/a.git",
        settings: &[("core.sshCommand", "@/ssh")],
        variables: &[],
    },
    Case {
        what: "a host that is an option",
        address: "ssh://-oProxyCommand=touch%20owned/a.git",
        settings: &[("core.sshCommand", "@/ssh")],
        variables: &[],
    },
    Case {
        what: "a user that is an option",
        address: "ssh://-l@example.invalid/a.git",
        settings: &[("core.sshCommand", "@/ssh")],
        variables: &[],
    },
    Case {
        what: "a path that is an option",
        address: "git@example.invalid:-a/b.git",
        settings: &[("core.sshCommand", "@/ssh")],
        variables: &[],
    },
    Case {
        what: "a program that is not there",
        address: PLAIN,
        settings: &[("core.sshCommand", "@/none/ssh")],
        variables: &[],
    },
];

/// What a failed operation ends with, from Git's `fatal:` on. (After an empty line comes advice, which has our own words.)
fn verdict(text: &str) -> String {
    let text = text.find("fatal:").map_or(text, |at| &text[at..]);
    text.split("\n\n").next().unwrap_or_default().trim_end().to_string()
}

#[test]
fn the_program_and_its_arguments_are_gits() {
    gated!();
    let scratch = Scratch::new("ssh_program_arguments");
    let tools = scratch.path("tools");
    for name in ["ssh", "plink", "TortoisePlink.exe", "tool", "a folder/ssh"] {
        script(&tools.join(name), RECORDER);
    }
    let record = scratch.path("record");
    let work = scratch.work("work");
    let config = std::fs::read(work.join(".git/config")).unwrap();
    let path = path_with(&tools);
    let mut wrong = Vec::new();
    for case in CASES {
        std::fs::write(work.join(".git/config"), &config).unwrap();
        run_git(&work, &["remote", "add", "origin", case.address]);
        // (libgit2 speaks protocol 0: Git's command line for it)
        run_git(&work, &["config", "protocol.version", "0"]);
        let full = |text: &str| text.replace('@', tools.to_str().unwrap());
        for (key, value) in case.settings {
            run_git(&work, &["config", key, &full(value)]);
        }
        let variables: Vec<(&str, String)> = case
            .variables
            .iter()
            .map(|(name, value)| (*name, full(value)))
            .chain([("RECORD", record.to_str().unwrap().to_string()), ("PATH", path.clone())])
            // (a person with a helper of their own: the engine then adds no option against questions)
            .chain([("SSH_ASKPASS", "/none/helper".to_string()), ("DISPLAY", ":none".to_string())])
            .collect();
        for operation in ["fetch", "push"] {
            let taken = || {
                let text = std::fs::read(&record).unwrap_or_default();
                let _ = std::fs::remove_file(&record);
                String::from_utf8_lossy(&text).into_owned()
            };
            let mut oracle = oracle_command(&work);
            oracle.args([operation, "origin"]).env("LC_ALL", "C");
            if operation == "push" {
                oracle.arg("main");
            }
            let output = oracle.envs(variables.iter().map(|(name, value)| (name, value))).output().unwrap();
            // (`git` sets an empty GIT_PREFIX for its own processes; it is taken away for the connection, not for `-G`)
            let theirs = (taken().replace("GIT_PREFIX=\n", ""), verdict(&String::from_utf8_lossy(&output.stderr)));
            let variables: Vec<(&str, &str)> = variables.iter().map(|(name, value)| (*name, value.as_str())).collect();
            let git = engine(&variables);
            let location = git.open(&work).unwrap();
            let error = match operation {
                "fetch" => git.fetch(&location, &Cancel::new(), None),
                _ => git.push(&location, "main", Some("origin"), None),
            }
            .unwrap_err();
            let mut ours = (taken(), verdict(&format!("{error}")));
            if ours.0.starts_with("program plink\n") {
                // the one difference: plink would ask on the pipe that is libgit2's
                assert!(ours.0.contains("argument [-batch]\n"), "{}: {}", case.what, ours.0);
                ours.0 = ours.0.replacen("argument [-batch]\n", "", 1);
            }
            if ours != theirs {
                wrong.push(format!(
                    "{} ({operation})\n--- Git\n{}\n{}\n--- ours\n{}\n{}",
                    case.what, theirs.0, theirs.1, ours.0, ours.1
                ));
            }
            let nothing_started = ["is an option", "simple", "not there"].iter().any(|part| case.what.contains(part));
            assert!(nothing_started || theirs.0.contains("argument ["), "{}: Git started nothing", case.what);
        }
    }
    assert!(wrong.is_empty(), "{} of {} differ:\n{}", wrong.len(), CASES.len() * 2, wrong.join("\n\n"));
    assert!(!work.join("owned").exists());
}

#[test]
fn a_password_in_the_address_starts_nothing() {
    gated!();
    let scratch = Scratch::new("ssh_program_password");
    let record = scratch.path("record");
    let ssh = script(&scratch.path("ssh"), RECORDER);
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", "ssh://ann:s3cret@example.invalid/a.git"]);
    let git = engine(&[("GIT_SSH", ssh.to_str().unwrap()), ("RECORD", record.to_str().unwrap())]);
    let error = git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err();
    assert_eq!(network_refused(&error).unwrap_or_else(|| panic!("{error:#}")).setting, "remote URL");
    assert!(!format!("{error:#}").contains("s3cret"));
    assert!(!record.exists());
}

/// Git gives them to the program. A .gitmodules of somebody else can hold such an address.
#[test]
fn a_control_character_in_the_name_of_the_server_starts_nothing() {
    gated!();
    let scratch = Scratch::new("ssh_program_control");
    let record = scratch.path("record");
    let ssh = script(&scratch.path("ssh"), RECORDER);
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", "placeholder"]);
    let own_program = engine(&[("GIT_SSH", ssh.to_str().unwrap()), ("RECORD", record.to_str().unwrap())]);
    let addresses = [
        "ssh://exa%0ample.invalid/a",
        "ssh://exa\nmple.invalid/a",
        "exa\nmple.invalid:a",
        "ssh://an%1Bn@example.invalid/a",
        "an\x1bn@example.invalid:a",
        "ssh://example.invalid:%0A22/a",
        "ssh://example.invalid%7F/a",
        "ssh://example%C2%85.invalid/a",
    ];
    for address in addresses {
        run_git(&work, &["config", "remote.origin.url", address]);
        for git in [&own_program, &engine(&[])] {
            let error = git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err();
            let refusal = network_refused(&error).unwrap_or_else(|| panic!("{address:?}: {error:#}"));
            assert_eq!(refusal.setting, "remote URL", "{address:?}");
            assert!(!format!("{error:#}").contains(char::is_control), "{address:?}: {error:#?}");
        }
        assert!(!record.exists(), "{address:?}: a program was started");
    }
}

/// Git gives these to the program too. A current OpenSSH refuses them (the table in ssh-behaviour.md, section 7), an older one
/// or another program may put them into a command. Every other character still goes through.
#[test]
fn a_name_that_a_shell_could_act_on_starts_nothing() {
    gated!();
    let scratch = Scratch::new("ssh_program_signs");
    let record = scratch.path("record");
    let ssh = script(&scratch.path("ssh"), RECORDER);
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", "placeholder"]);
    let kinds: Vec<Git> = ["ssh", "simple", "plink"]
        .iter()
        .map(|kind| {
            let record = record.to_str().unwrap();
            engine(&[("GIT_SSH", ssh.to_str().unwrap()), ("GIT_SSH_VARIANT", kind), ("RECORD", record)])
        })
        .collect();
    let fetch = |git: &Git, address: &str| {
        run_git(&work, &["config", "remote.origin.url", address]);
        let error = git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err();
        let started = std::fs::read_to_string(&record).ok();
        let _ = std::fs::remove_file(&record);
        (error, started)
    };

    let mut refused = vec!["u@-ab:x".to_string(), "ssh://a%3Bb/x".to_string(), "ssh://a%24(b)@h/x".to_string()];
    for sign in "\"$&'();<>\\`{|}".chars() {
        for name in [format!("{sign}ab"), format!("a{sign}b"), format!("ab{sign}")] {
            refused.extend([format!("{name}:x"), format!("ann@{name}:x"), format!("{name}@h.invalid:x")]);
        }
    }
    refused.extend([" ab:x", "a b:x", "ab :x", ",ab:x", "a,b:x", "ab,:x"].map(String::from));
    for address in &refused {
        // (every kind for the first few: the check stands before the kind is looked at)
        for git in kinds.iter().take(if address.starts_with("a;b") || address.contains("%3B") { 3 } else { 1 }) {
            let (error, started) = fetch(git, address);
            let refusal = network_refused(&error).unwrap_or_else(|| panic!("{address:?}: {error:#}"));
            assert_eq!(refusal.setting, "remote URL", "{address:?}");
            assert_eq!(started, None, "{address:?}: a program was started");
        }
    }

    let harmless = "!#%*+-.=?^_~\u{e4}".chars().map(|sign| format!("a{sign}b"));
    let mut names: Vec<String> = harmless.flat_map(|name| [name.clone(), format!("{name}@h.invalid")]).collect();
    names.extend(["_ab", "ab_", "ab-", "a b@h.invalid", "a,b@h.invalid", "a@b@h.invalid"].map(String::from));
    let mut addresses: Vec<(String, String)> = names.into_iter().map(|name| (format!("{name}:x"), name)).collect();
    addresses.push(("ssh://[fe80::1%eth0]/x".to_string(), "fe80::1%eth0".to_string()));
    for (address, name) in addresses {
        let (error, started) = fetch(&kinds[0], &address);
        let started = started.unwrap_or_else(|| panic!("{address:?}: nothing was started: {error:#}"));
        assert!(started.contains(&format!("argument [{name}]\n")), "{address:?}: {started}");
    }
}

#[test]
fn settings_that_libssh2_can_follow_start_no_program() {
    gated!();
    let scratch = Scratch::new("ssh_program_none");
    let record = scratch.path("record");
    let tools = scratch.path("tools");
    script(&tools.join("ssh"), RECORDER);
    let work = scratch.work("work");
    let path = path_with(&tools);
    let variables = [("PATH", path.as_str()), ("RECORD", record.to_str().unwrap())];
    let fetch = |address: &str, config: &str| {
        reset_ssh_config(config);
        let _ = run_git(&work, &["config", "remote.origin.url", address]);
        let git = engine(&variables);
        git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err()
    };
    run_git(&work, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
    // (nobody listens on port 1)
    for config in [
        "",
        "Host *\n  User ann\n  IdentityFile ~/none\n  IdentitiesOnly yes\n",
        "Host work\n  HostName 127.0.0.1\n  Port 1\n  StrictHostKeyChecking no\n",
        "Host elsewhere\n  ProxyJump bastion.example.invalid\n",
        "Match host elsewhere exec \"true\"\n  ProxyCommand none-such\n",
        "Host *\n  ServerAliveInterval 5\n  Compression yes\n  ControlMaster auto\n  ControlPath ~/c-%C\n",
    ] {
        for address in ["ssh://ann@127.0.0.1:1/a.git", "ssh://ann@work/a.git"] {
            if address.contains("work") && !config.contains("Host work") {
                continue;
            }
            let error = fetch(address, config);
            assert!(!record.exists(), "{config:?} started the program: {error:#}");
        }
    }
    // the same place notices one that has to start it
    fetch("ssh://ann@127.0.0.1:1/a.git", "Host *\n  ProxyJump bastion.example.invalid\n");
    assert!(record.exists());
    reset_ssh_config("");
}

/// A security key, and a key with a certificate beside it: the person's ssh uses them. Without an ssh they are refused by
/// name, but only when their turn comes.
#[test]
fn a_key_only_openssh_can_use_starts_the_program() {
    gated!();
    let scratch = Scratch::new("ssh_program_keys");
    let record = scratch.path("record");
    let (tools, empty) = (scratch.path("tools"), scratch.path("empty"));
    script(&tools.join("ssh"), RECORDER);
    std::fs::create_dir_all(&empty).unwrap();
    let work = scratch.work("work");
    let port = init().servers.ssh_ed25519.port;
    run_git(&work, &["remote", "add", "origin", &format!("ssh://git@127.0.0.1:{port}/none.git")]);
    let (token, certified, plain) = (scratch.path("id_token"), scratch.path("id_certified"), scratch.path("id_plain"));
    let keys = &init().servers.keys;
    for key in [&token, &certified, &plain] {
        std::fs::copy(&keys.ed25519, key).unwrap();
    }
    std::fs::write(scratch.path("id_token.pub"), "sk-ssh-ed25519@openssh.com AAAA test\n").unwrap();
    std::fs::write(scratch.path("id_certified-cert.pub"), "ssh-ed25519-cert-v01@openssh.com AAAA test\n").unwrap();
    let known = scratch.path("known_hosts");
    std::fs::write(&known, format!("[127.0.0.1]:{port} {}\n", init().servers.host_public_key(false))).unwrap();
    let path = path_with(&tools);
    let fetch = |path: &str, files: &[&PathBuf], profile: Option<&PathBuf>| {
        let lines: String = files.iter().map(|file| format!("  IdentityFile \"{}\"\n", file.display())).collect();
        let known = known.display();
        reset_ssh_config(&format!("Host *\n  IdentitiesOnly yes\n  UserKnownHostsFile \"{known}\"\n{lines}"));
        let git = engine(&[("PATH", path), ("RECORD", record.to_str().unwrap()), ("SSH_AUTH_SOCK", "")]);
        let profile = profile.map(|key| sgd_core::GitAuthentication {
            kind: sgd_core::GitAuthenticationKind::OpenSshKey,
            key_path: Some(key.to_str().unwrap().into()),
            client_path: None,
        });
        let location = git.open(&work).unwrap();
        let error = match &profile {
            Some(profile) => git.check_remote(&location, "origin", &Cancel::new(), Some(profile)).unwrap_err(),
            None => git.fetch(&location, &Cancel::new(), None).unwrap_err(),
        };
        let started = std::fs::read_to_string(&record).unwrap_or_default();
        let _ = std::fs::remove_file(&record);
        (started, error)
    };
    for (key, setting) in [(&token, "IdentityFile (security key)"), (&certified, "CertificateFile")] {
        for (files, profile) in [(&[key][..], None), (&[&plain, key], None), (&[&plain], Some(key))] {
            let (started, error) = fetch(&path, files, profile);
            assert!(started.contains("argument [git@127.0.0.1]"), "{setting}: {started} {error:#}");
            let names_it = started.contains(&format!("argument [{}]", key.display()));
            assert_eq!(names_it, profile.is_some(), "ssh reads its own settings: {started}");
        }
        let (_, error) = fetch(empty.to_str().unwrap(), &[key], None);
        assert_eq!(network_refused(&error).unwrap_or_else(|| panic!("{error:#}")).setting, setting);
        // the server takes the first key: the other one is never needed
        let (_, error) = fetch(empty.to_str().unwrap(), &[&plain, key], None);
        assert!(network_refused(&error).is_none(), "{error:#}");
    }
    let (started, error) = fetch(&path, &[&plain], None);
    assert_eq!(started, "", "{error:#}");
    reset_ssh_config("");
}

#[test]
fn without_an_ssh_a_setting_only_openssh_reads_is_refused_by_name() {
    gated!();
    let scratch = Scratch::new("ssh_program_missing");
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", "ssh://ann@127.0.0.1:1/a.git"]);
    reset_ssh_config("Host *\n  ProxyJump bastion.example.invalid\n");
    let empty = scratch.path("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let git = engine(&[("PATH", empty.to_str().unwrap())]);
    let error = git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err();
    assert_eq!(network_refused(&error).unwrap_or_else(|| panic!("{error:#}")).setting, "ProxyJump");
    reset_ssh_config("");
}

// ---- through a real OpenSSH ----------------------------------------------------------------------------------------

/// The machine's OpenSSH behind a script called `ssh` that gives it a configuration of its own: nothing of the person's
/// `~/.ssh` is read. The script writes its process number down.
struct Client {
    folder: PathBuf,
    program: PathBuf,
}

impl Client {
    fn new(root: &Path, more: &str) -> Client {
        let servers = &init().servers;
        let folder = root.join("client");
        let known = folder.join("known_hosts");
        let port = servers.ssh_ed25519.port;
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&known, format!("[127.0.0.1]:{port} {}\n", servers.host_public_key(false))).unwrap();
        let config = folder.join("config");
        // (every IdentityFile counts: a test that names a key offers only that one)
        let key = if more.contains("IdentityFile") {
            String::new()
        } else {
            format!("  IdentityFile \"{}\"\n", servers.keys.ed25519.display())
        };
        let text = format!(
            "{more}\nHost *\n{key}  IdentitiesOnly yes\n  IdentityAgent none\n  UserKnownHostsFile \"{}\"\n  \
             GlobalKnownHostsFile /dev/null\n  StrictHostKeyChecking yes\n  BatchMode yes\n",
            known.display()
        );
        std::fs::write(&config, text).unwrap();
        let real = harness::no_ssh::real_ssh().expect("NOT RUN: this test needs an OpenSSH client");
        let text = format!(
            "#!/bin/sh\necho $$ >> '{}'\nexec '{}' -F '{}' \"$@\"\n",
            folder.join("pids").display(),
            real.display(),
            config.display()
        );
        let program = script(&folder.join("ssh"), &text);
        Client { folder, program }
    }

    fn engine(&self) -> Git {
        engine(&[("PATH", &path_with(&self.folder))])
    }

    fn started(&self) -> Vec<u32> {
        let text = std::fs::read_to_string(self.folder.join("pids")).unwrap_or_default();
        text.lines().map(|line| line.parse().unwrap()).collect()
    }

    /// Git with this client, for the other twin.
    fn git(&self, folder: &Path, arguments: &[&str]) {
        let output = oracle_command(folder).args(arguments).env("GIT_SSH", &self.program).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }
}

/// The state of a process as `ps` names it (`S`, `Z` for one that has ended and nobody took note of ...); None: there is
/// none. (No `/proc`: macOS has none, and the tests would then see nothing run, or everything end.)
fn state_of(process: u32) -> Option<String> {
    let output = std::process::Command::new("ps").args(["-o", "stat=", "-p", &process.to_string()]).output().unwrap();
    let state = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!state.is_empty()).then_some(state)
}

fn is_running(process: u32) -> bool {
    state_of(process).is_some_and(|state| !state.starts_with('Z'))
}

#[test]
fn a_running_and_an_ended_process_are_told_apart() {
    assert!(is_running(std::process::id()));
    let mut child = std::process::Command::new("sleep").arg("60").spawn().unwrap();
    assert!(is_running(child.id()));
    child.kill().unwrap();
    assert!(all_end(&[child.id()]));
    assert!(state_of(child.id()).is_some(), "it is in the list until somebody takes note");
    child.wait().unwrap();
    assert_eq!(state_of(child.id()), None);
}

fn fetch_head(work: &Path) -> String {
    std::fs::read_to_string(work.join(".git/FETCH_HEAD")).unwrap()
}

fn references(repo: &Path) -> String {
    run_git(repo, &["for-each-ref", "--format=%(refname) %(objectname) %(symref)"])
}

/// A bare repository on the SSH server with some history, and the folder it was pushed from.
fn served(scratch: &Scratch, name: &str) -> (PathBuf, PathBuf, String) {
    let server = &init().servers.ssh_ed25519;
    let bare = server.bare(name);
    let source = scratch.work("source");
    harness::commit_bulk(&source, "bulk", 40, 20_000, "bulk");
    run_git(&source, &["branch", "other"]);
    run_git(&source, &["tag", "v1"]);
    run_git(&source, &["push", "--quiet", bare.to_str().unwrap(), "main", "other", "v1"]);
    (bare, source, format!("ssh://git@127.0.0.1:{}/{name}.git", server.port))
}

#[test]
fn a_clone_a_fetch_and_a_push_through_openssh_end_as_with_git() {
    gated!();
    // each a setting of ssh_config that the engine cannot follow itself, and what the client is given for it
    let python = &init().python;
    let relay = "import socket,sys,threading,os\ns=socket.create_connection((sys.argv[1],int(sys.argv[2])))\ndef up():\n while True:\n  \
                 d=os.read(0,65536)\n  if not d: break\n  s.sendall(d)\n s.shutdown(1)\nthreading.Thread(target=up,daemon=True).start()\n\
                 while True:\n d=s.recv(65536)\n if not d: break\n os.write(1,d)\n";
    for (index, what) in ["ProxyCommand", "Match exec"].into_iter().enumerate() {
        let scratch = Scratch::new(&format!("ssh_program_openssh_{index}"));
        let relay_file = scratch.path("relay.py");
        std::fs::write(&relay_file, relay).unwrap();
        let setting = match what {
            "ProxyCommand" => format!("Host *\n  ProxyCommand '{python}' -I '{}' %h %p\n", relay_file.display()),
            _ => "Match exec \"true\"\n  Compression yes\n".to_string(),
        };
        reset_ssh_config(&setting);
        let client = Client::new(&scratch.dir, &setting);
        let (bare, source, address) = served(&scratch, &format!("program-{index}"));
        let git = client.engine();
        let (theirs, ours) = (scratch.path("theirs"), scratch.path("ours"));
        client.git(&scratch.path("source"), &["clone", "--quiet", &address, theirs.to_str().unwrap()]);
        let by_git = client.started().len();
        git.clone_repository(&address, &ours, &Cancel::new(), None).unwrap_or_else(|error| panic!("{what}: {error:#}"));
        assert!(client.started().len() > by_git, "{what}: the program was not started");
        assert_eq!(references(&ours), references(&theirs), "{what}: clone");
        assert_eq!(run_git(&ours, &["status", "--porcelain"]), "");

        commit(&source, "more.txt", "more\n", "more");
        run_git(&source, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
        client.git(&theirs, &["fetch", "--quiet"]);
        let location = git.open(&ours).unwrap();
        git.fetch(&location, &Cancel::new(), None).unwrap_or_else(|error| panic!("{what}: {error:#}"));
        assert_eq!(references(&ours), references(&theirs), "{what}: fetch");

        assert_eq!(fetch_head(&ours), fetch_head(&theirs), "{what}: FETCH_HEAD");

        run_git(&ours, &["switch", "--quiet", "--no-track", "-c", "mine", "origin/main"]);
        let tip = commit(&ours, "mine.txt", "mine\n", "mine");
        // (with followTags the list and the push are one run of the program)
        run_git(&ours, &["config", "push.followTags", "true"]);
        run_git(&ours, &["tag", "-a", "-m", "followed", "followed"]);
        let runs = client.started().len();
        git.push(&location, "mine", Some("origin"), None).unwrap_or_else(|error| panic!("{what}: {error:#}"));
        assert_eq!(client.started().len() - runs, 1, "{what}: runs of the program for a push");
        assert_eq!(run_git(&bare, &["rev-parse", "mine"]).trim(), tip.trim(), "{what}: push");
        run_git(&bare, &["rev-parse", "--verify", "refs/tags/followed"]);
        run_git(&ours, &["fsck", "--strict"]);
        assert!(client.started().iter().all(|process| !is_running(*process)), "{what}: a program was left behind");
    }
    reset_ssh_config("");
}

/// The large files are asked for as the account that the commits are pushed as: where the built-in connection signed in with a
/// key file, the program that asks for their sign-in is offered that one first.
#[test]
fn the_key_file_that_signed_in_is_the_first_one_for_large_files() {
    gated!();
    if harness::pageant_is_running() {
        println!("NOT RUN: a Pageant window exists");
        return;
    }
    let scratch = Scratch::new("ssh_program_lfs_key");
    let servers = &init().servers;
    let (port, key) = (servers.ssh_ed25519.port, servers.keys.ed25519.display().to_string());
    reset_ssh_config(&format!("Host *\n  IdentityFile \"{key}\"\n  IdentitiesOnly yes\n"));
    let known = init().root.join("home").join(".ssh").join("known_hosts");
    std::fs::write(&known, format!("[127.0.0.1]:{port} {}\n", servers.host_public_key(false))).unwrap();
    // (it connects to nothing: it writes down what it is given)
    let folder = scratch.path("bin");
    script(&folder.join("ssh"), RECORDER);
    let record = scratch.path("record");
    let git = engine(&[("PATH", folder.to_str().unwrap()), ("RECORD", record.to_str().unwrap()), ("KNOWS_G", "1")]);
    let (bare, _, address) = served(&scratch, "lfs-key");
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", &address]);
    let pointer = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize 5\n", "a".repeat(64));
    commit(&work, ".gitattributes", "*.bin filter=lfs -text\n", "attributes");
    commit(&work, "a.bin", &pointer, "a large file");
    run_git(&work, &["branch", "-M", "large"]);
    let error = git.push(&git.open(&work).unwrap(), "large", Some("origin"), None).unwrap_err();
    let _ = std::fs::remove_file(&known);
    reset_ssh_config("");
    assert!(format!("{error:#}").contains("words of the program"), "{error:#}");
    let said = std::fs::read_to_string(&record).unwrap();
    let asked = said.split("end\n").find(|call| call.contains("git-lfs-authenticate")).expect(&said);
    let arguments: Vec<&str> = asked.lines().filter_map(|line| line.strip_prefix("argument ")).collect();
    assert_eq!(arguments[..2], ["[-i]", &format!("[{key}]")], "{asked}");
    assert!(!asked.contains("IdentitiesOnly"), "{asked}");
    assert!(asked.contains("[git-lfs-authenticate /lfs-key.git upload]"), "{asked}");
    assert_eq!(run_git(&bare, &["for-each-ref", "refs/heads/large"]), "");
}

/// The built-in connection asks the server for the path that Git asks for, byte for byte. (Git goes through OpenSSH.)
#[test]
fn the_built_in_connection_asks_for_the_path_git_asks_for() {
    gated!();
    if harness::pageant_is_running() {
        println!("NOT RUN: a Pageant window exists");
        return;
    }
    let scratch = Scratch::new("ssh_program_paths");
    let servers = &init().servers;
    let port = servers.ssh_ed25519.port;
    let alias = format!("Host work wo.rk\n  HostName 127.0.0.1\n  Port {port}\n  User git\n");
    let client = Client::new(&scratch.dir, &alias);
    reset_ssh_config(&format!(
        "{alias}Host *\n  IdentityFile \"{}\"\n  IdentitiesOnly yes\n",
        servers.keys.ed25519.display()
    ));
    let known = init().root.join("home").join(".ssh").join("known_hosts");
    let line = format!("[127.0.0.1]:{port} {}\n", servers.host_public_key(false));
    std::fs::write(&known, line).unwrap();
    // (no ssh to find: what is asked is asked by the built-in connection)
    let empty = scratch.path("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let git = engine(&[("PATH", empty.to_str().unwrap())]);
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", "placeholder"]);
    let long = |path: &str| format!("ssh://git@127.0.0.1:{port}/{path}");
    let mut addresses: Vec<String> = [
        "a.git",
        "a%20b",
        "a b",
        "a?b",
        "a%3Fb",
        "a#b",
        "a%23b?c",
        "a%25b",
        "a%b",
        "a+b",
        "a%2Fb",
        "/a",
        "~/a",
        "~ann/a",
        "~ann/a?b",
        "caf%C3%A9",
        "it's!",
        "a\\b",
        "a:b@c",
    ]
    .iter()
    .map(|path| long(path))
    .collect();
    addresses.extend(
        [
            "work:a/b",
            "work:a?b",
            "work:a%20b",
            "work:a b",
            "work:/a",
            "work:/a#b",
            "work:~ann/a",
            "work:~/a?b",
            "git@work:a/b",
            "ssh://work/a?b",
            "ssh://wo%2Erk/a",
            "ssh://[work]/a",
        ]
        .map(String::from),
    );
    let mut wrong = Vec::new();
    for address in &addresses {
        run_git(&work, &["config", "remote.origin.url", address]);
        let asked = |since: usize| -> Vec<String> {
            let lines = servers.ssh_ed25519.log_lines();
            lines.into_iter().skip(since).filter(|line| line.starts_with("exec ")).collect()
        };
        let since = servers.ssh_ed25519.log_lines().len();
        let mut command = oracle_command(&work);
        command.args(["fetch", "origin"]).env("PATH", path_with(&client.folder)).env("GIT_SSH", &client.program);
        command.output().unwrap();
        let theirs = asked(since);
        let since = servers.ssh_ed25519.log_lines().len();
        let error = git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err();
        let ours = asked(since);
        if theirs.len() != 1 || theirs != ours {
            wrong.push(format!("{address}: Git {theirs:?}, ours {ours:?}: {error:#}"));
        }
    }
    let _ = std::fs::remove_file(&known);
    reset_ssh_config("");
    assert!(wrong.is_empty(), "{} of {} wrong:\n{}", wrong.len(), addresses.len(), wrong.join("\n"));
}

#[test]
fn what_the_server_says_is_in_the_error_without_control_characters() {
    gated!();
    let scratch = Scratch::new("ssh_program_words");
    let ssh = script(
        &scratch.path("ssh"),
        "#!/bin/sh\nprintf '\\033[31mred\\033[0m \\033]0;title\\007alert\\007 \\342\\200\\256turned\\r\\nsecond line' >&2\nexit 255\n",
    );
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", PLAIN]);
    let git = engine(&[("GIT_SSH", ssh.to_str().unwrap())]);
    let error = git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err();
    assert_eq!(
        error.to_string(),
        "red alert turned\nsecond line\nfatal: Could not read from remote repository.\n\nThe SSH connection ended too early. \
         Check the remote's address, and that the server lets your key or account use this repository."
    );
}

/// No helper and no terminal: a question of the program fails the operation, and nothing is sent for an answer.
#[test]
fn a_question_nobody_can_answer_fails_and_sends_nothing() {
    gated!();
    let scratch = Scratch::new("ssh_program_questions");
    let server = harness::ssh_backend("ssh-program-questions", &["--password", "secret"]);
    let work = scratch.work("work");
    let log = || std::fs::read_to_string(&server.log).unwrap_or_default();
    run_git(&work, &["remote", "add", "origin", &format!("ssh://git@127.0.0.1:{}/a.git", server.port)]);
    let ask = "Host *\n  BatchMode no\n  StrictHostKeyChecking ask\n";
    let trusted = format!("{ask}  HostKeyAlias [127.0.0.1]:{}\n", init().servers.ssh_ed25519.port);
    let locked = format!(
        "{trusted}  PreferredAuthentications publickey\n  IdentityFile \"{}\"\n",
        init().servers.keys.encrypted.display()
    );
    let by_password = format!("{trusted}  PreferredAuthentications password,keyboard-interactive\n");
    for (what, settings, words) in [
        ("an unknown host key", ask, "Host key verification failed"),
        ("a password", by_password.as_str(), "Permission denied"),
        ("a passphrase", locked.as_str(), "Permission denied"),
    ] {
        let client = Client::new(&scratch.path(what), settings);
        let git = engine(&[("GIT_SSH", client.program.to_str().unwrap()), ("DISPLAY", ""), ("SSH_ASKPASS", "")]);
        let location = git.open(&work).unwrap();
        for operation in ["fetch", "push"] {
            let since = Instant::now();
            let error = match operation {
                "fetch" => git.fetch(&location, &Cancel::new(), None),
                _ => git.push(&location, "main", Some("origin"), None),
            }
            .unwrap_err();
            let said = format!("{error:#}");
            assert!(said.contains(words) && said.contains("cannot pass on questions"), "{what} ({operation}): {said}");
            assert!(since.elapsed() < Duration::from_secs(20), "{what} ({operation}): {:?}", since.elapsed());
        }
        let known = std::fs::read_to_string(client.folder.join("known_hosts")).unwrap();
        assert_eq!(known.lines().count(), 1, "{what}: a host key was accepted");
        assert!(client.started().iter().all(|process| !is_running(*process)), "{what}: a program was left behind");
    }
    let log = log();
    assert!(!["password ", "interactive ", "answer "].iter().any(|word| log.contains(word)), "{log}");
}

/// A program that serves this machine's repositories and then does what `$END` says.
const LOCAL: &str = "#!/bin/sh\nfor argument; do last=$argument; done\neval \"$last\"\neval \"$END\"\n";

/// Whether one of Git's files in `folder` holds the private address libgit2 is given.
fn mentions_the_private_address(folder: &Path) -> Option<PathBuf> {
    std::fs::read_dir(folder).unwrap().flatten().map(|entry| entry.path()).find_map(|path| {
        if path.is_dir() {
            return mentions_the_private_address(&path);
        }
        let bytes = std::fs::read(&path).unwrap();
        bytes.windows(15).any(|part| part == b"sgd-ssh-program").then_some(path)
    })
}

#[test]
fn a_program_that_ends_with_an_error_after_the_transfer_counts_as_in_git() {
    gated!();
    let scratch = Scratch::new("ssh_program_exit");
    let program = script(&scratch.path("ssh"), LOCAL);
    let source = scratch.work("source");
    let bare = scratch.path("served.git");
    run_git(&scratch.dir, &["clone", "--quiet", "--bare", source.to_str().unwrap(), bare.to_str().unwrap()]);
    let address = format!("ssh://git@example.invalid{}", bare.display());
    let mut twins = Vec::new();
    for name in ["theirs", "ours"] {
        let work = scratch.path(name);
        run_git(&scratch.dir, &["clone", "--quiet", bare.to_str().unwrap(), work.to_str().unwrap()]);
        run_git(&work, &["remote", "set-url", "origin", &address]);
        run_git(&work, &["config", "protocol.version", "0"]);
        twins.push(work);
    }
    let end = |code: &str| [("GIT_SSH", program.to_str().unwrap().to_string()), ("END", format!("exit {code}"))];
    let theirs = |code: &str, arguments: &[&str]| {
        let output = oracle_command(&twins[0]).args(arguments).envs(end(code)).output().unwrap();
        assert!(!String::from_utf8_lossy(&output.stderr).contains("cannot"), "{output:?}");
        output.status.success()
    };
    let git = |code: &str| {
        let variables = end(code);
        engine(&variables.iter().map(|(name, value)| (*name, value.as_str())).collect::<Vec<_>>())
    };
    let location = git("0").open(&twins[1]).unwrap();
    let left = |work: &Path| {
        let head = fetch_head(work);
        let logs = run_git(work, &["log", "-g", "--all", "--format=%gd %H %gs"]);
        // (`log -g --all` puts the references in the order of their seconds; within one, `%gd` numbers the lines)
        let logs = logs.replace(work.to_str().unwrap(), "?");
        let mut logs: Vec<String> = logs.lines().map(str::to_string).collect();
        logs.sort();
        (references(work), head, logs)
    };
    let check = |what: &str, code: &str, arguments: &[&str], ours: &dyn Fn(&Git) -> anyhow::Result<()>| {
        let succeeded = theirs(code, arguments);
        let result = ours(&git(code));
        assert_eq!(result.is_ok(), succeeded, "{what}: {result:?}");
        assert_eq!(left(&twins[1]), left(&twins[0]), "{what}");
        for folder in [&twins[1], &bare] {
            assert_eq!(mentions_the_private_address(folder), None, "{what}");
        }
        let text = result.map_or_else(|error| format!("{error:#}"), |()| String::new());
        assert!(!text.contains("sgd-ssh-program"), "{what}: {text}");
        text
    };
    let fetch = |git: &Git| git.fetch(&location, &Cancel::new(), None).map(|_| ());
    check("nothing to fetch", "3", &["fetch", "origin"], &fetch);
    commit(&source, "more.txt", "more\n", "more");
    run_git(&source, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let said = check("a commit to fetch", "3", &["fetch", "origin"], &fetch);
    assert!(said.contains("ended with exit code 3"), "{said}");
    check("the same, and no error", "0", &["fetch", "origin"], &fetch);
    run_git(&bare, &["branch", "again", "main"]);
    check("a new name for a known commit", "3", &["fetch", "origin"], &fetch);
    for work in &twins {
        run_git(work, &["branch", "--no-track", "mine", "origin/main"]);
    }
    let push = |git: &Git| git.push(&location, "mine", Some("origin"), None).map(|_| ());
    let said = check("a push", "3", &["push", "origin", "mine"], &push);
    assert!(said.contains("failed to push some refs") && said.contains("took the update"), "{said}");
    run_git(&bare, &["update-ref", "-d", "refs/heads/mine"]);
    check("a push without an error", "0", &["push", "origin", "mine"], &push);

    // One that stays after the transfer is not waited for (Git does) and ended; that is no error of the operation.
    commit(&source, "stays.txt", "stays\n", "stays");
    run_git(&source, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let git_that_stays = engine(&[("GIT_SSH", program.to_str().unwrap()), ("END", "exec sleep 120")]);
    let since = Instant::now();
    fetch(&git_that_stays).unwrap_or_else(|error| panic!("{error:#}"));
    assert!(since.elapsed() < Duration::from_secs(60), "{:?}", since.elapsed());
    assert_eq!(run_git(&twins[1], &["rev-parse", "origin/main"]), run_git(&source, &["rev-parse", "main"]));

    let folder = scratch.path("cloned");
    let error = git("3").clone_repository(&address, &folder, &Cancel::new(), None).unwrap_err();
    assert!(format!("{error:#}").contains("fatal: remote transport reported error"), "{error:#}");
    assert!(!folder.exists());
    git("0").clone_repository(&address, &folder, &Cancel::new(), None).unwrap();
    assert_eq!(mentions_the_private_address(&folder), None);
}

/// Each twin pushes to a server of its own: on a shared one the second push would find everything up to date.
#[test]
fn after_a_push_whose_program_ends_with_an_error_the_tracking_branch_is_as_git_leaves_it() {
    gated!();
    let scratch = Scratch::new("ssh_program_push_exit");
    let program = script(&scratch.path("ssh"), LOCAL);
    let source = scratch.work("source");
    let twin = |name: &str| {
        let (work, bare) = (scratch.path(name), scratch.path(&format!("{name}.git")));
        run_git(&scratch.dir, &["clone", "--quiet", "--bare", source.to_str().unwrap(), bare.to_str().unwrap()]);
        run_git(&scratch.dir, &["clone", "--quiet", bare.to_str().unwrap(), work.to_str().unwrap()]);
        let address = format!("ssh://git@example.invalid{}", bare.display());
        run_git(&work, &["remote", "set-url", "origin", &address]);
        run_git(&work, &["config", "protocol.version", "0"]);
        run_git(&work, &["branch", "--no-track", "mine", "origin/main"]);
        (work, bare)
    };
    let (theirs, ours) = (twin("theirs"), twin("ours"));
    let tracking = |work: &Path| {
        let logs = run_git(work, &["log", "-g", "--format=%H %gs", "origin/mine", "--"]);
        (run_git(work, &["rev-parse", "origin/mine"]), logs)
    };
    let push = |what: &str, code: &str| {
        let end = format!("exit {code}");
        let variables = [("GIT_SSH", program.to_str().unwrap()), ("END", end.as_str())];
        let output = oracle_command(&theirs.0).args(["push", "origin", "mine"]).envs(variables).output().unwrap();
        let git = engine(&variables);
        let result = git.push(&git.open(&ours.0).unwrap(), "mine", Some("origin"), None);
        assert_eq!(result.is_ok(), output.status.success(), "{what}: {result:?} {output:?}");
        assert_eq!(result.is_ok(), code == "0", "{what}");
        assert_eq!(references(&ours.1), references(&theirs.1), "{what}: the server");
        assert_eq!(references(&ours.0), references(&theirs.0), "{what}: the references");
        assert_eq!(tracking(&ours.0), tracking(&theirs.0), "{what}: origin/mine");
    };
    let tip = |repo: &Path, name: &str| run_git(repo, &["rev-parse", name]);
    // (the same commit in both, whatever the clock says)
    let dated = |work: &Path, name: &str| {
        std::fs::write(work.join(format!("{name}.txt")), format!("{name}\n")).unwrap();
        run_git(work, &["add", "-A"]);
        let dates = [("GIT_AUTHOR_DATE", "1767225600 +0000"), ("GIT_COMMITTER_DATE", "1767225600 +0000")];
        let output = oracle_command(work).args(["commit", "--quiet", "-m", name]).envs(dates).output().unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    push("a new branch", "3");
    assert_eq!(tip(&ours.0, "origin/mine"), tip(&ours.1, "mine"));
    for work in [&theirs.0, &ours.0] {
        run_git(work, &["switch", "--quiet", "mine"]);
        dated(work, "mine");
    }
    push("a commit more", "3");
    assert_eq!(tip(&ours.0, "origin/mine"), tip(&ours.0, "mine"), "the server took it, and origin/mine says so");
    push("nothing more", "3");
    push("nothing more, and no error", "0");
    // the server refuses it: nothing moves on either side
    let before = tip(&ours.0, "origin/mine");
    for (work, bare) in [&theirs, &ours] {
        run_git(bare, &["config", "receive.denyNonFastForwards", "true"]);
        run_git(bare, &["update-ref", "refs/heads/mine", "main"]);
        script(&bare.join("hooks/update"), "#!/bin/sh\nexit 1\n");
        dated(work, "again");
    }
    push("a push the server refuses", "3");
    assert_eq!(tip(&ours.0, "origin/mine"), before);
}

/// Ends what a test left running on purpose, also when the test fails.
struct Leftover(u32);

impl Drop for Leftover {
    fn drop(&mut self) {
        let _ = std::process::Command::new("kill").arg(self.0.to_string()).status();
    }
}

#[test]
fn a_shared_master_connection_is_not_waited_for_and_outlives_the_operation() {
    gated!();
    // (a socket's path has little room)
    let scratch = Scratch::new("ssh_master");
    let socket = scratch.path("m");
    let setting =
        format!("Host *\n  ControlMaster auto\n  ControlPersist 120\n  ControlPath \"{}\"\n", socket.display());
    let client = Client::new(&scratch.dir, &setting);
    let (bare, source, address) = served(&scratch, "program-master");
    let master = || {
        let output = std::process::Command::new(&client.program).args(["-O", "check", "127.0.0.1"]).output().unwrap();
        let said = String::from_utf8_lossy(&output.stderr).into_owned();
        let digits: String = said.chars().filter(char::is_ascii_digit).collect();
        digits.parse::<u32>().unwrap_or_else(|_| panic!("no master runs: {said}"))
    };
    let git = engine(&[("GIT_SSH", client.program.to_str().unwrap())]);
    // (OpenSSH 8.9 lets go of the error output when its master goes to the background, others are known to keep it: the next
    // test has a process that does)
    let in_time = |what: &str, body: &dyn Fn()| {
        let since = Instant::now();
        body();
        assert!(since.elapsed() < Duration::from_secs(60), "{what}: {:?}", since.elapsed());
    };
    let ours = scratch.path("ours");
    in_time("the clone that starts the master", &|| {
        git.clone_repository(&address, &ours, &Cancel::new(), None).unwrap_or_else(|error| panic!("{error:#}"));
    });
    let process = master();
    let _leftover = Leftover(process);
    assert!(!client.started().contains(&process), "the master is not a process of its own");
    let still = |what: &str| {
        assert_eq!(master(), process, "{what}: another master");
        assert!(is_running(process), "{what}: the master was ended");
    };

    commit(&source, "more.txt", "more\n", "more");
    run_git(&source, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let location = git.open(&ours).unwrap();
    in_time("a fetch", &|| {
        git.fetch(&location, &Cancel::new(), None).map(drop).unwrap_or_else(|error| panic!("{error:#}"));
    });
    still("a fetch");
    assert_eq!(run_git(&ours, &["rev-parse", "origin/main"]), run_git(&source, &["rev-parse", "main"]));
    in_time("a push", &|| {
        run_git(&ours, &["branch", "--no-track", "mine", "origin/main"]);
        git.push(&location, "mine", Some("origin"), None).map(drop).unwrap_or_else(|error| panic!("{error:#}"));
    });
    still("a push");
    in_time("an error", &|| {
        let nowhere = address.replace("program-master", "program-none");
        let error = git.clone_repository(&nowhere, &scratch.path("none"), &Cancel::new(), None).unwrap_err();
        assert!(format!("{error:#}").contains("fatal: "), "{error:#}");
    });
    still("an error");
    in_time("cancel", &|| {
        let cancel = Cancel::new();
        // (not before the program runs: its session through the master is open by then)
        let before = client.started().len();
        let stop = |progress: sgd_core::Progress| {
            if progress.phase != sgd_core::Progress::CONNECTING {
                cancel.cancel();
            }
        };
        let stopped = scratch.path("stopped");
        let error = git.clone_repository_with_progress(&address, &stopped, Some(&stop), &cancel, None).unwrap_err();
        assert!(client.started().len() > before);
        assert!(is_cancelled(&error), "{error:#}");
    });
    still("cancel");
    assert!(all_end(&client.started()), "a program was left behind");
}

/// Another session of the person through the operation's own ssh, which is the master (`ControlMaster yes`).
struct Session(std::process::Child);

impl Session {
    fn open(program: &Path, socket: &Path, repository: &str) -> Session {
        use std::io::Read;
        let until = Instant::now() + Duration::from_secs(20);
        while !socket.exists() {
            assert!(Instant::now() < until, "the program made no master connection");
            std::thread::sleep(Duration::from_millis(10));
        }
        // (OpenSSH listens before the file has its name: one at which nobody does was left by an ssh that ended before)
        if let Err(error) = std::os::unix::net::UnixStream::connect(socket) {
            panic!("the file of a socket is there, and nobody listens: {error}");
        }
        let mut child = std::process::Command::new(program)
            .args(["-o", "ControlMaster=no", "git@127.0.0.1", &format!("git-upload-pack '/{repository}.git'")])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child.stdout.as_mut().unwrap().read_exact(&mut [0; 4]).unwrap(); // the server answers
        Session(child)
    }

    /// Ends as a session does whose connection was there to the end.
    fn end(mut self) -> bool {
        use std::io::{Read, Write};
        let was_open = self.0.try_wait().unwrap().is_none();
        let said_goodbye = self.0.stdin.take().unwrap().write_all(b"0000").is_ok();
        let _ = self.0.stdout.take().unwrap().read_to_end(&mut Vec::new());
        was_open && said_goodbye && self.0.wait().unwrap().success()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// An operation that is given where to report its progress.
type Operation<'a> = &'a dyn Fn(&dyn Fn(sgd_core::Progress)) -> anyhow::Result<()>;

#[test]
fn an_ssh_that_other_sessions_go_through_is_left_to_them() {
    gated!();
    eprintln!(); // (the lines of the probe begin at the start of a line)
    let scratch = Scratch::new("ssh_shared");
    let socket = scratch.path("m");
    let client =
        Client::new(&scratch.dir, &format!("Host *\n  ControlMaster yes\n  ControlPath \"{}\"\n", socket.display()));
    let (bare, source, address) = served(&scratch, "program-shared");
    let git = engine(&[("GIT_SSH", client.program.to_str().unwrap())]);
    let ours = scratch.path("ours");
    // While this file is there the server keeps every session open: the operation's own one, and its ssh with it, is not over
    // before the test has done what it needs them for.
    let hold = bare.join("hold");
    // runs `operation` with another session opened through its ssh at the first progress it reports with that one running; gives its result,
    // that session and the number of the ssh
    let shared = |operation: Operation<'_>| {
        let other = std::cell::RefCell::new(None);
        let before = client.started().len();
        std::fs::write(&hold, "").unwrap();
        let report = |_: sgd_core::Progress| {
            // (some reports come before the ssh runs: waiting for it there would hold it up)
            if socket.exists() && other.borrow().is_none() {
                *other.borrow_mut() = Some(Session::open(&client.program, &socket, "program-shared"));
            }
        };
        let since = Instant::now();
        let result = operation(&report);
        std::fs::remove_file(&hold).unwrap();
        assert!(since.elapsed() < Duration::from_secs(60), "{:?}", since.elapsed());
        (result, other.into_inner().expect("nothing was reported"), client.started()[before])
    };
    let left_alone = |what: &str, operation: Operation<'_>| {
        let (result, other, process) = shared(operation);
        result.unwrap_or_else(|error| panic!("{what}: {error:#}"));
        assert!(is_running(process), "{what}: the ssh of the other session was ended");
        assert!(other.end(), "{what}: the other session lost its connection");
        assert!(all_end(&[process]), "{what}: the ssh stays without a session");
        std::thread::sleep(Duration::from_millis(30)); // (the line of the app first)
        eprintln!("SSHASK | end of the case | {what} | the file of its socket is there: {}", socket.exists());
        assert!(!socket.exists(), "{what}: the ssh has ended, and the file of its socket is still there");
        // (its number is given back too: nobody would wait for it otherwise)
        let until = Instant::now() + Duration::from_secs(10);
        while state_of(process).is_some() {
            assert!(Instant::now() < until, "{what}: a dead process stays in the list");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let never = Cancel::new();
    left_alone("a clone", &|report| {
        git.clone_repository_with_progress(&address, &ours, Some(report), &never, None).map(drop)
    });
    // (enough objects that the fetch reports progress, and so few bytes that all of them fit into a pipe: a report here waits
    // for the ssh, which could not answer while nobody takes its data)
    harness::commit_bulk(&source, "more", 40, 1_000, "more");
    run_git(&source, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let location = git.open(&ours).unwrap();
    left_alone("a fetch", &|report| git.fetch_with_progress(&location, Some(report), &never, None));
    assert_eq!(run_git(&ours, &["rev-parse", "origin/main"]), run_git(&source, &["rev-parse", "main"]));
    run_git(&ours, &["switch", "--quiet", "--no-track", "-c", "mine", "origin/main"]);
    let tip = commit(&ours, "mine.txt", "mine\n", "mine");
    left_alone("a push", &|report| {
        git.push_with_progress(&location, "mine", Some("origin"), Some(report), &never, None).map(drop)
    });
    assert_eq!(run_git(&bare, &["rev-parse", "mine"]).trim(), tip.trim());

    // the server refuses the push: it has answered, and the operation is over
    script(&bare.join("hooks/update"), "#!/bin/sh\nexit 1\n");
    commit(&ours, "refused.txt", "refused\n", "refused");
    let left_after = |what: &str, operation: Operation<'_>, is_expected: &dyn Fn(&anyhow::Error) -> bool| {
        left_alone(what, &|report| {
            let error = operation(report).unwrap_err();
            assert!(is_expected(&error), "{what}: {error:#}");
            Ok(())
        });
    };
    left_after(
        "a refused push",
        &|report| git.push_with_progress(&location, "mine", Some("origin"), Some(report), &never, None).map(drop),
        &|error| format!("{error:#}").contains("[remote rejected]"),
    );
    // Cancel in the middle ends our session in it, not the others
    let cancel = Cancel::new();
    let stopped = scratch.path("stopped");
    left_after(
        "cancel",
        &|report| {
            let stop = |progress: sgd_core::Progress| {
                report(progress);
                if socket.exists() {
                    cancel.cancel();
                }
            };
            git.clone_repository_with_progress(&address, &stopped, Some(&stop), &cancel, None).map(drop)
        },
        &is_cancelled,
    );
    assert!(!stopped.exists());
    // the person tells the master to take no more sessions: it gives its socket up, and those it has go on
    let cancel = Cancel::new();
    left_after(
        "cancel after -O stop",
        &|report| {
            let stop = |progress: sgd_core::Progress| {
                report(progress);
                if socket.exists() {
                    let mut stop = std::process::Command::new(&client.program);
                    let output = stop.args(["-o", "ControlMaster=no", "-O", "stop", "127.0.0.1"]).output().unwrap();
                    assert!(output.status.success() && !socket.exists(), "{output:?}");
                    cancel.cancel();
                }
            };
            git.clone_repository_with_progress(&address, &stopped, Some(&stop), &cancel, None).map(drop)
        },
        &is_cancelled,
    );

    // a master nobody else goes through is ended by a Cancel like any other ssh
    let (cancel, before) = (Cancel::new(), client.started().len());
    let stop = |_: sgd_core::Progress| {
        if socket.exists() {
            cancel.cancel();
        }
    };
    std::fs::write(&hold, "").unwrap();
    let error = git.clone_repository_with_progress(&address, &stopped, Some(&stop), &cancel, None).unwrap_err();
    std::fs::remove_file(&hold).unwrap();
    assert!(is_cancelled(&error), "{error:#}");
    assert!(all_end(&client.started()[before..]), "a master without other sessions stays");
    std::thread::sleep(Duration::from_millis(30)); // (the line of the app first)
    eprintln!("SSHASK | end of the case | nobody else | the file of its socket is there: {}", socket.exists());
    assert!(!socket.exists(), "a master without other sessions has ended, and the file of its socket is still there");
}

/// An `ssh` with `ControlMaster yes` at its end, as OpenSSH comes to it once its input is closed and its last session is over: it
/// stops listening at its control socket first and removes the file later (here: a second later). `$WAY` is `ends` for that, or
/// `stays` for one that hangs, beside a file at which nobody listened before it either. With `$ANSWERS` the server has said
/// something by then.
const MASTER: &str = r#"
import os, socket, sys, time
path, way = os.environ["SOCKET"], os.environ["WAY"]
if "-G" in sys.argv:
    print("controlmaster yes\ncontrolpath " + path)
    sys.exit()
if "-V" in sys.argv:
    sys.exit("OpenSSH_9.9")
with open(path + ".pid", "w") as file:
    file.write(str(os.getpid()))
master = socket.socket(socket.AF_UNIX)
if way == "ends":
    master.bind(path + ".new")
    master.listen()
    os.link(path + ".new", path)
    os.unlink(path + ".new")
if os.environ.get("ANSWERS"):
    os.write(1, b"00")
open(path + ".runs", "w").close()
while os.read(0, 65536):
    pass
master.close()
if way == "stays":
    time.sleep(120)
time.sleep(1)
os.unlink(path)
open(path + ".ended", "w").close()
"#;

/// A Cancel while the ssh ends by itself lets it: ended in that moment it would leave the file of its socket, and OpenSSH shares
/// no connection any more where such a file is (`ControlMaster yes`), until somebody removes it.
#[test]
fn a_master_that_is_ending_removes_the_file_of_its_socket() {
    gated!();
    eprintln!(); // (the lines of the probe begin at the start of a line)
    for (way, answers) in [("ends", false), ("ends", true), ("stays", false)] {
        let what = format!("it {way}, the server has answered: {answers}");
        // (a socket's path has little room)
        let scratch = Scratch::new(&format!("ssh_ending_{way}_{answers}"));
        let socket = scratch.path("m");
        let beside = |more: &str| PathBuf::from(format!("{}.{more}", socket.display()));
        let work = scratch.work("work");
        run_git(&work, &["remote", "add", "origin", PLAIN]);
        std::fs::write(scratch.path("master.py"), MASTER).unwrap();
        let text = format!("#!/bin/sh\nexec '{}' -I '{}' \"$@\"\n", init().python, scratch.path("master.py").display());
        let program = script(&scratch.path("ssh"), &text);
        if way == "stays" {
            drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
        }
        let mut variables =
            vec![("GIT_SSH", program.to_str().unwrap()), ("SOCKET", socket.to_str().unwrap()), ("WAY", way)];
        variables.extend(answers.then_some(("ANSWERS", "1")));
        let git = engine(&variables);
        let cancel = Cancel::new();
        let stop = cancel.clone();
        let runs = beside("runs");
        let waiting = std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(20);
            while !runs.exists() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            // (what it says has to get to the app)
            std::thread::sleep(Duration::from_millis(200));
            stop.cancel();
        });
        let error = git.fetch(&git.open(&work).unwrap(), &cancel, None).unwrap_err();
        let since = Instant::now();
        waiting.join().unwrap();
        assert!(is_cancelled(&error), "{what}: {error:#}");
        let process: u32 = std::fs::read_to_string(beside("pid")).unwrap().parse().unwrap();
        let _leftover = Leftover(process);
        while is_running(process) {
            assert!(since.elapsed() < Duration::from_secs(10), "{what}: it still runs");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(beside("ended").exists(), way == "ends", "{what}: whether it ended by itself");
        assert_eq!(socket.exists(), way == "stays", "{what}: the file of its socket");
    }
}

const SHARED_APP: &str = "SGD_SSH_SHARED_APP";

#[test]
fn an_ssh_that_was_left_to_other_sessions_outlives_the_app() {
    gated!();
    let scratch = Scratch::new("ssh_outlives");
    let socket = scratch.path("m");
    let client =
        Client::new(&scratch.dir, &format!("Host *\n  ControlMaster yes\n  ControlPath \"{}\"\n", socket.display()));
    let (bare, _, address) = served(&scratch, "program-outlives");
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", &address]);
    let go = scratch.path("go");
    // (the fetch is so small that its session, and its ssh with it, can be over before the other session is there)
    let hold = bare.join("hold");
    std::fs::write(&hold, "").unwrap();
    let mut app = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "shared_app_child", "--nocapture"])
        .env(SHARED_APP, &work)
        .env("GO", &go)
        .env("GIT_SSH", &client.program)
        .env(harness::no_ssh::KEEP_VARIABLES, "1")
        .spawn()
        .unwrap();
    let other = Session::open(&client.program, &socket, "program-outlives");
    let process = client.started()[0];
    std::fs::remove_file(&hold).unwrap();
    std::fs::write(&go, "").unwrap();
    assert_eq!(app.wait().unwrap().code(), Some(7));
    std::thread::sleep(Duration::from_millis(500));
    assert!(is_running(process), "the ssh of the other session was ended with the app");
    assert!(other.end(), "the other session lost its connection");
    assert!(all_end(&[process]), "the ssh stays without a session");
    assert!(!socket.exists(), "the ssh has ended, and the file of its socket is still there");
}

/// OpenSSH shares no connection any more where the file of such a socket was left (`ControlMaster yes`).
#[test]
fn an_ssh_that_ends_with_the_app_removes_the_file_of_its_socket() {
    gated!();
    let scratch = Scratch::new("ssh_ends_with");
    let socket = scratch.path("m");
    let client =
        Client::new(&scratch.dir, &format!("Host *\n  ControlMaster yes\n  ControlPath \"{}\"\n", socket.display()));
    let (_, _, address) = served(&scratch, "program-ends-with");
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", &address]);
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "shared_app_child", "--nocapture"])
        .env(SHARED_APP, &work)
        .env("GO", &socket)
        .env("CLOSED_IN_THE_FETCH", "1")
        .env("GIT_SSH", &client.program)
        .env(harness::no_ssh::KEEP_VARIABLES, "1")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(9), "{output:?}");
    assert!(all_end(&client.started()[..1]), "the ssh stays without the app");
    assert!(!socket.exists(), "the ssh has ended, and the file of its socket is still there");
}

/// Fetches, waits meanwhile until the other session is open, and is closed.
#[test]
fn shared_app_child() {
    let Some(work) = std::env::var_os(SHARED_APP).map(PathBuf::from) else { return };
    let go = PathBuf::from(std::env::var_os("GO").unwrap());
    let git = Git::native([("GIT_SSH".to_string(), std::env::var("GIT_SSH").unwrap())]);
    // (one time for all reports: a test that failed waits for this process to end)
    let until = Instant::now() + Duration::from_secs(60);
    let wait = |progress: sgd_core::Progress| {
        while progress.phase != sgd_core::Progress::CONNECTING && !go.exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        if progress.phase != sgd_core::Progress::CONNECTING && std::env::var_os("CLOSED_IN_THE_FETCH").is_some() {
            std::process::exit(if go.exists() { 9 } else { 10 });
        }
    };
    let result = git.fetch_with_progress(&git.open(&work).unwrap(), Some(&wait), &Cancel::new(), None);
    std::process::exit(if result.is_ok() { 7 } else { 8 });
}

/// The hardest form of it: what a wrapper leaves behind is in the program's own process group and holds its pipe.
#[test]
fn what_a_successful_program_leaves_in_the_background_is_left_alone() {
    gated!();
    let scratch = Scratch::new("ssh_program_background");
    let client = Client::new(&scratch.dir, "");
    let (_, source, address) = served(&scratch, "program-background");
    let left = scratch.path("left");
    let text = format!(
        "#!/bin/sh\n[ \"$1\" = -G ] || {{ sleep 120 < /dev/null > /dev/null & echo $! > '{}'; }}\nexec '{}' \"$@\"\n",
        left.display(),
        client.program.display()
    );
    let wrapper = script(&scratch.path("bin/ssh"), &text);
    let git = engine(&[("GIT_SSH", wrapper.to_str().unwrap())]);
    let ours = scratch.path("ours");
    let since = Instant::now();
    git.clone_repository(&address, &ours, &Cancel::new(), None).unwrap_or_else(|error| panic!("{error:#}"));
    let process: u32 = std::fs::read_to_string(&left).unwrap().trim().parse().unwrap();
    let _leftover = Leftover(process);
    assert!(since.elapsed() < Duration::from_secs(60), "{:?}", since.elapsed());
    assert!(is_running(process), "a background process of a program that ended well was ended");
    assert_eq!(run_git(&ours, &["rev-parse", "origin/main"]), run_git(&source, &["rev-parse", "main"]));
}

#[test]
fn entries_of_path_that_are_no_whole_path_are_seen_from_the_checkout() {
    gated!();
    let scratch = Scratch::new("ssh_program_relative");
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", PLAIN]);
    run_git(&work, &["config", "core.sshCommand", "ssh"]);
    let system = std::env::var("PATH").unwrap();
    for (entry, place) in [("bin", "bin/ssh"), (".", "ssh"), ("", "ssh")] {
        let program = script(&work.join(place), "#!/bin/sh\necho 'this one' >&2\nexit 1\n");
        let path = format!("{entry}:{system}");
        let output = oracle_command(&work).args(["fetch", "origin"]).env("PATH", &path).output().unwrap();
        assert!(String::from_utf8_lossy(&output.stderr).contains("this one"), "'{entry}': {output:?}");
        let git = engine(&[("PATH", &path)]);
        let error = git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err();
        assert!(format!("{error:#}").contains("this one"), "'{entry}': {error:#}");
        std::fs::remove_file(program).unwrap();
    }
}

/// A program that says something no Git server says, keeps another one running and does not end.
const BABBLES: &str =
    "#!/bin/sh\nsleep 60 &\necho $! >> \"$PIDS\"\necho $$ >> \"$PIDS\"\necho 'Welcome to this server'\nsleep 60\n";

fn wait_for_two(pids: &Path) -> Vec<u32> {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        let text = std::fs::read_to_string(pids).unwrap_or_default();
        if text.lines().count() >= 2 {
            return text.lines().map(|line| line.parse().unwrap()).collect();
        }
        assert!(Instant::now() < until, "the program did not start");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn all_end(processes: &[u32]) -> bool {
    let until = Instant::now() + Duration::from_secs(3);
    while processes.iter().any(|process| is_running(*process)) {
        if Instant::now() > until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

#[test]
fn no_program_is_left_after_an_error() {
    gated!();
    let scratch = Scratch::new("ssh_program_error");
    let pids = scratch.path("pids");
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", PLAIN]);
    let program = script(&scratch.path("ssh"), BABBLES);
    let git = engine(&[("GIT_SSH", program.to_str().unwrap()), ("PIDS", pids.to_str().unwrap())]);
    let error = git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err();
    assert!(!format!("{error:#}").contains("sgd-ssh-program"), "{error:#}");
    assert!(all_end(&wait_for_two(&pids)), "a process is left");
}

const CLOSED_APP: &str = "SGD_SSH_CLOSED_APP";

/// The app is closed while its ssh waits for a server that says nothing.
#[test]
fn no_program_is_left_when_the_app_is_closed() {
    gated!();
    let scratch = Scratch::new("ssh_program_closed");
    let pids = scratch.path("pids");
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", PLAIN]);
    let program = script(&scratch.path("ssh"), &BABBLES.replace("echo 'Welcome to this server'\n", ""));
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "closed_app_child", "--nocapture"])
        .env(CLOSED_APP, &work)
        .env("GIT_SSH", &program)
        .env("PIDS", &pids)
        .env(harness::no_ssh::KEEP_VARIABLES, "1")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    assert!(all_end(&wait_for_two(&pids)), "a process is left");
}

#[test]
fn closed_app_child() {
    let Some(work) = std::env::var_os(CLOSED_APP).map(PathBuf::from) else { return };
    let (program, pids) = (std::env::var("GIT_SSH").unwrap(), std::env::var("PIDS").unwrap());
    std::thread::spawn(move || {
        let git = Git::native([("GIT_SSH".to_string(), program)]);
        if std::env::var_os(TOUCHED).is_some() {
            git.set_ssh_question_helper(&std::env::current_exe().unwrap());
        }
        let _ = git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None);
    });
    wait_for_two(Path::new(&pids));
    std::thread::sleep(Duration::from_millis(100));
    std::process::exit(7);
}

#[test]
fn a_program_that_never_says_whether_it_knows_dash_g_is_a_simple_one() {
    gated!();
    let scratch = Scratch::new("ssh_program_probe");
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", PLAIN]);
    let text = "#!/bin/sh\n[ \"$1\" = -G ] && exec sleep 60\necho \"started $1\" >&2\nexit 1\n";
    let program = script(&scratch.path("tool"), text);
    let git = engine(&[("GIT_SSH", program.to_str().unwrap())]);
    let since = Instant::now();
    let error = git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err();
    assert!(format!("{error:#}").contains("started git@example.invalid"), "{error:#}");
    assert!((10..20).contains(&since.elapsed().as_secs()), "{:?}", since.elapsed());
}

/// Of a `simple` program nobody knows how to keep it from asking. What it gets from us is a pipe and no terminal, and
/// nothing is written there before the server spoke.
#[test]
fn a_simple_program_that_asks_gets_no_answer_from_us() {
    gated!();
    let scratch = Scratch::new("ssh_program_simple");
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", PLAIN]);
    let seen = scratch.path("seen");
    let text = "#!/bin/sh\n{\n(: < /dev/tty) 2>/dev/null && echo terminal\n[ -t 0 ] && echo terminal\n\
                echo \"askpass ${SSH_ASKPASS-unset} ${SSH_ASKPASS_REQUIRE-unset}\"\n} > \"$SEEN\"\n\
                exec 3<&0\ncat <&3 >> \"$SEEN\" &\nsleep 1\nkill $!\necho end >> \"$SEEN\"\n\
                echo 'git@example.invalid: Permission denied (password).' >&2\nexit 1\n";
    let program = script(&scratch.path("tool"), text);
    let git = engine(&[
        ("GIT_SSH", program.to_str().unwrap()),
        ("GIT_SSH_VARIANT", "simple"),
        ("SEEN", seen.to_str().unwrap()),
    ]);
    let error = git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err();
    assert_eq!(std::fs::read_to_string(&seen).unwrap(), "askpass unset unset\nend\n");
    let said = format!("{error:#}");
    assert!(said.contains("set ssh.variant to ssh") && !said.contains("cannot pass on questions"), "{said}");
}

// ---- questions, asked through the app --------------------------------------------------------------------------------

/// This program is its own helper: started by ssh with the engine's channel it answers before the tests begin, as the
/// app's `main` does.
#[used]
#[cfg_attr(target_os = "linux", unsafe(link_section = ".init_array"))]
#[cfg_attr(target_os = "macos", unsafe(link_section = "__DATA,__mod_init_func"))]
static HELPER: extern "C" fn() = {
    extern "C" fn answer() {
        if let Some(code) = sgd_core::answer_ssh_question() {
            std::process::exit(code);
        }
    }
    answer
};

/// An engine that answers questions, with a client whose ssh_config begins with `settings`.
fn asking(root: &Path, settings: &str) -> (Client, Git) {
    let client = Client::new(root, &format!("Host *\n  BatchMode no\n  StrictHostKeyChecking ask\n{settings}"));
    let git = engine(&[("GIT_SSH", client.program.to_str().unwrap()), ("DISPLAY", ""), ("SSH_ASKPASS", "")]);
    git.set_ssh_question_helper(&std::env::current_exe().unwrap());
    (client, git)
}

/// The known key of the test's servers, under the name the shared one has in known_hosts.
fn known_server() -> String {
    format!("  HostKeyAlias [127.0.0.1]:{}\n", init().servers.ssh_ed25519.port)
}

/// Only the key with a passphrase.
fn locked_key() -> String {
    let key = init().servers.keys.encrypted.display();
    format!("{}  PreferredAuthentications publickey\n  IdentityFile \"{key}\"\n", known_server())
}

fn passphrase_needed(error: &anyhow::Error) -> sgd_core::NeedsPassphrase {
    sgd_core::needs_passphrase(error).unwrap_or_else(|| panic!("{error:#}")).clone()
}

#[test]
fn questions_reach_the_app_and_only_the_persons_answer_goes_back() {
    gated!();
    let scratch = Scratch::new("ssh_program_answers");
    let server = harness::ssh_backend("ssh-program-answers", &["--password", "right"]);
    let bare = server.bare("a");
    let work = scratch.work("work");
    run_git(&work, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    run_git(&work, &["remote", "add", "origin", &format!("ssh://git@127.0.0.1:{}/a.git", server.port)]);
    let log = || std::fs::read_to_string(&server.log).unwrap_or_default();
    let count = |word: &str| log().lines().filter(|line| line.starts_with(word)).count();
    let fetch = |git: &Git| git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).map(|_| ());
    let known = |client: &Client| std::fs::read_to_string(client.folder.join("known_hosts")).unwrap().lines().count();
    let asked = |error: &anyhow::Error| sgd_core::ssh_question(error).unwrap_or_else(|| panic!("{error:#}")).clone();

    // an unknown host key, then a password
    let (client, git) = asking(&scratch.path("password"), "  PreferredAuthentications password\n");
    let error = fetch(&git).unwrap_err();
    let key = sgd_core::unknown_host_key(&error).unwrap_or_else(|| panic!("{error:#}")).clone();
    assert_eq!((key.host.as_str(), key.port, key.key_type.as_str()), ("127.0.0.1", server.port, "ED25519"));
    let mut other = key.clone();
    other.fingerprint = other.fingerprint.replace("SHA256:", "SHA256:x");
    git.trust_host_key(&other).unwrap();
    assert!(sgd_core::unknown_host_key(&fetch(&git).unwrap_err()).is_some(), "another key was approved");
    assert_eq!((known(&client), count("password ")), (1, 0));
    git.trust_host_key(&key).unwrap();
    let question = asked(&fetch(&git).unwrap_err());
    let kind = sgd_core::SshQuestionKind::Password { user: "git".into(), host: "127.0.0.1".into() };
    assert_eq!((question.kind.clone(), question.rejected, question.port), (kind, false, server.port));
    assert_eq!((known(&client), count("password ")), (2, 0));
    git.answer_ssh_question_with(&question, "wrong");
    assert!(asked(&fetch(&git).unwrap_err()).rejected);
    assert_eq!(count("password git wrong"), 1, "a refused password is not sent again");
    assert!(!asked(&fetch(&git).unwrap_err()).rejected, "the refused password was kept");
    git.answer_ssh_question_with(&question, "right");
    fetch(&git).unwrap();
    fetch(&git).unwrap();
    assert_eq!((count("password git ok"), count("password git wrong")), (2, 1));
    assert!(client.started().iter().all(|process| !is_running(*process)));

    // a server that allows one try: the refused password is forgotten although ssh does not ask again
    let one = format!("{}  PreferredAuthentications password\n  NumberOfPasswordPrompts 1\n", known_server());
    let (_client, git) = asking(&scratch.path("one"), &one);
    let question = asked(&fetch(&git).unwrap_err());
    git.answer_ssh_question_with(&question, "wrong");
    let error = fetch(&git).unwrap_err();
    assert!(format!("{error:#}").contains("Permission denied"), "{error:#}");
    asked(&fetch(&git).unwrap_err());
    assert_eq!(count("password git wrong"), 2);

    // a question the server words itself, whose answer is used once
    let settings = format!("{}  PreferredAuthentications keyboard-interactive\n", known_server());
    let (_client, git) = asking(&scratch.path("interactive"), &settings);
    let question = asked(&fetch(&git).unwrap_err());
    assert_eq!(question.kind, sgd_core::SshQuestionKind::Other);
    assert!(question.text.ends_with(") Code:"), "{}", question.text);
    git.answer_ssh_question_with(&question, "123");
    assert!(asked(&fetch(&git).unwrap_err()).rejected);
    assert!(!asked(&fetch(&git).unwrap_err()).rejected, "a code was used twice");
    assert_eq!(count("answer given"), 1);
    assert!(!log().contains("empty"), "{}", log());
}

/// OpenSSH would take an empty answer from such a helper and send it as a password.
#[test]
fn a_helper_that_does_not_start_is_not_given_to_ssh() {
    gated!();
    let scratch = Scratch::new("ssh_program_no_helper");
    let server = harness::ssh_backend("ssh-program-no-helper", &["--password", "right"]);
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", &format!("ssh://git@127.0.0.1:{}/a.git", server.port)]);
    let settings = format!("{}  PreferredAuthentications password\n", known_server());
    let (_client, git) = asking(&scratch.path("client"), &settings);
    let helper = scratch.path("helper");
    git.set_ssh_question_helper(&helper);
    let fetch = || git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).map(|_| ()).unwrap_err();
    let stays_quiet = |what: &str| {
        let said = format!("{:#}", fetch());
        assert!(said.contains("Permission denied") && said.contains("cannot pass on questions"), "{what}: {said}");
        assert!(!said.contains("or newer"), "{what}: {said}");
    };
    let asks = |what: &str| {
        let error = fetch();
        assert!(sgd_core::ssh_question(&error).is_some(), "{what}: {error:#}");
    };
    let starts = scratch.path("starts");
    let count = || std::fs::read_to_string(&starts).unwrap_or_default().lines().count();
    let real = std::env::current_exe().unwrap();
    let working = format!(
        "#!/bin/sh\n[ \"$SIMPLE_GIT_DESKTOP_ASKPASS\" = check-1 ] && echo >> '{}'\nexec '{}' \"$@\"\n",
        starts.display(),
        real.display()
    );
    stays_quiet("no file");
    script(&helper, "#!/none/sh\n");
    stays_quiet("it cannot start");
    script(&helper, "#!/bin/sh\nexit 1\n");
    stays_quiet("it fails");
    script(&helper, "#!/bin/sh\necho 0123\n");
    stays_quiet("it says something else");
    script(&helper, &working);
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o644)).unwrap();
    stays_quiet("it may not run");
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(count(), 0);
    asks("a helper that works");
    asks("the same again");
    assert_eq!(count(), 1, "it is tried once");
    // an update of the app while it runs
    std::fs::remove_file(&helper).unwrap();
    stays_quiet("removed");
    script(&helper, "#!/bin/sh\nexit 1 # another program\n");
    stays_quiet("replaced");
    script(&helper, &working);
    asks("a new one that works");
    assert_eq!(count(), 2);
    let log = std::fs::read_to_string(&server.log).unwrap_or_default();
    assert!(!log.contains("password "), "something was sent: {log}");
}

#[test]
fn a_passphrase_is_asked_for_once_and_opens_the_key_for_a_jump_and_the_server_behind_it() {
    gated!();
    let scratch = Scratch::new("ssh_program_jump");
    let port = init().servers.ssh_ed25519.port;
    let (bare, source, _) = served(&scratch, "program-jump");
    let settings = format!(
        "Host target.invalid\n  HostName 127.0.0.1\n  Port {port}\n  ProxyJump jump.invalid\nHost jump.invalid\n  \
         HostName 127.0.0.1\n  Port {port}\nHost *\n{}",
        locked_key()
    );
    reset_ssh_config(&settings);
    let (client, asked) = asking(&scratch.path("client"), &settings);
    // (nothing names the program: the engine finds ProxyJump in ssh_config and takes the ssh of PATH)
    let git = engine(&[("PATH", &path_with(&client.folder)), ("DISPLAY", ""), ("SSH_ASKPASS", "")]);
    git.set_ssh_question_helper(&std::env::current_exe().unwrap());
    drop(asked);
    let address = "ssh://git@target.invalid/program-jump.git";
    let ours = scratch.path("ours");
    let clone = || git.clone_repository(address, &ours, &Cancel::new(), None);
    let needs = passphrase_needed(&clone().unwrap_err());
    assert!(!needs.rejected && !ours.exists());
    git.set_ssh_passphrase(&needs.key_path, Some("wrong"));
    assert!(passphrase_needed(&clone().unwrap_err()).rejected);
    git.set_ssh_passphrase(&needs.key_path, Some(harness::PASSPHRASE));
    clone().unwrap_or_else(|error| panic!("{error:#}"));
    let log = std::fs::read_to_string(&init().servers.ssh_ed25519.log).unwrap();
    assert!(log.contains(&format!("jump to {port}")), "no jump was made");
    assert_eq!(run_git(&ours, &["rev-parse", "origin/main"]), run_git(&source, &["rev-parse", "main"]));

    // pull, and a push back
    commit(&source, "more.txt", "more\n", "more");
    run_git(&source, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let location = git.open(&ours).unwrap();
    git.pull(&location, None).unwrap_or_else(|error| panic!("{error:#}"));
    assert_eq!(run_git(&ours, &["rev-parse", "HEAD"]), run_git(&source, &["rev-parse", "main"]));
    assert_eq!(run_git(&ours, &["status", "--porcelain"]), "");
    let tip = commit(&ours, "back.txt", "back\n", "back");
    git.push(&location, "main", Some("origin"), None).unwrap_or_else(|error| panic!("{error:#}"));
    assert_eq!(run_git(&bare, &["rev-parse", "main"]).trim(), tip.trim());
    assert!(all_end(&client.started()), "a program was left behind");
    reset_ssh_config("");
}

#[test]
fn a_pull_asks_changes_nothing_until_it_is_answered_and_then_moves_the_branch() {
    gated!();
    let scratch = Scratch::new("ssh_program_pull");
    let (bare, source, address) = served(&scratch, "program-pull");
    let (client, git) = asking(&scratch.path("client"), &locked_key());
    let ours = scratch.path("ours");
    run_git(&scratch.dir, &["clone", "--quiet", bare.to_str().unwrap(), ours.to_str().unwrap()]);
    run_git(&ours, &["remote", "set-url", "origin", &address]);
    let theirs = commit(&source, "theirs.txt", "theirs\n", "theirs");
    run_git(&source, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let location = git.open(&ours).unwrap();
    let before = references(&ours);
    let needs = passphrase_needed(&git.pull(&location, None).unwrap_err());
    assert!(!needs.rejected);
    git.set_ssh_passphrase(&needs.key_path, Some("wrong"));
    assert!(passphrase_needed(&git.pull(&location, None).unwrap_err()).rejected);
    assert_eq!(references(&ours), before);
    assert_eq!(run_git(&ours, &["status", "--porcelain"]), "");
    git.set_ssh_passphrase(&needs.key_path, Some(harness::PASSPHRASE));
    git.pull(&location, None).unwrap_or_else(|error| panic!("{error:#}"));
    assert_eq!(run_git(&ours, &["rev-parse", "HEAD", "origin/main"]), format!("{theirs}\n{theirs}"));
    assert_eq!(run_git(&ours, &["status", "--porcelain"]), "");

    // a branch with a commit of its own is fetched for, and stays (Pull only moves a branch forward)
    let own = commit(&ours, "own.txt", "own\n", "own");
    let theirs = commit(&source, "theirs.txt", "again\n", "again");
    run_git(&source, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let error = git.pull(&location, None).unwrap_err();
    assert!(format!("{error:#}").contains("Not possible to fast-forward"), "{error:#}");
    assert_eq!(run_git(&ours, &["rev-parse", "HEAD", "origin/main"]), format!("{own}\n{theirs}"));
    assert!(all_end(&client.started()), "a program was left behind");
}

#[test]
fn several_operations_at_once_each_get_their_own_answers() {
    gated!();
    let scratch = Scratch::new("ssh_program_at_once");
    let (_, source, address) = served(&scratch, "program-at-once");
    let (client, git) = asking(&scratch.path("client"), &locked_key());
    let first = git.clone_repository(&address, &scratch.path("first"), &Cancel::new(), None).unwrap_err();
    git.set_ssh_passphrase(&passphrase_needed(&first).key_path, Some(harness::PASSPHRASE));
    let (start, stopped) = (std::sync::Barrier::new(4), Cancel::new());
    std::thread::scope(|scope| {
        let clones: Vec<_> = (0..4)
            .map(|number| {
                let (git, address, start, stopped) = (&git, &address, &start, &stopped);
                let folder = scratch.path(&format!("clone{number}"));
                scope.spawn(move || {
                    start.wait();
                    if number == 3 {
                        stopped.cancel(); // one of them is cancelled: the others go on
                        return (git.clone_repository(address, &folder, stopped, None), folder);
                    }
                    (git.clone_repository(address, &folder, &Cancel::new(), None), folder)
                })
            })
            .collect();
        for (number, clone) in clones.into_iter().enumerate() {
            let (result, folder) = clone.join().unwrap();
            if number == 3 {
                assert!(is_cancelled(&result.unwrap_err()) && !folder.exists());
                continue;
            }
            result.unwrap_or_else(|error| panic!("{error:#}"));
            assert_eq!(run_git(&folder, &["rev-parse", "origin/main"]), run_git(&source, &["rev-parse", "main"]));
        }
    });
    assert!(all_end(&client.started()), "a program was left behind");
}

#[test]
fn a_submodule_is_cloned_through_the_program() {
    gated!();
    let scratch = Scratch::new("ssh_program_submodule");
    let (bare, _, address) = served(&scratch, "program-submodule");
    let (client, git) = asking(&scratch.path("client"), &locked_key());
    let work = scratch.work("work");
    let local = bare.to_str().unwrap();
    run_git(&work, &["-c", "protocol.file.allow=always", "submodule", "--quiet", "add", local, "libs/lib"]);
    run_git(&work, &["config", "-f", ".gitmodules", "submodule.libs/lib.url", &address]);
    run_git(&work, &["commit", "--quiet", "-am", "a submodule"]);
    let checkout = scratch.path("checkout");
    run_git(&scratch.dir, &["clone", "--quiet", work.to_str().unwrap(), checkout.to_str().unwrap()]);
    let location = git.open(&checkout).unwrap();
    let initialize = || git.initialize_submodules(&location, &["libs/lib".to_string()], None, &Cancel::new());
    let needs = passphrase_needed(&initialize().unwrap_err());
    git.set_ssh_passphrase(&needs.key_path, Some(harness::PASSPHRASE));
    initialize().unwrap_or_else(|error| panic!("{error:#}"));
    let recorded = run_git(&checkout, &["rev-parse", "HEAD:libs/lib"]);
    assert_eq!(run_git(&checkout.join("libs/lib"), &["rev-parse", "HEAD"]), recorded);
    assert_eq!(run_git(&checkout, &["status", "--porcelain"]), "");
    assert_eq!(mentions_the_private_address(&checkout), None);
    assert!(all_end(&client.started()), "a program was left behind");
}

/// Git and the engine with `remote.origin.uploadpack` and `receivepack`: where Git starts the program they name, the engine
/// refuses by the setting's name and starts nothing; where Git doesn't, the engine goes on.
#[test]
fn another_program_for_the_remote_side_is_refused_where_git_starts_it() {
    gated!();
    let scratch = Scratch::new("ssh_program_remote_side");
    let work = scratch.work("work");
    let bare = scratch.path("far.git");
    run_git(&scratch.dir, &["init", "--quiet", "--bare", bare.to_str().unwrap()]);
    run_git(&work, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let seen = scratch.path("seen");
    let record = |name: &str| script(&scratch.path(name), "#!/bin/sh\necho \"$0 $*\" >> \"$SEEN\"\nexit 3\n");
    let (ssh, other) = (record("ssh"), record("other"));
    let variables = [("GIT_SSH", ssh.to_str().unwrap()), ("SEEN", seen.to_str().unwrap())];
    let git = engine(&variables);
    let started = || {
        let text = std::fs::read_to_string(&seen).unwrap_or_default();
        let _ = std::fs::remove_file(&seen);
        text
    };
    let other = other.to_str().unwrap();
    let folder = bare.to_str().unwrap();
    for (address, program, counts) in [
        ("ssh://git@example.invalid/a", other, true),
        (folder, other, true),
        ("ssh://git@example.invalid/a", "", false),
        ("http://127.0.0.1:1/a", other, false),
    ] {
        let _ = harness::try_git(&work, &["remote", "remove", "origin"]);
        run_git(&work, &["remote", "add", "origin", address]);
        for (push, key, usual) in [(false, "uploadpack", "git-upload-pack"), (true, "receivepack", "git-receive-pack")]
        {
            let program = if program.is_empty() { usual } else { program };
            run_git(&work, &["config", &format!("remote.origin.{key}"), program]);
            let arguments: &[&str] = if push { &["push", "origin", "main:x"] } else { &["fetch", "origin"] };
            let mut real = oracle_command(&work);
            real.args(arguments).envs(variables);
            assert!(!real.output().unwrap().status.success());
            assert_eq!(started().contains(other), counts, "Git: {address} {key}");
            let location = git.open(&work).unwrap();
            let checked = git.check_remote(&location, "origin", &Cancel::new(), None);
            let result = match push {
                true => git.push(&location, "main", Some("origin"), None).map(|_| ()),
                false => git.fetch(&location, &Cancel::new(), None).map(|_| ()),
            };
            let error = result.unwrap_err();
            let refused = sgd_core::network_refused(&error).map(|refused| refused.setting.clone());
            assert_eq!(refused, counts.then(|| format!("remote.origin.{key}")), "{address}: {error:#}");
            let refused = checked.err().and_then(|error| Some(sgd_core::network_refused(&error)?.setting.clone()));
            assert_eq!(refused, counts.then(|| "remote.origin.uploadpack".to_string()), "check: {address}");
            assert_eq!(started().is_empty(), counts || address.starts_with("http"), "engine: {address} {key}");
        }
    }
}

/// Set for `closed_app_child` when its program asks.
const TOUCHED: &str = "SGD_SSH_TOUCHED";

/// A program called ssh whose question is for the person's hand, not for an answer: the helper stays until it is ended.
const TOUCH: &str = "#!/bin/sh\nif [ \"$1\" = -V ]; then echo OpenSSH_9.0p1 >&2; exit 0; fi\n\
    if [ \"$1\" = -G ]; then exit 0; fi\n\
    echo \"$SIMPLE_GIT_DESKTOP_ASKPASS\" > \"$PIDS.channel\"\n\
    SSH_ASKPASS_PROMPT=none \"$SSH_ASKPASS\" 'Confirm user presence for key' &\necho $! >> \"$PIDS\"\n\
    echo $$ >> \"$PIDS\"\nsleep 60\n";

#[test]
fn cancel_or_a_closed_app_while_the_program_asks_leaves_no_program_no_helper_and_no_channel() {
    gated!();
    let scratch = Scratch::new("ssh_program_touch");
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", PLAIN]);
    let program = script(&scratch.path("ssh"), TOUCH);
    let pids = scratch.path("pids");
    let channel = scratch.path("pids.channel");
    let gone = |what: &str| {
        let processes = wait_for_two(&pids);
        assert!(all_end(&processes), "{what}: a process is left");
        let socket = PathBuf::from(std::fs::read_to_string(&channel).unwrap().trim_end());
        assert!(socket.is_absolute() && !socket.parent().unwrap().exists(), "{what}: {}", socket.display());
        std::fs::remove_file(&pids).unwrap();
    };
    let git = engine(&[("GIT_SSH", program.to_str().unwrap()), ("PIDS", pids.to_str().unwrap())]);
    git.set_ssh_question_helper(&std::env::current_exe().unwrap());
    let cancel = Cancel::new();
    let touches = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let told = touches.clone();
    cancel.on_touch(Some(std::sync::Arc::new(move |waits| told.lock().unwrap().push(waits))));
    let come_to = |expected: &[bool]| {
        let until = Instant::now() + Duration::from_secs(10);
        while *touches.lock().unwrap() != expected && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(*touches.lock().unwrap(), expected);
    };
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| git.fetch(&git.open(&work).unwrap(), &cancel, None));
        let processes = wait_for_two(&pids);
        come_to(&[true]);
        std::thread::sleep(Duration::from_millis(300));
        assert!(processes.iter().all(|process| is_running(*process)), "the helper did not wait");
        cancel.cancel();
        assert!(is_cancelled(&waiting.join().unwrap().unwrap_err()));
    });
    gone("cancel");
    come_to(&[true, false]);
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "closed_app_child", "--nocapture"])
        .env(CLOSED_APP, &work)
        .env(TOUCHED, "1")
        .env("GIT_SSH", &program)
        .env("PIDS", &pids)
        .env(harness::no_ssh::KEEP_VARIABLES, "1")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    gone("a closed app");
}

/// An OpenSSH that asks for a password only after Cancel, while `ssh -G` is still asked about its master connection.
const LATE: &str = r#"#!/bin/sh
case "$1" in
-V) echo "OpenSSH_9.6p1, OpenSSL 3.0.13" >&2; exit 0 ;;
-G) touch "$SEEN.asked"; sleep 1; echo "controlmaster no"; exit 0 ;;
esac
touch "$SEEN.started"
n=0
while [ ! -e "$SEEN.asked" ]; do n=$((n+1)); [ $n -le 6000 ] || exit 4; sleep 0.01; done
answer=$("$SSH_ASKPASS" "(git@example.invalid) Password: ")
echo "sent [$answer]" >> "$SEEN"
sleep 60
"#;

#[test]
fn a_question_that_comes_after_cancel_ends_the_program_and_sends_nothing() {
    gated!();
    let scratch = Scratch::new("ssh_program_late");
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", PLAIN]);
    let program = script(&scratch.path("ssh"), LATE);
    let seen = scratch.path("seen");
    let git = engine(&[("GIT_SSH", program.to_str().unwrap()), ("SEEN", seen.to_str().unwrap())]);
    git.set_ssh_question_helper(&std::env::current_exe().unwrap());
    let cancel = Cancel::new();
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| git.fetch(&git.open(&work).unwrap(), &cancel, None));
        let until = Instant::now() + Duration::from_secs(20);
        while !scratch.path("seen.started").exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        cancel.cancel();
        assert!(is_cancelled(&waiting.join().unwrap().unwrap_err()));
    });
    std::thread::sleep(Duration::from_secs(2));
    assert!(scratch.path("seen.asked").exists(), "the master was not asked about");
    assert!(!seen.exists(), "{}", std::fs::read_to_string(&seen).unwrap());
}

#[test]
fn a_helper_that_ssh_did_not_start_says_nothing() {
    for (channel, token) in [("/none/s", Some("0123")), ("/none/s", None), ("", Some(""))] {
        let mut helper = std::process::Command::new(std::env::current_exe().unwrap());
        helper.arg("git@example.invalid's password: ").env("SIMPLE_GIT_DESKTOP_ASKPASS", channel);
        if let Some(token) = token {
            helper.env("SIMPLE_GIT_DESKTOP_ASKPASS_TOKEN", token);
        }
        let output = helper.output().unwrap();
        assert_eq!((output.status.code(), output.stdout.len(), output.stderr.len()), (Some(1), 0, 0), "{channel}");
    }
}

// ---- Cancel ----------------------------------------------------------------------------------------------------------

/// A program that starts another one and then says nothing, takes nothing and does not end.
#[test]
fn cancel_ends_the_program_and_what_it_started_at_once() {
    gated!();
    let scratch = Scratch::new("ssh_program_cancel");
    let pids = scratch.path("pids");
    let work = scratch.work("work");
    harness::commit_bulk(&work, "bulk", 60, 100_000, "bulk");
    run_git(&work, &["remote", "add", "origin", PLAIN]);
    let id = "1".repeat(40);
    // what `git receive-pack` says first, for a push that then waits for room to send
    let line = format!("{id} refs/heads/old\\0report-status delete-refs ofs-delta\\n");
    let greeting = format!("printf '%04x' {}; printf '{line}0000'", 4 + line.len() - 2);
    for (what, first) in [("silent", ""), ("asked with -G", "[ \"$1\" = -G ] || exit 9"), ("a push", greeting.as_str())]
    {
        let _ = std::fs::remove_file(&pids);
        let name = if what == "asked with -G" { "tool" } else { "ssh" };
        let text =
            format!("#!/bin/sh\n{first}\nsleep 60 &\necho $! >> '{0}'\necho $$ >> '{0}'\nsleep 60\n", pids.display());
        let program = script(&scratch.path(name), &text);
        let git = engine(&[("GIT_SSH", program.to_str().unwrap())]);
        let location = git.open(&work).unwrap();
        let cancel = Cancel::new();
        let (error, late) = std::thread::scope(|scope| {
            let waiting = scope.spawn(|| match what {
                "a push" => git.push_with_progress(&location, "main", Some("origin"), None, &cancel, None),
                _ => git.fetch(&location, &cancel, None),
            });
            let until = Instant::now() + Duration::from_secs(20);
            while std::fs::read_to_string(&pids).unwrap_or_default().lines().count() < 2 {
                assert!(Instant::now() < until, "{what}: the program did not start");
                std::thread::sleep(Duration::from_millis(5));
            }
            // (a push first builds its pack; then it waits for the program to take it)
            std::thread::sleep(Duration::from_millis(if what == "a push" { 2500 } else { 300 }));
            let asked = Instant::now();
            cancel.cancel();
            (waiting.join().unwrap().unwrap_err(), asked.elapsed())
        });
        if what != "a push" {
            assert!(is_cancelled(&error), "{what}: {error:#}");
        }
        assert!(late < Duration::from_millis(300), "{what}: {late:?}");
        std::thread::sleep(Duration::from_millis(100));
        for process in std::fs::read_to_string(&pids).unwrap().lines() {
            assert!(all_end(&[process.parse().unwrap()]), "{what}: process {process} is left");
        }
    }
}

/// The same two answers as over the engine's own connections (`native_cancel_waits`): before the first bytes of the pack
/// nothing was sent, after them the push may have arrived.
#[test]
fn a_push_cancelled_while_its_pack_is_made_and_while_it_is_sent_says_which() {
    gated!();
    let scratch = Scratch::new("ssh_program_cancel_push");
    let (bare, source, address) = served(&scratch, "ssh-program-cancel");
    run_git(&source, &["remote", "add", "origin", &address]);
    // versions of a large file, each compared with ten others: seconds of work, and much to send
    let mut state = 1_u64;
    let mut lines: Vec<String> = std::iter::repeat_with(|| {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        format!("{state:016x}\n")
    })
    .take(250_000)
    .collect();
    for version in 0..25 {
        lines[version * 1000] = format!("version {version}\n");
        std::fs::write(source.join(format!("large-{version}.txt")), lines.concat()).unwrap();
    }
    run_git(&source, &["-c", "core.looseCompression=0", "add", "."]);
    run_git(&source, &["commit", "--quiet", "-m", "large"]);
    let before = references(&bare);
    // A report without a total comes before the pack is made. The first one with a total comes when the server has the names of
    // the references and nothing of the pack yet, so it changes nothing. The second comes after the pack's first bytes went out.
    for (what, at) in [("packing", 0), ("nothing sent", 1), ("sending", 2)] {
        // (a setting the engine cannot follow itself, so it starts the program)
        let setting = "Match exec \"true\"\n  Compression no\n";
        reset_ssh_config(setting);
        let client = Client::new(&scratch.path(what), setting);
        let git = client.engine();
        let location = git.open(&source).unwrap();
        let (cancel, asked) = (Cancel::new(), std::sync::Mutex::new(None));
        let with_total = std::cell::Cell::new(0);
        let progress = |report: Progress| {
            if report.phase != "Writing objects" {
                return;
            }
            with_total.set(with_total.get() + i32::from(report.total.is_some()));
            let mut asked = asked.lock().unwrap();
            if asked.is_some() || with_total.get() != at {
                return;
            }
            if at > 0 {
                *asked = Some(Instant::now());
                cancel.cancel();
                return;
            }
            let wait = Duration::from_millis(300);
            *asked = Some(Instant::now() + wait);
            let cancel = cancel.clone();
            std::thread::spawn(move || {
                std::thread::sleep(wait);
                cancel.cancel();
            });
        };
        let ended = git.push_with_progress(&location, "main", Some("origin"), Some(&progress), &cancel, None);
        let asked = asked.lock().unwrap().unwrap_or_else(|| panic!("{what}: the push did not come so far: {ended:?}"));
        let late = Instant::now().saturating_duration_since(asked);
        let error = ended.expect_err(what);
        println!("EVIDENCE|cancel: {what} through ssh: {} ms: {error}", late.as_millis());
        assert!(late < Duration::from_millis(300), "{what}: {late:?}");
        if at == 2 {
            assert_eq!(push_unsure(&error).map(|unsure| &unsure.end), Some(&PushEnd::Cancelled), "{what}: {error:#}");
        } else {
            assert_eq!(with_total.get(), at, "{what}: the push was further than this case wants");
            assert!(is_cancelled(&error), "{what}: {error:#}");
            assert!(push_unsure(&error).is_none(), "{what}: {error:#}");
        }
        std::thread::sleep(Duration::from_millis(100));
        let started = client.started();
        assert!(!started.is_empty(), "{what}: no ssh was started");
        for process in started {
            assert!(!is_running(process), "{what}: ssh {process} is left");
        }
        assert_eq!(references(&bare), before, "{what}");
    }
}

/// Probe, not for joining: what the system says of a listener that goes away.
#[test]
fn trial_what_the_system_says_of_a_listener_that_went() {
    gated!();
    eprintln!(); // (the lines of the probe begin at the start of a line)
    use std::os::fd::AsRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};
    unsafe extern "C" {
        fn getsockopt(socket: i32, level: i32, name: i32, value: *mut i32, length: *mut u32) -> i32;
        fn getsid(process: i32) -> i32;
    }
    let behind = |socket: &UnixStream| {
        let (level, name, size) = if cfg!(target_os = "linux") { (1, 17, 12) } else { (0, 2, 4) };
        let (mut value, mut length) = ([0_i32; 3], size);
        // SAFETY: `value` has room for `length` bytes, and the socket is open.
        let failed = unsafe { getsockopt(socket.as_raw_fd(), level, name, value.as_mut_ptr(), &mut length) } != 0;
        let error = std::io::Error::last_os_error();
        // SAFETY: only asks.
        if failed {
            format!("failed: {error}")
        } else {
            format!("{}, session {}", value[0], unsafe { getsid(value[0]) })
        }
    };
    let scratch = Scratch::new("ssh_trial");
    let path = scratch.path("m");
    let listener = UnixListener::bind(&path).unwrap();
    eprintln!("SSHASK | system | this process {}, session {}", std::process::id(), unsafe { getsid(0) });
    let socket = UnixStream::connect(&path).unwrap();
    eprintln!("SSHASK | system | connected, not accepted: {}", behind(&socket));
    drop(listener);
    eprintln!("SSHASK | system | connected, not accepted, the listener is closed: {}", behind(&socket));
    eprintln!("SSHASK | system | a new connection to the file: {:?}", UnixStream::connect(&path).map(drop));
    std::fs::remove_file(&path).unwrap();
    eprintln!("SSHASK | system | no file: {:?}", UnixStream::connect(&path).map(drop));
    let text = "import os,socket,sys,time\nos.setsid()\ns=socket.socket(socket.AF_UNIX);s.bind(sys.argv[1]);s.listen()\n\
                open(sys.argv[1]+'.runs','w').close()\ntime.sleep(60)\n";
    let mut child = std::process::Command::new(&init().python).args(["-I", "-c", text]).arg(&path).spawn().unwrap();
    while !scratch.path("m.runs").exists() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let socket = UnixStream::connect(&path).unwrap();
    eprintln!("SSHASK | system | connected to process {}: {}", child.id(), behind(&socket));
    child.kill().unwrap();
    assert!(all_end(&[child.id()]));
    eprintln!("SSHASK | system | it was killed, and nobody has taken note: {}", behind(&socket));
    eprintln!("SSHASK | system | its session now: {}", unsafe { getsid(child.id() as i32) });
    child.wait().unwrap();
    eprintln!("SSHASK | system | somebody has taken note: {}", behind(&socket));
}
