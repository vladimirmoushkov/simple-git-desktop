//! What Git does with an ssh address and the settings that name an ssh program, seen from outside: the address goes in, a
//! stand-in program writes down its arguments. Each case runs with Git and with the engine. The sheet that says it in words
//! is artifacts/nogit/design/ssh-behaviour.md; every line there names a test here or in native_ssh_program.rs.
//!
//! No real ssh is started. Needs `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`; says `NOT RUN` without it.
#![cfg(unix)]

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, engine_variables, oracle_command, run_git, serial};
use sgd_core::Cancel;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

macro_rules! gated {
    () => {
        if !harness::enabled() {
            return;
        }
        let _serial = serial();
    };
}

/// Writes its name and each argument down, and fails.
const RECORDER: &str = "#!/bin/sh\n{\nprintf '%s' \"${0##*/}\"\nfor argument in \"$@\"; do printf ' [%s]' \"$argument\"; done\n\
    echo\n} >> \"$RECORD\"\necho 'words of the program' >&2\nexit 1\n";

struct Bench {
    tools: PathBuf,
    work: PathBuf,
    config: Vec<u8>,
    record: PathBuf,
    wrong: Vec<String>,
    _scratch: Scratch,
}

/// What came of a run: what was started with which arguments, and the last paragraph of the error.
type Seen = (String, String);

impl Bench {
    fn new(name: &str) -> Bench {
        let scratch = Scratch::new(name);
        let tools = scratch.path("tools");
        for name in [
            "ssh",
            "ssh.exe",
            "plink",
            "tortoiseplink",
            "TortoisePlink.exe",
            "tool",
            "a folder/plink",
            "2/SSH",
            "2/PLINK.EXE",
        ] {
            // (a folder of their own for those that differ only in capitals: macOS takes such names for the same)
            let file = tools.join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, RECORDER).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let work = scratch.work("work");
        run_git(&work, &["config", "protocol.version", "0"]);
        let config = std::fs::read(work.join(".git/config")).unwrap();
        let record = scratch.path("record");
        Bench { tools, work, config, record, wrong: Vec::new(), _scratch: scratch }
    }

    fn taken(&self) -> String {
        let text = std::fs::read(&self.record).unwrap_or_default();
        let _ = std::fs::remove_file(&self.record);
        String::from_utf8_lossy(&text).trim_end().to_string()
    }

    /// Sets the remote up and gives the variables. `@/` in a value is the folder with the recorders.
    fn prepare(&self, address: &str, settings: &[(&str, &str)], variables: &[(&str, &str)]) -> Vec<(String, String)> {
        let full = |text: &str| text.replace("@/", &format!("{}/", self.tools.display()));
        std::fs::write(self.work.join(".git/config"), &self.config).unwrap();
        run_git(&self.work, &["config", "remote.origin.url", address]);
        for (key, value) in settings {
            run_git(&self.work, &["config", key, &full(value)]);
        }
        let mut all: Vec<_> = variables.iter().map(|(name, value)| (name.to_string(), full(value))).collect();
        all.push(("RECORD".into(), self.record.to_str().unwrap().into()));
        // (a person with a helper of their own: the engine then adds no option against questions)
        all.extend(
            [("SSH_ASKPASS", "/none/helper"), ("DISPLAY", ":none")].map(|(a, b)| (a.to_string(), b.to_string())),
        );
        all
    }

    fn git(&self, arguments: &[&str], variables: &[(String, String)]) -> Seen {
        let mut command = oracle_command(&self.work);
        let output = command.args(arguments).env("LC_ALL", "C").envs(variables.iter().cloned()).output().unwrap();
        assert_eq!(output.status.code(), Some(128), "{output:?}");
        (self.taken(), verdict(&String::from_utf8_lossy(&output.stderr)))
    }

    /// A fetch by Git, and one by the engine.
    fn both(&self, address: &str, settings: &[(&str, &str)], variables: &[(&str, &str)]) -> (Seen, Seen) {
        let variables = self.prepare(address, settings, variables);
        let theirs = self.git(&["fetch", "origin"], &variables);
        let mut all = engine_variables();
        all.extend(variables);
        let git = harness::git(all);
        let error = git.fetch(&git.open(&self.work).unwrap(), &Cancel::new(), None).unwrap_err();
        // (the one option the engine adds: plink would ask on the pipe that belongs to the protocol. TortoisePlink has it
        // from Git too, so it is taken out only where Git has none.)
        let mut started = self.taken();
        if !theirs.0.contains("[-batch] ") && started.contains("[-P] ") {
            started = started.replacen("[-batch] ", "", 1);
        }
        (theirs, (started, verdict(&format!("{error}"))))
    }

