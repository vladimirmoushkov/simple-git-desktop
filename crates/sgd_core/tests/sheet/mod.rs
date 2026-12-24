//! What the behaviour-sheet tests share: a table of cases, each compared with a run of the real Git.
//! With `SGD_RECORD=<folder>` a test also writes what Git did, one line per case: that is how the sheets in
//! `artifacts/nogit/design` were made.

/// `bytes` as one cell of a table: printable ASCII as it is, everything else escaped.
pub fn shown(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return "(empty)".to_string();
    }
    format!("`{}`", bytes.escape_ascii().to_string().replace("\\'", "'").replace("\\\"", "\"").replace('|', "\\x7c"))
}

/// Writes the recorded lines of one family of cases, when a record is asked for.
pub fn record(family: &str, lines: &[String]) {
    if let Some(folder) = std::env::var_os("SGD_RECORD") {
        let file = std::path::Path::new(&folder).join(format!("{family}.md"));
        std::fs::write(file, lines.join("\n") + "\n").expect("write the record");
    }
}

/// Which cases a test takes: those that hold today, or those in `failing`.
pub fn takes(id: &str, failing: &[&str], want_failing: bool) -> bool {
    std::env::var_os("SGD_RECORD").is_some() || failing.contains(&id) == want_failing
}

/// Every difference of one run, all at once.
pub fn verdict(differences: Vec<String>) {
    assert!(differences.is_empty(), "{} case(s) differ from Git:\n{}", differences.len(), differences.join("\n"));
}
