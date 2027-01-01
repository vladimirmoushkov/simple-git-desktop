//! The upload of large files before a push. A push never publishes a pointer whose content the server lacks.
//!
//! 1. The push runs up to where it knows what the remote has. Of the pointers in the new commits, the server of the large files
//!    is asked which contents it lacks, or the folder that the remote is is looked at ([`Uploads::look`]). It has them all: the push goes on, in the same run.
//! 2. Otherwise the push ends there, with nothing sent, and with the list of what is wanted. Its connection and the
//!    write lock are gone, so an upload of any length holds nobody up and no server closes a silent connection.
//! 3. The contents are sent, and the push begins again from its start ([`rounds`]). It looks at the remote and at the pointers
//!    anew; what the server is known to have is not asked for again.

use super::batch::Way;
use super::bring::lfsconfig_of;
use super::endpoint::{self, Place};
use super::fetch::MOST_AT_ONCE;
use super::folder::{self, Folder};
use super::http::{Client, SignedIn};
use super::locks;
use super::net::Net;
use super::outgoing::{self, Outgoing};
use super::send::{self, Asked, Count};
use super::settings;
use super::ssh_sign_in::{Asker, Reached, SignIns};
use super::store::{Reading, Store, named};
use crate::config_value::{self, Choose};
use crate::errors::git_error;
use crate::model::RepositoryLocation;
use crate::native_write::fatal;
use crate::network_error::refused;
use crate::network_sign_in_scope::scope_for_large_files;
use crate::progress::Progress;
use crate::{Cancel, Git, GitAuthentication};
use anyhow::Result;
use git2::{Config, Oid, Repository};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

/// How often one push uploads. More can be wanted the second time, as when somebody commits meanwhile.
const MOST_ROUNDS: u32 = 2;
const LOOK: Duration = Duration::from_millis(100);
/// Files named in a message.
const NAMED: usize = 3;

/// What the runs of one push know of the server.
#[derive(Default)]
pub(crate) struct Uploads {
    /// Contents that the server has, or that the person lets it go without, by their names.
    settled: RefCell<HashSet<String>>,
    /// Files that were pushed without their content, as the person's setting allows.
    without: RefCell<BTreeSet<String>>,
    /// Both the question what the server lacks and the uploads go with the same sign-in.
    sign_ins: SignIns,
    /// The server was asked for the locked files, and is asked again in the next run: an upload may take long.
    verifies_locks: Cell<bool>,
}

/// The push that is about to send pointers.
pub(crate) struct Pushes<'a> {
    pub remote: &'a str,
    /// The old and the new value of each reference.
    pub updates: &'a [(Oid, Oid)],
    /// Where it goes, after `insteadOf` and `pushInsteadOf`.
    pub address: &'a str,
    /// The commit whose `.lfsconfig` counts.
    pub tip: Oid,
    /// How the person signs in to the remote, and the key file that did when the app made the connection itself.
    pub profile: Option<&'a GitAuthentication>,
    pub key: Option<PathBuf>,
    /// The full name of the branch on the remote, which the server is told: it may let one write some branches only.
    pub reference: Option<&'a str>,
}

/// A push ended before it sent anything, as the server lacks these contents. It never leaves [`rounds`].
#[derive(Debug)]
struct Lacks {
    to: To,
    remote: String,
    reference: Option<String>,
}

#[derive(Debug)]
enum To {
    /// With what the question was signed in with: the contents go there with the same.
    Server(Reached, Box<SignedIn>, Asked),
    /// The address of the folder.
    Folder(String, Vec<Outgoing>),
}

impl To {
    fn files(&self) -> Vec<&Outgoing> {
        match self {
            To::Server(.., asked) => asked.wanted.iter().map(|one| &one.file).collect(),
            To::Folder(_, wanted) => wanted.iter().collect(),
        }
    }
}

impl std::fmt::Display for Lacks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Git LFS: large files have to be uploaded first")
    }
}

impl std::error::Error for Lacks {}