    /// Git starts `expected` ("" for nothing), and the engine does the same and says the same.
    fn same(&mut self, what: &str, expected: &str, (theirs, ours): (Seen, Seen)) {
        if theirs.0 != expected || theirs != ours {
            self.wrong.push(format!("{what}\n   expected {expected:?}\n   Git  {theirs:?}\n   ours {ours:?}"));
        }
    }

    fn end(self) {
        assert!(self.wrong.is_empty(), "{} wrong:\n{}", self.wrong.len(), self.wrong.join("\n"));
    }
}

fn verdict(text: &str) -> String {
    let text = text.find("fatal:").map_or(text, |at| &text[at..]);
    text.split("\n\n").next().unwrap_or_default().trim_end().to_string()
}

const OPENSSH: &[(&str, &str)] = &[("core.sshCommand", "@/ssh")];

#[test]
fn what_an_address_becomes() {
    gated!();
    let mut bench = Bench::new("ssh_behaviour_addresses");
    for (address, expected) in [
        // the path of ssh:// begins with its slash, but not before a tilde
        ("ssh://h.invalid/a", "ssh [h.invalid] [git-upload-pack '/a']"),
        ("ssh://h.invalid/", "ssh [h.invalid] [git-upload-pack '/']"),
        ("ssh://h.invalid//a", "ssh [h.invalid] [git-upload-pack '//a']"),
        ("ssh://h.invalid/~ann/a", "ssh [h.invalid] [git-upload-pack '~ann/a']"),
        ("ssh://h.invalid/a?b#c", "ssh [h.invalid] [git-upload-pack '/a?b#c']"),
        ("ssh://h.invalid/-a", "ssh [h.invalid] [git-upload-pack '/-a']"),
        ("git+ssh://h.invalid/a", "ssh [h.invalid] [git-upload-pack '/a']"),
        ("ssh+git://h.invalid/a", "ssh [h.invalid] [git-upload-pack '/a']"),
        // encoded characters
        ("ssh://u%40x@h.invalid/a", "ssh [u@x@h.invalid] [git-upload-pack '/a']"),
        ("ssh://h%2einvalid/a", "ssh [h.invalid] [git-upload-pack '/a']"),
        ("ssh://h.invalid/a%2Fb%20c", "ssh [h.invalid] [git-upload-pack '/a/b c']"),
        ("ssh://h.invalid/a+b", "ssh [h.invalid] [git-upload-pack '/a+b']"),
        ("ssh://h.invalid/a%00b", "ssh [h.invalid] [git-upload-pack '/a%00b']"),
        ("ssh://h.invalid/a%zz%4", "ssh [h.invalid] [git-upload-pack '/a%zz%4']"),
        ("ssh://h.invalid/a%", "ssh [h.invalid] [git-upload-pack '/a%']"),
        ("ssh://h.invalid/a%2", "ssh [h.invalid] [git-upload-pack '/a%2']"),
        ("ssh://h.invalid/a%0ab", "ssh [h.invalid] [git-upload-pack '/a\nb']"),
        // ports
        ("ssh://h.invalid:22/a", "ssh [-p] [22] [h.invalid] [git-upload-pack '/a']"),
        ("ssh://h.invalid:/a", "ssh [h.invalid] [git-upload-pack '/a']"),
        ("ssh://h.invalid:0/a", "ssh [-p] [0] [h.invalid] [git-upload-pack '/a']"),
        // (ssh says what is wrong with these)
        ("ssh://h.invalid:+22/a", "ssh [-p] [+22] [h.invalid] [git-upload-pack '/a']"),
        ("ssh://h.invalid:99999/a", "ssh [h.invalid:99999] [git-upload-pack '/a']"),
        ("ssh://h.invalid:-1/a", "ssh [h.invalid:-1] [git-upload-pack '/a']"),
        ("ssh://h.invalid:22x/a", "ssh [h.invalid:22x] [git-upload-pack '/a']"),
        // brackets
        ("[::1]:a", "ssh [::1] [git-upload-pack 'a']"),
        ("ssh://u@[::1]/a", "ssh [u@::1] [git-upload-pack '/a']"),
        ("ssh://[::1]:22/a", "ssh [-p] [22] [::1] [git-upload-pack '/a']"),
        ("ssh://[h.invalid]/a", "ssh [h.invalid] [git-upload-pack '/a']"),
        ("ssh://[h.invalid:22]/a", "ssh [-p] [22] [h.invalid] [git-upload-pack '/a']"),
        ("ssh://[u@h.invalid]:22/a", "ssh [-p] [22] [u@h.invalid] [git-upload-pack '/a']"),
        ("[h.invalid]:a", "ssh [h.invalid] [git-upload-pack 'a']"),
        ("[h.invalid:22]:a", "ssh [-p] [22] [h.invalid] [git-upload-pack 'a']"),
        ("u@[::1]:a", "ssh [u@::1] [git-upload-pack 'a']"),
        ("[u@::1]:a", "ssh [u@::1] [git-upload-pack 'a']"),
        // the short form: nothing is decoded, and there is no port
        ("h.invalid:a", "ssh [h.invalid] [git-upload-pack 'a']"),
        ("h.invalid:/a", "ssh [h.invalid] [git-upload-pack '/a']"),
        ("h.invalid:~ann/a", "ssh [h.invalid] [git-upload-pack '~ann/a']"),
        ("h.invalid:/~ann/a", "ssh [h.invalid] [git-upload-pack '~ann/a']"),
        ("h.invalid:a%20b", "ssh [h.invalid] [git-upload-pack 'a%20b']"),
        ("h.invalid:22/a", "ssh [h.invalid] [git-upload-pack '22/a']"),
        ("h.invalid:", "ssh [h.invalid] [git-upload-pack '']"),
        // what could be an option
        ("-h:a", ""),
        ("[-h]:a", ""),
        ("ssh://-h/a", ""),
        ("ssh://-u@h.invalid/a", ""),
        ("h.invalid:-a", ""),
        // no path
        ("ssh://h.invalid", ""),
    ] {
        let seen = bench.both(address, OPENSSH, &[]);
        bench.same(address, expected, seen);
    }
    bench.end();
}

