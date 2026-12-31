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

use super::batch::Way;
use super::endpoint::{self, Place};
use super::fetch::{self, MOST_AT_ONCE, Missing};
use super::folder::{self, Folder};
use super::http::{Client, capital};
use super::net::Net;
use super::not_had::NotHad;
use super::part;
use super::settings;
use super::ssh_sign_in::{Asker, SignIns};
use super::store::{Arrived, Reading, Store, named};
use crate::config_value::Choose;
use crate::errors::{git_error, unsupported_error};
use crate::model::RepositoryLocation;
use crate::native_write::sparse_move::Border;
use crate::native_write::worktree_guard::{self, MoveRequest};
use crate::native_write::worktree_writer::Token;
use crate::native_write::{fatal, flush, sharing};
use crate::network_error::refused;
use crate::network_native::{fetch_address, names_for_large_files, remote_for_large_files};
use crate::network_sign_in_scope::scope_for_large_files;
use crate::progress::Progress;
use crate::{Cancel, Git, Unsupported};
use anyhow::Result;
use git2::{Config, Index, Oid, Repository};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, SystemTime};

const LOOK: Duration = Duration::from_millis(100);
pub(super) const LONGEST_LFSCONFIG: usize = 1024 * 1024;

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
    /// Why a content could not be had that the end of a conflict asked for ([`listed_or_pointers`]).
    could_not: Option<&'a NotHad>,
}

impl Round<'_> {
    /// For an operation outside [`rounds`].
    pub(crate) const ONLY: Round<'static> = Round { may_ask: false, arrived: None, ends_cancel: None, could_not: None };

    /// Why what is missing could not be had, once that was tried ([`listed_or_partly`]).
    pub(crate) fn could_not_have(&self) -> Option<&'_ NotHad> {
        self.could_not
    }

    /// What the person has to hear of the download before this run.
    pub(crate) fn of_the_download(&self) -> &[String] {
        self.arrived.map_or(&[], |arrived| &arrived.said)
    }

    /// The same after a change was made, when it is too late to begin again.
    pub(crate) fn without_asking(self) -> Self {
        Round { may_ask: false, ..self }
    }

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
    pub remote: Remote<'a>,
    /// What is true when it ends here, for the person.
    pub stays: &'static str,
}

/// The remote that the branch comes from.
#[derive(Clone, Copy)]
pub(crate) enum Remote<'a> {
    /// As the settings say.
    AsSet,
    Named(&'a str),
    /// That of the branch here, by these settings. They are asked only when something is missing.
    OfBranch(&'a Config, &'a str),
}

impl<'a> Remote<'a> {
    pub(crate) fn named(name: Option<&'a str>) -> Self {
        name.map_or(Remote::AsSet, Remote::Named)
    }

    fn name(self) -> Result<Option<String>> {
        match self {
            Remote::AsSet => Ok(None),
            Remote::Named(name) => Ok(Some(name.to_string())),
            Remote::OfBranch(config, branch) => crate::network_native::remote_of_branch(config, branch),
        }
    }
}

/// What becomes of an operation whose large files can't be had.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Without {
    Stops,
    /// It goes on, whatever the reason is.
    GoesOn,
    /// The person is asked what the server asks; otherwise it goes on with what is here.
    AsksOrGoesOn,
}

/// The end of a run of [`listed_or_partly`] that has nothing to go on with. The person hears why the download failed.
#[derive(Debug)]
pub(crate) struct NothingWithoutIt;

impl std::fmt::Display for NothingWithoutIt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Git LFS: no content could be downloaded; nothing was changed")
    }
}

impl std::error::Error for NothingWithoutIt {}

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
    without: Without,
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
            remote: from.remote.name()?,
            stays: from.stays,
            without: Without::Stops,
        }
        .into()),
        proved => proved,
    }
}

/// [`listed`] for the end of a conflict ([`Reading::that_ends_a_conflict`]), which is not to fail because of a server. What
/// can't be downloaded gets its pointer in the next run, and the notice says why.
pub(crate) fn listed_or_pointers<T>(
    reading: &Reading,
    from: &From<'_>,
    round: Round<'_>,
    proof: impl FnOnce() -> Result<T>,
) -> Result<T> {
    if let Some(why) = round.could_not {
        reading.could_not_have(why);
    }
    let round = Round { may_ask: round.may_ask && round.could_not.is_none(), ..round };
    otherwise(Without::GoesOn, listed(reading, from, round, proof))
}

