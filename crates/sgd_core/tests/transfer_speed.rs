//! How long fetch (one new commit of 10 files, and nothing new) and push (one commit of 10 files) take with a remote on
//! the local disk, in a repository of 5,000 files and 100 commits. See `cells_speed/transfer.rs` for what is timed and
//! `cells_speed/mod.rs` for the pairs and the variables.
//!
//! Run with `cargo test --test transfer_speed -- --ignored --nocapture`. Result lines: `EVIDENCE|speed fetch|...`,
//! `fetch-nothing` and `push`.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;
#[path = "cells_speed/transfer.rs"]
mod transfer;

use cells::*;
use support::*;
use transfer::*;

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn fetching_and_pushing_on_disk_against_git() {
    let mut ratios = Vec::new();
    for (files, _) in sizes(&[(5_000, 0)]) {
        for op in [Op::Fetch, Op::FetchNothing, Op::Push] {
            let remotes = |side: &std::path::Path| {
                let bare = side.join("server.git");
                let url = bare.display().to_string().replace('\\', "/");
                Remote { bare, url }
            };
            ratios.push(Transfer::new(op, files, remotes, Vec::new(), Box::new(native_dated)).run());
        }
    }
    verdict(&ratios);
}
