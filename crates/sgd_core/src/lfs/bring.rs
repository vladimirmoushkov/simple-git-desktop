//! Gets the contents that a move of the working folder needs and that are not in the store. Three steps, none of which knows
//! the inside of another:
//!
//! 1. The operation runs up to its first proof, which is before any lock and any change. The proof says what is missing, and
//!    says it last: nothing is asked for when the move is refused for another reason. The operation ends there with the list
//!    ([`NotHere`]).
//! 2. The download ([`download`]) opens the repository itself and only adds to the store.
//! 3. The operation begins again from its start ([`rounds`]). Nothing of its first run counts any more.
//!
//! The proof under the lock never uses the network. When something can't be had, the operation ends with nothing changed; what
//! did arrive stays in the store.

use super::endpoint;
use super::fetch::{self, MOST_AT_ONCE, Missing};
use super::http::{Client, capital};
use super::net::Net;
use super::part;
use super::settings;
use super::store::{Arrived, Reading, Store, named};
use crate::config_value::{self, Choose};
use crate::model::RepositoryLocation;
use crate::native_write::sparse_move::Border;
use crate::native_write::worktree_guard::{self, MoveRequest};
use crate::native_write::worktree_writer::Token;
use crate::native_write::{fatal, flush, sharing};
use crate::network_error::refused;
use crate::network_native::{fetch_address, remote_for_large_files};
use crate::process::{git_error, unsupported_error};
use crate::progress::Progress;
use crate::{Cancel, Git, Unsupported};
use anyhow::Result;
use git2::{Config, Index, Oid, Repository};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, SystemTime};

const LOOK: Duration = Duration::from_millis(100);
const LONGEST_LFSCONFIG: usize = 1024 * 1024;

/// How often one operation downloads. More can be missing the second time, as when the branch moved meanwhile.
const MOST_ROUNDS: u32 = 2;
/// For [`From::stays`].
pub(crate) const NOTHING: &str = "nothing was changed";

/// One run of an operation ([`rounds`]).
#[derive(Clone, Copy)]
pub(crate) struct Round<'a> {
    /// Whether it may end with the list of what is missing. If not, that is refused by name, or gets its pointer where the
    /// person wants that.
    may_ask: bool,
    /// What came before this run. Nothing else is known from an earlier one.
    arrived: Option<&'a Arrived>,
    /// Says that Cancel ends. None: nothing was downloaded, so none was offered for that.
    ends_cancel: Option<&'a dyn Fn()>,
}

impl Round<'_> {
    /// For an operation outside [`rounds`].
    pub(crate) const ONLY: Round<'static> = Round { may_ask: false, arrived: None, ends_cancel: None };

    /// Before the first file is written, for an operation that shows nothing more after the download: the last look at
    /// `cancel`. After a download the person is told that Cancel ends ([`Progress::FINISHING`]), and the move and what
    /// follows, which goes by the answer, do not hear it any more. (One that comes between this look and the report is not
    /// heard either: the operation is finished.)
    pub(crate) fn last_look(self, cancel: &Cancel, token: &mut Token) -> std::result::Result<Cancel, crate::Cancelled> {
        cancel.check()?;
        let Some(ends_cancel) = self.ends_cancel else { return Ok(cancel.clone()) };
        token.hears_no_cancel();
        ends_cancel();
        Ok(Cancel::new())
    }
}

/// Whose files a move writes.
pub(crate) struct From<'a> {
    pub commit: Oid,
    /// The full name of the branch, which the server is told: it may let one see some branches only.
    pub reference: Option<&'a str>,
    /// The remote that the branch comes from. None: as the settings say.
    pub remote: Option<&'a str>,
    /// What is true when it ends here, for the person.
    pub stays: &'static str,
}

/// An operation ended before its first change, as these contents are not here. It never leaves [`rounds`].
#[derive(Debug)]
struct NotHere {
    /// What the person is told when nobody can be asked.
    refusal: Unsupported,
    files: Vec<Missing>,
    commit: Oid,
    reference: Option<String>,
    remote: Option<String>,
    stays: &'static str,
}

impl std::fmt::Display for NotHere {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.refusal.fmt(f)
    }
}

impl std::error::Error for NotHere {}

/// Whether `error` is the end of a run that is to begin again. (For an operation that does something more before it ends.)
pub(crate) fn ends_with_a_list(error: &anyhow::Error) -> bool {
    error.is::<NotHere>()
}

/// [`worktree_guard::prove_move`] for the first proof of an operation, the one before any lock.
pub(crate) fn prove(
    request: &MoveRequest<'_>,
    repo: &Repository,
    index: &Index,
    from: &From<'_>,
    round: Round<'_>,
) -> Result<Token> {
    listed(&request.reading, from, round, || worktree_guard::prove_move(request, repo, index))
}

/// [`worktree_guard::prove_move_across`] for the only proof of a move in a sparse checkout, which is under the locks: which
/// files come is known only there. It is before every change all the same; the locks go when it ends with the list.
pub(crate) fn prove_across(
    request: &MoveRequest<'_>,
    repo: &Repository,
    index: &Index,
    border: &Border,
    from: &From<'_>,
    round: Round<'_>,
) -> Result<Token> {
    listed(&request.reading, from, round, || worktree_guard::prove_move_across(request, repo, index, Some(border)))
}

