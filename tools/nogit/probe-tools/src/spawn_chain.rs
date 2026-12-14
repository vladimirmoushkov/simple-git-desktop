//! Positive-control launcher for the process gate. `spawn-chain <mode> [git arguments]`:
//!
//! - `cmd`: starts the command interpreter (`cmd.exe /c git ...`, `sh -c "git ..."` elsewhere), which finds `git`
//!   on PATH (the tripwire) and runs it: a grandchild launch, as a hook or a wrapper script would make.
//! - `direct`: starts `git` itself, found through PATH.
//! - `quick`: starts the interpreter with a command that exits at once (a short-lived child that is not Git).
//! - `attempt`: tries to start `git`, expecting that no `git` can be found: the launch fails and no process exists.
//!
//! Prints what happened and exits 0 when the mode did what it was asked (even when the launched Git failed).

use std::process::{Command, Stdio};

fn shell(script: &str) -> Command {
    if cfg!(windows) {
        let mut command = Command::new("cmd.exe");
        command.args(["/c", script]);
        command
    } else {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }
}

fn main() {
    let mut arguments = std::env::args().skip(1);
    let mode = arguments.next().unwrap_or_default();
    let rest: Vec<String> = arguments.collect();
    let git_line = format!("git {}", rest.join(" "));
    let outcome = match mode.as_str() {
        "cmd" => shell(&git_line).stdin(Stdio::null()).status().map(|s| format!("interpreter exited {s}")),
        "direct" => Command::new("git").args(&rest).stdin(Stdio::null()).status().map(|s| format!("git exited {s}")),
        "quick" => shell("exit 0").stdin(Stdio::null()).status().map(|s| format!("interpreter exited {s}")),
        "attempt" => match Command::new("git").args(&rest).stdin(Stdio::null()).spawn() {
            Ok(mut child) => {
                let _ = child.wait();
                println!("spawn-chain: UNEXPECTED: git started although none should be found");
                std::process::exit(4);
            }
            Err(error) => Ok(format!("spawn failed as expected: {error}")),
        },
        _ => {
            eprintln!("usage: spawn-chain cmd|direct|quick|attempt [git arguments]");
            std::process::exit(2);
        }
    };
    match outcome {
        Ok(text) => println!("spawn-chain {mode}: {text}"),
        Err(error) => {
            println!("spawn-chain {mode}: could not start: {error}");
            std::process::exit(3);
        }
    }
}