/// [`listed`] for the download that the person asked for by itself. When some of it can't be had, the next run knows why
/// ([`Round::could_not_have`]) and goes on with what is here; or it ends with [`NothingWithoutIt`].
pub(crate) fn listed_or_partly<T>(
    reading: &Reading,
    from: &From<'_>,
    round: Round<'_>,
    proof: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let round = Round { may_ask: round.may_ask && round.could_not.is_none(), ..round };
    otherwise(Without::AsksOrGoesOn, listed(reading, from, round, proof))
}

fn otherwise<T>(without: Without, proved: Result<T>) -> Result<T> {
    proved.map_err(|error| match error.downcast::<NotHere>() {
        Ok(lacks) => NotHere { without, ..lacks }.into(),
        Err(error) => error,
    })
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
    let mut kept = Kept::default();
    let mut could_not: Option<NotHad> = None;
    let mut failed: Option<anyhow::Error> = None;
    let finishes = || {
        progress.inspect(|progress| progress(Progress::phase(Progress::FINISHING, false)));
    };
    loop {
        let ends_cancel = (done > 0).then_some(&finishes as &dyn Fn());
        let lacks = match operation(Round {
            may_ask: true,
            arrived: Some(&kept.arrived),
            ends_cancel,
            could_not: could_not.as_ref(),
        }) {
            Ok(done) => return Ok(done),
            Err(error) if error.is::<NothingWithoutIt>() => return Err(failed.unwrap_or(error)),
            Err(error) => error.downcast::<NotHere>()?,
        };
        cancel.check()?;
        let paths: Vec<String> = lacks.files.iter().map(|missing| missing.path.clone()).collect();
        let files = if paths.len() == 1 { "1 file".to_string() } else { format!("{} files", paths.len()) };
        let goes_on = lacks.without != Without::Stops;
        if done == MOST_ROUNDS && goes_on {
            could_not = Some(NotHad::because("after each download something was still missing"));
            continue;
        }
        if done == MOST_ROUNDS {
            return Err(git_error(
                format!(
                    "fatal: Git LFS: after each download large files were still missing ({}). {}. Try again when \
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
        // (the settings that the operation read went with its lock)
        let (_flushes, _sharing) = (flush::enter(), sharing::enter());
        flush::read(&config, &lacks.refusal.operation)?;
        sharing::read(&repo, &config, &lacks.refusal.operation)?;
        // (a refusal of the connection speaks of a setting or a server: the person has to hear for which file)
        let stays = lacks.stays;
        let worded = |error: anyhow::Error| match crate::network_refused(&error) {
            Some(why) => refused(
                why.setting.clone(),
                format!(
                    "Git LFS: the content of {files} is not in this repository yet ({}). {} {}.",
                    named(&paths),
                    why.message,
                    capital(stays)
                ),
            ),
            None => error,
        };
        let error = match download(git, &repo, &config, &lacks, &mut kept, progress, cancel) {
            Ok(Got::All) => continue,
            // (there is nobody to ask: the proof has said what is not here)
            Ok(Got::NoServer) if goes_on => {
                let asked_for = lacks.without == Without::AsksOrGoesOn;
                could_not = Some(NotHad::because(if asked_for { "there is no remote to get it from" } else { "" }));
                let Unsupported { operation, requirement, .. } = lacks.refusal;
                // (the person asked for just this: what it says is not that the app lacks something)
                failed = Some(match asked_for {
                    true => refused("lfs.url", format!("{requirement}.")),
                    false => unsupported_error(operation, requirement),
                });
                continue;
            }
            Ok(Got::Some { not_had, error }) if goes_on => {
                could_not = Some(not_had);
                failed = Some(error);
                continue;
            }
            Ok(Got::Some { error, .. }) => error,
            Ok(Got::NoServer) => {
                let Unsupported { operation, requirement, .. } = lacks.refusal;
                unsupported_error(operation, requirement.replacen(NOTHING, lacks.stays, 1))
            }
            Err(error)
                if match lacks.without {
                    Without::Stops => false,
                    Without::GoesOn => !crate::is_cancelled(&error),
                    Without::AsksOrGoesOn => !is_a_question(&error),
                } =>
            {
                could_not = Some(NotHad::because(cause_of(&error, lacks.stays)));
                failed = Some(worded(error));
                continue;
            }
            Err(error) => worded(error),
        };
        // `lfs.skipdownloaderrors`: such a file gets its pointer. A question to the person is asked all the same.
        if is_a_question(&error) || !settings::leaves_pointers(git, &config) {
            return Err(error);
        }
        return operation(Round {
            may_ask: false,
            arrived: Some(&kept.arrived),
            ends_cancel: Some(&finishes),
            could_not: None,
        });
    }
}

/// Whether the person has to answer something, or has ended it.
pub(crate) fn is_a_question(error: &anyhow::Error) -> bool {
    crate::is_cancelled(error)
        || crate::needs_sign_in(error).is_some()
        || crate::untrusted_certificate(error).is_some()
        || crate::certificate_changed(error).is_some()
        || is_a_question_of_ssh(error)
}

fn is_a_question_of_ssh(error: &anyhow::Error) -> bool {
    crate::unknown_host_key(error).is_some()
        || crate::host_key_changed(error).is_some()
        || crate::needs_passphrase(error).is_some()
        || crate::ssh_question(error).is_some()
}

/// Why a download failed, for the notice of an operation that went on without it. (`stays`, which the error says, is not true
/// any more then.)
fn cause_of(error: &anyhow::Error, stays: &str) -> String {
    if crate::needs_sign_in(error).is_some() {
        return "the server asks for a sign-in".to_string();
    }
    if is_a_question_of_ssh(error) {
        return "the ssh program has a question".to_string();
    }
    if crate::untrusted_certificate(error).is_some() || crate::certificate_changed(error).is_some() {
        return "the server's certificate is not trusted".to_string();
    }
    let said = match crate::network_refused(error) {
        Some(why) => why.message.clone(),
        None => error.to_string(),
    };
    let said = said.replace(&format!(" {}.", capital(stays)), "").replace(&format!("; {stays}"), "");
    let said = said.trim_start_matches("fatal: ").trim_start_matches("Git LFS: ");
    said.split_whitespace().collect::<Vec<_>>().join(" ").trim_end_matches('.').to_string()
}

/// How a download ended.
enum Got {
    All,
    /// `error` says the same for an operation that stops.
    Some {
        not_had: NotHad,
        error: anyhow::Error,
    },
    /// No remote and no setting names one.
    NoServer,
}

/// What the downloads of one operation leave for its next run.
#[derive(Default)]
struct Kept {
    arrived: Arrived,
    sign_ins: SignIns,
}

/// Puts the contents that `lacks` names into the store.
fn download(
    git: &Git,
    repo: &Repository,
    config: &Config,
    lacks: &NotHere,
    kept: &mut Kept,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
) -> Result<Got> {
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
    let lfsconfig = lfsconfig_of(repo, lacks.commit).map_err(&refuse)?;
    let found = match remote_for_large_files(repo, config, lacks.remote.as_deref())? {
        Some(remote) => {
            let address = fetch_address(config, &remote).refused()?.unwrap_or_default();
            let place = endpoint::place(Way::Down, config, lfsconfig.as_deref(), &remote, Some(&address))?;
            place.map(|place| (remote, place))
        }
        None => {
            let mut found = None;
            for name in names_for_large_files(repo, config, lacks.remote.as_deref())? {
                if let Some(place) = endpoint::place(Way::Down, config, lfsconfig.as_deref(), &name, None)? {
                    found = Some((name, place));
                    break;
                }
            }
            found
        }
    };
    let Some((remote, place)) = found else { return Ok(Got::NoServer) };
    let store = Store::of(repo.commondir());
    part::sweep(&store, SystemTime::now());
    let (from, fetched) = match place {
        Place::Server(endpoint) => {
            let git_dir = repo.path().to_path_buf();
            let settings = || Ok(Repository::open(&git_dir)?.config()?);
            let at_once = settings::transfers_at_once(config).unwrap_or(MOST_AT_ONCE);
            let net = Net::new(git, cancel);
            // (how the connection of a clone or a pull signed in is not known here)
            let asker = Asker { git, repo, profile: None, key: None, cancel };
            let reached = kept.sign_ins.reached(endpoint, Way::Down, asker.over_ssh(Way::Down))?;
            kept.arrived.said = kept.sign_ins.notes();
            let scope = scope_for_large_files(repo, config, &remote, &reached.endpoint)?;
            let client = Client::new(git, &settings, &remote, &reached.endpoint, &net)?.signed_in(&reached);
            let client = client.for_repository(scope);
            let fetched = relayed(progress, |told| {
                fetch::fetch(&client, &store, &wanted, lacks.reference.as_deref(), at_once, cancel, told)
            });
            // (nothing of this operation is asked for later)
            client.stop();
            (client.host().to_string(), fetched)
        }
        Place::Folder(address) => {
            let (path, shown) = folder::of_address(git, repo, config, &address)?;
            let folder = Folder::open_source(&path, &shown).map_err(&refuse)?;
            (shown, relayed(progress, |told| folder.fetch(&store, &wanted, cancel, told)))
        }
    };
    cancel.check()?;
    let mut fetched = fetched?;
    kept.arrived.objects.extend(std::mem::take(&mut fetched.seen));
    if fetched.failed.is_empty() {
        return Ok(Got::All);
    }
    // (each content is asked for once: the other files that have it get the same reason)
    let why: HashMap<&str, &str> = fetched.failed.iter().map(|(path, why)| (path.as_str(), why.as_str())).collect();
    let why: HashMap<&str, &str> = wanted
        .iter()
        .filter_map(|missing| Some((missing.pointer.oid.as_str(), *why.get(missing.path.as_str())?)))
        .collect();
    let by_file = lacks.files.iter();
    let by_file = by_file
        .filter_map(|missing| Some((missing.path.clone(), why.get(missing.pointer.oid.as_str())?.to_string())))
        .collect();
    let not_had = NotHad { host: Some(from.clone()), by_file, reason: String::new() };
    let failed: Vec<String> = fetched.failed.iter().map(|(path, why)| format!("{path} ({why})")).collect();
    let arrived = match fetched.arrived {
        0 => String::new(),
        1 => " One file arrived and is kept for the next try.".to_string(),
        some => format!(" {some} files arrived and are kept for the next try."),
    };
    let error = git_error(
        format!(
            "fatal: Git LFS: the content of {} could not be downloaded from {}: {}. {}.{arrived}",
            if failed.len() == 1 { "1 file".to_string() } else { format!("{} files", failed.len()) },
            from,
            named(&failed),
            capital(lacks.stays)
        ),
        128,
    );
    Ok(Got::Some { not_had, error })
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
pub(super) fn lfsconfig_of(repo: &Repository, commit: Oid) -> Result<Option<Vec<u8>>, String> {
    let tree = repo.find_commit(commit).and_then(|commit| commit.tree()).ok();
    let entry = tree.as_ref().and_then(|tree| tree.get_name(".lfsconfig"));
    entry.map_or(Ok(None), |entry| lfsconfig_in(repo, entry.id(), entry.filemode() as u32))
}

/// The text of a `.lfsconfig` that Git has. Only a plain file counts. A part of a file can say something else than the whole,
/// so a file that is too long is an error.
pub(super) fn lfsconfig_in(repo: &Repository, blob: Oid, mode: u32) -> Result<Option<Vec<u8>>, String> {
    if mode & 0o170000 != 0o100000 {
        return Ok(None);
    }
    let failed = |error: git2::Error| format!(".lfsconfig can't be read ({})", error.message());
    let odb = repo.odb().map_err(failed)?;
    if odb.read_header(blob).map_err(failed)?.0 > LONGEST_LFSCONFIG {
        return Err(too_long());
    }
    Ok(Some(odb.read(blob).map_err(failed)?.data().to_vec()))
}

pub(super) fn too_long() -> String {
    format!(".lfsconfig is longer than {LONGEST_LFSCONFIG} bytes, which is not followed here")
}