/// What a proof may do about large files that are not here: end with the list of them, for these files and in this round.
/// None: they are refused by name, or get their pointers.
pub(crate) type Asks<'a> = Option<(&'a From<'a>, Round<'a>)>;

/// [`listed`] where the operation can ask.
pub(crate) fn asked<T>(reading: &Reading, asks: Asks<'_>, proof: impl FnOnce() -> Result<T>) -> Result<T> {
    match asks {
        Some((from, round)) => listed(reading, from, round, proof),
        None => proof(),
    }
}

/// Runs a proof. What it finds missing ends the operation with the list, where this round may ask.
pub(crate) fn listed<T>(
    reading: &Reading,
    from: &From<'_>,
    round: Round<'_>,
    proof: impl FnOnce() -> Result<T>,
) -> Result<T> {
    if let Some(arrived) = round.arrived {
        reading.knows(arrived);
    }
    reading.asks_for_missing(round.may_ask);
    let proved = proof();
    reading.asks_for_missing(false);
    let files = reading.take_missing();
    match proved {
        Err(error) if !files.is_empty() => Err(NotHere {
            refusal: error.downcast::<Unsupported>()?,
            files,
            commit: from.commit,
            reference: from.reference.map(String::from),
            remote: from.remote.map(String::from),
            stays: from.stays,
        }
        .into()),
        proved => proved,
    }
}

