//! libgit2 keeps the objects that it has read. When it has no memory to keep one more, the one that was asked for is still the
//! right one, and is read again the next time.

#[path = "common/allocator.rs"]
mod allocator;
mod common;

use common::Sandbox;
use git2::{ObjectType, Oid, Repository};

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
