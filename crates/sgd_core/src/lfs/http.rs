//! Talks to the server of the large files: which server gets which header, redirects, and signing in. The connection itself
//! is behind [`Http`], so that a test can give its own and none reaches a real network.
//!
//! Every address is a stranger's: the server names where each object is, and a redirect where to go on. So a secret belongs
//! to one origin (scheme, host and port) and goes to no other; once a request has left its origin it carries none again. An
//! error names the host and the status, never an address, a header or what the connection said: they may hold a token.

use super::batch::{self, Action, MEDIA_TYPE, Way};
use super::endpoint::Endpoint;
use super::pointer::Pointer;
use super::ssh_sign_in::{Reached, SignIn};
use crate::Git;
use crate::network_auth::{StoredCredential, origin_of};
use crate::network_error::{LargeFiles, NeedsSignIn, SignInReason, refused};
use crate::network_policy::protections::{LeastTls, check_pins_of_server, least_tls_of_server, no_redirects};
use crate::network_policy::{
    check_protocol_allowed, check_remote, extra_headers_by_name, has_header_by_name, percent_decode, proxy,
};
use crate::network_sign_in_scope::Scope;
use crate::process::git_error;
use crate::transport::Url;
use anyhow::Result;
use base64::Engine as _;
use git2::Config;
use std::collections::HashMap;
use std::io::Read;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

const MOST_REDIRECTS: usize = 3;
/// As many sign-ins are offered to a server in one operation, as by our transport.
const MOST_SIGN_INS: usize = 2;
const AUTHORIZATION: &str = "authorization";
/// The questions, as they stand behind the address of the server.
const BATCH: &str = "objects/batch";
const LOCKS: &str = "locks/verify";
/// The question went without a sign-in, so there is none to go with the content.
const ASKS_ONLY_THERE: &str = "it asks for a sign-in at the address of the content itself, and Simple Git Desktop offers one \
                               only when the server asks for it at the question for the large files";

pub(crate) type Headers = Vec<(String, String)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Method {
    Get,
    Post,
    Put,
}

/// Opens a content from its start, for each server that a request comes to.
pub(crate) type Open<'a> = &'a dyn Fn() -> std::io::Result<Box<dyn Read + Send>>;

#[derive(Clone, Copy)]
pub(crate) enum Body<'a> {
    Text(&'a [u8]),
    /// As many bytes as the request's `Content-Length` says. When the reader ends in an error, the request ends without
    /// its last bytes.
    Content(Open<'a>),
}

pub(crate) struct Request<'a> {
    pub method: Method,
    pub url: &'a str,
    pub headers: Headers,
    pub body: Body<'a>,
}

pub(crate) struct Response {
    /// Set by [`Client::follow`]: the answer is from another origin than the one that was asked.
    pub is_from_elsewhere: bool,
    /// Set where a server turns us away (401, 403, perhaps 404) and a header of the person was not sent there, or where the
    /// address that an answer gave asks for a sign-in: says so.
    pub kept_back: Option<String>,
    pub status: u16,
    pub headers: Headers,
    pub body: Box<dyn Read + Send>,
}

impl Response {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(known, _)| known.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }

    /// The body, as far as `limit`. None: it is longer, or the connection ended in it.
    fn short(self, limit: u64) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        self.body.take(limit + 1).read_to_end(&mut bytes).ok()?;
        (bytes.len() as u64 <= limit).then_some(bytes)
    }
}

/// Why there is no answer. The words of the connection are not among it.
#[derive(Debug)]
pub(crate) enum Trouble {
    Cancelled,
    /// The connection could not be made, or ended: another try may help.
    Lost,
    /// Nothing came for as long as the engine waits.
    Silent,
    /// Said to the person as it is; nothing is tried again.
    Final(anyhow::Error),
}

/// How a server is reached.
#[derive(Clone)]
pub(crate) struct Route {
    pub origin: String,
    pub proxy: proxy::ProxyChoice,
    /// The oldest version of TLS that is allowed there.
    pub least_tls: Option<LeastTls>,
}

