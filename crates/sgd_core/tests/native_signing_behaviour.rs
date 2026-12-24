//! What Git 2.56.1 asks of a signing program and what it takes for an answer, seen from the program: every line of
//! artifacts/nogit/design/signing-behaviour.md is a case here, done by Git and by the engine. The programs are stand-ins
//! that write down what they are given and do what the case says. (Unix scripts, so this file is empty on Windows.)
#![cfg(unix)]

mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write::{CommitRequest, commit};
use sgd_core::{Cancel, CherryPickOptions, Git, GitError};
use std::path::Path;
use support::*;

/// It writes down its folder, its arguments (of a temporary file: the mode and the content) and its input, then does what
/// `$DO` says. `$file` is the last argument.
const STAND_IN: &str = r#"#!/bin/sh
{
  echo "folder $PWD"
  for word in "$@"; do
    file=$word
    case "$word" in
      "$TMPDIR"/*) echo "file $(ls -l "$word" | cut -c1-10)"; cat "$word"; echo "<end" ;;
      *) echo "argument <$word>" ;;
    esac
  done
  case "$1" in --status*) echo "input"; cat ;; esac
} >> "$RECORD"
eval "$DO"
"#;

/// The command that names a key: it writes down its arguments and does what `$KEY_DO` says.
const KEYS: &str = r#"#!/bin/sh
{ printf 'words '; printf '<%s>' "$@"; echo; } >> "$RECORD"
eval "$KEY_DO"
"#;

const PGP: &str = r#"printf -- '-----BEGIN PGP SIGNATURE-----\n\nxyz\n-----END PGP SIGNATURE-----\n'"#;
const CREATED: &str = "echo '[GNUPG:] SIG_CREATED D 22 8 00 1 A' >&2";
const SSH: &str = r#"printf -- '-----BEGIN SSH SIGNATURE-----\nxyz\n-----END SSH SIGNATURE-----\n' > "$file.sig""#;
const PUBLIC: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIHOTV7Zh8jh9OsOHCch45ORarTOalTqTxEoEZfcGaEYQ a comment";

/// What becomes of the commit.
#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    /// The same object from both.
    Signed,
    /// None from either, exit code 128, and each says this.
    Fails(&'static str),
    /// Git makes a commit that nobody can verify. The engine makes none (decided for this application).
    OnlyGit,
    /// Git's commit has no empty line after the signature, so the first line of its message is a header. The engine's has
    /// that line and is else the same (decided for this application).
    WholeMessage,
}
use End::*;

struct Stage {
    sandbox: Sandbox,
    pair: Pair,
    start: String,
    /// The commit's names and dates are given in the environment.
    dated: bool,
}

impl Stage {
    fn new(name: &str, format: &str) -> Stage {
        let sandbox = Sandbox::new(name);
        let pair = Pair::new(&sandbox);
        for folder in ["tmp-git", "tmp-native", "with blank"] {
            std::fs::create_dir(sandbox.path(folder)).unwrap();
        }
        common::write_hook(sandbox.path("tool"), STAND_IN).unwrap();
        common::write_hook(sandbox.path("with blank").join("tool"), STAND_IN).unwrap();
        common::write_hook(sandbox.path("keys"), KEYS).unwrap();
        let start = head_id(&pair.git);
        let stage = Stage { sandbox, pair, start, dated: true };
        stage.config("commit.gpgSign", "true");
        stage.config("gpg.format", format);
        stage.config(&format!("gpg.{format}.program"), &stage.path("tool"));
        stage
    }

    fn path(&self, name: &str) -> String {
        self.sandbox.path(name).display().to_string()
    }

    fn config(&self, name: &str, value: &str) {
        self.pair.both(|d| git_ok(d, &["config", name, value]));
    }

    fn unset(&self, name: &str) {
        self.pair.both(|d| git_try(d, &["config", "--unset-all", name]));
    }

    /// One commit by each, and what the programs wrote down, the same from both.
    fn case(&self, what: &str, end: End, variables: &[(&str, &str)]) -> String {
        let environment = |side: &str| {
            let mut all = if self.dated { dated(T0 + 1000) } else { Vec::new() };
            all.push(("TMPDIR".into(), self.path(&format!("tmp-{side}"))));
            all.push(("RECORD".into(), self.path(&format!("{side}.record"))));
            all.extend(variables.iter().map(|(name, value)| (name.to_string(), value.to_string())));
            all
        };
        self.pair.both(|d| {
            git_ok(d, &["reset", "-q", "--hard", &self.start]);
            write(d, "case.txt", &format!("{what}\n"));
            git_ok(d, &["add", "case.txt"]);
        });
        for side in ["git", "native"] {
            std::fs::write(self.path(&format!("{side}.record")), "").unwrap();
        }
        let theirs = git_try_env(&self.pair.git, &environment("git"), &["commit", "-q", "-m", "signed"]);
        let native = environment("native");
        let engine = native_with(&native.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect::<Vec<_>>());
        let request = CommitRequest { message: "signed".into(), default_identity: None };
        let ours = commit(&engine, &self.pair.location(), &request, &Cancel::new());
        let record = |side: &str, checkout: &Path| {
            let text = std::fs::read_to_string(self.path(&format!("{side}.record"))).unwrap();
            text.replace(&std::fs::canonicalize(checkout).unwrap().display().to_string(), "CHECKOUT")
        };
        let (seen, by_ours) = (record("git", &self.pair.git), record("native", &self.pair.native));
        let head = |d: &Path| git_ok(d, &["cat-file", "commit", "HEAD"]);
        match end {
            Signed => {
                assert!(theirs.ok(), "{what}: git: {}", theirs.text());
                ours.unwrap_or_else(|error| panic!("{what}: {error:#}"));
                assert_eq!(head(&self.pair.native), head(&self.pair.git), "{what}");
                assert!(head(&self.pair.git).contains("\ngpgsig "), "{what}");
            }
            WholeMessage => {
                assert!(theirs.ok(), "{what}: git: {}", theirs.text());
                ours.unwrap_or_else(|error| panic!("{what}: {error:#}"));
                let damaged = head(&self.pair.git);
                let (headers, message) = damaged.split_at(damaged.len() - "signed\n".len());
                assert!(headers.ends_with(" SIGNATURE-----\n") && message == "signed\n", "{what}: {damaged}");
                assert_eq!(head(&self.pair.native), format!("{headers}\n{message}"), "{what}");
            }
            Fails(says) => {
                assert_eq!(theirs.code, 128, "{what}: {}", theirs.text());
                assert!(theirs.stderr.contains(says), "{what}: git: {}", theirs.text());
                let error = ours.expect_err(what);
                assert!(error.to_string().contains(says), "{what}: {error:#}");
                if let Some(known) = error.downcast_ref::<GitError>() {
                    assert_eq!(known.exit_code, 128, "{what}");
                }
            }
            OnlyGit => {
                assert!(theirs.ok(), "{what}: git: {}", theirs.text());
                assert!(ours.is_err(), "{what}");
            }
        }
        if !matches!(end, Signed | WholeMessage) {
            assert_eq!(head_id(&self.pair.native), self.start, "{what}");
        }
        assert_eq!(by_ours, seen, "{what}");
        assert_eq!(std::fs::read_dir(self.path("tmp-native")).unwrap().count(), 0, "{what}: a temporary file is left");
        seen
    }
}

#[test]
fn what_gpg_and_gpgsm_are_given() {
    for format in ["openpgp", "x509"] {
        let stage = Stage::new(&format!("given_{format}"), format);
        let good = format!("{PGP}; {CREATED}");
        let who = format!("argument <{} <{}>>\n", COMMITTER.0, COMMITTER.1);
        let seen = stage.case("no key", Signed, &[("DO", &good)]);
        assert!(seen.starts_with("folder CHECKOUT\nargument <--status-fd=2>\nargument <-bsau>\n"), "{seen}");
        assert!(seen.contains(&format!("{who}input\ntree ")) && seen.ends_with("\n\nsigned\n"), "{seen}");
        stage.config("user.signingKey", "ABCD 12");
        assert!(stage.case("a key", Signed, &[("DO", &good)]).contains("argument <ABCD 12>\ninput\n"));
        stage.config(&format!("gpg.{format}.program"), &stage.path("with blank/tool"));
        stage.case("a program with a blank in its path", Signed, &[("DO", &good)]);
    }
}

#[test]
fn what_is_a_signature_of_gpg() {
    let stage = Stage::new("answer_gpg", "openpgp");
    let failed = Fails("gpg failed to sign the data");
    let with = |text: &str| format!("printf -- '{text}'; {CREATED}");
    for (what, end, script) in [
        ("the line on the output only", failed, format!("{PGP}; echo '[GNUPG:] SIG_CREATED D'")),
        ("no line", failed, PGP.to_string()),
        ("the line with nothing after its blank", Signed, format!("{PGP}; echo '[GNUPG:] SIG_CREATED ' >&2")),
        ("the line without its blank", failed, format!("{PGP}; echo '[GNUPG:] SIG_CREATED' >&2")),
        ("the words inside a line", failed, format!("{PGP}; echo 'x [GNUPG:] SIG_CREATED D' >&2")),
        ("the line after others", Signed, format!("{PGP}; echo 'gpg: hello' >&2; {CREATED}")),
        ("exit code 1 with the line", failed, format!("{PGP}; {CREATED}; exit 1")),
        ("killed", failed, format!("{PGP}; {CREATED}; kill -9 $$")),
        ("its error output is shown", Fails("the reason"), "echo the reason >&2; exit 2".to_string()),
        ("no error output", Fails("(no gpg output)"), "exit 2".to_string()),
        (
            "CR before LF goes, another CR stays",
            Signed,
            with(r"-----BEGIN PGP SIGNATURE-----\r\n\r\nx\ry\r\n-----END PGP SIGNATURE-----\r\n"),
        ),
        ("no LF at the end", WholeMessage, with(r"-----BEGIN PGP SIGNATURE-----\n\nx\n-----END PGP SIGNATURE-----")),
        ("nothing", OnlyGit, CREATED.to_string()),
        ("other text", OnlyGit, with(r"hello\n")),
    ] {
        stage.case(what, end, &[("DO", &script)]);
    }
}

#[test]
fn what_ssh_keygen_is_given() {
    let stage = Stage::new("given_ssh", "ssh");
    let key = stage.path("some key");
    std::fs::write(&key, "not looked into\n").unwrap();
    let home = base_variables().into_iter().find(|(name, _)| name == "HOME").unwrap().1;
    const START: &str =
        "folder CHECKOUT\nargument <-Y>\nargument <sign>\nargument <-n>\nargument <git>\nargument <-f>\n";
    let named = |value: &str| format!("{START}argument <{value}>\nfile -rw-------\ntree ");
    let literal = |text: &str| format!("{START}file -rw-------\n{text}<end\nargument <-U>\nfile -rw-------\ntree ");
    let short = PUBLIC.replace("ssh-ed25519", "ssh-other");
    for (what, value, start) in [
        ("a file", key.as_str(), named(&key)),
        ("a file in the home folder", "~/some key", named(&format!("{home}/some key"))),
        ("a file that is not there", "/no/such/key", named("/no/such/key")),
        ("a relative file", "rel", named("rel")),
        ("a public key", PUBLIC, literal(PUBLIC)),
        ("a public key of any kind that begins with ssh-", &short, literal(&short)),
        ("key:: before a public key", &format!("key::{PUBLIC}"), literal(PUBLIC)),
        ("key:: before anything", "key::foo", literal("foo")),
        ("key:: alone", "key::", literal("")),
        ("another kind without key::", "ecdsa-sha2-nistp256 AAA", named("ecdsa-sha2-nistp256 AAA")),
        ("a blank before key::", " key::x", named(" key::x")),
        ("capitals", "SSH-ed25519 A", named("SSH-ed25519 A")),
        ("the prefix of optional paths is a part of the name", ":(optional)/no/key", named(":(optional)/no/key")),
    ] {
        stage.config("user.signingKey", value);
        let seen = stage.case(what, Signed, &[("DO", SSH)]);
        assert!(seen.starts_with(&start), "{what}: {seen}\nand not\n{start}");
        assert!(seen.ends_with("\n\nsigned\n<end\n"), "{what}: {seen}");
    }
}

#[test]
fn what_is_a_signature_of_ssh_keygen() {
    let stage = Stage::new("answer_ssh", "ssh");
    stage.config("user.signingKey", "/no/such/key");
    let cr = r#"printf -- '-----BEGIN SSH SIGNATURE-----\r\nx\ry\r\n-----END SSH SIGNATURE-----\r\n' > "$file.sig""#;
    let cut = r#"printf -- '-----BEGIN SSH SIGNATURE-----\nx\n-----END SSH SIGNATURE-----' > "$file.sig""#;
    let old = "echo 'usage: ssh-keygen' >&2; exit 1";
    for (what, end, script) in [
        ("what it prints is not looked at", Signed, format!("{SSH}; echo hello")),
        ("its error output does not matter when it succeeds", Signed, format!("{SSH}; echo 'usage: x' >&2")),
        ("CR before LF goes, another CR stays", Signed, cr.to_string()),
        ("no LF at the end", WholeMessage, cut.to_string()),
        ("no file", Fails("failed to write commit object"), "exit 0".to_string()),
        ("exit code 1 with the file", Fails("the reason"), format!("{SSH}; echo the reason >&2; exit 1")),
        ("killed", Fails("died of signal 9"), format!("{SSH}; kill -9 $$")),
        ("a program without -Y", Fails("ssh-keygen -Y sign is needed for ssh signing"), old.to_string()),
        ("an empty file", OnlyGit, r#": > "$file.sig""#.to_string()),
        ("other text", OnlyGit, r#"echo hello > "$file.sig""#.to_string()),
    ] {
        stage.case(what, end, &[("DO", &script)]);
    }
    // Git leaves the signature of a program that failed after it wrote it (twice here); the engine leaves nothing
    let left = std::fs::read_dir(stage.path("tmp-git")).unwrap().map(|entry| entry.unwrap().path()).collect::<Vec<_>>();
    assert!(left.len() == 2 && left.iter().all(|path| path.extension().is_some_and(|end| end == "sig")), "{left:?}");
}

#[test]
fn what_the_command_that_names_a_key_may_answer() {
    let stage = Stage::new("key_command", "ssh");
    let neither = Fails("either user.signingkey or gpg.ssh.defaultKeyCommand needs to be configured");
    assert_eq!(stage.case("no key and no command", neither, &[("DO", SSH)]), "");
    stage.config("gpg.ssh.defaultKeyCommand", &stage.path("keys"));
    let literal = |text: &str| format!("file -rw-------\n{text}<end\nargument <-U>\n");
    let public = format!("echo '{PUBLIC}'");
    for (what, script, key) in [
        ("key:: and a line end", "echo key::one", literal("one")),
        ("a public key", public.as_str(), literal(PUBLIC)),
        ("the first of two lines", r"printf 'key::one\nkey::two\n'", literal("one")),
        ("no line end", "printf key::one", literal("one")),
        ("a CR stays", r"printf 'key::one\r\n'", literal("one\r")),
        ("with error output", "echo key::one; echo hello >&2", literal("one")),
    ] {
        let seen = stage.case(what, Signed, &[("DO", SSH), ("KEY_DO", script)]);
        assert!(seen.contains(&key), "{what}: {seen}");
    }
    const NONE: End = Fails("user.signingKey needs to be set for ssh signing");
    for (what, script) in [
        ("an empty first line", r"printf '\nkey::one\n'"),
        ("another first line", "echo hello; echo key::one"),
        ("nothing", ":"),
        ("exit code 3 with a key", "echo key::one; exit 3"),
    ] {
        let seen = stage.case(what, NONE, &[("DO", SSH), ("KEY_DO", script)]);
        assert!(!seen.contains("argument"), "{what}: the program ran: {seen}");
    }
    let author = r#"echo "the author $GIT_AUTHOR_NAME, $GIT_AUTHOR_DATE" >> "$RECORD"; echo key::one"#;
    let seen = stage.case("it is told the author too", Signed, &[("DO", SSH), ("KEY_DO", author)]);
    assert!(seen.contains("the author Fixture") && seen.contains(", @"), "{seen}");
    stage.config("user.signingKey", "");
    assert_eq!(stage.case("an empty user.signingKey", NONE, &[("DO", SSH), ("KEY_DO", "echo key::one")]), "");
    stage.config("user.signingKey", "/no/such/key");
    let seen = stage.case("not asked when there is a key", Signed, &[("DO", SSH), ("KEY_DO", "echo key::one")]);
    assert!(!seen.contains("words"), "{seen}");
}

/// The cases of the words of a command line in artifacts/nogit/design/ssh-behaviour.md.
#[test]
fn a_command_line_is_split_as_git_splits_it() {
    let stage = Stage::new("key_command_words", "ssh");
    let environment = [("DO", SSH), ("KEY_DO", "echo key::one")];
    for (line, words) in [
        (" a b", "<a><b>"),
        ("  a\tb", "<a><b>"),
        (" a\nb", "<a><b>"),
        (" a  ", "<a><>"),
        ("  ", "<>"),
        (" 'a b' c", "<a b><c>"),
        (r#" "a b" c"#, "<a b><c>"),
        (" x'a b'y", "<xa by>"),
        (r#" x"a b"y"#, "<xa by>"),
        (r" a\ b", "<a b>"),
        (r#" "a\"b" "a\\b" "a\nb""#, r#"<a"b><a\b><anb>"#),
        (r" 'a\b'", r"<a\b>"),
        (r" 'a'\''b'", "<a'b>"),
        (r#" "" b"#, "<><b>"),
        (" ''", "<>"),
        (" $HOME * a;b a|b ~/x #c", "<$HOME><*><a;b><a|b><~/x><#c>"),
    ] {
        stage.config("gpg.ssh.defaultKeyCommand", &format!("{}{line}", stage.path("keys")));
        let seen = stage.case(line, Signed, &environment);
        assert!(seen.starts_with(&format!("words {words}\n")), "{line:?}: {seen}");
    }
    for (line, says) in [(r" a\", r"cmdline ends with \"), (" 'a", "unclosed quote"), (r#" "a"#, "unclosed quote")] {
        stage.config("gpg.ssh.defaultKeyCommand", &format!("{}{line}", stage.path("keys")));
        assert_eq!(stage.case(line, Fails(says), &environment), "", "{line:?}");
    }
    stage.config("gpg.ssh.defaultKeyCommand", "  ");
    stage.case("blanks only", Fails("cannot run"), &environment);
}

/// Generated lines: Git alone runs the command, and says for a name that is not there which name it looked for.
#[test]
fn generated_command_lines_are_split_as_git_splits_them() {
    const PIECES: [&str; 18] = [
        " ", " ", " ", "  ", "\t", "\n", "\r", "'", "'", "\"", "\"", "\\", "\\", "a", "b c", "\u{e9}", "$x;*#", "\u{b}",
    ];
    let sandbox = Sandbox::new("generated_words");
    let checkout = sandbox.path("checkout");
    std::fs::create_dir(&checkout).unwrap();
    git_ok(&checkout, &["init", "-q", "-b", "main"]);
    git_ok(&checkout, &["config", "user.name", "Test"]);
    git_ok(&checkout, &["config", "user.email", "test@example.com"]);
    let (program, record) = (sandbox.path("words"), sandbox.path("record"));
    let text = format!("#!/bin/sh\n{{ printf '%s\\n' $#; printf '<%s>' \"$@\"; }} > '{}'\nexit 1\n", record.display());
    common::write_hook(&program, text).unwrap();
    let program = program.to_str().unwrap();
    let mut seed = 0x5917_u64;
    let mut below = |limit: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % limit as u64) as usize
    };
    let (mut started, mut unfinished, mut elsewhere, mut wrong) = (0, 0, 0, Vec::new());
    for round in 0..400 {
        let mut line = match round % 10 {
            0 => format!("'{program}'"),
            1 => format!("\"{program}\""),
            2 => format!(" {program}"),
            _ => program.to_string(),
        };
        if round % 4 != 0 {
            line.push(' ');
        }
        line.extend((0..below(9)).map(|_| PIECES[below(PIECES.len())]));
        let _ = std::fs::remove_file(&record);
        let settings = ["gpg.format=ssh", "commit.gpgSign=true", &format!("gpg.ssh.defaultKeyCommand={line}")];
        let mut arguments: Vec<&str> = settings.iter().flat_map(|setting| ["-c", setting]).collect();
        arguments.extend(["commit", "-q", "--allow-empty", "-m", "none"]);
        let theirs = git_try(&checkout, &arguments);
        assert_eq!(theirs.code, 128, "{line:?}: {}", theirs.text());
        let seen = std::fs::read_to_string(&record).unwrap_or_default();
        let is_right = match sgd_core::native_write::words_of_a_command(&line) {
            Err(why) => {
                unfinished += 1;
                seen.is_empty() && theirs.stderr.contains(&format!("defaultKeyCommand: {why}"))
            }
            Ok(words) if words[0] == program => {
                started += 1;
                let shown: String = words[1..].iter().map(|word| format!("<{word}>")).collect();
                let shown = if shown.is_empty() { "<>".to_string() } else { shown };
                seen == format!("{}\n{shown}", words.len() - 1)
            }
            Ok(words) => {
                elsewhere += 1;
                // (a name with a `/` is told in other words, and Git shows control characters as `?`)
                let name = words[0].replace(['\u{b}', '\r'], "?");
                let told = [format!("cannot run {name}: "), format!("cannot exec '{name}': ")];
                seen.is_empty() && told.iter().any(|told| theirs.stderr.contains(told))
            }
        };
        if !is_right {
            wrong.push(format!("{line:?}: Git {seen:?} {}", theirs.stderr));
        }
    }
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
    assert!(started > 150 && unfinished > 80 && elsewhere > 20, "{started}, {unfinished}, {elsewhere}");
}

#[test]
fn which_program_is_started() {
    let stage = Stage::new("which_program", "ssh");
    stage.config("user.signingKey", "/no/such/key");
    let bin = stage.sandbox.path("bin");
    std::fs::create_dir(&bin).unwrap();
    for name in ["by-name", "t;x $y"] {
        common::write_hook(bin.join(name), STAND_IN).unwrap();
    }
    common::write_hook(bin.join("no-first-line"), STAND_IN.strip_prefix("#!/bin/sh\n").unwrap()).unwrap();
    std::fs::write(bin.join("not-executable"), STAND_IN).unwrap();
    common::write_hook(bin.join("no-interpreter"), "#!/no/such/interpreter\n").unwrap();
    // (the system does not know the format, `sh` gets it and finds no command in it)
    common::write_hook(bin.join("broken-program"), "\u{7f}ELF\u{1}\u{1}no program\n").unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let environment = [("DO", SSH), ("PATH", path.as_str())];
    let home = base_variables().into_iter().find(|(name, _)| name == "HOME").unwrap().1;
    common::write_hook(Path::new(&home).join("behaviour-signer"), STAND_IN).unwrap();
    let at = |name: &str| bin.join(name).display().to_string();
    for (what, value) in [
        ("a name in PATH", "by-name".to_string()),
        ("a path with characters of the shell", at("t;x $y")),
        ("a script without a first line", at("no-first-line")),
        ("a program in the home folder", "~/behaviour-signer".to_string()),
    ] {
        stage.config("gpg.ssh.program", &value);
        assert!(stage.case(what, Signed, &environment).contains("argument <-Y>"), "{what}");
    }
    for (what, value) in [
        ("words after the program", format!("{} extra", at("by-name"))),
        ("a file that is not executable", at("not-executable")),
        ("a script whose interpreter is not there", at("no-interpreter")),
        ("a file of an unknown format", at("broken-program")),
        ("a path that is not there", at("absent")),
        ("a name that is not there", "no-such-program".to_string()),
        ("a folder", bin.display().to_string()),
        ("an empty setting", String::new()),
    ] {
        stage.config("gpg.ssh.program", &value);
        assert_eq!(stage.case(what, Fails("failed to write commit object"), &environment), "", "{what}");
    }
    stage.unset("gpg.ssh.program");
}

/// What Git adds to the variables that it was started with, and what it leaves alone.
#[test]
fn the_environment_of_the_program() {
    let stage = Stage::new("environment", "ssh");
    stage.config("user.signingKey", "/no/such/key");
    let names =
        "GIT_PREFIX GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL GPG_TTY SSH_ASKPASS LC_ALL";
    let script = format!(r#"for name in {names}; do eval "echo $name \${{$name-unset}}"; done >> "$RECORD"; {SSH}"#);
    let seen = stage.case(
        "the environment",
        Signed,
        &[("DO", &script), ("GPG_TTY", "/dev/x"), ("SSH_ASKPASS", "/a"), ("LC_ALL", "C")],
    );
    let expected = "GIT_PREFIX\nGIT_DIR unset\nGIT_WORK_TREE unset\nGIT_INDEX_FILE unset\n";
    assert!(seen.contains(expected) && seen.contains("GPG_TTY /dev/x\nSSH_ASKPASS /a\nLC_ALL C\n"), "{seen}");
}

/// The author is in the environment too, when it came from the settings. (The program fails, so that the two may differ in time.)
#[test]
fn the_author_in_the_environment_of_the_program() {
    let mut stage = Stage::new("environment_author", "openpgp");
    stage.dated = false;
    stage.config("user.name", "From Config");
    stage.config("user.email", "config@example.com");
    stage.config("user.signingKey", "K");
    let script = r#": > "$RECORD"; echo "$GIT_AUTHOR_NAME, $GIT_AUTHOR_EMAIL, $(echo "$GIT_AUTHOR_DATE" | tr 0-9 9)" >> "$RECORD"; exit 1"#;
    let seen = stage.case("the author", Fails("gpg failed to sign the data"), &[("DO", script)]);
    assert_eq!(seen, "From Config, config@example.com, @9999999999 +9999\n");
}

const AUTHOR_OF_THE_PICK: &str = "Side Author, side@example.com, @1600000000 -0130\n";

/// Two branches, signed by a program that writes down the author it is given. The author of `side` is another person's,
/// the one of the settings makes everything else; no variable names an author.
fn two_branches(name: &str, conflict: bool) -> Stage {
    let stage = Stage::new(name, "openpgp");
    stage.config("user.name", "From Config");
    stage.config("user.email", "config@example.com");
    let change = |branch: &str, author: &[(&str, &str)]| {
        let mut variables = dated(T0 + 100);
        variables.extend(author.iter().map(|(name, value)| (name.to_string(), value.to_string())));
        stage.pair.both(|d| {
            let made = |arguments: &[&str]| {
                let made = git_try_env(d, &variables, arguments);
                assert!(made.ok(), "{}", made.text());
            };
            made(&["checkout", "-q", "-B", branch, &stage.start]);
            write(d, if conflict { "both.txt" } else { branch }, &format!("{branch}\n"));
            made(&["add", "-A"]);
            made(&["-c", "commit.gpgSign=false", "commit", "-q", "-m", branch]);
        });
    };
    let side = [
        ("GIT_AUTHOR_NAME", "Side Author"),
        ("GIT_AUTHOR_EMAIL", "side@example.com"),
        ("GIT_AUTHOR_DATE", "1600000000 -0130"),
    ];
    change("side", &side);
    change("main", &[]);
    stage
}

impl Stage {
    fn author_environment(&self, side: &str) -> Vec<(String, String)> {
        let unset = "${GIT_AUTHOR_NAME-unset}, ${GIT_AUTHOR_EMAIL-unset}, ${GIT_AUTHOR_DATE-unset}";
        vec![
            ("TMPDIR".into(), self.path(&format!("tmp-{side}"))),
            ("RECORD".into(), self.path(&format!("{side}.record"))),
            ("DO".into(), format!(r#"echo "{unset}" > "$RECORD"; {PGP}; {CREATED}"#)),
            ("GIT_EDITOR".into(), "true".into()),
        ]
    }

    fn git(&self, arguments: &[&str]) -> Out {
        git_try_env(&self.pair.git, &self.author_environment("git"), arguments)
    }

    fn engine(&self) -> Git {
        let variables = self.author_environment("native");
        native_with(&variables.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect::<Vec<_>>())
    }

    fn resolve(&self) {
        self.pair.both(|d| {
            write(d, "both.txt", "resolved\n");
            git_ok(d, &["add", "both.txt"]);
        });
    }

    /// Git's program was given the author `expected`, and so was ours. (In a date of now each digit is a 9.)
    fn both_were_given(&self, expected: &str) {
        let given = |side: &str| {
            let text = std::fs::read_to_string(self.path(&format!("{side}.record"))).expect("the program ran");
            if expected.contains("@9999999999") {
                text.chars().map(|c| if c.is_ascii_digit() { '9' } else { c }).collect()
            } else {
                text
            }
        };
        assert_eq!(given("git"), expected, "Git");
        assert_eq!(given("native"), expected, "the engine");
    }

    fn merge(&self) -> anyhow::Result<()> {
        let head = head_id(&self.pair.native);
        self.engine().merge_branch(&self.pair.location(), "main", &head, "side", None, &Cancel::new())
    }

    fn pick(&self) -> sgd_core::CherryPickResult {
        let options = CherryPickOptions { record_origin: false, ..CherryPickOptions::default() };
        let side = git_ok(&self.pair.native, &["rev-parse", "side"]).trim().to_string();
        self.engine().cherry_pick(&self.pair.location(), &[side], &options, None, &Cancel::new()).expect("a result")
    }
}

#[test]
fn the_author_of_the_commit_that_ends_a_stopped_merge() {
    let stage = two_branches("author_stopped_merge", true);
    assert!(!stage.git(&["merge", "side"]).ok());
    stage.merge().expect_err("a conflict");
    stage.resolve();
    let theirs = stage.git(&["commit", "-q", "-m", "merged"]);
    assert!(theirs.ok(), "{}", theirs.text());
    let request = CommitRequest { message: "merged".into(), default_identity: None };
    commit(&stage.engine(), &stage.pair.location(), &request, &Cancel::new()).expect("our commit");
    stage.both_were_given("From Config, config@example.com, @9999999999 +9999\n");
}

#[test]
fn the_author_of_the_commit_that_ends_a_stopped_cherry_pick() {
    let stage = two_branches("author_stopped_pick", true);
    assert!(!stage.git(&["cherry-pick", "side"]).ok());
    assert!(stage.pick().stop.is_some());
    stage.resolve();
    let theirs = stage.git(&["cherry-pick", "--continue"]);
    assert!(theirs.ok(), "{}", theirs.text());
    let ours = stage.engine().continue_cherry_pick(&stage.pair.location(), None, &Cancel::new()).expect("a result");
    assert!(ours.stop.is_none(), "{ours:?}");
    stage.both_were_given(AUTHOR_OF_THE_PICK);
}

#[test]
fn a_merge_without_a_stop_gives_the_program_no_author() {
    let stage = two_branches("author_merge", false);
    let theirs = stage.git(&["merge", "--no-edit", "side"]);
    assert!(theirs.ok(), "{}", theirs.text());
    stage.merge().expect("our merge");
    stage.both_were_given("unset, unset, unset\n");
}

#[test]
fn a_cherry_pick_without_a_stop_gives_the_program_no_author() {
    let stage = two_branches("author_pick", false);
    let theirs = stage.git(&["cherry-pick", "side"]);
    assert!(theirs.ok(), "{}", theirs.text());
    let ours = stage.pick();
    assert!(ours.stop.is_none(), "{ours:?}");
    stage.both_were_given("unset, unset, unset\n");
}
