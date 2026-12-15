// A fixture for scan-launch-plans.ps1 -SelfTest, never compiled. Every line that ends with the marker `// plant` must be
// found by the scan, every line that ends with `// skip` must not.
use std::process::Command;

fn planted() {
    let a = ["git", "show", "abc"]; // plant
    Command::new("cmd").args(["/c", "git status"]); // plant
    run("cmd /c git status"); // plant
    run("git --no-pager show"); // plant
    let git_binary = find_something();
    Command::new(&git_binary).arg("x"); // plant
    let selected = session.git.executable.clone(); // plant
    // "git status" in a comment is no launch // skip
    let message = "Git could not reach origin."; // skip
}

#[cfg(test)]
mod tests {
    fn only_in_tests() {
        run("git show abc"); // skip
        Command::new("git"); // skip
        let nested = { 1 }; // skip
    }
}

fn after_the_test_module() {
    let args = ["status", "--porcelain=v2", "-z"]; // plant
}

#[cfg(test)]
fn one_test_helper() -> String {
    format!("{{ git {}", "show") // skip
}

fn after_the_helper() {
    Command::new("git").arg("version"); // plant
}

#[cfg(test)]
use std::process::ExitStatus; // skip

fn last() {
    run("sh -c 'git log'"); // plant
}
