//! `--selfcheck --area all`: every area in a child process of this executable (C#: `AreaRunner.SelfCheckAll`). Each
//! process has its own private Git configuration and settings, and a check that hangs or crashes ends only its area.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::AREAS;

/// An area that has not finished by then is stopped (only the child this process started) and counts as failed.
const AREA_TIMEOUT: Duration = Duration::from_secs(20 * 60);

pub fn run(filter: Option<&str>) -> i32 {
    let Ok(executable) = std::env::current_exe() else {
        eprintln!("The executable's path is unknown.");
        return 2;
    };
    let mut results = Vec::new();
    for area in AREAS {
        println!("=== {area} ===");
        let started = Instant::now();
        let mut command = Command::new(&executable);
        command.args(["--selfcheck", "--area", area]).stdin(Stdio::null());
        if let Some(filter) = filter {
            command.args(["--filter", filter]);
        }
        let code = match command.spawn() {
            Err(error) => {
                println!("FAIL  {area}: could not start: {error}");
                -1
            }
            Ok(mut child) => loop {
                match child.try_wait() {
                    Ok(Some(status)) => break status.code().unwrap_or(-1),
                    Ok(None) if started.elapsed() > AREA_TIMEOUT => {
                        let _ = child.kill();
                        let _ = child.wait();
                        println!("FAIL  {area}: no result after {} minutes", AREA_TIMEOUT.as_secs() / 60);
                        break -1;
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                    Err(error) => {
                        println!("FAIL  {area}: {error}");
                        break -1;
                    }
                }
            },
        };
        results.push((area, code, started.elapsed()));
    }
    println!("=== summary ===");
    for (area, code, time) in &results {
        println!("{}  {area:<10} exit {code}  {:.0} s", if *code == 0 { "PASS" } else { "FAIL" }, time.as_secs_f64());
    }
    i32::from(results.iter().any(|(_, code, _)| *code != 0))
}
