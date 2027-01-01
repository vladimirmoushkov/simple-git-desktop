//! Probe, not for joining: clones an address into a folder with the settings of this computer, as the app does. With
//! `where` alone: the installations of Git for Windows that the app finds, the first one is the one it reads.
use sgd_core::{Cancel, Git};
use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let address = args.next().expect("an address, or `where`");
    let Some(folder) = args.next().map(PathBuf::from) else {
        assert_eq!(address, "where");
        for root in sgd_core::git_for_windows_roots() {
            println!("{}", root.display());
        }
        return;
    };
    let git = Git::native(std::env::vars());
    match git.clone_repository(&address, &folder, &Cancel::new(), None) {
        Ok(_) => println!("CLONED"),
        Err(error) => println!("STOPPED {}", format!("{error:#}").replace('\n', " / ")),
    }
}
