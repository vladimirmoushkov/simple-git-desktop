//! Questions about history where commit dates say nothing true: no date, the year 2100, whole series of commits that were made
//! with a clock a year wrong. The parents are known here from the generator, so the right answers need no Git. Also: a missing
//! commit never makes a number wrong, it is an error or it does not matter.

mod common;
#[path = "common/histories.rs"]
mod histories;

use common::{Sandbox, run, run_input};
use histories::{Random, checkout};
use sgd_core::Cancel;
use std::collections::HashSet;
use std::fmt::Write;
use std::path::{Path, PathBuf};

/// `commits` commits; the parents of each by number, and the names.
fn odd_history(folder: &Path, random: &mut Random, commits: usize) -> (Vec<Vec<usize>>, Vec<String>) {
    let (mut text, mut parents) = (String::new(), vec![Vec::new()]);
    let (mut series, mut off) = (0, 0i64);
    for mark in 1..=commits {
        if series == 0 && random.below(60) == 0 {
            series = random.below(150) + 1;
            off = if random.below(2) == 0 { 31_536_000 } else { -31_536_000 };
        }
        let mut when = 1_000_000_000 + mark as i64 * 600;
        if series > 0 {
            series -= 1;
            when += off;
        }
        when = match random.below(40) {
            0 => 0,
            1 => 4_102_444_800,
            _ => when,
        };
        let mut of = Vec::new();
        if mark > 1 {
            of.push(mark - 1 - random.below((mark as u64 - 1).min(6)) as usize);
            for _ in 0..random.below(6) / 4 {
                let other = mark - 1 - random.below((mark as u64 - 1).min(200)) as usize;
                if !of.contains(&other) {
                    of.push(other);
                }
            }
        }
        writeln!(
            text,
            "commit refs/tmp/x\nmark :{mark}\ncommitter P <p@example.com> {when} +0000\ndata {}\nm{mark}",
            mark.to_string().len() + 1
        )
        .unwrap();
        for (index, parent) in of.iter().enumerate() {
            writeln!(text, "{} :{parent}", if index == 0 { "from" } else { "merge" }).unwrap();
        }
        text.push('\n');
        parents.push(of);
    }
    let marks = folder.join(".git/marks");
    run_input(folder, &text, &["fast-import", "--quiet", "--force", &format!("--export-marks={}", marks.display())]);
    let mut names = vec![String::new(); commits + 1];
    for line in std::fs::read_to_string(marks).unwrap().lines() {
        let (mark, name) = line[1..].split_once(' ').unwrap();
        names[mark.parse::<usize>().unwrap()] = name.to_string();
    }
    (parents, names)
}

fn reached(parents: &[Vec<usize>], tip: usize) -> HashSet<usize> {
    let (mut seen, mut open) = (HashSet::from([tip]), vec![tip]);
    while let Some(commit) = open.pop() {
        open.extend(parents[commit].iter().copied().filter(|parent| seen.insert(*parent)));
    }
    seen
}

