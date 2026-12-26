//! The upload of large files before a push. A push never publishes a pointer whose content the server lacks.
//!
//! 1. The push runs up to where it knows what the remote has. Of the pointers in the new commits, the server of the large files
//!    is asked which contents it lacks ([`Uploads::look`]). It has them all: the push goes on, in the same run.
//! 2. Otherwise the push ends there, with nothing sent, and with the list of what is wanted. Its connection and the
//!    write lock are gone, so an upload of any length holds nobody up and no server closes a silent connection.
//! 3. The contents are sent, and the push begins again from its start ([`rounds`]). It looks at the remote and at the pointers
//!    anew; what the server is known to have is not asked for again.

use super::bring::lfsconfig_of;
use super::endpoint::{self, Endpoint};
use super::fetch::MOST_AT_ONCE;
use super::http::Client;
use super::net::Net;
use super::outgoing::Outgoing;
use super::send::{self, Count, Wanted};
use super::settings;
use super::store::{Store, named};
use crate::config_value::{self, Choose};
use crate::model::RepositoryLocation;
use crate::native_write::fatal;
use crate::network_error::refused;
use crate::process::git_error;
use crate::progress::Progress;
use crate::{Cancel, Git};
use anyhow::Result;
use git2::{Config, Oid, Repository};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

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
}

/// The push that is about to send pointers.
pub(crate) struct Pushes<'a> {
    pub remote: &'a str,
    /// Where it goes, after `insteadOf` and `pushInsteadOf`.
    pub address: &'a str,
    /// The commit whose `.lfsconfig` counts.
    pub tip: Oid,
    /// The full name of the branch on the remote, which the server is told: it may let one write some branches only.
    pub reference: Option<&'a str>,
}

/// A push ended before it sent anything, as the server lacks these contents. It never leaves [`rounds`].
#[derive(Debug)]
struct Lacks {
    wanted: Vec<Wanted>,
    remote: String,
    endpoint: Endpoint,
    reference: Option<String>,
}

impl std::fmt::Display for Lacks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Git LFS: large files have to be uploaded first")
    }
}

impl std::error::Error for Lacks {}

impl Uploads {
    /// Returns when the server has the content of all `files`, or need not have it. False: it is not known which server that
    /// is, as the remote is a folder and no setting names one; nobody was asked.
    pub(crate) fn look(
        &self,
        git: &Git,
        repo: &Repository,
        config: &Config,
        mut files: Vec<Outgoing>,
        pushes: &Pushes<'_>,
        cancel: &Cancel,
    ) -> Result<bool> {
        files.retain(|file| !self.settled.borrow().contains(&file.pointer.oid));
        if files.is_empty() {
            return Ok(true);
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

        let lfsconfig = lfsconfig_of(repo, pushes.tip)
            .map_err(|reason| refused("Git LFS", format!("{reason}. Nothing was pushed.")))?;
        let Some(endpoint) = endpoint::for_push(config, lfsconfig.as_deref(), pushes.remote, pushes.address)? else {
            return Ok(false);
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
        if let Some(name) = settings::other_transfer(config) {
            return not_yet(name, "sends them in another way");
        }
        if let Some(name) = settings::other_store(config) {
            return not_yet(name.to_string(), "keeps them in another folder");
        }
        if let Some(name) = settings::verifies_locks(config, lfsconfig.as_deref(), &endpoint.url)? {
            return not_yet(name, "asks to look first whether somebody has locked them");
        }
        let git_dir = repo.path().to_path_buf();
        let open = || Ok(Repository::open(&git_dir)?.config()?);
        let net = Net::new(git, cancel);
        let client = Client::new(git, &open, pushes.remote, &endpoint, &net)?.that_sends();
        let store = Store::of(repo.commondir());
        let asked = send::ask(&client, &store, &files, pushes.reference, cancel);
        client.stop();
        cancel.check()?;
        let asked = asked?;
        let host = client.host();
        if !asked.refused.is_empty() {
            return Err(git_error(
                format!("fatal: Git LFS: {host} does not take {}. Nothing was pushed.", with_reasons(&asked.refused)),
                128,
            ));
        }
        if !asked.lacking.is_empty() {
            let paths: Vec<String> = asked.lacking.iter().map(|file| file.path.clone()).collect();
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
        let wanted: HashSet<&str> = asked.wanted.iter().map(|one| one.file.pointer.oid.as_str()).collect();
        let there = files.iter().map(|file| &file.pointer.oid).filter(|oid| !wanted.contains(oid.as_str())).cloned();
        self.settled.borrow_mut().extend(there);
        if asked.wanted.is_empty() {
            return Ok(true);
        }
        Err(Lacks {
            wanted: asked.wanted,
            remote: pushes.remote.to_string(),
            endpoint,
            reference: pushes.reference.map(String::from),
        }
        .into())
    }

    /// What the person has to know after the push.
    pub(crate) fn notices(&self) -> Vec<String> {
        let files: Vec<String> = self.without.borrow().iter().cloned().collect();
        if files.is_empty() {
            return Vec::new();
        }
        let them = if files.len() == 1 { "it" } else { "them" };
        vec![format!(
            "Pushed without the content of {} (Git LFS): {}. It is neither here nor on the server, so nobody can download \
             {them} (lfs.allowincompletepush is set)",
            count_of(files.len()),
            listed(&files)
        )]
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
            let paths: Vec<String> = lacks.wanted.iter().map(|one| one.file.path.clone()).collect();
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
    let open = || Ok(Repository::open(&location.git_directory)?.config()?);
    let at_once = settings::transfers_at_once(&config).unwrap_or(MOST_AT_ONCE);
    let net = Net::new(git, cancel);
    let client = Client::new(git, &open, &lacks.remote, &lacks.endpoint, &net)?.that_sends();
    let store = Store::of(repo.commondir());
    let host = client.host();
    // (a stranger's file chose this server: the person sees where the files go)
    let phase = match lacks.endpoint.asked_by_repository {
        true => format!("{} to {host}", Progress::UPLOADING_LARGE_FILES),
        false => Progress::UPLOADING_LARGE_FILES.to_string(),
    };
    let count = Count::default();
    let Lacks { wanted, reference, .. } = lacks;
    let sent = relayed(progress, &phase, &count, || {
        send::send(&client, &store, wanted, reference.as_deref(), at_once, cancel, &count)
    });
    client.stop();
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
            progress(Progress {
                percent: (all > 0).then(|| (u128::from(now.min(all)) * 100 / u128::from(all)) as i32),
                detail: (all > 0).then(|| format!("{} of {} MB", now / 1_000_000, all.div_ceil(1_000_000))),
                ..Progress::phase(phase, true)
            });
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