impl Uploads {
    /// Returns when the server, or the folder, has the content of all `files`, or need not have it.
    pub(crate) fn look(
        &self,
        git: &Git,
        repo: &Repository,
        config: &Config,
        pushes: &Pushes<'_>,
        objects: &git2::PushObjects<'_>,
        cancel: &Cancel,
    ) -> Result<()> {
        let lfsconfig = lfsconfig_of(repo, pushes.tip);
        let own = lfsconfig.as_ref().ok().and_then(|text| text.as_deref());
        let may_verify_locks = settings::may_verify_locks(config, own);
        // (locks are looked at by the paths, which the list of the push does not have)
        if !may_verify_locks
            && !self.verifies_locks.get()
            && outgoing::none_listed(repo, pushes.remote, pushes.updates, objects, cancel)?
        {
            return Ok(());
        }
        // (nothing but the pointers of the new commits is read, and mostly there are none)
        let (mut files, changed) = outgoing::pointers(repo, pushes.remote, pushes.updates, may_verify_locks, cancel)?;
        files.retain(|file| !self.settled.borrow().contains(&file.pointer.oid));
        let is_done = files.is_empty();
        let looks_at_locks =
            || self.verifies_locks.get() || may_verify_locks && locks::any_lockable(git, repo, pushes.tip, &changed);
        if is_done && !looks_at_locks() {
            return Ok(());
        }
        let mut sizes: HashMap<String, (u64, String)> = HashMap::new();
        for file in &files {
            let (size, path) = sizes.entry(file.pointer.oid.clone()).or_insert((file.pointer.size, file.path.clone()));
            if *size != file.pointer.size {
                return Err(refused(
                    "Git LFS",
                    format!("{path} and {} name one content with two sizes. Nothing was pushed.", file.path),
                ));
            }
        }
        let mut seen = HashSet::new();
        files.retain(|file| seen.insert(file.pointer.oid.clone()));

        let lfsconfig = lfsconfig.map_err(|reason| refused("Git LFS", format!("{reason}. Nothing was pushed.")))?;
        let place = endpoint::place(Way::Up, config, lfsconfig.as_deref(), pushes.remote, Some(pushes.address))?;
        let Some(place) = place else {
            let why = "It is not known where the large files of this remote are. Nothing was pushed.";
            return Err(refused("Git LFS", why.to_string()));
        };
        let not_yet = |setting: String, what: &str| {
            Err(refused(
                setting.clone(),
                format!(
                    "The commits to push hold large files (Git LFS), and {setting} {what}, which Simple Git Desktop does not \
                     do yet. Nothing was pushed."
                ),
            ))
        };
        if let Some(name) = settings::other_transfer(config).filter(|_| !is_done) {
            return not_yet(name, "sends them in another way");
        }
        if let Some(name) = settings::other_store(config).filter(|_| !is_done) {
            return not_yet(name.to_string(), "keeps them in another folder");
        }
        let store = Store::of(repo.commondir());
        let (host, not_taken, lacking, to) = match place {
            Place::Server(endpoint) => {
                let verifies = |url: &str| settings::verifies_locks(config, lfsconfig.as_deref(), url);
                let mut verifies_locks = verifies(&endpoint.url)?;
                if is_done && !verifies_locks {
                    return Ok(());
                }
                let asker = Asker { git, repo, profile: pushes.profile, key: pushes.key.clone(), cancel };
                let reached = self.sign_ins.reached(endpoint, Way::Up, asker.over_ssh(Way::Up))?;
                verifies_locks |= verifies(&reached.endpoint.url)?;
                let git_dir = repo.path().to_path_buf();
                let open = || Ok(Repository::open(&git_dir)?.config()?);
                let net = Net::new(git, cancel);
                let client = Client::new(git, &open, pushes.remote, &reached.endpoint, &net)?;
                let scope = scope_for_large_files(repo, config, pushes.remote, &reached.endpoint)?;
                let client = client.that_sends().signed_in(&reached).for_repository(scope);
                let locked = match verifies_locks {
                    true => {
                        self.verifies_locks.set(true);
                        let may_change = || outgoing::may_change(repo, pushes.remote, pushes.updates, cancel);
                        locks::verify(&client, pushes.reference, cancel, may_change, |locked| {
                            outgoing::changes_to(repo, pushes.remote, pushes.updates, locked, cancel)
                        })
                    }
                    false => Ok(()),
                };
                let asked = locked.and_then(|()| match is_done {
                    true => Ok(None),
                    false => send::ask(&client, &store, &files, pushes.reference, cancel).map(Some),
                });
                client.stop();
                cancel.check()?;
                let Some(mut asked) = asked? else { return Ok(()) };
                let (refused, lacking) = (std::mem::take(&mut asked.refused), std::mem::take(&mut asked.lacking));
                let (host, signed_in) = (client.host(), Box::new(client.signed_in_with()));
                (host, refused, lacking, To::Server(reached, signed_in, asked))
            }
            // (nobody locks a file there, and git-lfs pushes whatever `lfs.locksverify` says)
            Place::Folder(_) if is_done => return Ok(()),
            Place::Folder(address) => {
                let (path, shown) = folder::of_address(git, repo, config, &address)?;
                let there = Folder::open(&path, &shown)
                    .map_err(|reason| refused("Git LFS", format!("Git LFS: {reason}. Nothing was pushed.")))?;
                files.sort_by(|one, other| one.path.cmp(&other.path));
                let found = there.compare(&store, &files, &Reading::new(cancel))?;
                (shown, found.refused, found.lacking, To::Folder(address, found.wanted))
            }
        };
        if !not_taken.is_empty() {
            return Err(git_error(
                format!("fatal: Git LFS: {host} does not take {}. Nothing was pushed.", with_reasons(&not_taken)),
                128,
            ));
        }
        if !lacking.is_empty() {
            let paths: Vec<String> = lacking.iter().map(|file| file.path.clone()).collect();
            // (only the person's own: a repository does not decide that its pointers lead nowhere)
            if config_value::flag(config, "lfs.allowincompletepush").refused()? != Some(true) {
                return Err(git_error(
                    format!(
                        "fatal: Git LFS: the content of {} is neither in this repository nor on {host}: {}. Nothing was \
                         pushed. Get it from a copy of the repository that has it. To push without it all the same, set \
                         lfs.allowincompletepush to true.",
                        count_of(paths.len()),
                        listed(&paths)
                    ),
                    128,
                ));
            }
            self.without.borrow_mut().extend(paths);
        }
        let wanted: HashSet<&str> = to.files().iter().map(|file| file.pointer.oid.as_str()).collect();
        let there = files.iter().map(|file| &file.pointer.oid).filter(|oid| !wanted.contains(oid.as_str())).cloned();
        self.settled.borrow_mut().extend(there);
        if wanted.is_empty() {
            return Ok(());
        }
        let reference = pushes.reference.map(String::from);
        Err(Lacks { to, remote: pushes.remote.to_string(), reference }.into())
    }