/// Addresses put together from pieces by chance: whether ssh is asked at all, and with which host, port and path.
#[test]
fn generated_addresses_become_what_they_become_in_git() {
    gated!();
    const BEGINNINGS: [&str; 8] = ["ssh://", "ssh://", "ssh://", "git+ssh://", "ssh+git://", "", "", ""];
    const PIECES: [&str; 40] = [
        "h", "a", "u@", "@", "[", "]", ":", ":", "/", "/", "::1", "22", ":22", ":+3", ":x", "~", "-", "%5B", "%5d",
        "%3a", "%2F", "%40", "%", "%00", " ", "?", ".", "\\", "!", "'", ":99999", "[h]", "[::1]", "[h:22]", "u@[h]",
        ":0", ":65535", ":65536", "://", "\u{f6}",
    ];
    let mut bench = Bench::new("ssh_behaviour_generated");
    let mut state = 0x9e37_79b9_u32;
    let mut below = |limit: usize| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as usize % limit
    };
    let (mut asked, mut refused) = (0, 0);
    for _ in 0..1500 {
        let mut address = BEGINNINGS[below(BEGINNINGS.len())].to_string();
        for _ in 0..=below(7) {
            address.push_str(PIECES[below(PIECES.len())]);
        }
        // (a folder that is there needs no server, and `h:/a` with a single letter is one of Windows to the engine)
        let bytes = address.as_bytes();
        if bytes[0] == b'-'
            || bench.work.join(&address).exists()
            || (bytes[0].is_ascii_alphabetic() && bytes.get(1) == Some(&b':'))
        {
            continue;
        }
        let variables = bench.prepare(&address, OPENSSH, &[]);
        let theirs = bench.git(&["ls-remote", "origin"], &variables);
        let ours = sgd_core::arguments_for_ssh(&address).map_or_else(String::new, |arguments| {
            arguments.iter().fold("ssh".to_string(), |line, argument| format!("{line} [{}]", argument.display()))
        });
        asked += usize::from(!theirs.0.is_empty());
        // what is refused on purpose: a password on the command line, and no host
        let host = theirs.0.split(" [git-upload-pack").next().unwrap().rsplit_once(" [").map_or("", |(_, host)| host);
        let host = host.trim_end_matches(']');
        let is_refused = match host.rsplit_once('@') {
            Some((user, host)) => user.contains(':') || host.is_empty(),
            None => host.is_empty(),
        };
        if ours.is_empty() && is_refused {
            refused += usize::from(!theirs.0.is_empty());
        } else if theirs.0 != ours {
            bench.wrong.push(format!("{address:?}\n   Git  {theirs:?}\n   ours {ours:?}"));
        }
    }
    bench.end();
    let compared = asked - refused;
    assert!(compared > 300, "{asked} asked, {refused} of them refused by the engine");
}

