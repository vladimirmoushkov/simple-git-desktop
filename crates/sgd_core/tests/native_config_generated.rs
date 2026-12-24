//! Configuration files made at random, read and edited by Git and by the built-in engine: the values, the refusals and
//! every byte of the file afterwards are the same.

mod common;

use common::{Sandbox, command};
use sgd_core::native_write::config_text::{count_of, unset_all};
use sgd_core::native_write::{ConfigScope, get_config, set_config};
use std::path::Path;

/// xorshift64: the same files every time.
struct Rng(u64);

impl Rng {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % limit
    }

    fn some(&mut self, of: &[&str], most: usize) -> String {
        (0..1 + self.below(most)).map(|_| of[self.below(of.len())]).collect()
    }
}

/// Whole lines, for the places of settings, comments and sections of one name beside each other.
const LINES: &[&str] = &[
    "[one]\n",
    "[one]\n",
    "[one]\n",
    "[two]\n",
    "\tkey = 1\n",
    "\tkey = 1\n",
    "\tkey = 1\n",
    "\tother = 2\n",
    "# c\n",
    "\n",
    "[one] ",
    "[one] # c\n",
    "[ONE]\n",
    "[two] ",
    "  \n",
    "\tkey = 1 # c\n",
    "[one \"a\"]\n",
    "[one]\t\n",
    " [one]\n",
    "\t; c\n",
    "key=1\n",
];

/// Parts of lines, for the syntax.
const PARTS: &[&str] = &[
    "a",
    "b",
    "=",
    "=",
    "\"",
    "\\",
    "\\",
    "#",
    ";",
    " ",
    "\t",
    "\n",
    "\n",
    "[",
    "]",
    ".",
    "-",
    "_",
    "1",
    "\r\n",
    "\r",
    "\\\n",
    "\\n",
    "\\\"",
    "[one]\n",
    "[a \"b\"]\n",
    "\tkey = ",
    "\u{e9}",
    "\u{c}",
    "\\\r\n",
    "x = ",
];

/// Git's exit code, what it printed, and what it left.
fn git(file: &Path, text: &str, arguments: &[&str]) -> (i32, Vec<u8>, String) {
    std::fs::write(file, text).unwrap();
    let output = command().args(["config", "--file"]).arg(file).args(arguments).output().expect("git config");
    (output.status.code().expect("an exit code"), output.stdout, std::fs::read_to_string(file).unwrap())
}

fn verdict(files: usize, answered: usize, differences: &[String]) {
    println!("CONFIG {files} files, {answered} that Git takes, {} differences", differences.len());
    assert!(answered * 10 > files, "too few of the files are ones Git takes");
    assert!(differences.is_empty(), "{}", differences[..differences.len().min(10)].join("\n"));
}

#[test]
fn settings_are_removed_from_generated_files() {
    let sandbox = Sandbox::new("config_generated_unset");
    let file = sandbox.path(&["theirs"]);
    let (mut random, mut answered, mut differences) = (Rng(0x5EED_0001), 0, Vec::new());
    for _ in 0..1500 {
        let mut text = random.some(LINES, 9);
        if random.below(7) == 0 {
            text.pop();
        }
        let (code, _, left) = git(&file, &text, &["--unset-all", "one.key"]);
        answered += usize::from(code == 0);
        let ours = unset_all(&text, "one.key");
        let same = match &ours {
            Ok(Some(edited)) => code == 0 && *edited == left,
            Ok(None) => code == 5,
            Err(_) => code != 0 && code != 5,
        };
        if !same {
            differences.push(format!("{text:?}\n    Git {code} {left:?}\n    ours {ours:?}"));
        }
    }
    verdict(1500, answered, &differences);
}

#[test]
fn settings_are_written_and_read_in_generated_files() {
    let sandbox = Sandbox::new("config_generated_set");
    let (theirs, ours) = (sandbox.path(&["theirs"]), sandbox.path(&["ours"]));
    std::fs::write(&ours, "").unwrap();
    let built_in = common::native(vec![("GIT_CONFIG_GLOBAL".to_string(), ours.to_str().unwrap().to_string())]);
    let (mut random, mut answered, mut differences) = (Rng(0x5EED_0002), 0, Vec::new());
    for round in 0..1500 {
        let text = if round % 2 == 0 {
            random.some(LINES, 9)
        } else {
            ["", "[one]\n", "[one]\n\tkey = "][random.below(3)].to_string() + &random.some(PARTS, 12)
        };
        let value = ["v", " a", "a ", "a\tb", "a#b", "a;b", "a\"b\\c", "a\nb", "a\rb", "", "\u{e9} "][random.below(11)];
        // (a file that only one side takes shows in both answers)
        let (code, printed, _) = git(&theirs, &text, &["--null", "--get", "one.key"]);
        std::fs::write(&ours, &text).unwrap();
        let read = get_config(&built_in, None, ConfigScope::Global, "one.key");
        let same = match &read {
            Ok(Some(value)) => code == 0 && printed.strip_suffix(b"\0") == Some(value.as_bytes()),
            Ok(None) => code == 1,
            Err(_) => code > 1,
        };
        if !same {
            differences.push(format!("read {text:?}\n    Git {code} {:?}\n    ours {read:?}", printed.escape_ascii()));
        }
        // Git loses the CR of a blank line beside a change; that is left to the test of the module.
        if text.contains('\r') {
            continue;
        }
        let (code, _, left) = git(&theirs, &text, &["one.key", value]);
        answered += usize::from(code == 0);
        let written = set_config(&built_in, None, ConfigScope::Global, "one.key", Some(value));
        let ours = std::fs::read_to_string(&ours).unwrap();
        if written.is_ok() != (code == 0) || ours != left {
            differences
                .push(format!("write {text:?} {value:?}\n    Git {code} {left:?}\n    ours {written:?} {ours:?}"));
        }
        assert_eq!(count_of(&text, "one.key").is_none(), read.is_err(), "{text:?}");
    }
    verdict(1500, answered, &differences);
}