    /// What the person has to know after the push.
    pub(crate) fn notices(&self) -> Vec<String> {
        let mut notices = self.sign_ins.notes();
        let files: Vec<String> = self.without.borrow().iter().cloned().collect();
        if files.is_empty() {
            return notices;
        }
        let them = if files.len() == 1 { "it" } else { "them" };
        notices.push(format!(
            "Pushed without the content of {} (Git LFS): {}. It is neither here nor on the server, so nobody can download \
             {them} (lfs.allowincompletepush is set)",
            count_of(files.len()),
            listed(&files)
        ));
        notices
    }
}

/// Runs `push`; when it ends with a list of what the server lacks, sends that and runs it again from its start.
pub(crate) fn rounds<T>(
    git: &Git,
    location: &RepositoryLocation,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
    uploads: &Uploads,
    mut push: impl FnMut() -> Result<T>,
) -> Result<T> {
    let mut done = 0;
    loop {
        let lacks = match push() {
            Err(error) => error.downcast::<Lacks>()?,
            done => return done,
        };
        cancel.check()?;
        if done == MOST_ROUNDS {
            let paths: Vec<String> = lacks.to.files().iter().map(|file| file.path.clone()).collect();
            return Err(git_error(
                format!(
                    "fatal: Git LFS: after each upload there were more large files to send ({}). Nothing was pushed. Push \
                     again when nothing else changes the branch.",
                    listed(&paths)
                ),
                128,
            ));
        }
        done += 1;
        let arrived = upload(git, location, lacks, progress, cancel)?;
        uploads.settled.borrow_mut().extend(arrived);
    }
}

