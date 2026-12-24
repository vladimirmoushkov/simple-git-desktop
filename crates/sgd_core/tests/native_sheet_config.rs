//! artifacts/nogit/design/behaviour-config.md: how Git reads and edits a configuration file. Every line of the sheet is a
//! case here, compared with the real Git. The case's id is the line's.

mod common;
mod sheet;

use common::{Sandbox, command};
use sgd_core::native_write::{ConfigScope, get_config, set_config};
use sheet::shown;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

/// Ids that differ from Git today.
const READ_FAILS: &[&str] = &[];
const UNSET_FAILS: &[&str] = &[];
const SET_FAILS: &[&str] = &[];

/// (id, the whole file, the key that is read, unset or set)
const FILES: &[(&str, &str, &str)] = &[
    // comments around a header and a setting
    ("h01", "[one] # said\n\tkey = 1\n", "one.key"),
    ("h02", "[one] ; said\n\tkey = 1\n", "one.key"),
    ("h03", "[one]# said\n\tkey = 1\n\tother = 2\n", "one.key"),
    ("h04", "# about one\n[one]\n\tkey = 1\n", "one.key"),
    ("h05", "# about the file\n\n[one]\n\tkey = 1\n", "one.key"),
    ("h06", "[two]\n\tx = 1\n# about one\n[one]\n\tkey = 1\n", "one.key"),
    ("h07", "[one]\n\tkey = 1\n\n# about two\n[two]\n\tx = 1\n", "one.key"),
    ("h08", "[one]\n\t# about the key\n\tkey = 1\n", "one.key"),
    ("h09", "[one]\n\tkey = 1\n\t# after the key\n", "one.key"),
    ("h10", "[one]\n\tkey = 1\n\n\t; after an empty line\n", "one.key"),
    ("h11", "[one]\n\tkey = 1 # said\n", "one.key"),
    ("h12", "[one] key = 1 # said\n", "one.key"),
    ("h13", "[one] key = 1\n\tother = 2\n", "one.key"),
    ("h14", "[one]\n\n\tkey = 1\n\n", "one.key"),
    ("h15", "[two]\n\tx = 1\n\n[one]\n\tkey = 1\n\n[three]\n\ty = 1\n", "one.key"),
    // continuation lines
    ("c01", "[one]\n\tkey = a\\\nb\n\tother = 2\n", "one.key"),
    ("c02", "[one]\n\tkey = a \\\n\t\tb\n", "one.key"),
    ("c03", "[one]\n\tkey = a\\\n\\\nb\n", "one.key"),
    ("c04", "[one]\n\tkey = a\\", "one.key"),
    ("c05", "[one]\n\tkey = a\\\n", "one.key"),
    ("c06", "[one]\n\tkey = \"a\\\nb\"\n", "one.key"),
    ("c07", "[one]\n\t# said \\\n\tkey = 1\n", "one.key"),
    ("c08", "[one]\n\tkey = 1 # said \\\n\tother = 2\n", "one.other"),
    ("c09", "[one]\r\n\tkey = a\\\r\nb\r\n\tother = 2\r\n", "one.key"),
    ("c10", "[one]\n\tother = a\\\n[two]\n\tkey = 1\n", "two.key"),
    // quotes and space around a value
    ("q01", "[one]\n\tkey = \"a b\"\n", "one.key"),
    ("q02", "[one]\n\tkey = \" a \"\n", "one.key"),
    ("q03", "[one]\n\tkey = a\"b\"c\n", "one.key"),
    ("q04", "[one]\n\tkey = \"a;b#c\"\n", "one.key"),
    ("q05", "[one]\n\tkey = a#b\n", "one.key"),
    ("q06", "[one]\n\tkey = a ;b\n", "one.key"),
    ("q07", "[one]\n\tkey = \"abc\n", "one.key"),
    ("q08", "[one]\n\tkey = \"a\" # said\n", "one.key"),
    ("q09", "[one]\n\tkey = \"\"\n", "one.key"),
    ("q10", "[one]\n\tkey =    spaced    out    \n", "one.key"),
    ("q11", "[one]\n\tkey = a\tb\n", "one.key"),
    ("q12", "[one]\n\tkey = \"a\"\"b\"\n", "one.key"),
    ("q13", "[one]\n\t\tkey\t=\t1\t\n", "one.key"),
    ("q14", "[one]\n\tkey =\n", "one.key"),
    ("q15", "[one]\n\tkey\n\tother = 2\n", "one.key"),
    ("q16", "[one]\n\tkey # said\n", "one.key"),
    ("q17", "[one]\n\x0bkey = 1\n", "one.key"),
    ("q18", "[one]\n\tkey = 1\x0c\n", "one.key"),
    ("q19", "[one]\n\tkey = a \"  \" b\n", "one.key"),
    // escapes in a value
    ("e01", "[one]\n\tkey = a\\nb\n", "one.key"),
    ("e02", "[one]\n\tkey = a\\tb\n", "one.key"),
    ("e03", "[one]\n\tkey = a\\bb\n", "one.key"),
    ("e04", "[one]\n\tkey = a\\\\b\n", "one.key"),
    ("e05", "[one]\n\tkey = a\\\"b\n", "one.key"),
    ("e06", "[one]\n\tkey = a\\xb\n", "one.key"),
    ("e07", "[one]\n\tkey = a\\ b\n", "one.key"),
    ("e08", "[one]\n\tkey = a\\rb\n", "one.key"),
    // several sections of one name
    ("s01", "[one]\n\tkey = 1\n[one]\n\tother = 2\n", "one.key"),
    ("s02", "[one]\n\tother = 2\n[one]\n\tkey = 1\n", "one.key"),
    ("s03", "[one]\n[one]\n\tkey = 1\n", "one.key"),
    ("s04", "[one]\n\tkey = 1\n[one]\n", "one.key"),
    ("s05", "[one]\n\tkey = 1\n[two]\n\tx = 1\n[one]\n\ty = 2\n", "one.key"),
    ("s06", "[one]\n\tkey = 1\n[one]\n\tkey = 2\n", "one.key"),
    ("s07", "[one]\n\tkey = 1\n\tkey = 2\n", "one.key"),
    ("s08", "[one]\n\tother = 1\n[two]\n\tx = 1\n[one]\n\ty = 2\n", "one.key"),
    ("s09", "[one]\n\tkey = 1\n[One]\n\tother = 2\n", "one.key"),
    // names of sections, subsections and settings
    ("n01", "[one \"a.b\"]\n\tkey = 1\n", "one.a.b.key"),
    ("n02", "[one \"a \\\"q\\\" b\"]\n\tkey = 1\n", "one.a \"q\" b.key"),
    ("n03", "[one \"back\\\\slash\"]\n\tkey = 1\n", "one.back\\slash.key"),
    ("n04", "[one \"x\\y\"]\n\tkey = 1\n", "one.xy.key"),
    ("n05", "[one.Sub]\n\tkey = 1\n", "one.sub.key"),
    ("n06", "[one.Sub]\n\tkey = 1\n", "one.Sub.key"),
    ("n07", "[one \"Sub\"]\n\tkey = 1\n", "one.sub.key"),
    ("n08", "[one \"Sub\"]\n\tkey = 1\n", "ONE.Sub.KEY"),
    ("n09", "[One]\n\tKey = 1\n", "one.key"),
    ("n10", "[one \"s]\"]\n\tkey = 1\n", "one.s].key"),
    ("n11", "[one \"a b\"]\n\tkey = 1\n", "one.a b.key"),
    ("n12", "[one \"s\" ]\n\tkey = 1\n", "one.s.key"),
    ("n13", "[ one ]\n\tkey = 1\n", "one.key"),
    ("n14", "[one  \"s\"]\n\tkey = 1\n", "one.s.key"),
    ("n15", "[one \"\"]\n\tkey = 1\n", "one..key"),
    ("n16", "[one \"a#b;c\"]\n\tkey = 1\n", "one.a#b;c.key"),
    ("n17", "[one.a.b]\n\tkey = 1\n", "one.a.b.key"),
    ("n18", "[on-e]\n\tke-y1 = 1\n", "on-e.ke-y1"),
    ("n19", "[one \"s\"]\n\tkey = 1\n[one.s]\n\tother = 2\n", "one.s.key"),
    ("n20", "[one \"b\u{e9}\"]\n\tkey = \u{e9}\n", "one.b\u{e9}.key"),
    // sections that hold nothing
    ("m01", "[empty]\n[one]\n\tkey = 1\n", "one.key"),
    ("m02", "[one]\n\tkey = 1\n[empty]\n", "one.key"),
    ("m03", "[one]\n\n[two]\n\tx = 1\n", "one.key"),
    ("m04", "[one]\n\tkey = 1\n\n\n[two]\n\tx = 1\n", "one.key"),
    ("m05", "[one]\n", "one.key"),
    ("m06", "", "one.key"),
    ("m07", "# only a comment\n", "one.key"),
    // line ends, the mark at the start, the last line
    ("l01", "[one]\r\n\tkey = 1\r\n[two]\r\n\tx = 1\r\n", "one.key"),
    ("l02", "[one]\r\n\tkey = 1\r\n\tother = 2\r\n", "one.key"),
    ("l03", "[one]\n\tkey = 1\r\n\tother = 2\n", "one.key"),
    ("l04", "[one]\r\tkey = 1\r", "one.key"),
    ("l05", "\u{feff}[one]\n\tkey = 1\n", "one.key"),
    ("l06", "\u{feff}# said\n[one]\n\tkey = 1\n\tother = 2\n", "one.key"),
    ("l07", "\u{feff}[one]\n\tkey = 1\n[two]\n\tx = 1\n", "one.key"),
    ("l08", "[one]\n\tkey = 1", "one.key"),
    ("l09", "[one]", "one.key"),
    ("l10", "[one]\n\tkey = 1\n[two]\n\tx = 1", "one.key"),
    ("l11", "[one]\n\tkey = 1\n# end", "one.key"),
    ("l12", "[two]\n\tx = 1", "one.key"),
    ("l13", "[one]\n\tkey = 1\n\tother = 2", "one.key"),
    // damaged files
    ("d01", "[one\n\tkey = 1\n", "one.key"),
    ("d02", "[one]\n\tkey = 1\n[two\n", "one.key"),
    ("d03", "[one]\n\tkey = 1\n\t= x\n", "one.key"),
    ("d04", "[one]\n\t1key = 1\n\tkey = 1\n", "one.key"),
    ("d05", "[one]\n\tkey_a = 1\n\tkey = 1\n", "one.key"),
    ("d06", "key = 1\n[one]\n\tkey = 2\n", "one.key"),
    ("d07", "[]\n\tkey = 1\n[one]\n\tkey = 1\n", "one.key"),
    ("d08", "[one]\n\tkey 1\n", "one.key"),
    ("d09", "[one]\n\tkey = a\0b\n", "one.key"),
    ("d10", "[one]\n\tkey = 1\n[one \"x]\n", "one.key"),
    ("d11", "[one]\n\t-key = 1\n\tkey = 1\n", "one.key"),
    ("d12", "[one]\n\tkey = 1\n]\n", "one.key"),
];

