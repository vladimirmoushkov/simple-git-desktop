#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cli;

fn main() {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    // `--version` and `--help` print and exit before GPUI starts. On Windows the release build has no console of its
    // own, so a run from a terminal attaches to the terminal's first (see `cli`).
    if arguments.first().is_some_and(|first| first.to_str().is_some_and(|first| first.starts_with('-'))) {
        cli::attach_parent_console();
    }
    if let cli::Action::Print(text) = cli::parse(&arguments) {
        println!("{text}");
        return;
    }
    sgd_app::app::run();
}
