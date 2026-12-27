//! One question for the addresses of large files, as a download and an upload ask it: what is worth another try, and what
//! ends the operation.

use super::batch::{self, Answer, Way};
use super::fetch::{LONGEST_WAIT, MOST_TRIES};
use super::http::{Client, NoBatch, Trouble};
use super::pointer::Pointer;
use crate::process::git_error;
use std::time::SystemTime;

/// Why there are no addresses.
pub(crate) enum NoAddresses {
    /// The operation is over: somebody else has said why.
    Over,
    /// The server takes no question about so many objects at once.
    TooMany(anyhow::Error),
    /// No other question would be answered either.
    End(anyhow::Error),
}

/// Asks for `objects` and gives an answer for each, in their order. `pause` waits before another try (the seconds that the
/// server asks for, and the number of tries) and says whether the operation goes on; `stops`, whether it is over.
pub(crate) fn addresses(
    client: &Client<'_>,
    way: Way,
    objects: &[Pointer],
    reference: Option<&str>,
    stops: &dyn Fn() -> bool,
    pause: &dyn Fn(Option<u64>, u32) -> bool,
) -> Result<Vec<Answer>, NoAddresses> {
    let body = batch::question(way, objects, reference);
    let end = |error| Err(NoAddresses::End(error));
    let mut tries = 0;
    let text = loop {
        if stops() {
            return Err(NoAddresses::Over);
        }
        tries += 1;
        let (error, wait) = match client.batch(&body) {
            Ok(text) => break text,
            Err(NoBatch::Trouble(Trouble::Cancelled)) => return Err(NoAddresses::Over),
            Err(NoBatch::Trouble(Trouble::Lost)) => {
                (said(client, "could not connect to it, or the connection was lost"), None)
            }
            Err(NoBatch::Trouble(Trouble::Silent)) => return end(said(client, "it does not answer")),
            Err(NoBatch::Trouble(Trouble::Final(error))) => return end(error),
            Err(NoBatch::Failed(failed)) => match (failed.status, failed.wait) {
                (429 | 503, Some(wait)) if wait <= LONGEST_WAIT => (failed.error, Some(wait)),
                (429 | 503, Some(wait)) => {
                    return end(failed.error.context(format!("The server asks to wait {wait} seconds")));
                }
                (429 | 502 | 503 | 504, _) => (failed.error, None),
                (413, _) if objects.len() > 1 => return Err(NoAddresses::TooMany(failed.error)),
                _ => return end(failed.error),
            },
        };
        if tries >= MOST_TRIES {
            return end(error);
        }
        if !pause(wait, tries) {
            return Err(NoAddresses::Over);
        }
    };
    let mut answers = match batch::answers(way, &text, objects, SystemTime::now()) {
        Ok(answers) => answers,
        Err(why) => return end(said(client, why)),
    };
    for answer in &mut answers {
        if let Answer::Go { action, verify } = answer {
            client.ends_with_the_sign_in(action);
            verify.iter_mut().for_each(|verify| client.ends_with_the_sign_in(verify));
        }
    }
    Ok(answers)
}

/// What the server of the large files did, for the person.
pub(crate) fn said(client: &Client<'_>, what: &str) -> anyhow::Error {
    git_error(format!("fatal: Git LFS: {}: {what}.{}", client.host(), client.not_over_ssh()), 128)
}
