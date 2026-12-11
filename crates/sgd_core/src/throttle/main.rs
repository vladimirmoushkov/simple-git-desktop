//! `simplegit-throttle <in|out> <bytes per chunk> <pause ms> -- <command> [args...]`
//!
//! Runs `<command>` and relays its standard streams, slowing one direction down: "out" throttles the command's output (a
//! slow upload-pack for fetch tests), "in" throttles what is written to it (a slow receive-pack for push tests).
//! Standard error is inherited. Used only by sgd_core's tests. Port of `tests/SimpleGit.Core.Tests.Throttle`.
//!
//! One addition to the C# program: when `SIMPLEGIT_THROTTLE_PIDFILE` names a file, the program writes its own process ID
//! there first, so a test can check that the process is gone after a cancellation.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

fn main() {
    std::process::exit(run());
}

fn run() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 5 || args[3] != "--" {
        eprintln!("usage: simplegit-throttle <in|out> <bytes> <pause ms> -- <command> [args...]");
        return 2;
    }
    let throttle_output = args[0] == "out";
    let (Ok(chunk), Ok(pause)) = (args[1].parse::<usize>(), args[2].parse::<u64>()) else {
        eprintln!("usage: simplegit-throttle <in|out> <bytes> <pause ms> -- <command> [args...]");
        return 2;
    };
    let pause = Duration::from_millis(pause);
    if let Some(file) = std::env::var_os("SIMPLEGIT_THROTTLE_PIDFILE") {
        let _ = std::fs::write(file, std::process::id().to_string());
    }
    let mut child = match Command::new(&args[4]).args(&args[5..]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn() {
        Ok(child) => child,
        Err(error) => {
            eprintln!("simplegit-throttle: {}: {error}", args[4]);
            return 127;
        }
    };
    let mut child_input = child.stdin.take().expect("piped");
    let mut child_output = child.stdout.take().expect("piped");

    // Standard input of this process to the command; the command's input is closed at the end of ours.
    std::thread::spawn(move || {
        relay(&mut std::io::stdin().lock(), &mut child_input, (!throttle_output).then_some((chunk, pause)));
    });
    relay(&mut child_output, &mut std::io::stdout().lock(), throttle_output.then_some((chunk, pause)));
    child.wait().ok().and_then(|status| status.code()).unwrap_or(1)
}

/// Copies `from` to `to`; with `slow`, in pieces of at most that many bytes, flushing and pausing after each.
fn relay(from: &mut impl Read, to: &mut impl Write, slow: Option<(usize, Duration)>) {
    let mut buffer = vec![0u8; slow.map_or(65536, |(chunk, _)| chunk.max(1))];
    loop {
        let read = match from.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(read) => read,
        };
        if to.write_all(&buffer[..read]).and_then(|()| to.flush()).is_err() {
            return;
        }
        if let Some((_, pause)) = slow {
            std::thread::sleep(pause);
        }
    }
}
