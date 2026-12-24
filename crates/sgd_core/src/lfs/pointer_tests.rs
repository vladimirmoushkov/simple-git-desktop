//! What is a pointer, asked of git-lfs itself: its clean filter gives a pointer back as it is and makes a new one of
//! everything else.

use super::*;
use crate::index_tests::common::{self, Sandbox};
use std::io::Write;
use std::process::Stdio;

fn git_lfs_clean(sandbox: &Sandbox, content: &[u8]) -> Vec<u8> {
    let mut child = common::command()
        .current_dir(sandbox.path(&["repo"]))
        .args(["lfs", "clean", "--", "x.bin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start git-lfs");
    child.stdin.take().unwrap().write_all(content).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "git-lfs is needed: {}", String::from_utf8_lossy(&output.stderr));
    output.stdout
}

#[test]
fn a_pointer_is_what_git_lfs_takes_for_one() {
    let sandbox = Sandbox::new("lfs_pointer_forms");
    sandbox.init("repo");
    let v = "version https://git-lfs.github.com/spec/v1\n";
    let id = "a1".repeat(32);
    let oid = format!("oid sha256:{id}\n");
    let ext = |name: &str| format!("ext-{name} sha256:{id}\n");
    let plain = format!("{v}{oid}size 3\n");
    let mut cases: Vec<Vec<u8>> = [
        plain.clone(),
        plain.trim_end().to_string(),
        format!(" \n\t{plain}\n \n"),
        format!("\u{a0}{plain}\u{3000}\u{85}\u{b}\u{c}"),
        format!("\u{feff}{plain}"),
        plain.replace('\n', "\r\n"),
        format!("{v}\n{oid}size 3\n"),
        format!("{v} \n{oid}size 3\n"),
        format!("{v}{oid}size 3\nzoo 1\n"),
        format!("{v}zoo 1\n{oid}size 3\n"),
        format!("{v}size 3\n{oid}"),
        format!("{v}{oid}"),
        format!("{v}size 3\n"),
        v.to_string(),
        plain.replace("v1", "v2"),
        plain.replace("https:", "http:"),
        plain.replace("v1\n", "v1 \n"),
        plain.replace("https://git-lfs.github.com/spec/v1", OLD_VERSIONS[0]),
        plain.replace("https://git-lfs.github.com/spec/v1", OLD_VERSIONS[1]),
        plain.replace("sha256", "md5"),
        plain.replace("oid ", "oid  "),
        plain.replace("oid ", "oid\t"),
        plain.replace("a1a1", "A1A1"),
        plain.replacen("a1", "a", 1),
        plain.replacen("a1", "a11", 1),
        plain.replacen("a1", "g1", 1),
        format!("{v}{}{oid}size 3\n", ext("0-foo")),
        format!("{}{v}{oid}size 3\n", ext("0-foo")),
        format!("{v}{oid}{}size 3\n", ext("0-foo")),
        format!("{v}{oid}size 3\n{}", ext("0-foo")),
        format!("{v}{}{}{oid}size 3\n", ext("1-b"), ext("0-a")),
        format!("{v}{}{}{oid}size 3\n", ext("0-b"), ext("0-a")),
        format!("{v}{}{}{oid}size 3\n", ext("0-a"), ext("0-a")),
        format!("{v}{}{oid}size 3\n", ext("10-foo")),
        format!("{v}{}{oid}size 3\n", ext("0-")),
        format!("{v}{}{oid}size 3\n", ext("0-a-b")),
        format!("{v}{}{oid}size 3\n", ext("0-a!")),
        format!("{v}{}{oid}size 3\n", ext("0-\u{e4}")),
        format!("{v}x{}{oid}size 3\n", ext("0-a")),
        format!("{v}ext-0-a sha256:zz\n{oid}size 3\n"),
        String::new(),
        "plain text\n".to_string(),
    ]
    .into_iter()
    .map(String::into_bytes)
    .collect();
    for size in ["+3", "03", "-3", "-0", "3 ", "1_0", "0", "", "3.0", "9223372036854775807", "9223372036854775808"] {
        cases.push(format!("{v}{oid}size {size}\n").into_bytes());
    }
    for length in [LIMIT - 1, LIMIT, LIMIT + 1] {
        cases.push(format!("{plain}{}", "\n".repeat(length - plain.len())).into_bytes());
    }
    cases.push([v.as_bytes(), b"ext-0-a\xff sha256:", id.as_bytes(), b"\n", oid.as_bytes(), b"size 3\n"].concat());
    cases.push([v.as_bytes(), b"\xff\n", oid.as_bytes(), b"size 3\n"].concat());
    let (mut pointers, mut contents) = (0, 0);
    for case in cases {
        let theirs = git_lfs_clean(&sandbox, &case);
        let shown = String::from_utf8_lossy(&case).into_owned();
        assert_eq!(theirs, clean(case.clone()), "{shown:?}");
        if !case.is_empty() {
            assert_eq!(theirs == case, decode(&case).is_some(), "{shown:?}");
            *(if theirs == case { &mut pointers } else { &mut contents }) += 1;
        }
    }
    assert!(pointers >= 15 && contents >= 25, "{pointers} pointers, {contents} contents");
}

#[test]
fn what_a_pointer_says_is_read() {
    let id = "0f".repeat(32);
    let found = decode(text(&id, 12).as_bytes()).unwrap();
    assert_eq!(found, Pointer { oid: id.clone(), size: 12, extended: false });
    let extended = text(&id, 12).replacen("oid", &format!("ext-0-x sha256:{}\noid", "1".repeat(64)), 1);
    assert_eq!(decode(extended.as_bytes()).unwrap(), Pointer { oid: id, size: 12, extended: true });
}

/// Who looks for pointers may pass over what is shorter.
#[test]
fn the_shortest_pointer_is_one() {
    let shortest = format!("version {}\noid sha256:{}\nsize 1", OLD_VERSIONS[1], "0f".repeat(32));
    assert_eq!((shortest.len(), decode(shortest.as_bytes()).is_some()), (SHORTEST, true));
    assert!([VERSION, OLD_VERSIONS[0]].iter().all(|version| version.len() >= OLD_VERSIONS[1].len()));
}
