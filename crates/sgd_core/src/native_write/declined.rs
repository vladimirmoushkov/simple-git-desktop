//! What the person reads when a merge, a cherry-pick or a stash apply is declined: what is not done, why, that nothing was
//! changed, and what they can do.

use super::abort::{ABORT_PICK, SKIP_PICK};
use super::merge_compute::LOOK_FOR_DAMAGE;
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
    Words { operation: "continue this cherry-pick", way_out: "You can continue it with Git in a terminal" };
/// The way back of a Skip. What it can't do before and after that is said of the cherry-pick ([`PICK_ON`]).
pub(crate) const PICK_SKIPPED: Words =
    Words { operation: SKIP_PICK, way_out: "You can skip it with Git in a terminal" };
pub(crate) const PICK_ABORTED: Words =
    Words { operation: ABORT_PICK, way_out: "You can abort it with Git in a terminal" };
pub(crate) const APPLY: Words =
    Words { operation: "apply this stash", way_out: "You can apply it with Git in a terminal" };

const UNCHANGED: &str = "Nothing was changed";

/// `error` in these words, when it says that the engine declines; any other error as it is. That nothing was changed is said
/// only when the engine said so, and only then is the way out named: on top of a half-done change, starting again with Git
/// would be the wrong advice. So it would where Git can't read the repository either. A reason with advice of its own keeps that.
pub(crate) fn in_words(error: anyhow::Error, words: Words) -> anyhow::Error {
    let Some(declined) = error.downcast_ref::<Unsupported>() else { return error };
    let said = declined.requirement.trim_end_matches('.');
    // (written with a semicolon where nothing follows it; with advice after it, it is a sentence)
    let said = &said.replace("; nothing was changed. ", ". Nothing was changed. ");
    let way_out = if declined.is_unreadable { LOOK_FOR_DAMAGE } else { words.way_out };
    let requirement = if said.contains(&format!("{UNCHANGED}. ")) {
        said.to_string()
    } else {
        let unchanged = [format!("; {}", UNCHANGED.to_lowercase()), format!(". {UNCHANGED}")]
            .iter()
            .find_map(|tail| said.strip_suffix(tail.as_str()).map(str::to_string));
        match unchanged {
            Some(why) => format!("{why}. {UNCHANGED}. {way_out}"),
            None => said.to_string(),
        }
    };
    let is_unreadable = declined.is_unreadable;
    anyhow::Error::new(Unsupported { operation: words.operation.to_string(), requirement, is_unreadable })
}

/// A refusal of something asked before the first write, which says so (for the checks every kind of write shares, whose own
/// words cannot know that).
pub(crate) fn before_any_change<T>(result: anyhow::Result<T>) -> anyhow::Result<T> {
    result.map_err(|error| match error.downcast::<Unsupported>() {
        Ok(mut declined) => {
            if !declined.requirement.to_lowercase().contains(&UNCHANGED.to_lowercase()) {
                declined.requirement = format!("{}; nothing was changed", declined.requirement.trim_end_matches('.'));
            }
            anyhow::Error::new(declined)
        }
        Err(error) => error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_declined_merge_says_why_that_nothing_changed_and_what_to_do() {
        let said = |requirement: &str| {
            let error = crate::errors::unsupported_error("merge", requirement);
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
            said(
                "the setting merge.ff has no value, which stops Git too; nothing was changed. Give it a value and try again"
            ),
            "Simple Git Desktop can't merge these branches yet: the setting merge.ff has no value, which stops Git too. \
             Nothing was changed. Give it a value and try again."
        );
        // not said, so not claimed, and no advice to start again on top of it
        assert_eq!(
            said("the files are half written"),
            "Simple Git Desktop can't merge these branches yet: the files are half written."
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
        let error = before_any_change::<()>(Err(crate::errors::unsupported_error("merge", "a setting is unreadable.")));
        assert_eq!(
            in_words(error.unwrap_err(), PICK_ON).to_string(),
            "Simple Git Desktop can't continue this cherry-pick yet: a setting is unreadable. Nothing was changed. You \
             can continue it with Git in a terminal."
        );
        let other = anyhow::anyhow!("fatal: no; nothing was changed");
        assert_eq!(in_words(other, MERGE).to_string(), "fatal: no; nothing was changed");
    }

    /// No version of the app reads it, and Git doesn't either.
    #[test]
    fn a_damaged_object_is_no_matter_of_yet_nor_of_git_in_a_terminal() {
        let why = "the file of an object the move needs is damaged (objects/ab/cd): a.txt; nothing was changed";
        assert_eq!(
            in_words(crate::errors::unreadable_error("merge", why), MERGE).to_string(),
            "Simple Git Desktop can't merge these branches: the file of an object the move needs is damaged \
             (objects/ab/cd): a.txt. Nothing was changed. 'git fsck' in a terminal shows whether the repository is damaged."
        );
    }
}
