//! Probe, not for joining: clones an address into a folder with the settings of this computer, as the app does.
use sgd_core::{Cancel, Git};
use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let (address, folder) = (args.next().expect("an address"), PathBuf::from(args.next().expect("a folder")));
    let git = Git::native(std::env::vars());
    match git.clone_repository(&address, &folder, &Cancel::new(), None) {
        Ok(_) => println!("CLONED"),
        Err(error) => println!("STOPPED {error:#}"),
    }
}