#[test]
fn how_the_path_is_quoted_for_the_server() {
    gated!();
    let mut bench = Bench::new("ssh_behaviour_quoting");
    for (path, quoted) in [
        ("a'b", r"'a'\''b'"),
        ("a!b", r"'a'\!'b'"),
        ("''", r"''\'''\'''"),
        ("a\"b", "'a\"b'"),
        ("a\\b", r"'a\b'"),
        ("a$b`c`", "'a$b`c`'"),
        ("a b\tc", "'a b\tc'"),
        ("a*?[~;&|<>()#", "'a*?[~;&|<>()#'"),
        ("\u{f6}", "'\u{f6}'"),
    ] {
        let seen = bench.both(&format!("h.invalid:{path}"), OPENSSH, &[]);
        bench.same(path, &format!("ssh [h.invalid] [git-upload-pack {quoted}]"), seen);
    }
    bench.end();
}

const WITH_PORT: &str = "ssh://h.invalid:22/a";
const SSH: &str = "[-p] [22] [h.invalid] [git-upload-pack '/a']";
const PLINK: &str = "[-P] [22] [h.invalid] [git-upload-pack '/a']";
const TORTOISE: &str = "[-batch] [-P] [22] [h.invalid] [git-upload-pack '/a']";
/// Asked whether it is an OpenSSH; it says no, and a simple program takes no port.
const ASKED: &str = "[-G] [-p] [22] [h.invalid]";

#[test]
fn the_name_of_the_program_says_which_options_it_takes() {
    gated!();
    let mut bench = Bench::new("ssh_behaviour_names");
    for (path, options) in [
        ("ssh", SSH),
        ("ssh.exe", SSH),
        ("2/SSH", SSH),
        ("plink", PLINK),
        ("2/PLINK.EXE", PLINK),
        ("tortoiseplink", TORTOISE),
        ("TortoisePlink.exe", TORTOISE),
        ("tool", ASKED),
    ] {
        let expected = format!("{} {options}", path.trim_start_matches("2/"));
        let path = format!("@/{path}");
        let seen = bench.both(WITH_PORT, &[("core.sshCommand", &path)], &[]);
        bench.same(&format!("core.sshCommand {path}"), &expected, seen);
        let seen = bench.both(WITH_PORT, &[], &[("GIT_SSH", &path)]);
        bench.same(&format!("GIT_SSH {path}"), &expected, seen);
    }
    // of a command line the first word counts, read with its quotes
    for (command, expected) in [
        ("@/plink -v", format!("plink [-v] {PLINK}")),
        ("'@/plink' -v", format!("plink [-v] {PLINK}")),
        ("\"@/a folder/plink\" -v", format!("plink [-v] {PLINK}")),
        ("@/a\\ folder/plink -v", format!("plink [-v] {PLINK}")),
        ("X=1 @/plink", format!("plink {ASKED}")),
        // (a blank before the name leaves an empty first word, which is no plink)
        (" @/plink", format!("plink {ASKED}")),
        ("@/plink \t", format!("plink {PLINK}")),
        ("'@/plink -v", String::new()),
        ("@/plink -v \"", String::new()),
    ] {
        let seen = bench.both(WITH_PORT, &[("core.sshCommand", command)], &[]);
        bench.same(command, &expected, seen);
    }
    bench.end();
}

