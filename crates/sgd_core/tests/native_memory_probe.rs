//! Where the resident memory of the engine goes while it reads a large repository: the breakdown of this process's working set
//! (private pages, mapped pack, idx, other files, image) after each read the app makes. A probe, not a check:
//! `SGD_M1_REPO=<fixture> cargo test -p sgd_core --test native_memory_probe -- --ignored --nocapture`. Windows only. Reads only; the
//! fixture is a generated repository (`artifacts/fixtures/large/repo`), never a real checkout.
#![cfg(windows)]
#![allow(dead_code)]

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, Git};
use support::*;

#[derive(Debug, Clone, Copy)]
enum Mapped {
    /// `*.pack`.
    Pack,
    /// `*.idx`.
    Idx,
    /// The index of a checkout, the multi-pack index, the commit graph and the other files Git reads whole.
    Index,
    Other,
}

fn classify_mapped(name: &str) -> Mapped {
    let file = name.rsplit(['\\', '/']).next().unwrap_or(name).to_ascii_lowercase();
    if file.ends_with(".pack") {
        Mapped::Pack
    } else if file.ends_with(".idx") {
        Mapped::Idx
    } else if file == "index"
        || file == "multi-pack-index"
        || file == "commit-graph"
        || file.ends_with(".rev")
        || file.ends_with(".bitmap")
        || file.ends_with(".mtimes")
    {
        Mapped::Index
    } else {
        Mapped::Other
    }
}

/// Resident pages (the working set) of this process by what they back, in bytes, and the committed bytes of the
/// private and mapped regions.
#[derive(Debug, Default, Clone, PartialEq)]
struct ResidentPages {
    private: u64,
    mapped_pack: u64,
    mapped_idx: u64,
    mapped_index: u64,
    mapped_other: u64,
    image: u64,
    committed_private: u64,
    committed_mapped: u64,
}

#[cfg(windows)]
fn resident_pages() -> Option<ResidentPages> {
    #[repr(C)]
    struct RegionInfo {
        base_address: usize,
        allocation_base: usize,
        allocation_protect: u32,
        partition_id: u16,
        region_size: usize,
        state: u32,
        protect: u32,
        kind: u32,
    }
    #[repr(C)]
    struct PageInfo {
        virtual_address: usize,
        attributes: usize,
    }
    unsafe extern "system" {
        fn VirtualQuery(address: usize, buffer: *mut RegionInfo, length: usize) -> usize;
        fn K32QueryWorkingSetEx(process: isize, buffer: *mut PageInfo, cb: u32) -> i32;
        fn K32GetMappedFileNameW(process: isize, address: usize, name: *mut u16, size: u32) -> u32;
    }
    const COMMIT: u32 = 0x1000;
    const PRIVATE: u32 = 0x20000;
    const MAPPED: u32 = 0x40000;
    const IMAGE: u32 = 0x100_0000;
    const PAGE: usize = 4096;
    const BATCH: usize = 4096;
    // -1 is GetCurrentProcess()'s pseudo handle.
    const SELF: isize = -1;

    // The pages of one region that are in the working set (bit 0 of the attributes is `Valid`).
    let resident = |base: usize, size: usize, batch: &mut Vec<PageInfo>| -> Option<u64> {
        let mut pages = 0u64;
        let mut at = base;
        let end = base.checked_add(size)?;
        while at < end {
            let count = ((end - at) / PAGE).min(BATCH).max(1);
            batch.clear();
            batch.extend((0..count).map(|n| PageInfo { virtual_address: at + n * PAGE, attributes: 0 }));
            // SAFETY: `batch` holds `count` initialized entries of the layout PSAPI_WORKING_SET_EX_INFORMATION has
            // (an address and an attribute word), and the call writes only into those entries; -1 is this process.
            let ok = unsafe {
                K32QueryWorkingSetEx(SELF, batch.as_mut_ptr(), (count * std::mem::size_of::<PageInfo>()) as u32)
            } != 0;
            if !ok {
                return None;
            }
            pages += batch.iter().filter(|page| page.attributes & 1 != 0).count() as u64;
            at += count * PAGE;
        }
        Some(pages * PAGE as u64)
    };
    // The kind of file behind a mapped region, by its name, once for each allocation.
    let mut names: std::collections::HashMap<usize, Mapped> = std::collections::HashMap::new();
    let mut name_of = |address: usize, allocation: usize| -> Mapped {
        *names.entry(allocation).or_insert_with(|| {
            let mut buffer = [0u16; 1024];
            // SAFETY: `buffer` has room for the 1,024 UTF-16 units named in the call, which writes at most that many
            // and returns how many it wrote (0 when the region is not backed by a file); -1 is this process.
            let length = unsafe { K32GetMappedFileNameW(SELF, address, buffer.as_mut_ptr(), buffer.len() as u32) };
            if length == 0 {
                Mapped::Other
            } else {
                classify_mapped(&String::from_utf16_lossy(&buffer[..length as usize]))
            }
        })
    };

    let mut found = ResidentPages::default();
    let mut batch: Vec<PageInfo> = Vec::with_capacity(BATCH);
    let mut address = 0usize;
    loop {
        let mut region = RegionInfo {
            base_address: 0,
            allocation_base: 0,
            allocation_protect: 0,
            partition_id: 0,
            region_size: 0,
            state: 0,
            protect: 0,
            kind: 0,
        };
        // SAFETY: `region` is a MEMORY_BASIC_INFORMATION of this platform's layout and the call writes at most its
        // size; it reads no memory of this process, only describes it.
        let written = unsafe { VirtualQuery(address, &mut region, std::mem::size_of::<RegionInfo>()) };
        if written == 0 || region.region_size == 0 {
            break;
        }
        if region.state == COMMIT {
            let bytes = region.region_size as u64;
            let pages = resident(region.base_address, region.region_size, &mut batch)?;
            match region.kind {
                PRIVATE => {
                    found.private += pages;
                    found.committed_private += bytes;
                }
                MAPPED => {
                    found.committed_mapped += bytes;
                    match name_of(region.base_address, region.allocation_base) {
                        Mapped::Pack => found.mapped_pack += pages,
                        Mapped::Idx => found.mapped_idx += pages,
                        Mapped::Index => found.mapped_index += pages,
                        Mapped::Other => found.mapped_other += pages,
                    }
                }
                IMAGE => found.image += pages,
                _ => {}
            }
        }
        address = region.base_address.checked_add(region.region_size)?;
    }
    Some(found)
}