/// One request and its answer, whatever its status. An implementation follows no redirect, looks for no proxy and no
/// sign-in of its own, keeps no cookies, and adds no header but those that HTTP needs.
pub(crate) trait Http: Sync {
    fn send(&self, route: &Route, request: &Request<'_>) -> std::result::Result<Response, Trouble>;

    /// Ends every request there is, also a silent one, and lets no other begin.
    fn stop(&self) {}
}

/// Opens the configuration: once for each server, by the thread that comes to it first (an open one stays with its thread).
pub(crate) type Settings<'a> = &'a (dyn Fn() -> Result<Config> + Sync);

pub(crate) struct Client<'a> {
    git: &'a Git,
    config: Settings<'a>,
    remote: &'a str,
    endpoint: &'a Endpoint,
    http: &'a dyn Http,
    routes: Mutex<HashMap<String, Arc<Route>>>,
    /// `http.extraHeader` for the address of the large files.
    extra: Headers,
    /// Headers for every server were left out of `extra`, as only the repository's `.lfsconfig` leads to that address.
    holds_back: bool,
    /// The sign-ins that the server of the large files was sent in this operation, and the one that it accepted.
    tried: Mutex<Vec<StoredCredential>>,
    accepted: Mutex<Option<StoredCredential>>,
    /// Large files go there and do not come from there: what is refused is something else.
    way: Way,
    /// The server gave this one over SSH: nothing of the person's goes with it.
    sign_in: Option<Arc<SignIn>>,
    /// Why there is none, where the person has to hear it.
    note: Option<String>,
    /// What the repository says about the sign-ins of the server.
    scope: Scope,
}

/// What a client signed in with at the server of the large files, for the next one of the same operation. In memory only.
#[derive(Default)]
pub(crate) struct SignedIn {
    origin: String,
    tried: Vec<StoredCredential>,
    accepted: Option<StoredCredential>,
}