/// Runs `operation`; when it ends with a list of what is not here, gets that and runs it again from its start.
pub(crate) fn rounds<T>(
    git: &Git,
    location: &RepositoryLocation,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
    mut operation: impl FnMut(Round<'_>) -> Result<T>,
) -> Result<T> {
    let mut done = 0;
    let mut arrived = Arrived::default();
    let finishes = || {
        progress.inspect(|progress| progress(Progress::phase(Progress::FINISHING, false)));
    };
    loop {
        let ends_cancel = (done > 0).then_some(&finishes as &dyn Fn());
        let lacks = match operation(Round { may_ask: true, arrived: Some(&arrived), ends_cancel }) {
            Ok(done) => return Ok(done),
            Err(error) => error.downcast::<NotHere>()?,
        };
        cancel.check()?;
        let paths: Vec<String> = lacks.files.iter().map(|missing| missing.path.clone()).collect();
        let files = if paths.len() == 1 { "1 file".to_string() } else { format!("{} files", paths.len()) };
        if done == MOST_ROUNDS {
            return Err(git_error(
                format!(
                    "fatal: Git LFS: more large files were asked for each time the download was done ({}). {}. Try again when \
                     nothing else changes the branch.",
                    named(&paths),
                    capital(lacks.stays)
                ),
                128,
            ));
        }
        done += 1;
        let repo = Repository::open(&location.git_directory).map_err(|error| fatal(&error))?;
        let config = repo.config().and_then(|mut config| config.snapshot()).map_err(|error| fatal(&error))?;
        sharing::read(&repo, &config, &lacks.refusal.operation)?;
        let error = match download(git, &repo, &config, &lacks, &mut arrived, progress, cancel) {
            Ok(true) => continue,
            // (there is nobody to ask: the proof has said what is not here)
            Ok(false) => {
                let Unsupported { operation, requirement } = lacks.refusal;
                unsupported_error(operation, requirement.replacen(NOTHING, lacks.stays, 1))
            }
            // (a refusal of the connection speaks of a setting or a server: the person has to hear for which file)
            Err(error) => match crate::network_refused(&error) {
                Some(why) => refused(
                    why.setting.clone(),
                    format!(
                        "Git LFS: the content of {files} is not in this repository yet ({}). {} {}.",
                        named(&paths),
                        why.message,
                        capital(lacks.stays)
                    ),
                ),
                None => error,
            },
        };
        // `lfs.skipdownloaderrors`: such a file gets its pointer. A question to the person is asked all the same.
        let is_a_question = crate::is_cancelled(&error)
            || crate::needs_sign_in(&error).is_some()
            || crate::untrusted_certificate(&error).is_some()
            || crate::certificate_changed(&error).is_some();
        if is_a_question || !settings::leaves_pointers(git, &config) {
            return Err(error);
        }
        return operation(Round { may_ask: false, arrived: Some(&arrived), ends_cancel: Some(&finishes) });
    }
}

/// Puts the contents that `lacks` names into the store. False: there is no remote to ask.
fn download(
    git: &Git,
    repo: &Repository,
    config: &Config,
    lacks: &NotHere,
    known: &mut Arrived,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
) -> Result<bool> {
    let refuse =
        |what: String| unsupported_error(lacks.refusal.operation.clone(), format!("Git LFS: {what}; {}", lacks.stays));
    let mut wanted = lacks.files.clone();
    wanted.sort_by(|one, other| one.pointer.oid.cmp(&other.pointer.oid));
    if let Some(two) = wanted
        .windows(2)
        .find(|two| two[0].pointer.oid == two[1].pointer.oid && two[0].pointer.size != two[1].pointer.size)
    {
        return Err(refuse(format!("{} and {} name one content with two sizes", two[0].path, two[1].path)));
    }
    wanted.dedup_by(|one, other| one.pointer.oid == other.pointer.oid);
    // (in the order of the files, which is that of the messages)
    wanted.sort_by(|one, other| one.path.cmp(&other.path));

    if let Some(name) = settings::other_transfer(config) {
        return Err(refuse(format!("{name} is set, which is not followed here yet")));
    }
    let lfsconfig = lfsconfig_of(repo, lacks.commit);
    if let Some(name) = lfsconfig.as_deref().and_then(settings::unread_in) {
        return Err(refuse(format!("lfs.{name} in .lfsconfig is set, which is not followed here yet")));
    }
    let Some(remote) = remote_for_large_files(repo, config, lacks.remote.as_deref())? else { return Ok(false) };
    let address = fetch_address(config, &remote).refused()?.unwrap_or_default();
    let endpoint = endpoint::of(config, lfsconfig.as_deref(), &remote, &address)?;
    let git_dir = repo.path().to_path_buf();
    let settings = || Ok(Repository::open(&git_dir)?.config()?);
    let at_once = config_value::setting(config, "lfs.concurrenttransfers").ok().flatten();
    let at_once = at_once.and_then(|set| set.number().ok()).and_then(|number| usize::try_from(number).ok());
    let at_once = at_once.filter(|number| *number > 0).unwrap_or(MOST_AT_ONCE);

    let net = Net::new(git, cancel);
    let client = Client::new(git, &settings, &remote, &endpoint, &net)?;
    let store = Store::of(repo.commondir());
    part::sweep(&store, SystemTime::now());
    let fetched = relayed(progress, |told| {
        fetch::fetch(&client, &store, &wanted, lacks.reference.as_deref(), at_once, cancel, told)
    });
    // (nothing of this operation is asked for later)
    client.stop();
    cancel.check()?;
    let mut fetched = fetched?;
    known.0.extend(std::mem::take(&mut fetched.seen));
    if fetched.failed.is_empty() {
        return Ok(true);
    }
    let failed: Vec<String> = fetched.failed.iter().map(|(path, why)| format!("{path} ({why})")).collect();
    let arrived = match fetched.arrived {
        0 => String::new(),
        1 => " One file arrived and is kept for the next try.".to_string(),
        some => format!(" {some} files arrived and are kept for the next try."),
    };
    Err(git_error(
        format!(
            "fatal: Git LFS: the content of {} could not be downloaded from {}: {}. {}.{arrived}",
            if failed.len() == 1 { "1 file".to_string() } else { format!("{} files", failed.len()) },
            client.host(),
            named(&failed),
            capital(lacks.stays)
        ),
        128,
    ))
}

/// Runs `work` in a thread of its own and says here, where the person's progress is listened to, how far it is.
fn relayed<T: Send>(
    progress: Option<&dyn Fn(Progress)>,
    work: impl FnOnce(fetch::Told<'_>) -> Result<T> + Send,
) -> Result<T> {
    let (have, all) = (AtomicU64::new(0), AtomicU64::new(0));
    let told = |now: u64, total: u64| {
        all.store(total, Ordering::Relaxed);
        have.store(now, Ordering::Relaxed);
    };
    let report = |last: &mut Option<u64>| {
        let (now, total) = (have.load(Ordering::Relaxed), all.load(Ordering::Relaxed));
        if let Some(progress) = progress.filter(|_| *last != Some(now)) {
            *last = Some(now);
            progress(Progress {
                percent: (total > 0).then(|| (u128::from(now.min(total)) * 100 / u128::from(total)) as i32),
                detail: (total > 0).then(|| format!("{} of {} MB", now / 1_000_000, total.div_ceil(1_000_000))),
                ..Progress::phase(Progress::LARGE_FILES, true)
            });
        }
    };
    let (tell, hear) = mpsc::channel();
    let (flushes, shares) = (flush::here(), sharing::here());
    std::thread::scope(|scope| {
        scope.spawn(move || {
            flushes.follow();
            shares.follow();
            let _ = tell.send(work(&told));
        });
        let mut last = None;
        loop {
            report(&mut last);
            match hear.recv_timeout(LOOK) {
                Ok(answer) => return answer,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(git_error("fatal: Git LFS: the download ended because of a fault.".to_string(), 128));
                }
            }
        }
    })
}

/// The `.lfsconfig` of the commit whose files are wanted. (It says where the contents of those files are.)
fn lfsconfig_of(repo: &Repository, commit: Oid) -> Option<Vec<u8>> {
    let tree = repo.find_commit(commit).ok()?.tree().ok()?;
    let entry = tree.get_name(".lfsconfig").filter(|entry| matches!(entry.filemode(), 0o100644 | 0o100755))?;
    let blob = repo.find_blob(entry.id()).ok()?;
    (blob.size() <= LONGEST_LFSCONFIG).then(|| blob.content().to_vec())
}
