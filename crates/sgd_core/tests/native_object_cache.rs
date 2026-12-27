//! libgit2 keeps the objects that it has read. When it has no memory to keep one more, the one that was asked for is still the
//! right one, and is read again the next time.

#[path = "common/allocator.rs"]
mod allocator;
mod common;

use common::{Sandbox, oid, run};
use git2::{ObjectType, Oid, Repository};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

#[test]
fn without_memory_to_keep_an_object_it_is_read_again() {
    let sandbox = Sandbox::new("object_cache");
    let work = sandbox.init("work");
    let made = Repository::open(&work).unwrap();
    let odb = made.odb().unwrap();
    // trees that each have another number of files
    let trees: Vec<Oid> = (1..40u8)
        .map(|count| {
            let row = |name: u8| [format!("100644 {:02}\0", name).as_bytes(), &[count; 20]].concat();
            odb.write(ObjectType::Tree, &(0..count).flat_map(row).collect::<Vec<_>>()).unwrap()
        })
        .collect();
    let (mut pieces, mut went_on) = (0, 0);
    for piece in 1.. {
        let repo = Repository::open(&work).unwrap();
        // (the store is opened, so that what is asked for from here on is for the objects)
        repo.odb().unwrap().exists(trees[0]);
        let look = || {
            for (count, id) in (1..).zip(&trees) {
                let tree = repo.find_tree(*id)?;
                assert_eq!((tree.id(), tree.len()), (*id, count), "piece {piece}");
                assert_eq!(tree.get(count - 1).unwrap().id(), Oid::from_bytes(&[count as u8; 20]).unwrap());
            }
            Ok::<_, git2::Error>(())
        };
        let (looked, refusal) = allocator::without_piece(piece, None, || true, look);
        if refusal.is_none() {
            looked.unwrap();
            break;
        }
        pieces += 1;
        went_on += usize::from(looked.is_ok());
        // all of them are there afterwards
        look().unwrap();
    }
    println!("EVIDENCE|{pieces} pieces refused, one at a time|{went_on} times nothing was missed");
    assert!(went_on > 0, "no piece was one to keep an object");
}

fn loose(repo: &Path, id: Oid) -> PathBuf {
    let hex = id.to_string();
    repo.join(".git/objects").join(&hex[..2]).join(&hex[2..])
}

fn packs(repo: &Path) -> Vec<PathBuf> {
    let files = std::fs::read_dir(repo.join(".git/objects/pack")).unwrap().map(|file| file.unwrap().path());
    files.filter(|file| file.extension().is_some_and(|end| end == "pack")).collect()
}

/// An object that is written does not make libgit2 look for packs that came since it opened the store: when one of them has the
/// object, it is there twice, which Git allows. In the repository itself, and in one that it borrows objects from.
#[test]
fn an_object_that_a_new_pack_has_is_stored_a_second_time() {
    for borrowed in [false, true] {
        let sandbox = Sandbox::new("object_twice");
        let (work, lender) = (sandbox.init("work"), sandbox.init("lender"));
        let from = if borrowed { &lender } else { &work };
        if borrowed {
            let objects = lender.join(".git/objects").display().to_string().replace('\\', "/");
            std::fs::create_dir_all(work.join(".git/objects/info")).unwrap();
            std::fs::write(work.join(".git/objects/info/alternates"), objects + "\n").unwrap();
        }
        let repo = Repository::open(&work).unwrap();
        let odb = repo.odb().unwrap();
        // (it is opened, and has looked for packs)
        assert!(odb.exists(repo.blob(b"another\n").unwrap()) && packs(from).is_empty());
        // Git puts a commit with a file into a pack, after the store was opened
        std::fs::write(from.join("f"), "text\n").unwrap();
        run(from, &["add", "f"]);
        run(from, &["commit", "-q", "-m", "one"]);
        run(from, &["repack", "-adq"]);
        assert_eq!(packs(from).len(), 1);
        let ids = ["HEAD:f", "HEAD^{tree}"].map(|name| oid(&run(from, &["rev-parse", name])));
        let texts = [b"text\n".to_vec(), {
            let made = Repository::open(from).unwrap();
            made.odb().unwrap().read(ids[1]).unwrap().data().to_vec()
        }];
        for (kind, (id, text)) in [ObjectType::Blob, ObjectType::Tree].into_iter().zip(ids.iter().zip(&texts)) {
            assert!(!loose(from, *id).exists(), "fixture");
            assert_eq!(odb.write(kind, text).unwrap(), *id);
            assert!(loose(&work, *id).exists(), "{kind}, borrowed {borrowed}: written without a look for new packs");
            assert_eq!(odb.read(*id).unwrap().data(), text);
        }
        run(&work, &["fsck", "--full", "--strict"]);
        // both copies are read: the one in the pack when the loose one is gone
        for (id, text) in ids.iter().zip(&texts) {
            std::fs::remove_file(loose(&work, *id)).unwrap();
            let again = Repository::open(&work).unwrap();
            assert_eq!(again.odb().unwrap().read(*id).unwrap().data(), text);
        }
    }
}

/// An object that is known to be there is not stored again, and its file (or its pack) is young again: what clears old files
/// away leaves it then.
#[test]
fn an_object_that_is_there_already_is_made_young_again() {
    let sandbox = Sandbox::new("object_young");
    let work = sandbox.init("work");
    std::fs::write(work.join("f"), "packed\n").unwrap();
    run(&work, &["add", "f"]);
    run(&work, &["commit", "-q", "-m", "one"]);
    run(&work, &["repack", "-adq"]);
    let repo = Repository::open(&work).unwrap();
    let id = repo.blob(b"loose\n").unwrap();
    let old = SystemTime::now() - Duration::from_secs(100 * 24 * 3600);
    let is_old = |file: &Path| std::fs::metadata(file).unwrap().modified().unwrap() < old + Duration::from_secs(3600);
    for (text, file) in [(&b"loose\n"[..], loose(&work, id)), (b"packed\n", packs(&work).remove(0))] {
        // (both are read-only)
        let mut rights = std::fs::metadata(&file).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        rights.set_readonly(false);
        std::fs::set_permissions(&file, rights).unwrap();
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(old).unwrap();
        assert!(is_old(&file), "fixture");
        let id = Repository::open(&work).unwrap().blob(text).unwrap();
        assert!(!is_old(&file), "{}", file.display());
        assert_eq!(loose(&work, id).exists(), text == b"loose\n");
    }
}