#[test]
fn a_named_variant_comes_before_the_name() {
    gated!();
    let mut bench = Bench::new("ssh_behaviour_variants");
    for (word, for_tool, for_plink) in [
        ("ssh", SSH, SSH),
        ("plink", PLINK, PLINK),
        ("putty", PLINK, PLINK),
        ("tortoiseplink", TORTOISE, TORTOISE),
        ("simple", "", ""),
        ("auto", ASKED, PLINK),
        // any other word, also one in capitals, and nothing at all
        ("SSH", SSH, SSH),
        ("Plink", SSH, SSH),
        ("other", SSH, SSH),
        ("", SSH, SSH),
    ] {
        for (program, options) in [("tool", for_tool), ("plink", for_plink)] {
            let expected = if options.is_empty() { String::new() } else { format!("{program} {options}") };
            let command = ("core.sshCommand", &*format!("@/{program}"));
            let seen = bench.both(WITH_PORT, &[command, ("ssh.variant", word)], &[]);
            bench.same(&format!("ssh.variant={word:?} {program}"), &expected, seen);
            let seen = bench.both(WITH_PORT, &[command], &[("GIT_SSH_VARIANT", word)]);
            bench.same(&format!("GIT_SSH_VARIANT={word:?} {program}"), &expected, seen);
        }
    }
    let settings = [("core.sshCommand", "@/tool"), ("ssh.variant", "plink")];
    let seen = bench.both(WITH_PORT, &settings, &[("GIT_SSH_VARIANT", "auto")]);
    bench.same("GIT_SSH_VARIANT=auto before ssh.variant", &format!("tool {ASKED}"), seen);
    bench.end();
}

/// A program that is not there: without a shell Git says so itself, with one it only sees that nothing was read.
#[test]
fn which_characters_bring_in_a_shell() {
    gated!();
    let mut bench = Bench::new("ssh_behaviour_shell");
    let (mut plain, mut shell) = (String::new(), String::new());
    for c in (' '..='~').filter(|c| !c.is_ascii_alphanumeric()).chain(['\t', '\n', '\u{f6}']) {
        let command = format!("@/none{c}x");
        let kind = ("ssh.variant", "ssh");
        let seen = bench.both("ssh://h.invalid/a", &[("core.sshCommand", &command), kind], &[]);
        if seen.0.1.starts_with("fatal: cannot exec") {
            plain.push(c)
        } else {
            shell.push(c)
        }
        bench.same(&format!("core.sshCommand with {c:?}"), "", seen);
        // GIT_SSH is a file name, whatever is in it
        let seen = bench.both("ssh://h.invalid/a", &[kind], &[("GIT_SSH", &command)]);
        assert!(seen.0.1.starts_with("fatal: cannot exec"), "{c:?}: {seen:?}");
        bench.same(&format!("GIT_SSH with {c:?}"), "", seen);
    }
    assert_eq!(plain, "!+,-./:@]^_{}\u{f6}");
    assert_eq!(shell, " \"#$%&'()*;<=>?[\\`|~\t\n");
    bench.end();
}

/// Where the engine differs on purpose.
#[test]
fn what_the_engine_does_not_do_as_git() {
    gated!();
    let bench = Bench::new("ssh_behaviour_differences");
    let plain = "ssh [h.invalid] [git-upload-pack '/a']";
    for (what, address, variables, git, engine) in [
        // it would stand on the command line, where every user of the computer can read it
        ("a password", "ssh://u:p@h.invalid/a", &[][..], "ssh [u:p@h.invalid] [git-upload-pack '/a']", ""),
        ("no host", "ssh:///a", &[], "ssh [] [git-upload-pack '/a']", ""),
        // a current OpenSSH refuses such names itself
        ("an option behind a user", "u@-h:a", &[], "ssh [u@-h] [git-upload-pack 'a']", ""),
        ("a sign for a shell", "h;a:a", &[], "ssh [h;a] [git-upload-pack 'a']", ""),
        // to Git an empty value is one, and nothing can be started with it
        ("an empty GIT_SSH_COMMAND", "ssh://h.invalid/a", &[("GIT_SSH_COMMAND", "")], "", plain),
    ] {
        let (theirs, ours) = bench.both(address, OPENSSH, variables);
        assert_eq!((theirs.0.as_str(), ours.0.as_str()), (git, engine), "{what}: {theirs:?} {ours:?}");
    }
    // a program of an unknown name that is not there: Git says it for the question and again for the start
    let (theirs, ours) = bench.both("ssh://h.invalid/a", &[("core.sshCommand", "@/none")], &[]);
    let times = |seen: &Seen| seen.1.matches("fatal: cannot exec").count();
    assert_eq!((times(&theirs), times(&ours)), (2, 1), "{theirs:?} {ours:?}");
}

/// An operation: its name, Git's arguments, the service it asks for, and the engine's way.
type Run<'a> = (&'a str, &'a [&'a str], &'a str, &'a dyn Fn() -> anyhow::Result<()>);

