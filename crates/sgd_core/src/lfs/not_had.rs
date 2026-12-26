//! Why contents could not be downloaded, for the sentence of an operation that goes on without them.

use super::store::named;
use std::collections::BTreeMap;

/// So many reasons get a sentence of their own.
const REASONS: usize = 3;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct NotHad {
    /// The server that gave a reason for each file.
    pub host: Option<String>,
    pub by_file: BTreeMap<String, String>,
    /// For every other file. Empty: it is not known.
    pub reason: String,
}

impl NotHad {
    pub(crate) fn because(reason: impl Into<String>) -> NotHad {
        NotHad { reason: reason.into(), ..NotHad::default() }
    }

    /// Says of `files` that they were not downloaded, each reason once. Without a full stop at the end.
    pub(crate) fn said(&self, files: &[String]) -> String {
        let mut reasons: Vec<(Option<&str>, &str, Vec<String>)> = Vec::new();
        for file in files {
            let (host, why) = match self.by_file.get(file) {
                Some(why) => (self.host.as_deref(), why),
                None => (None, &self.reason),
            };
            let why = why.trim_end_matches('.');
            match reasons.iter_mut().find(|(_, known, _)| *known == why) {
                Some((_, _, files)) => files.push(file.clone()),
                None => reasons.push((host, why, vec![file.clone()])),
            }
        }
        let mut said: Vec<String> = reasons
            .iter()
            .take(REASONS)
            .map(|(host, why, files)| {
                let from = host.map(|host| format!(" from {host}")).unwrap_or_default();
                let why = if why.is_empty() { String::new() } else { format!(": {why}") };
                format!("The content of {} could not be downloaded{from}{why}", named(files))
            })
            .collect();
        match reasons.iter().skip(REASONS).map(|(_, _, files)| files.len()).sum() {
            0 => {}
            1 => said.push("1 more file could not be downloaded".to_string()),
            more => said.push(format!("{more} more files could not be downloaded")),
        }
        said.join(". ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_reason_is_said_once() {
        let files = |names: &[&str]| names.iter().map(ToString::to_string).collect::<Vec<_>>();
        let of = |reasons: &[(&str, &str)]| NotHad {
            host: Some("h.example".to_string()),
            by_file: reasons.iter().map(|(file, why)| (file.to_string(), why.to_string())).collect(),
            reason: "it was lost".to_string(),
        };
        let gone = "the server does not have it";
        for (why, names, said) in [
            (
                of(&[("a", gone)]),
                vec!["a"],
                "The content of a could not be downloaded from h.example: the server does not have it",
            ),
            (
                of(&[("a", gone), ("b", gone), ("c", gone), ("d", gone), ("e", gone)]),
                vec!["a", "b", "c", "d", "e"],
                "The content of a, b, c and 2 more could not be downloaded from h.example: the server does not have it",
            ),
            (
                of(&[("a", gone), ("b", "it says: no."), ("c", gone)]),
                vec!["a", "b", "c", "d"],
                "The content of a, c could not be downloaded from h.example: the server does not have it. The content of b could \
                 not be downloaded from h.example: it says: no. The content of d could not be downloaded: it was lost",
            ),
            (
                of(&[("a", "1"), ("b", "2"), ("c", "3"), ("d", "4"), ("e", "5")]),
                vec!["a", "b", "c", "d", "e"],
                "The content of a could not be downloaded from h.example: 1. The content of b could not be downloaded from \
                 h.example: 2. The content of c could not be downloaded from h.example: 3. 2 more files could not be downloaded",
            ),
            (NotHad::because("nobody answers"), vec!["a"], "The content of a could not be downloaded: nobody answers"),
            (NotHad::default(), vec!["a"], "The content of a could not be downloaded"),
        ] {
            assert_eq!(why.said(&files(&names)), said);
        }
    }
}