// (it is as good as a password, and whose it is concerns no log either)
impl std::fmt::Debug for SignedIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SignedIn")
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<'a> Client<'a> {
    /// Refuses, before anything is sent, what the settings do not allow for the address of the large files.
    pub(crate) fn new(
        git: &'a Git,
        config: Settings<'a>,
        remote: &'a str,
        endpoint: &'a Endpoint,
        http: &'a dyn Http,
    ) -> Result<Client<'a>> {
        let read = config()?;
        let settings = check_remote(git, &read, &endpoint.url)?;
        // (until a repository says more: `for_repository`)
        let scope = Scope::of_nothing(&read)?;
        let (lines, holds_back) = match endpoint.asked_by_repository {
            true => extra_headers_by_name(&read, &endpoint.url)?,
            false => (settings.extra_headers, false),
        };
        let extra = lines.iter().filter_map(|line| line.split_once(':'));
        let extra = extra.map(|(name, value)| (name.to_string(), value.trim().to_string())).collect();
        let client = Client {
            git,
            config,
            remote,
            endpoint,
            http,
            routes: Mutex::default(),
            extra,
            holds_back,
            tried: Mutex::default(),
            accepted: Mutex::default(),
            way: Way::Down,
            sign_in: None,
            note: None,
            scope,
        };
        client.route(&endpoint.url)?;
        Ok(client)
    }

    /// For a repository with the scope `scope`, as `network_sign_in_scope` gives it for the large files.
    pub(crate) fn for_repository(mut self, scope: Scope) -> Client<'a> {
        self.scope = scope;
        self
    }

    pub(crate) fn that_sends(self) -> Client<'a> {
        Client { way: Way::Up, ..self }
    }

    /// With what the server gave over SSH for `self.endpoint`. The headers that the person set for it are left out then: one of
    /// them may be a sign-in, and the server has given its own.
    pub(crate) fn signed_in(mut self, reached: &Reached) -> Client<'a> {
        self.sign_in = reached.sign_in.clone();
        self.note = reached.note.clone();
        if self.sign_in.is_some() {
            self.holds_back = !self.extra.is_empty();
            self.extra.clear();
        }
        self
    }

    /// Objects that rely on the sign-in of the server run out with it.
    pub(crate) fn ends_with_the_sign_in(&self, action: &mut Action) {
        let Some(until) = self.sign_in.as_ref().and_then(|sign_in| sign_in.current().until) else { return };
        let is_theirs = origin_of(&action.href).as_deref() == Some(self.endpoint.origin.as_str());
        let has_one = action.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case(AUTHORIZATION));
        if is_theirs && !has_one && !action.authenticated {
            action.until = Some(action.until.map_or(until, |own| own.min(until)));
        }
    }

    /// What it signed in with, for [`Client::goes_on_from`].
    pub(crate) fn signed_in_with(&self) -> SignedIn {
        let (tried, accepted) = (lock(&self.tried).clone(), lock(&self.accepted).clone());
        SignedIn { origin: self.endpoint.origin.clone(), tried, accepted }
    }

    /// Goes on where an earlier client of this operation was: the server gets the sign-in that it accepted, nobody is asked for
    /// one again, and none is offered a second time. At another server it counts for nothing.
    pub(crate) fn goes_on_from(self, before: SignedIn) -> Client<'a> {
        if before.origin != self.endpoint.origin {
            return self;
        }
        Client { tried: Mutex::new(before.tried), accepted: Mutex::new(before.accepted), ..self }
    }

    pub(crate) fn stop(&self) {
        self.http.stop();
    }

    /// The server of the large files, for a message.
    pub(crate) fn host(&self) -> String {
        host_of(&self.endpoint.url)
    }

    /// The way to the server of `url`, looked up once for each origin.
    fn route(&self, url: &str) -> Result<Arc<Route>> {
        // (before the origin is read out of it, and also when that one is known already)
        crate::one_server::check(url)?;
        let host = host_of(url);
        let origin = origin_of(url).ok_or_else(|| {
            git_error("fatal: The server of the large files gave an address that can't be used.".to_string(), 128)
        })?;
        if origin.starts_with("http://") && self.endpoint.origin.starts_with("https://") {
            return Err(refused(
                "Git LFS",
                format!(
                    "The server of the large files leads to {host} without encryption. Simple Git Desktop does not follow \
                     that. No large file was asked for or sent there."
                ),
            ));
        }
        if let Some(known) = lock(&self.routes).get(&origin) {
            return Ok(known.clone());
        }
        let config = (self.config)()?;
        // (what these refuse names settings and hosts; they get the address without what is behind the path)
        let plain = url.split(['?', '#']).next().unwrap_or(url);
        check_protocol_allowed(self.git, &config, plain)?;
        let settings = check_remote(self.git, &config, plain)?;
        check_pins_of_server(&config, &origin)?;
        let least_tls = least_tls_of_server(self.git, &config, &origin, settings.least_tls)?;
        let proxy = proxy::proxy_for(self.git, &config, plain, self.remote)?;
        let route = Arc::new(Route { origin: origin.clone(), proxy, least_tls });
        lock(&self.routes).insert(origin, route.clone());
        Ok(route)
    }

    /// Sends a request that begins at `url`. `secret` goes with it only as long as it stays at the origin of `url`.
    fn follow(
        &self,
        method: Method,
        url: &str,
        plain: &Headers,
        secret: &Headers,
        body: Body<'_>,
    ) -> std::result::Result<Response, Trouble> {
        let mut url = url.to_string();
        let mut route = self.route(&url).map_err(Trouble::Final)?;
        let mut is_home = true;
        for _ in 0..=MOST_REDIRECTS {
            let mut headers = plain.clone();
            if is_home {
                headers.extend(secret.iter().cloned());
            }
            let mut response = self.http.send(&route, &Request { method, url: &url, headers, body })?;
            let moved =
                matches!(response.status, 301 | 302 | 307 | 308) || response.status == 303 && method == Method::Get;
            if !moved {
                response.is_from_elsewhere = !is_home;
                let was_sent = is_home && route.origin == self.endpoint.origin;
                if matches!(response.status, 401 | 403) && !was_sent {
                    response.kept_back = self.kept_back(&url);
                } else if was_sent && matches!(response.status, 401 | 403 | 404) {
                    response.kept_back = self.headers_not_sent();
                }
                return Ok(response);
            }
            // (read again for each redirect: a setting can be for a part of the server's addresses)
            let plain_url = url.split(['?', '#']).next().unwrap_or(&url);
            let forbids =
                (self.config)().and_then(|config| no_redirects(&config, plain_url)).map_err(Trouble::Final)?;
            if let Some(setting) = forbids {
                let what = format!("redirected the request, and {setting} is off, so that was not followed");
                return Err(Trouble::Final(self.said(&url, &what)));
            }
            let next = response.header("location").and_then(|to| resolved(&url, to));
            let Some(next) = next.filter(|_| !matches!(route.proxy, proxy::ProxyChoice::DirectWithoutRedirect(_)))
            else {
                return Err(Trouble::Final(self.said(&url, "leads to an address that can't be used")));
            };
            let way = self.route(&next).map_err(Trouble::Final)?;
            // (it does not come back either: what a stranger sends home with a request is his)
            is_home &= way.origin == route.origin;
            (url, route) = (next, way);
        }
        Err(Trouble::Final(self.said(&url, "leads from one address to the next without an end")))
    }

    /// (never the header itself, nor its name: a token may be in either)
    fn kept_back(&self, url: &str) -> Option<String> {
        let plain = url.split(['?', '#']).next().unwrap_or(url);
        let is_set = has_header_by_name(&(self.config)().ok()?, plain).ok()?;
        is_set.then(|| {
            format!(
                "the header that you set for {} (http.<url>.extraHeader) was not sent there, as only {}, which was asked \
                 for the large files, gets such headers",
                host_of(url),
                self.host()
            )
        })
    }

    /// Of the headers for every server, where the server of the large files was sent none.
    fn headers_not_sent(&self) -> Option<String> {
        if self.sign_in.is_some() {
            let what = "the headers that you set for it (http.extraHeader) were not sent, as the server gave a sign-in over SSH";
            return self.holds_back.then(|| what.to_string());
        }
        self.holds_back.then(|| {
            format!(
                "the headers that you set for every server (http.extraHeader) were not sent to {}, as only the repository's \
                 .lfsconfig leads there. If you trust that server, set the header it needs for it, as http.{}/.extraHeader",
                self.host(),
                self.endpoint.origin
            )
        })
    }

    fn said(&self, url: &str, what: &str) -> anyhow::Error {
        git_error(format!("fatal: Git LFS: {} {what}.{}", host_of(url), self.not_over_ssh()), 128)
    }

    /// Why there was no sign-in over SSH, as a sentence behind the words of a failure: it can be the real reason.
    pub(crate) fn not_over_ssh(&self) -> String {
        self.note.as_ref().map(|note| format!(" {}.", capital(note))).unwrap_or_default()
    }

    /// Asks for the addresses of objects. The answer is one with status 200; anything else is an error in our words, and
    /// [`NeedsSignIn`] when the person has to sign in.
    pub(crate) fn batch(&self, body: &str) -> std::result::Result<Vec<u8>, NoBatch> {
        self.asks(BATCH, body)
    }

    /// The same for a page of the list of locked files.
    pub(crate) fn locks(&self, body: &str) -> std::result::Result<Vec<u8>, NoBatch> {
        self.asks(LOCKS, body)
    }

    fn asks(&self, question: &str, body: &str) -> std::result::Result<Vec<u8>, NoBatch> {
        let plain = vec![
            ("Accept".to_string(), MEDIA_TYPE.to_string()),
            ("Content-Type".to_string(), format!("{MEDIA_TYPE}; charset=utf-8")),
        ];
        // (one question at a time, held by this lock: a second one would offer the same sign-ins beside the first)
        let mut tried = lock(&self.tried);
        let mut current = lock(&self.accepted).clone();
        let mut given = self.sign_in.as_ref().map(|sign_in| sign_in.fresh()).transpose().map_err(Failed::for_good)?;
        let mut is_second = false;
        loop {
            let base = given.as_ref().map_or(&self.endpoint.url, |given| &given.url);
            let url = format!("{base}/{question}");
            let secret = given.as_ref().map_or_else(|| self.secret(current.as_ref()), |given| given.headers.clone());
            if let Some(credential) = &current {
                self.git.network().note_sent(&self.endpoint.url, credential);
            }
            let mut response = self.follow(Method::Post, &url, &plain, &secret, Body::Text(body.as_bytes()))?;
            let response_is_foreign = response.is_from_elsewhere;
            match response.status {
                // (it was sent no sign-in, so it says nothing about one, and it gets none)
                401 if response_is_foreign => {
                    let what = "leads to another server that asks for a sign-in; none was sent there";
                    return Err(Failed::for_good(self.said(&url, &with_note(what, &response))).into());
                }
                200 => {
                    let is_lfs = response.header("content-type").is_some_and(is_lfs_type);
                    let text = response.short(batch::LONGEST_ANSWER).filter(|_| is_lfs);
                    let Some(text) = text else {
                        return Err(
                            Failed::for_good(self.said(&url, "answered with something that is not Git LFS")).into()
                        );
                    };
                    if current.is_some() && !response_is_foreign {
                        self.git.network().confirm_sent(&self.endpoint.url);
                        *lock(&self.accepted) = current;
                    }
                    return Ok(text);
                }
                401 if let (Some(sign_in), Some(refused)) = (&self.sign_in, &given) => {
                    if std::mem::replace(&mut is_second, true) {
                        let what = "did not accept the sign-in for the large files that it gave over SSH";
                        return Err(Failed::for_good(self.said(&url, &with_note(what, &response))).into());
                    }
                    given = Some(sign_in.after(refused).map_err(Failed::for_good)?);
                }
                401 => current = Some(self.next(&mut tried, current, &response)?),
                status => {
                    let kept_back = response.kept_back.take();
                    let wait = response.header("retry-after").and_then(|value| value.trim().parse().ok());
                    let message = response.short(64 * 1024).map(|text| batch::message_of(&text)).unwrap_or_default();
                    return Err(Failed {
                        status,
                        wait,
                        error: self.refusal(question, status, kept_back, &self.without_secrets(message, &tried)),
                    }
                    .into());
                }
            }
        }
    }

    /// The sign-in to offer after the server refused `last` (None: it asked for one).
    fn next(
        &self,
        tried: &mut Vec<StoredCredential>,
        last: Option<StoredCredential>,
        response: &Response,
    ) -> std::result::Result<StoredCredential, Failed> {
        let host = host_of(&self.endpoint.url);
        if self.has_own_authorization() {
            return Err(Failed::for_good(refused(
                "http.extraHeader",
                format!(
                    "{host}, which has the large files, did not accept the Authorization header that http.extraHeader sets for \
                     it. No other sign-in was sent. Correct the header, or remove it to sign in another way."
                ),
            )));
        }
        let network = self.git.network();
        // (a name in the repository's own address is a stranger's text: it does not get into the dialog, and chooses no sign-in)
        let info = self.endpoint.user_info.as_deref().filter(|_| !self.endpoint.asked_by_repository);
        let user = info.map(|info| info.split(':').next().unwrap_or_default());
        let user = user.filter(|user| !user.is_empty()).map(|user| String::from_utf8(percent_decode(user)));
        let Ok(user) = user.transpose() else {
            return Err(Failed::for_good(refused(
                "Git LFS",
                format!("The user name in the address of the large files on {host} is not text. No sign-in was sent."),
            )));
        };
        if let Some(last) = &last {
            network.mark_rejected(&self.endpoint.url, last);
            *lock(&self.accepted) = None;
        }
        let asks = |scheme: &str| {
            let asked = response.headers.iter().filter(|(name, _)| {
                name.eq_ignore_ascii_case("www-authenticate") || name.eq_ignore_ascii_case("lfs-authenticate")
            });
            let mut words = asked.filter_map(|(_, value)| value.split_whitespace().next());
            words.any(|word| word.trim_end_matches(',').eq_ignore_ascii_case(scheme))
        };
        if (asks("NTLM") || asks("Negotiate")) && !asks("Basic") {
            return Err(Failed::for_good(refused(
                "Git LFS",
                format!(
                    "{host}, which has the large files, accepts a Windows account only. Simple Git Desktop can't get or \
                     send large files that way yet. Nothing was changed."
                ),
            )));
        }
        if let Err(unreadable) = network.is_store_off(&self.scope, &self.endpoint.url, user.as_deref()) {
            return Err(Failed::for_good(unreadable));
        }
        if tried.len() < MOST_SIGN_INS {
            // (the reason is for the log only, as in our transport)
            let found =
                network.candidates_in(&self.scope, &self.endpoint.url, user.as_deref()).unwrap_or_else(|reason| {
                    log::debug!("saved sign-ins could not be read: {reason}");
                    Vec::new()
                });
            if let Some(next) = found.into_iter().find(|candidate| !tried.contains(candidate)) {
                tried.push(next.clone());
                return Ok(next);
            }
        }
        let place = network.place_in(&self.scope, &self.endpoint.url, user.as_deref(), false);
        let refused_one = last.or_else(|| tried.last().cloned());
        let reason = if refused_one.is_some() { SignInReason::Rejected } else { SignInReason::NothingStored };
        let (large_files, url) = match (self.endpoint.asked_by_repository, self.endpoint.ssh.is_some()) {
            (true, _) => (LargeFiles::AskedByTheRepository, &self.endpoint.origin),
            (false, true) => (LargeFiles::OfAnSshRemote, &self.endpoint.url),
            (false, false) => (LargeFiles::Expected, &self.endpoint.url),
        };
        Err(Failed::for_good(anyhow::Error::new(NeedsSignIn {
            url: url.clone(),
            host,
            username_locked: user.is_some(),
            username: user.clone().or_else(|| refused_one.as_ref().map(|sent| sent.username.clone())),
            reason,
            saved_refused: refused_one
                .is_some_and(|sent| network.is_saved_in(&self.scope, &self.endpoint.url, user.as_deref(), &sent)),
            password_allowed: true,
            large_files: Some(large_files),
            header_kept_back: self.note.clone().or(self.headers_not_sent()).map(|note| capital(&note) + "."),
            place,
            other_accounts: Vec::new(),
            helper_not_used: None,
            failure: None,
        })))
    }

    fn has_own_authorization(&self) -> bool {
        self.extra.iter().any(|(name, _)| name.eq_ignore_ascii_case(AUTHORIZATION))
    }

    /// What only the server of the large files gets. The person's own `Authorization` is sent alone, as curl does.
    fn secret(&self, credential: Option<&StoredCredential>) -> Headers {
        let mut secret = self.extra.clone();
        if let Some(credential) = credential.filter(|_| !self.has_own_authorization()) {
            secret.push(("Authorization".to_string(), format!("Basic {}", encoded(credential))));
        }
        secret
    }

    /// Asks for one object from its byte `from` on. The answer is given as it is, also a refusal.
    pub(crate) fn object(&self, action: &Action, from: u64, size: u64) -> std::result::Result<Response, Trouble> {
        let mut plain = vec![("Accept-Encoding".to_string(), "identity".to_string())];
        if from > 0 {
            plain.push(("Range".to_string(), format!("bytes={from}-{}", size.saturating_sub(1))));
        }
        self.goes_to(Method::Get, action, &plain, Body::Text(&[]))
    }

    /// Sends the content of one object. The answer is given as it is, also a refusal.
    pub(crate) fn put(&self, action: &Action, size: u64, open: Open<'_>) -> std::result::Result<Response, Trouble> {
        let mut plain = vec![("Content-Length".to_string(), size.to_string())];
        // (another one comes with the address, which may be signed together with it)
        if !action.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("content-type")) {
            plain.push(("Content-Type".to_string(), "application/octet-stream".to_string()));
        }
        self.goes_to(Method::Put, action, &plain, Body::Content(open))
    }

    /// Tells the server that it has an object now.
    pub(crate) fn verify(&self, action: &Action, object: &Pointer) -> std::result::Result<Response, Trouble> {
        let own = ["Accept", "Content-Type"].into_iter();
        let is_given = |own: &str| action.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case(own));
        let plain = own.filter(|own| !is_given(own)).map(|own| (own.to_string(), MEDIA_TYPE.to_string())).collect();
        let body = serde_json::json!({"oid": object.oid, "size": object.size}).to_string();
        self.goes_to(Method::Post, action, &plain, Body::Text(body.as_bytes()))
    }

    /// Sends a request to where an answer of the server leads. No other sign-in is tried there.
    fn goes_to(
        &self,
        method: Method,
        action: &Action,
        plain: &Headers,
        body: Body<'_>,
    ) -> std::result::Result<Response, Trouble> {
        let secret = self.secret_for(action);
        let mut response = self.follow(method, &action.href, plain, &secret, body)?;
        if response.status == 401 && !response.is_from_elsewhere {
            let had_one = secret.iter().any(|(name, _)| name.eq_ignore_ascii_case(AUTHORIZATION));
            let is_theirs = origin_of(&action.href).as_deref() == Some(self.endpoint.origin.as_str());
            let why = if had_one {
                Some("it did not accept the sign-in that it was sent")
            } else if is_theirs && secret.is_empty() && lock(&self.accepted).is_none() {
                Some(ASKS_ONLY_THERE)
            } else {
                None
            };
            response.kept_back = response.kept_back.or(why.map(String::from));
        }
        Ok(response)
    }

    /// What goes to the server of `action` and to no other.
    fn secret_for(&self, action: &Action) -> Headers {
        let mut secret = Headers::new();
        // At the server of the large files itself the sign-in counts that it accepted, unless the answer brings another
        let is_theirs = origin_of(&action.href).as_deref() == Some(self.endpoint.origin.as_str());
        let has_one = action.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case(AUTHORIZATION));
        if is_theirs {
            let accepted = lock(&self.accepted).clone();
            let mut own = match &self.sign_in {
                Some(sign_in) => sign_in.current().headers.clone(),
                None => self.secret(accepted.as_ref()),
            };
            if has_one || action.authenticated {
                own.retain(|(name, _)| !name.eq_ignore_ascii_case(AUTHORIZATION));
            }
            own.retain(|(name, _)| !action.headers.iter().any(|(given, _)| given.eq_ignore_ascii_case(name)));
            secret = own;
        }
        secret.extend(action.headers.iter().cloned());
        secret
    }

    fn refusal(&self, question: &str, status: u16, kept_back: Option<String>, message: &str) -> anyhow::Error {
        let host = host_of(&self.endpoint.url);
        let what = match status {
            _ if question == LOCKS => {
                format!(
                    "{host} did not say which files are locked (lfs.locksverify is set; HTTP {status}). Nothing was pushed"
                )
            }
            403 if self.way == Way::Up => format!("{host} does not let you add large files to this repository"),
            403 => format!("{host} does not let you read the large files of this repository"),
            404 => format!("{host} has no large files for this repository, or does not show them to you"),
            413 => format!("{host} takes no question about so many large files"),
            429 => format!("{host} takes no more questions for now"),
            507 | 509 if self.way == Way::Up => {
                format!("{host} takes no more large files: a limit of the storage or of the traffic is reached")
            }
            507 | 509 => {
                format!("{host} gives no more large files: a limit of the storage or of the traffic is reached")
            }
            501 => format!("{host} does not offer large files in a way that Simple Git Desktop knows"),
            _ => format!("{host} could not answer the question for the large files (HTTP {status})"),
        };
        let what = kept_back.map_or(what.clone(), |note| format!("{what}; {note}"));
        let said = if message.is_empty() { String::new() } else { format!("\nThe server says: {message}") };
        git_error(format!("fatal: Git LFS: {what}.{}{said}", self.not_over_ssh()), 128)
    }

    /// Why the server does not give one object: our words by its `code`, and its own behind them.
    pub(crate) fn reason(&self, code: i64, message: String) -> String {
        let ours = match code {
            403 if self.way == Way::Up => "the server does not let you add it".to_string(),
            404 if self.way == Way::Up => {
                "the server does not know this repository, or does not show it to you".to_string()
            }
            413 if self.way == Way::Up => "the server takes no file of this size".to_string(),
            507 | 509 if self.way == Way::Up => "a limit of the server's storage or traffic is reached".to_string(),
            404 => "the server does not have it".to_string(),
            403 => "the server does not let you read it".to_string(),
            410 => "the server has removed it".to_string(),
            422 => "the server does not accept its name or its size".to_string(),
            code if self.way == Way::Up => format!("the server does not take it (error {code})"),
            code => format!("the server does not give it (error {code})"),
        };
        let message = self.without_secrets(message, &lock(&self.tried));
        let ours = match adds_something(code, &message) {
            true => format!("{ours} (its answer: {})", message.trim_end_matches('.')),
            false => ours,
        };
        match self.headers_not_sent().filter(|_| matches!(code, 401 | 403 | 404)) {
            Some(note) => format!("{ours}; {note}"),
            None => ours,
        }
    }

    /// A server may repeat what it was sent.
    fn without_secrets(&self, message: String, tried: &[StoredCredential]) -> String {
        let sent = tried.iter().flat_map(|credential| [credential.secret.clone(), encoded(credential)]);
        let extra = self.extra.iter().flat_map(|(_, value)| value.split_whitespace().map(str::to_string));
        let has = |secret: &String| secret.len() > 3 && message.contains(secret.as_str());
        let given = self.sign_in.iter().flat_map(|sign_in| sign_in.secrets());
        if sent.chain(extra).chain(given).any(|secret| has(&secret)) {
            String::new()
        } else {
            batch::shortened(message)
        }
    }
}