/// Every operation that takes an address reads it in the same way; what only saves it changes nothing in it and starts
/// nothing.
#[test]
fn every_operation_takes_an_address_in_the_same_way() {
    gated!();
    let mut bench = Bench::new("ssh_behaviour_operations");
    for (address, there, is_as_in_git) in [
        ("h.invalid:a", "[h.invalid] ? 'a'", true),
        ("u@[::1]:a", "[u@::1] ? 'a'", true),
        ("ssh://h.invalid:+22/a", "[-p] [+22] [h.invalid] ? '/a'", true),
        ("ssh://h.invalid:99999/a", "[h.invalid:99999] ? '/a'", true),
        ("ssh://h.invalid:-1/a", "[h.invalid:-1] ? '/a'", true),
        ("ssh://h.invalid:22x/a", "[h.invalid:22x] ? '/a'", true),
        ("[::1]:a", "[::1] ? 'a'", true),
    ] {
        let mut variables = bench.prepare(address, &[], &[("GIT_SSH_COMMAND", "@/ssh")]);
        let mut all = engine_variables();
        all.append(&mut variables.clone());
        // (a clone has no settings of its own yet)
        variables.push(("GIT_CONFIG_PARAMETERS".into(), "'protocol.version'='0'".into()));
        let engine = harness::git(all);
        let location = engine.open(&bench.work).unwrap();
        let (none, target) = (Cancel::new(), bench.work.join("../clone"));
        let folder = target.to_str().unwrap().to_string();
        let runs: [Run; 5] = [
            ("clone", &["clone", "--", address, &folder], "upload", &|| {
                engine.clone_repository(address, &target, &none, None).map(|_| ())
            }),
            ("fetch", &["fetch", "origin"], "upload", &|| engine.fetch(&location, &none, None).map(|_| ())),
            ("push", &["push", "origin", "main"], "receive", &|| engine.push(&location, "main", Some("origin"), None)),
            ("connection check", &["ls-remote", "--", address, "HEAD"], "upload", &|| {
                engine.check_remote(&location, address, &none, None)
            }),
            ("submodule add", &["submodule", "add", "--", address, "sub"], "upload", &|| {
                engine.add_submodule(&location, address, "sub", None, None, &none).map(|_| ())
            }),
        ];
        for (what, arguments, service, run) in runs {
            let expected = format!("ssh {}]", there.replace("? ", &format!("[git-{service}-pack ")));
            let theirs = bench.git(arguments, &variables);
            assert!(!target.exists() && !bench.work.join("sub").exists() && !bench.work.join(".gitmodules").exists());
            let error = run().unwrap_err();
            let ours = (bench.taken(), format!("{error:#}"));
            assert!(!target.exists() && !bench.work.join("sub").exists() && !bench.work.join(".gitmodules").exists());
            if theirs.0 != expected || (ours.0 == expected) != is_as_in_git {
                bench.wrong.push(format!("{what} {address}\n   Git  {theirs:?}\n   ours {ours:?}"));
            }
        }
        for (name, is_new) in [("added", true), ("origin", false)] {
            let command = if is_new { "add" } else { "set-url" };
            let by_git = if is_new { "theirs" } else { "origin" };
            run_git(&bench.work, &["remote", command, by_git, address]);
            assert_eq!(run_git(&bench.work, &["config", &format!("remote.{by_git}.url")]), address);
            let remote = sgd_core::Remote { name: name.into(), url: address.into(), account: String::new() };
            engine.save_remote(&location, &remote, is_new).unwrap();
            assert_eq!(run_git(&bench.work, &["config", &format!("remote.{name}.url")]), address);
            assert_eq!(bench.taken(), "", "{command}");
        }
    }
    bench.end();
}

/// A folder with the name of an address: a clone takes the folder, a fetch the server.
#[test]
fn a_folder_with_the_name_of_an_address_is_taken_by_a_clone_only() {
    gated!();
    let mut bench = Bench::new("ssh_behaviour_folder");
    for (address, there, is_as_in_git) in [("h.invalid:a", "[h.invalid]", true), ("[::1]:a", "[::1]", true)] {
        let folder = bench.work.join(address);
        std::fs::create_dir(&folder).unwrap();
        run_git(&folder, &["init", "--quiet", "--bare"]);
        let expected = format!("ssh {there} [git-upload-pack 'a']");
        let seen = bench.both(address, OPENSSH, &[]);
        if is_as_in_git {
            bench.same(address, &expected, seen);
        } else {
            assert_eq!((seen.0.0.as_str(), seen.1.0.as_str()), (&*expected, ""), "{seen:?}");
        }
        run_git(&bench.work, &["clone", "--quiet", address, "copy"]);
        assert!(bench.work.join("copy/.git").exists());
        std::fs::remove_dir_all(bench.work.join("copy")).unwrap();
    }
    bench.end();
}

