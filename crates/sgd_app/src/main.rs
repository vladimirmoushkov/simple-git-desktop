#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use sgd_app::cli;

fn main() {
    // Started by ssh to pass on its question: nothing else of the app runs (no settings, no window, no log).
    if let Some(code) = sgd_core::answer_ssh_question() {
        std::process::exit(code);
    }
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    // `--version` and `--help` print and exit before GPUI starts. On Windows the release build has no console of its
    // own, so a run from a terminal attaches to the terminal's first (see `cli`).
    if arguments.first().is_some_and(|first| first.to_str().is_some_and(|first| first.starts_with('-'))) {
        cli::attach_parent_console();
    }
    match cli::parse(&arguments) {
        cli::Action::Print(text) => println!("{text}"),
        cli::Action::Usage(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
        cli::Action::Headless(options) => {
            #[cfg(feature = "selfcheck")]
            std::process::exit(sgd_app::selfcheck::run(&options));
            #[cfg(not(feature = "selfcheck"))]
            {
                let _ = options;
                eprintln!("This build has no --selfcheck or --shots (built without the `selfcheck` feature).");
                std::process::exit(2);
            }
        }
        cli::Action::Run => sgd_app::app::run(),
    }
}