/// Whether the server's words say more than ours for `code` do.
fn adds_something(code: i64, message: &str) -> bool {
    let plain = message.trim().trim_end_matches(['.', '!']).to_ascii_lowercase();
    let same: &[&str] = match code {
        403 => &["forbidden", "access denied"],
        404 => &["not found", "object not found", "object does not exist"],
        410 => &["gone", "removed", "object removed"],
        422 => &["unprocessable entity", "unprocessable content"],
        _ => &[],
    };
    !plain.is_empty() && !same.contains(&plain.as_str())
}

/// `text` with a capital letter.
pub(crate) fn capital(text: &str) -> String {
    let mut rest = text.chars();
    rest.next().map(|first| first.to_ascii_uppercase()).into_iter().chain(rest).collect()
}

/// `what`, and that a header of the person was not sent where that is so.
pub(crate) fn with_note(what: &str, response: &Response) -> String {
    response.kept_back.as_ref().map_or(what.to_string(), |note| format!("{what}; {note}"))
}

/// As `Basic` has it.
fn encoded(credential: &StoredCredential) -> String {
    let pair = format!("{}:{}", credential.username, credential.secret);
    base64::engine::general_purpose::STANDARD.encode(pair)
}

/// A batch without a usable answer.
pub(crate) enum NoBatch {
    Failed(Failed),
    Trouble(Trouble),
}