/// What Git adds where the engine has nothing to compare: the engine speaks protocol 0 and has no choice of the network.
#[test]
fn what_git_adds_for_a_newer_protocol_and_a_chosen_network() {
    gated!();
    let bench = Bench::new("ssh_behaviour_git_only");
    for (program, batch, for_protocol) in
        [("ssh", "", "[-o] [SendEnv=GIT_PROTOCOL] "), ("plink", "", ""), ("tortoiseplink", "[-batch] ", "")]
    {
        let command = format!("@/{program}");
        let variables = bench.prepare("ssh://h.invalid/a", &[("core.sshCommand", &command)], &[]);
        for (arguments, added) in [
            (&["-c", "protocol.version=0", "fetch", "origin"][..], ""),
            (&["-c", "protocol.version=1", "fetch", "origin"], for_protocol),
            (&["-c", "protocol.version=2", "fetch", "origin"], for_protocol),
            (&["fetch", "-4", "origin"], "[-4] "),
            (&["fetch", "-6", "origin"], "[-6] "),
        ] {
            let expected = format!("{program} {added}{batch}[h.invalid] [git-upload-pack '/a']");
            assert_eq!(bench.git(arguments, &variables).0, expected, "{arguments:?}");
        }
    }
    let variables = bench.prepare("ssh://h.invalid/a", &[("core.sshCommand", "@/tool")], &[]);
    let simple = "tool [-G] [h.invalid]\ntool [h.invalid] [git-upload-pack '/a']";
    assert_eq!(bench.git(&["fetch", "origin"], &variables).0, simple);
    let (started, said) = bench.git(&["fetch", "-4", "origin"], &variables);
    assert_eq!(started, "tool [-G] [-4] [h.invalid]");
    assert_eq!(said, "fatal: ssh variant 'simple' does not support -4");
}

/// Without a setting it is `ssh` from `PATH` (the engine then has its own ssh, unless the ssh settings need the program).
/// It runs at the top of the checkout, and does not learn which repository it is for.
#[test]
fn what_git_starts_without_a_setting_and_in_which_surroundings() {
    gated!();
    let bench = Bench::new("ssh_behaviour_surroundings");
    let mut variables = bench.prepare("ssh://h.invalid/a", &[], &[]);
    variables.push(("PATH".into(), format!("{}:{}", bench.tools.display(), std::env::var("PATH").unwrap())));
    assert_eq!(bench.git(&["fetch", "origin"], &variables).0, "ssh [h.invalid] [git-upload-pack '/a']");

    let ssh = bench.tools.join("ssh");
    std::fs::write(&ssh, "#!/bin/sh\n{ pwd -P; env | grep '^GIT_' | cut -d= -f1; } >> \"$RECORD\"\nexit 1\n").unwrap();
    let (work, sub) = (std::fs::canonicalize(&bench.work).unwrap(), bench.work.join("sub"));
    std::fs::create_dir(&sub).unwrap();
    for (name, value) in [("GIT_DIR", ".git"), ("GIT_WORK_TREE", ""), ("GIT_INDEX_FILE", ".git/index")] {
        variables.push((name.into(), work.join(value).to_str().unwrap().into()));
    }
    let sub = sub.to_str().unwrap();
    for (version, told) in [("0", false), ("2", true)] {
        let version = format!("protocol.version={version}");
        let seen = bench.git(&["-C", sub, "-c", &version, "fetch", "origin"], &variables).0;
        let lines: Vec<&str> = seen.lines().collect();
        assert_eq!(lines[0], work.to_str().unwrap());
        for name in
            ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_PREFIX", "GIT_CONFIG_COUNT", "GIT_CONFIG_PARAMETERS"]
        {
            assert!(!lines.contains(&name), "{version}: {seen}");
        }
        assert_eq!(lines.contains(&"GIT_PROTOCOL"), told, "{version}: {seen}");
    }
}