fn mb(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn show(step: &str) {
    let r = resident_pages().expect("the breakdown");
    println!(
        "M1|{step}|private {:.0}|pack {:.0}|idx {:.0}|index/graph {:.0}|other {:.0}|image {:.0}|total {:.0} MB",
        mb(r.private),
        mb(r.mapped_pack),
        mb(r.mapped_idx),
        mb(r.mapped_index),
        mb(r.mapped_other),
        mb(r.image),
        mb(r.private + r.mapped_pack + r.mapped_idx + r.mapped_index + r.mapped_other + r.image)
    );
}

#[test]
#[ignore = "a probe, not a check"]
fn where_the_memory_of_a_large_history_goes() {
    let Ok(repo) = std::env::var("SGD_M1_REPO") else {
        println!("skipped: set SGD_M1_REPO to the path of a generated large fixture repository (read only)");
        return;
    };
    let dir = std::path::Path::new(&repo);
    show("start");
    let git: Git = native();
    let location = git.open(dir).expect("open");
    show("open");
    let tips = git.read_sync_tips(&location).expect("tips");
    show("read_sync_tips");
    let head = tips.head.clone().expect("head");
    let step = std::env::var("SGD_M1_STEPS").unwrap_or_else(|_| "all".into());
    let wants = |name: &str| step == "all" || step.split(',').any(|s| s == name);
    if wants("unpushed") {
        let _ = git.list_unpushed_commits(&location, 100);
        show("unpushed(100)");
    }
    if wants("pending") {
        let _ = git.read_pending_tip(&location, &head, true, &Cancel::new());
        show("pending_tip(local_only)");
    }
    if wants("count") {
        let n = git.count_commits(&location, &head).expect("count");
        show(&format!("count_commits ({n})"));
    }
    if wants("history") {
        let page = git.history_page(&location, &head, 0, 50).expect("page");
        show(&format!("history_page 0 ({} rows)", page.items.len()));
        let _ = git.history_page(&location, &head, 1, 50);
        show("history_page 1");
    }
}
