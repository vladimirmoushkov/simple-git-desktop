//! What the person reads when a merge, a cherry-pick or a stash apply is declined: what is not done, why, that nothing was
//! changed, and what they can do.

use crate::Unsupported;

/// The words around the reason: what the app cannot do ("can't {operation} yet") and the way out.
#[derive(Clone, Copy)]
pub(crate) struct Words {
    operation: &'static str,
    way_out: &'static str,
}

pub(crate) const MERGE: Words =
    Words { operation: "merge these branches", way_out: "You can merge them with Git in a terminal" };
pub(crate) const PICK_ONE: Words =
    Words { operation: "cherry-pick this commit", way_out: "You can cherry-pick it with Git in a terminal" };
pub(crate) const PICK_SEVERAL: Words =
    Words { operation: "cherry-pick these commits", way_out: "You can cherry-pick them with Git in a terminal" };
pub(crate) const PICK_ON: Words =
    Words { operation: "go on with this cherry-pick", way_out: "You can go on with it with Git in a terminal" };
pub(crate) const APPLY: Words =
    Words { operation: "apply this stash", way_out: "You can apply it with Git in a terminal" };

const UNCHANGED: &str = "Nothing was changed";

/// `error` in these words, when it says that the engine declines; any other error as it is. That nothing was changed is said
/// only when the engine said so. A reason with advice of its own after that keeps it.
pub(crate) fn in_words(error: anyhow::Error, words: Words) -> anyhow::Error {
    let Some(declined) = error.downcast_ref::<Unsupported>() else { return error };
    let said = declined.requirement.trim_end_matches('.');
    // (written with a semicolon where nothing follows it; with advice after it, it is a sentence)
    let said = &said.replace("; nothing was changed. ", ". Nothing was changed. ");
    let requirement = if said.contains(&format!("{UNCHANGED}. ")) || said.ends_with("try again") {
        said.to_string()
    } else {
        let unchanged = [format!("; {}", UNCHANGED.to_lowercase()), format!(". {UNCHANGED}")]
            .iter()
            .find_map(|tail| said.strip_suffix(tail.as_str()).map(str::to_string));
        match unchanged {
            Some(why) => format!("{why}. {UNCHANGED}. {}", words.way_out),
            None => format!("{said}. {}", words.way_out),
        }
    };
    anyhow::Error::new(Unsupported { operation: words.operation.to_string(), requirement })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_declined_merge_says_why_that_nothing_changed_and_what_to_do() {
        let said = |requirement: &str| {
            let error = crate::process::unsupported_error("merge", requirement);
            in_words(error, MERGE).to_string()
        };
        assert_eq!(
            said("they were merged into each other before, and those merges conflict. Nothing was changed"),
            "Simple Git Desktop can't merge these branches yet: they were merged into each other before, and those \
             merges conflict. Nothing was changed. You can merge them with Git in a terminal."
        );
        assert_eq!(
            said("'a' is a link; nothing was changed"),
            "Simple Git Desktop can't merge these branches yet: 'a' is a link. Nothing was changed. You can merge them \
             with Git in a terminal."
        );
        assert_eq!(
            said("the setting merge.ff has no value, which stops Git too. Give it a value and try again"),
            "Simple Git Desktop can't merge these branches yet: the setting merge.ff has no value, which stops Git too. \
             Give it a value and try again."
        );
        // not said, so not claimed
        assert_eq!(
            said("the files are half written"),
            "Simple Git Desktop can't merge these branches yet: the files are half written. You can merge them with Git \
             in a terminal."
        );
        assert_eq!(
            said("the setting is wrong. Nothing was changed. Correct it and try again"),
            "Simple Git Desktop can't merge these branches yet: the setting is wrong. Nothing was changed. Correct it \
             and try again."
        );
        assert_eq!(
            said("a file is open; nothing was changed. Close the program and try again"),
            "Simple Git Desktop can't merge these branches yet: a file is open. Nothing was changed. Close the program \
             and try again."
        );
        let other = anyhow::anyhow!("fatal: no; nothing was changed");
        assert_eq!(in_words(other, MERGE).to_string(), "fatal: no; nothing was changed");
    }
}