/// Sends what the server lacks; all of it is there when this returns.
fn upload(
    git: &Git,
    location: &RepositoryLocation,
    lacks: Lacks,
    progress: Option<&dyn Fn(Progress)>,
    cancel: &Cancel,
) -> Result<Vec<String>> {
    let repo = Repository::open(&location.git_directory).map_err(|error| fatal(&error))?;
    let config = repo.config().and_then(|mut config| config.snapshot()).map_err(|error| fatal(&error))?;
    let store = Store::of(repo.commondir());
    let Lacks { to, remote, reference } = lacks;
    let (host, sent) = match to {
        To::Server(reached, signed_in, asked) => {
            let open = || Ok(Repository::open(&location.git_directory)?.config()?);
            let at_once = settings::transfers_at_once(&config).unwrap_or(MOST_AT_ONCE);
            let net = Net::new(git, cancel);
            let scope = scope_for_large_files(&repo, &config, &remote, &reached.endpoint)?;
            let client = Client::new(git, &open, &remote, &reached.endpoint, &net)?.that_sends().signed_in(&reached);
            let client = client.for_repository(scope);
            let client = client.goes_on_from(*signed_in);
            let host = client.host().to_string();
            // (a stranger's file chose this server: the person sees where the files go)
            let phase = match reached.endpoint.asked_by_repository {
                true => format!("{} to {host}", Progress::UPLOADING_LARGE_FILES),
                false => Progress::UPLOADING_LARGE_FILES.to_string(),
            };
            let count = Count::default();
            let sent = relayed(progress, &phase, &count, || {
                send::send(&client, &store, asked, reference.as_deref(), at_once, cancel, &count)
            });
            client.stop();
            (host, sent)
        }
        To::Folder(address, wanted) => {
            let (path, shown) = folder::of_address(git, &repo, &config, &address)?;
            let there = Folder::open(&path, &shown)
                .map_err(|reason| refused("Git LFS", format!("Git LFS: {reason}. Nothing was pushed.")))?;
            let all = wanted.iter().fold(0, |sum: u64, file| sum.saturating_add(file.pointer.size));
            let (have, told) = (Cell::new(0u64), Cell::new(None::<Instant>));
            let has = |bytes: u64| {
                have.set(have.get().saturating_add(bytes));
                if have.get() >= all || told.get().is_none_or(|at| at.elapsed() >= LOOK) {
                    told.set(Some(Instant::now()));
                    if let Some(progress) = progress {
                        progress(so_far(Progress::UPLOADING_LARGE_FILES, have.get(), all));
                    }
                }
            };
            has(0);
            let at_once = settings::transfers_at_once(&config).unwrap_or(MOST_AT_ONCE);
            (shown, there.take(&store, &wanted, at_once, &Reading::new(cancel), &has))
        }
    };
    cancel.check()?;
    let sent = sent?;
    if sent.failed.is_empty() {
        return Ok(sent.arrived);
    }
    let arrived = match sent.arrived.len() {
        0 => String::new(),
        1 => " One file arrived there: the next push sends only the rest.".to_string(),
        some => format!(" {some} files arrived there: the next push sends only the rest."),
    };
    Err(git_error(
        format!("fatal: Git LFS: {host} did not get {}. Nothing was pushed.{arrived}", with_reasons(&sent.failed)),
        128,
    ))
}

fn count_of(files: usize) -> String {
    if files == 1 { "1 file".to_string() } else { format!("{files} files") }
}

fn listed(paths: &[String]) -> String {
    let more = paths.len().saturating_sub(NAMED);
    let first = named(&paths[..paths.len() - more]);
    if more > 0 { format!("{first} and {more} more") } else { first }
}

/// "the content of 1 file: a.bin (why)".
fn with_reasons(files: &[(String, String)]) -> String {
    let files: Vec<String> = files.iter().map(|(path, why)| format!("{path} ({why})")).collect();
    format!("the content of {}: {}", count_of(files.len()), listed(&files))
}

/// `now` bytes of `all`.
fn so_far(phase: &str, now: u64, all: u64) -> Progress {
    Progress {
        percent: (all > 0).then(|| (u128::from(now.min(all)) * 100 / u128::from(all)) as i32),
        detail: (all > 0).then(|| format!("{} of {} MB", now / 1_000_000, all.div_ceil(1_000_000))),
        ..Progress::phase(phase, true)
    }
}

/// Runs `work` in a thread of its own and says here, where the person's progress is listened to, how far it is.
fn relayed<T: Send>(
    progress: Option<&dyn Fn(Progress)>,
    phase: &str,
    count: &Count,
    work: impl FnOnce() -> Result<T> + Send,
) -> Result<T> {
    let report = |last: &mut Option<u64>| {
        let (now, all) = (count.have.load(Ordering::Relaxed), count.all.load(Ordering::Relaxed));
        if let Some(progress) = progress.filter(|_| *last != Some(now)) {
            *last = Some(now);
            progress(so_far(phase, now, all));
        }
    };
    let (tell, hear) = mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            let _ = tell.send(work());
        });
        let mut last = None;
        loop {
            report(&mut last);
            match hear.recv_timeout(LOOK) {
                Ok(answer) => return answer,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(git_error("fatal: Git LFS: the upload ended because of a fault.".to_string(), 128));
                }
            }
        }
    })
}