impl From<Failed> for NoBatch {
    fn from(failed: Failed) -> NoBatch {
        NoBatch::Failed(failed)
    }
}

impl From<Trouble> for NoBatch {
    fn from(trouble: Trouble) -> NoBatch {
        NoBatch::Trouble(trouble)
    }
}

pub(crate) struct Failed {
    /// 0: there was none.
    pub status: u16,
    /// The seconds the server asks to wait.
    pub wait: Option<u64>,
    pub error: anyhow::Error,
}

impl Failed {
    fn for_good(error: anyhow::Error) -> Failed {
        Failed { status: 0, wait: None, error }
    }
}

/// `host` or `host:port`, for a message.
pub(crate) fn host_of(url: &str) -> String {
    let Some(url) = Url::parse(url) else { return "The server".to_string() };
    url.port.map_or(url.host.clone(), |port| format!("{}:{port}", url.host))
}

fn is_lfs_type(value: &str) -> bool {
    let kind = value.split(';').next().unwrap_or_default().trim();
    kind.eq_ignore_ascii_case(MEDIA_TYPE) || kind.eq_ignore_ascii_case("application/json")
}

/// Where `location` leads from `url`. None: to nothing we go to.
fn resolved(url: &str, location: &str) -> Option<String> {
    // (looked at as a whole: what is behind a # may be what another reader takes for the server)
    let whole = if location.starts_with("//") { format!("https:{location}") } else { location.to_string() };
    if !crate::one_server::names_one_server(&whole) {
        return None;
    }
    let location = location.split('#').next().unwrap_or_default();
    if location.is_empty() || location.contains(|c: char| c.is_whitespace() || c.is_control() || c == '\\') {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let is_absolute = || {
        let end = location.find(['/', '?']).unwrap_or(location.len());
        location[..end].contains(':')
    };
    let next = if let Some(other) = location.strip_prefix("//") {
        format!("{scheme}://{other}")
    } else if location.starts_with('/') {
        format!("{scheme}://{host}{location}")
    } else if is_absolute() {
        location.to_string()
    } else {
        let path = rest[authority.len()..].split(['?', '#']).next().unwrap_or_default();
        let folder = path.rfind('/').map_or("/", |at| &path[..=at]);
        if location.starts_with('?') {
            format!("{scheme}://{host}{path}{location}")
        } else {
            format!("{scheme}://{host}{folder}{location}")
        }
    };
    // (a sign-in in the address a stranger gives is not sent)
    Url::parse(&next).filter(|url| matches!(url.scheme.as_str(), "http" | "https") && url.user_info.is_empty())?;
    Some(next)
}
