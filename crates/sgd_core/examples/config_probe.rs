//! Prints one configuration value as libgit2 resolves it for a repository (every level libgit2 opens, including its own
//! guess of the Windows system folder from a `git.exe` on `PATH`). The process gate's control A7 (tools/nogit) uses it to
//! prove that its marker detector would see a system configuration found that way. Starts no process.
//!
//! `config_probe <repository> <key>` prints the value, or `none`.

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(path), Some(key)) = (args.next(), args.next()) else {
        eprintln!("usage: config_probe <repository> <key>");
        std::process::exit(2);
    };
    let repository = git2::Repository::open(&path).expect("open the repository");
    let value = repository.config().ok().and_then(|config| config.get_string(&key).ok());
    println!("{}", value.as_deref().unwrap_or("none"));
}
