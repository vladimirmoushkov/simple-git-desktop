//! As `one_write.rs`, for the program of 1.0.0-rc.1, which gave its writes to Git: a switch and a staging of everything. It is
//! compiled in a checkout of that tag. Not product code.

use sgd_core::{Cancel, Git};
use std::io::BufRead;
use std::path::Path;
use std::time::Instant;

fn main() {
    let git = Git::find().expect("Git");
    for line in std::io::stdin().lock().lines() {
        let line = line.expect("a line");
        let (operation, folder) = line.split_once(' ').expect("an operation and a folder");
        let begun = Instant::now();
        let run = || -> anyhow::Result<()> {
            let at = git.open(Path::new(folder))?;
            match operation {
                "switch" => git.switch(&at, "side", None, &Cancel::new()),
                "stage-all" => git.stage(&at, &git.status(&at)?.changes),
                other => anyhow::bail!("no operation {other}"),
            }
        };
        let done = run();
        let taken = begun.elapsed().as_micros();
        let said = match done {
            Ok(()) => "DONE ".to_string(),
            Err(error) => format!("STOP {error:#}").replace('\n', "\\n"),
        };
        println!("{taken} {said}");
    }
}