/// The one file the built-in side works on. It stands in for the person's own configuration, so that a damaged file does
/// not stand in the way of a repository; where libgit2 looks is one for the whole process, so the tests take turns.
fn ours_file() -> (&'static Path, std::sync::MutexGuard<'static, ()>) {
    static PLACE: OnceLock<(Sandbox, PathBuf)> = OnceLock::new();
    static TURN: Mutex<()> = Mutex::new(());
    let turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let (_, file) = PLACE.get_or_init(|| {
        let sandbox = Sandbox::new("sheet_config_ours");
        let file = sandbox.path(&["ours"]);
        (sandbox, file)
    });
    (file, turn)
}

/// `git config --file <file> <arguments>`: the exit code and what it printed.
fn gits(file: &Path, arguments: &[&str]) -> (i32, Vec<u8>) {
    let output = command().args(["config", "--file"]).arg(file).args(arguments).output().expect("git config");
    (output.status.code().expect("an exit code"), output.stdout)
}

#[derive(Clone, Copy, PartialEq)]
enum Do {
    Read,
    Unset,
    Set,
}

fn over_files(what: Do, failing: &[&str], want_failing: bool) {
    let sandbox = Sandbox::new("sheet_config");
    let theirs = sandbox.path(&["theirs"]);
    let (ours, _turn) = ours_file();
    let built_in = common::native(vec![("GIT_CONFIG_GLOBAL".to_string(), ours.to_str().unwrap().to_string())]);
    let (mut lines, mut differences) = (Vec::new(), Vec::new());
    for (id, before, key) in FILES {
        if !sheet::takes(id, failing, want_failing) {
            continue;
        }
        std::fs::write(&theirs, before).unwrap();
        std::fs::write(ours, before).unwrap();
        let arguments: &[&str] = match what {
            Do::Read => &["--get", key],
            Do::Unset => &["--unset", key],
            Do::Set => &[key, "new value"],
        };
        let (code, printed) = gits(&theirs, arguments);
        let after = std::fs::read(&theirs).unwrap();
        let (same, got, said) = match what {
            Do::Read => {
                let want = (code == 0).then(|| printed.strip_suffix(b"\n").unwrap_or(&printed).to_vec());
                let said = match &want {
                    Some(value) => format!("exit 0, {}", shown(value)),
                    None => format!("exit {code}"),
                };
                let result = get_config(&built_in, None, ConfigScope::Global, key);
                let same = match &result {
                    Ok(Some(value)) => want.as_deref() == Some(value.as_bytes()),
                    Ok(None) => code == 1,
                    Err(_) => code != 0 && code != 1,
                };
                (same, format!("{result:?}"), said)
            }
            Do::Unset => {
                let result = set_config(&built_in, None, ConfigScope::Global, key, None);
                let same = match &result {
                    Ok(true) => code == 0,
                    Ok(false) => code == 5,
                    Err(_) => code != 0,
                };
                (same, format!("{result:?}"), format!("exit {code}, {}", left(before.as_bytes(), &after)))
            }
            Do::Set => {
                let result = set_config(&built_in, None, ConfigScope::Global, key, Some("new value"));
                (result.is_ok() == (code == 0), format!("{result:?}"), {
                    format!("exit {code}, {}", left(before.as_bytes(), &after))
                })
            }
        };
        lines.push(format!("| {id} | {} | `{key}` | {said} |", shown(before.as_bytes())));
        let written = std::fs::read(ours).unwrap();
        if !same || written != after {
            differences
                .push(format!("{id}: Git {said}\n    built in {got}, left {}", left(before.as_bytes(), &written)));
        }
    }
    let family = match what {
        Do::Read => "config-read",
        Do::Unset => "config-unset",
        Do::Set => "config-set",
    };
    sheet::record(family, &lines);
    sheet::verdict(differences);
}

fn left(before: &[u8], after: &[u8]) -> String {
    if before == after { "file unchanged".to_string() } else { format!("file {}", shown(after)) }
}

#[test]
fn a_setting_is_read_as_git_reads_it() {
    over_files(Do::Read, READ_FAILS, false);
}

#[test]
fn a_setting_is_unset_as_git_unsets_it() {
    over_files(Do::Unset, UNSET_FAILS, false);
}

#[test]
fn a_setting_is_written_as_git_writes_it() {
    over_files(Do::Set, SET_FAILS, false);
}