#[test]
fn dates_that_say_nothing_change_no_number() {
    let sandbox = Sandbox::new("odd_dates");
    let histories = std::env::var("SGD_WALK_HISTORIES").map_or(6, |count| count.parse().unwrap());
    let (mut asked, mut wrong) = (0, Vec::new());
    for seed in 1..=histories {
        let mut random = Random(seed * 104_729 + 3);
        let folder = checkout(&sandbox, &format!("h{seed}"), seed % 4 == 0);
        let commits = if seed % 2 == 0 { 400 } else { 4_000 };
        let (parents, names) = odd_history(&folder, &mut random, commits);
        run(&folder, &["config", "core.commitGraph", "false"]);
        if seed % 3 == 0 {
            // of an older half: the newer commits are not in it
            run(&folder, &["config", "core.commitGraph", "true"]);
            run_input(&folder, &format!("{}\n", names[commits / 2]), &["commit-graph", "write", "--stdin-commits"]);
            assert!(folder.join(".git/objects/info/commit-graph").is_file());
        }
        let (mut refs, mut settings, mut pairs) = (String::new(), String::new(), Vec::new());
        for number in 0..120 {
            let one = 1 + random.below(commits as u64) as usize;
            // half of the pairs are near each other
            let two = if number % 2 == 0 {
                1 + random.below(commits as u64) as usize
            } else {
                one.saturating_sub(random.below(40) as usize).max(1)
            };
            let (from, to) = (&names[one], &names[two]);
            writeln!(refs, "create refs/heads/b{number} {from}\ncreate refs/remotes/origin/b{number} {to}").unwrap();
            writeln!(settings, "[branch \"b{number}\"]\n\tremote = origin\n\tmerge = refs/heads/b{number}").unwrap();
            pairs.push((one, two));
        }
        run_input(&folder, &refs, &["update-ref", "--stdin"]);
        run(&folder, &["config", "remote.origin.url", "nowhere"]);
        run(&folder, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
        let config = folder.join(".git/config");
        std::fs::write(&config, std::fs::read_to_string(&config).unwrap() + &settings).unwrap();
        let git = common::native(Vec::new());
        let location = git.open(&folder).unwrap();
        let details = git.read_branch_details(&location, &Cancel::new()).unwrap();
        for (number, (one, two)) in pairs.iter().enumerate() {
            let (left, right) = (reached(&parents, *one), reached(&parents, *two));
            let truth = (left.difference(&right).count() as i64, right.difference(&left).count() as i64);
            let of = &details.tracking[&format!("b{number}")];
            let mut ours = vec![(of.ahead.unwrap(), of.behind.unwrap())];
            // one question at a time, too: it knows nothing from the ones before
            if number % 4 < 2 {
                std::fs::write(folder.join(".git/HEAD"), format!("ref: refs/heads/b{number}\n")).unwrap();
                let ahead = git.list_outgoing_commits(&location, 1).unwrap().count as i64;
                ours.push((ahead, git.list_incoming_commits(&location, 1).unwrap().count as i64));
                assert_eq!(git.count_commits(&location, &names[*one]).unwrap(), left.len() as u64);
                let on = git.is_on_upstream(&location, &names[*one]).unwrap();
                if on != Some(right.contains(one)) {
                    wrong.push(format!("history {seed}, b{number}: on the upstream {on:?}"));
                }
            }
            for ours in ours {
                asked += 1;
                if ours != truth {
                    wrong.push(format!("history {seed}, b{number}: ours {ours:?}, the parents {truth:?}"));
                }
            }
        }
    }
    println!("{asked} pairs, {} wrong", wrong.len());
    assert!(asked > 0 && wrong.is_empty(), "{} of {asked}: {:#?}", wrong.len(), &wrong[..wrong.len().min(8)]);
}

/// The same history from everywhere commits can be: files of their own, one pack, many, a multi-pack-index, another
/// repository's objects, a commit-graph, a pack that is cut off, a pack that Git replaces between two questions.
#[test]
fn every_place_a_commit_can_be_in_gives_the_same_numbers() {
    let sandbox = Sandbox::new("places");
    for sha256 in [false, true] {
        let mut random = Random(77_003);
        let first = checkout(&sandbox, &format!("first{sha256}"), sha256);
        let commits = 4_000;
        let (parents, names) = odd_history(&first, &mut random, commits);
        let (one, two) = (commits, commits / 3);
        let (left, right) = (reached(&parents, one), reached(&parents, two));
        let truth = [left.len(), left.difference(&right).count(), right.difference(&left).count()];
        let set_up = |folder: &Path| {
            for (key, value) in [
                ("core.commitGraph", "false"),
                ("gc.auto", "0"),
                ("remote.origin.url", "nowhere"),
                ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"),
                ("branch.main.remote", "origin"),
                ("branch.main.merge", "refs/heads/main"),
            ] {
                run(folder, &["config", key, value]);
            }
            run(folder, &["update-ref", "refs/heads/main", &names[one]]);
            run(folder, &["update-ref", "refs/remotes/origin/main", &names[two]]);
        };
        // what the packs have to give: Some(true) most of it, Some(false) nothing
        let ask = |folder: &Path, place: &str, from_packs: Option<bool>| {
            let git = common::native(Vec::new());
            let location = git.open(folder).unwrap();
            let before = sgd_core::pack_commits_read_for_tests();
            let ours = [
                git.count_commits(&location, &names[one]).unwrap() as usize,
                git.list_outgoing_commits(&location, 2).unwrap().count,
                git.list_incoming_commits(&location, 2).unwrap().count,
            ];
            assert_eq!(ours, truth, "{place}, SHA-256 {sha256}");
            assert_eq!(git.is_on_upstream(&location, &names[one]).unwrap(), Some(right.contains(&one)), "{place}");
            // (the other test of this program that reads packs can add to the number, so nothing is said about none)
            let read = sgd_core::pack_commits_read_for_tests() - before;
            assert!(from_packs != Some(true) || read > commits / 2, "{place}: {read} commits out of packs");
        };
        let copy = |name: &str| {
            let folder = checkout(&sandbox, &format!("{name}{sha256}"), sha256);
            set_up_objects(&first, &folder);
            set_up(&folder);
            folder
        };
        set_up(&first);
        ask(&first, "one pack", Some(true));

        let loose = copy("loose");
        let pack = the_pack(&loose);
        let aside = sandbox.path(&[&format!("aside{sha256}.pack")]);
        std::fs::rename(&pack, &aside).unwrap();
        std::fs::remove_file(pack.with_extension("idx")).unwrap();
        let input = std::fs::File::open(&aside).unwrap();
        let unpacked = common::command().current_dir(&loose).args(["unpack-objects", "-q"]).stdin(input).status();
        assert!(unpacked.unwrap().success());
        ask(&loose, "files of their own", Some(false));

        // packs of a part each, and the newest commits as files
        let parts = loose;
        for part in 1..=3 {
            let list = run(&parts, &["rev-list", "--objects", &names[commits * part / 4]]);
            let ids: String = list.lines().map(|line| format!("{}\n", line.split(' ').next().unwrap())).collect();
            run_input(&parts, &ids, &["pack-objects", "-q", ".git/objects/pack/pack"]);
        }
        ask(&parts, "packs that overlap, and files", None);
        run(&parts, &["multi-pack-index", "write"]);
        ask(&parts, "a multi-pack-index", None);
        run(&parts, &["repack", "-adfq", "--depth=50", "--window=50"]);
        ask(&parts, "one pack after a repack", None);

        let borrowed = checkout(&sandbox, &format!("borrowed{sha256}"), sha256);
        let objects = first.join(".git/objects");
        std::fs::write(borrowed.join(".git/objects/info/alternates"), format!("{}\n", objects.display())).unwrap();
        set_up(&borrowed);
        ask(&borrowed, "another repository's objects", None);

        let graph = copy("graph");
        run(&graph, &["config", "core.commitGraph", "true"]);
        run(&graph, &["commit-graph", "write", "--reachable"]);
        let uses = sgd_core::commit_graph_uses_for_tests();
        ask(&graph, "a commit-graph", None);
        assert!(sgd_core::commit_graph_uses_for_tests() > uses);

        // the repository is open, and Git puts another pack in the place of this one
        let git = common::native(Vec::new());
        let location = git.open(&graph).unwrap();
        run(&graph, &["config", "core.commitGraph", "false"]);
        assert_eq!(git.count_commits(&location, &names[one]).unwrap() as usize, truth[0]);
        let old = the_pack(&graph);
        run(&graph, &["commit", "--quiet", "--allow-empty", "-m", "one more"]);
        let tip = run(&graph, &["rev-parse", "HEAD"]).trim().to_string();
        run(&graph, &["repack", "-adq"]);
        assert!(cfg!(windows) || !old.exists());
        assert_eq!(git.count_commits(&location, &tip).unwrap() as usize, truth[0] + 1);

        // cut off, and one byte wrong: an error or the right number
        for (name, spoil) in [("cut", true), ("wrong", false)] {
            let folder = copy(name);
            let pack = the_pack(&folder);
            histories::make_writable(&pack);
            let mut bytes = std::fs::read(&pack).unwrap();
            let middle = bytes.len() / 2;
            if spoil {
                bytes.truncate(middle);
            } else {
                bytes[middle] ^= 0x55;
            }
            std::fs::write(&pack, bytes).unwrap();
            let git = common::native(Vec::new());
            let location = git.open(&folder).unwrap();
            match git.count_commits(&location, &names[one]) {
                Ok(count) => assert_eq!(count as usize, truth[0], "{name}"),
                Err(error) => println!("{name}, SHA-256 {sha256}: {error}"),
            }
        }
    }
}

fn the_pack(folder: &Path) -> PathBuf {
    let mut packs = std::fs::read_dir(folder.join(".git/objects/pack")).unwrap().flatten().map(|entry| entry.path());
    packs.find(|path| path.extension().is_some_and(|ending| ending == "pack")).expect("a pack")
}

/// The packs of one repository for another.
fn set_up_objects(from: &Path, to: &Path) {
    let pack = the_pack(from);
    let folder = to.join(".git/objects/pack");
    std::fs::create_dir_all(&folder).unwrap();
    for ending in ["pack", "idx"] {
        let file = pack.with_extension(ending);
        std::fs::copy(&file, folder.join(file.file_name().unwrap())).unwrap();
    }
}

#[test]
fn a_missing_commit_makes_no_number_wrong() {
    let sandbox = Sandbox::new("missing_no_wrong");
    let (mut errors, mut answers, mut needs) = (0, 0, 0);
    for seed in 1..=12u64 {
        let mut random = Random(seed * 7_907 + 11);
        let folder = checkout(&sandbox, &format!("m{seed}"), false);
        let (parents, names) = odd_history(&folder, &mut random, 80);
        run(&folder, &["config", "core.commitGraph", "false"]);
        run(&folder, &["config", "remote.origin.url", "nowhere"]);
        run(&folder, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
        run(&folder, &["config", "branch.main.remote", "origin"]);
        run(&folder, &["config", "branch.main.merge", "refs/heads/main"]);
        run(&folder, &["update-ref", "refs/heads/main", &names[80]]);
        run(&folder, &["update-ref", "refs/remotes/origin/main", &names[80]]);
        let gone = 20 + random.below(40) as usize;
        histories::damage(&sandbox, &folder, &names[gone], true);
        for _ in 0..12 {
            let mut pick = || loop {
                let commit = 1 + random.below(80) as usize;
                if commit != gone {
                    break commit;
                }
            };
            let (one, two) = (pick(), pick());
            // (Git would not name a commit whose history has a hole)
            std::fs::write(folder.join(".git/refs/heads/main"), format!("{}\n", names[one])).unwrap();
            std::fs::write(folder.join(".git/refs/remotes/origin/main"), format!("{}\n", names[two])).unwrap();
            let (left, right) = (reached(&parents, one), reached(&parents, two));
            let git = common::native(Vec::new());
            let location = git.open(&folder).unwrap();
            let mut check = |ours: anyhow::Result<usize>, truth: usize, needed: bool| match ours {
                Ok(ours) => {
                    assert!(!needed, "history {seed}, {one} and {two}: {gone} belongs to the answer and is not missed");
                    assert_eq!(ours, truth, "history {seed}, {one} and {two} without {gone}");
                    answers += 1;
                }
                Err(error) => {
                    assert!(error.to_string().contains(&names[gone]), "{error}");
                    errors += 1;
                }
            };
            let (ahead, behind) = (left.contains(&gone), right.contains(&gone));
            needs += usize::from(ahead != behind);
            let ours = git.list_outgoing_commits(&location, 1).map(|range| range.count);
            check(ours, left.difference(&right).count(), ahead && !behind);
            let ours = git.list_incoming_commits(&location, 1).map(|range| range.count);
            check(ours, right.difference(&left).count(), behind && !ahead);
            let on = git.is_on_upstream(&location, &names[one]).map(|on| usize::from(on.unwrap()));
            check(on, usize::from(right.contains(&one)), false);
        }
    }
    println!("{answers} answers, {errors} errors; {needs} times the missing commit belongs to the answer");
    assert!(answers > 50 && errors > 20 && needs > 10, "{answers} {errors} {needs}");
}

/// The tags that go along with a push (`push.followTags`) are chosen by what libgit2 says about which commit leads to which. With
/// dates out of order it has to say what the parents say, with and without a commit-graph.
#[test]
fn libgit2_knows_a_descendant_whatever_the_dates_are() {
    let sandbox = Sandbox::new("descendants");
    let histories = std::env::var("SGD_WALK_HISTORIES").map_or(8, |count| count.parse().unwrap());
    let (mut asked, mut yes, mut wrong) = (0, 0, Vec::new());
    for seed in 1..=histories {
        let mut random = Random(seed * 15_485_863 + 5);
        let folder = checkout(&sandbox, &format!("d{seed}"), seed % 5 == 0);
        let commits = if seed % 4 == 0 { 3_000 } else { 250 };
        // (every third with dates that are wrong by hours, as the twins have them; the others are worse)
        let (parents, names) = if seed % 3 == 0 {
            histories::history(&folder, seed + 500, commits, true);
            of_repository(&folder)
        } else {
            odd_history(&folder, &mut random, commits)
        };
        run(&folder, &["config", "core.commitGraph", "true"]);
        for graph in [false, true] {
            if graph {
                // (every second one of an older part only)
                let from = &names[if seed % 2 == 0 { names.len() / 2 } else { names.len() - 1 }];
                run_input(&folder, &format!("{from}\n"), &["commit-graph", "write", "--stdin-commits"]);
                assert!(folder.join(".git/objects/info/commit-graph").is_file());
            }
            let repo = git2::Repository::open(&folder).unwrap();
            let id = |number: usize| repo.revparse_single(&names[number]).unwrap().id();
            for _ in 0..60 {
                let new = 1 + random.below(names.len() as u64 - 1) as usize;
                let below = reached(&parents, new);
                let mut list: Vec<usize> = below.iter().copied().collect();
                list.sort_unstable();
                // one that is an ancestor, and any other
                for old in
                    [list[random.below(list.len() as u64) as usize], 1 + random.below(names.len() as u64 - 1) as usize]
                {
                    let truth = below.contains(&old);
                    let descends = repo.graph_descendant_of(id(new), id(old)).unwrap();
                    let from_any = repo.graph_reachable_from_any(id(old), &[id(new)]).unwrap();
                    asked += 1;
                    yes += usize::from(truth);
                    if descends != (truth && old != new) || from_any != truth {
                        wrong.push(format!(
                            "history {seed}, graph {graph}, {old} in {new}: {descends} {from_any}, {truth}"
                        ));
                    }
                }
            }
        }
    }
    println!("{asked} questions, {yes} of them yes, {} wrong", wrong.len());
    assert!(yes > asked / 2 && wrong.is_empty(), "{} of {asked}: {:#?}", wrong.len(), &wrong[..wrong.len().min(8)]);
}

/// The parents and names of what a repository has, numbered as Git lists them.
fn of_repository(folder: &Path) -> (Vec<Vec<usize>>, Vec<String>) {
    let list = run(folder, &["rev-list", "--parents", "--topo-order", "--reverse", "main", "origin/up"]);
    let names: Vec<String> = std::iter::once("")
        .chain(list.lines().map(|line| line.split(' ').next().unwrap()))
        .map(str::to_string)
        .collect();
    let numbers: std::collections::HashMap<&str, usize> =
        names.iter().enumerate().map(|(number, name)| (name.as_str(), number)).collect();
    let parents = std::iter::once(Vec::new())
        .chain(list.lines().map(|line| line.split(' ').skip(1).map(|parent| numbers[parent]).collect()))
        .collect();
    (parents, names)
}

/// An index that lies about its pack: a fan-out that goes down or beyond the table, offsets that are no object's, a wide
/// offset without its place, a wrong name. The count is right or an error.
#[test]
fn a_damaged_pack_index_gives_the_right_number_or_an_error() {
    let sandbox = Sandbox::new("bad_index");
    let mut random = Random(4_242_427);
    let folder = checkout(&sandbox, "one", false);
    let (parents, names) = odd_history(&folder, &mut random, 3_000);
    run(&folder, &["config", "core.commitGraph", "false"]);
    let tip = names.len() - 1;
    let truth = reached(&parents, tip).len() as u64;
    let index = the_pack(&folder).with_extension("idx");
    histories::make_writable(&index);
    let good = std::fs::read(&index).unwrap();
    let count = u32::from_be_bytes(good[8 + 255 * 4..8 + 256 * 4].try_into().unwrap()) as usize;
    let (fan_out, table) = (8, 8 + 256 * 4);
    let offsets = table + count * 24;
    let mut spoiled: Vec<(String, Vec<u8>)> = Vec::new();
    let mut spoil = |what: String, places: &[(usize, u32)]| {
        let mut bytes = good.clone();
        for (at, value) in places {
            bytes[*at..at + 4].copy_from_slice(&value.to_be_bytes());
        }
        spoiled.push((what, bytes));
    };
    let all = |value: u32| (0..count).map(|at| (offsets + at * 4, value)).collect::<Vec<_>>();
    let one_off: Vec<(usize, u32)> = (0..count)
        .map(|at| offsets + at * 4)
        .map(|at| (at, u32::from_be_bytes(good[at..at + 4].try_into().unwrap()) + 1))
        .collect();
    let turned: Vec<(usize, u32)> = (0..256).map(|n| (fan_out + n * 4, 255 - n as u32)).collect();
    spoil("the fan-out goes down".into(), &[(fan_out + 100 * 4, 1), (fan_out + 101 * 4, 0)]);
    spoil("the fan-out is turned round".into(), &turned);
    spoil("the fan-out goes beyond the table".into(), &[(fan_out + 80 * 4, u32::MAX), (fan_out + 81 * 4, 0x7fff_ffff)]);
    spoil("more objects than there are".into(), &[(fan_out + 255 * 4, u32::MAX)]);
    spoil("no objects".into(), &[(fan_out + 255 * 4, 0)]);
    spoil("every offset 0".into(), &all(0));
    spoil("every offset the same".into(), &all(4_000));
    spoil("wide offsets that are not there".into(), &all(0xffff_fff0));
    spoil("offsets one too large".into(), &one_off);
    for _ in 0..60 {
        let at = random.below(offsets as u64 - 4) as usize;
        spoil(format!("four bytes at {at}"), &[(at, random.below(1 << 32) as u32)]);
    }
    spoiled.push(("cut in the middle".into(), good[..good.len() / 2].to_vec()));
    spoiled.push(("empty".into(), Vec::new()));
    let (mut right, mut errors) = (0, 0);
    for (what, bytes) in spoiled {
        std::fs::write(&index, bytes).unwrap();
        let git = common::native(Vec::new());
        match git.open(&folder).and_then(|location| git.count_commits(&location, &names[tip])) {
            Ok(ours) => {
                assert_eq!(ours, truth, "{what}");
                right += 1;
            }
            Err(_) => errors += 1,
        }
    }
    println!("{right} right, {errors} errors");
    assert!(right > 0 && errors > 0, "{right} right, {errors} errors");
}

/// A walk ends when the one who asked does not want it any more.
#[test]
fn a_walk_that_is_not_wanted_any_more_ends() {
    let sandbox = Sandbox::new("walk_cancelled");
    let folder = checkout(&sandbox, "one", false);
    histories::history(&folder, 7, 3_000, false);
    let git = common::native(Vec::new());
    let location = git.open(&folder).unwrap();
    let head = run(&folder, &["rev-parse", "HEAD"]).trim().to_string();
    let cancel = Cancel::new();
    assert!(git.count_commits_cancellable(&location, &head, &cancel).unwrap() > 1_000);
    drop(sgd_core::CancelOnDrop(cancel.clone()));
    let ended = |error: anyhow::Error| assert!(sgd_core::is_cancelled(&error), "{error}");
    ended(git.count_commits_cancellable(&location, &head, &cancel).unwrap_err());
    // (these walks may be too short to be asked)
    if let Err(error) = git.list_outgoing_commits_cancellable(&location, 3, &cancel) {
        ended(error);
    }
    if let Err(error) = git.is_on_upstream_cancellable(&location, &head, &cancel) {
        ended(error);
    }
}

/// `apart` as the engine shows it: ahead and behind of `main` and its upstream.
fn ahead_and_behind(folder: &Path) -> (usize, usize) {
    let git = common::native(Vec::new());
    let status = git.status(&git.open(folder).unwrap()).unwrap();
    (status.ahead as usize, status.behind as usize)
}

/// `main` and its upstream `up` from commits given as date and parents, by number from 1; the last two are `main` and
/// `up`.
fn two_sides(sandbox: &Sandbox, name: &str, commits: &[(usize, Vec<usize>)]) -> PathBuf {
    let folder = checkout(sandbox, name, false);
    let mut text = String::new();
    for (number, (date, parents)) in commits.iter().enumerate() {
        if parents.is_empty() {
            text += "reset refs/tmp/x\n\n";
        }
        let mark = number + 1;
        writeln!(text, "commit refs/tmp/x\nmark :{mark}\ncommitter P <p@example.com> {date} +0000").unwrap();
        writeln!(text, "data {}\nm{mark}", mark.to_string().len() + 1).unwrap();
        for (index, parent) in parents.iter().enumerate() {
            writeln!(text, "{} :{parent}", if index == 0 { "from" } else { "merge" }).unwrap();
        }
        text.push('\n');
    }
    writeln!(text, "reset refs/heads/main\nfrom :{}\n", commits.len() - 1).unwrap();
    writeln!(text, "reset refs/heads/up\nfrom :{}\n", commits.len()).unwrap();
    run_input(&folder, &text, &["fast-import", "--quiet", "--force"]);
    run(&folder, &["reset", "--quiet", "--hard"]);
    run(&folder, &["config", "branch.main.remote", "."]);
    run(&folder, &["config", "branch.main.merge", "refs/heads/up"]);
    folder
}

/// Both sides have a line of commits that is dated long before the commit it leads to, and `main` has that commit
/// also as a parent of its last one. It is on both sides, so `main` is one commit ahead. (Git counts it, from seven
/// such commits on.)
#[test]
fn a_young_commit_behind_a_line_of_old_ones_is_found() {
    let sandbox = Sandbox::new("old_line");
    for line in [5, 7, 50, 390] {
        let mut commits = vec![(1_700_000_000, Vec::new())];
        commits.extend((1..=line).map(|number| (1_000_000_000 + number, vec![number])));
        commits.push((1_700_000_100, vec![line + 1, 1]));
        commits.push((1_700_000_050, vec![line + 1]));
        let folder = two_sides(&sandbox, &format!("line{line}"), &commits);
        println!("{line}: Git {:?}", run(&folder, &["rev-list", "--left-right", "--count", "main...up"]));
        assert_eq!(ahead_and_behind(&folder), (1, 1), "{line}");
    }
}

/// The two sides meet in two places, and a line of old commits leads from one to the other. However long it is, the
/// commit before its end is on both sides. Git follows such a line, too.
#[test]
fn a_line_between_two_places_where_the_sides_meet_is_followed() {
    let sandbox = Sandbox::new("old_line_between");
    for line in [5, 390, 450, 3_000] {
        // 1 is the first commit, 2 the one at the line's end
        let mut commits = vec![(1_600_000_000, Vec::new()), (1_600_000_100, vec![1])];
        commits.extend((1..=line).map(|number| (1_300_000_000, vec![number + 1])));
        let meet = line + 3;
        commits.push((1_600_000_300, vec![meet - 1]));
        commits.push((1_650_000_000, vec![1]));
        commits.push((1_700_000_000, vec![meet, meet + 1]));
        commits.push((1_600_000_400, vec![meet, 2]));
        let folder = two_sides(&sandbox, &format!("between{line}"), &commits);
        assert_eq!(run(&folder, &["rev-list", "--left-right", "--count", "main...up"]).trim(), "2\t1", "{line}, Git");
        assert_eq!(ahead_and_behind(&folder), (2, 1), "{line}");
    }
}

/// A pack that gives a commit one byte more, or less, than it has: Git does not read it, and nor does a long walk,
/// which reads the packs itself. What does not need the commit is answered.
#[test]
fn a_commit_with_another_length_than_its_pack_says_is_damaged() {
    use sha1::{Digest, Sha1};
    let sandbox = Sandbox::new("wrong_length");
    for (what, change) in [("more", 1u8), ("less", u8::MAX)] {
        let folder = checkout(&sandbox, what, false);
        histories::history(&folder, 11, 8_000, false);
        run(&folder, &["config", "core.commitGraph", "false"]);
        // (whole commits: only those are read here)
        run(&folder, &["repack", "-adfq", "--depth=0"]);
        let list = run(&folder, &["rev-list", "--first-parent", "HEAD"]);
        let first: Vec<&str> = list.lines().collect();
        // (`main` is ahead by everything but the first commit: that walk goes by date, and has the oldest ones last)
        run(&folder, &["update-ref", "refs/remotes/origin/up", first[first.len() - 1]]);
        let pack = the_pack(&folder);
        let shown = run(&folder, &["verify-pack", "-v", pack.with_extension("idx").to_str().unwrap()]);
        let mut bytes = std::fs::read(&pack).unwrap();
        // One of the oldest commits: the walk reads the packs itself by then. (Its length can change by one in one
        // byte.)
        let place = |id: &str| -> usize {
            let row = shown.lines().find(|line| line.starts_with(id)).unwrap();
            row.split_whitespace().nth(4).unwrap().parse().unwrap()
        };
        let old = first.iter().rev().skip(2).find(|id| (1..15).contains(&(bytes[place(id)] & 0x0f)));
        let bad = *old.expect("a commit of such a length");
        let place = place(bad);
        bytes[place] = bytes[place].wrapping_add(change);
        // the checksums of the two files are right
        let end = bytes.len() - 20;
        let sum = Sha1::digest(&bytes[..end]);
        bytes[end..].copy_from_slice(&sum);
        let index = pack.with_extension("idx");
        let mut names = std::fs::read(&index).unwrap();
        let end = names.len() - 40;
        names[end..end + 20].copy_from_slice(&sum);
        let whole = Sha1::digest(&names[..end + 20]);
        names[end + 20..].copy_from_slice(&whole);
        for (file, content) in [(&pack, &bytes), (&index, &names)] {
            histories::make_writable(file);
            std::fs::write(file, content).unwrap();
        }
        let by_git = common::command().current_dir(&folder).args(["rev-list", "--count", "HEAD"]).output().unwrap();
        assert!(!by_git.status.success(), "{what}, Git: {by_git:?}");
        let git = common::native(Vec::new());
        let location = git.open(&folder).unwrap();
        let read = sgd_core::pack_commits_read_for_tests();
        let error = git.status(&location).unwrap_err().to_string();
        assert!(error.contains(bad) && error.contains("is damaged"), "{what}: {error}");
        assert!(sgd_core::pack_commits_read_for_tests() > read, "{what}: the packs were not read here");
        // one that is asked for alone
        let error = git.count_commits(&location, bad).map_err(|error| error.to_string());
        println!("{what}, alone: {error:?}");
        assert!(error.is_err(), "{what}");
    }
}
