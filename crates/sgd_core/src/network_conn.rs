//! One connection of the built-in network engine: where it goes (the address after `ssh_config`), how it signs in, how
//! it decides whether to trust the server, and what a failure of libgit2's transport means for the person. libgit2
//! does the transport (WinHTTP, SecureTransport or OpenSSL for HTTPS, libssh2 for SSH); this file is the policy around
//! it. Nothing here starts a program.

use crate::Git;
use crate::cancel::{Cancel, Cancelled};
use crate::config_value::{self, Choose, Read};
use crate::errors::git_error;
use crate::network_auth::{NetworkSettings, StoredCredential, service_of};
use crate::network_certificates::{Judged, judge};
use crate::network_error::{
    CertificateChanged, HostKeyChanged, NeedsPassphrase, NeedsSignIn, RedirectRefused, SignInPlace, SignInReason,
    SshPurpose, TimedOut, UnknownHostKey, UntrustedCertificate, http_status, refused, status_words,
};
use crate::network_policy::{RemoteSettings, check_remote, is_http, is_ssh};
use crate::network_sign_in_scope::Scope;
use crate::network_ssh::{
    Context, DiskFiles, HostKeyCheck, SshSettings, Strict, certificate_next_to, check_host_key, fingerprint,
    is_security_key, key_needs_passphrase, key_type_of, read_known_hosts, resolve, system_ssh_directory,
};
use crate::network_ssh_address::Address;
use crate::network_ssh_choice;
use crate::network_ssh_program::{self, Program};
use crate::transport::{GitAuthentication, GitAuthenticationKind, Url};
use anyhow::Result;
use git2::cert::Cert;
use git2::{CertificateCheckStatus, Config, Cred, CredentialType, Error as GitError, ProxyOptions, RemoteCallbacks};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

/// `HOME`; on Windows then `HOMEDRIVE` + `HOMEPATH`, then `USERPROFILE` (this instance's variables first).
pub(crate) fn home_directory(git: &Git) -> Option<PathBuf> {
    let get = |key: &str| git.variable_os(key).filter(|value| !value.is_empty());
    if let Some(home) = get("HOME") {
        return Some(PathBuf::from(home));
    }
    if !cfg!(windows) {
        return None;
    }
    if let (Some(mut drive), Some(path)) = (get("HOMEDRIVE"), get("HOMEPATH")) {
        drive.push(path);
        let combined = PathBuf::from(drive);
        if combined.is_dir() {
            return Some(combined);
        }
    }
    get("USERPROFILE").map(PathBuf::from)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SshMethod {
    Agent,
    /// `IdentityFile key.pub` (or `IdentityFile key` with only `key.pub` beside it) when the private half is not a file:
    /// OpenSSH offers the agent key that matches the public file, and so do we (`Cred::ssh_key_from_agent_matching`).
    /// A public file that cannot be read is refused by name, never answered with the whole agent.
    AgentKey {
        public: PathBuf,
    },
    /// The agent's key for an `IdentityFile` that is a file, whose public half is known (the `.pub` beside it or the
    /// header of an `openssh-key-v1` file): OpenSSH offers the agent's key before it asks for the file's passphrase. An
    /// agent that does not hold it costs nothing, and is passed over without a message; it does not count as a try.
    AgentKeyOf {
        private: PathBuf,
        blob: String,
    },
    Key {
        private: PathBuf,
        public: Option<PathBuf>,
    },
}

/// The agent and the key files to try when the person chose nothing: the configured `IdentityFile`s, in the order of their
/// lines, and, only when no `IdentityFile` is configured at all, the default keys (OpenSSH tries no default key once one
/// is configured). An `IdentityFile` is a private key file (used when it exists), or a public key file (`x.pub`, or `x`
/// with only `x.pub` beside it) whose private half the agent holds: then the agent's key with that public half.
/// A configured key comes before the agent's other keys, the default ones after them; `IdentitiesOnly` leaves the rest of
/// the agent out.
fn ssh_methods(profile: Option<&GitAuthentication>, ssh: Option<&SshSettings>, home: Option<&Path>) -> Vec<SshMethod> {
    let key_of = |path: &Path| {
        let mut public = path.as_os_str().to_os_string();
        public.push(".pub");
        let public = PathBuf::from(public);
        SshMethod::Key { private: path.to_path_buf(), public: public.is_file().then_some(public) }
    };
    match profile.map(|profile| (profile.kind, &profile.key_path)) {
        Some((GitAuthenticationKind::OpenSshKey, key)) => key.iter().map(|path| key_of(Path::new(path))).collect(),
        Some((GitAuthenticationKind::OpenSshAgent | GitAuthenticationKind::Pageant, _)) => vec![SshMethod::Agent],
        _ => default_ssh_methods(ssh, home),
    }
}

/// Why libssh2 cannot sign in with this key as OpenSSH would, and the words for libgit2: a security key, or a key with a
/// certificate beside it.
fn only_openssh_can_use(private: &Path) -> Option<(anyhow::Error, &'static str)> {
    if is_security_key(private) {
        let refusal = refused(
            "IdentityFile (security key)",
            format!(
                "The key {} is a security key (FIDO), which needs OpenSSH, and no ssh program was found. Install OpenSSH, or \
                 use another key for this host.",
                private.display()
            ),
        );
        return Some((refusal, "a security key cannot be used"));
    }
    let certificate = certificate_next_to(private)?;
    let refusal = refused(
        "CertificateFile",
        format!(
            "OpenSSH would offer the certificate {} with the key {}; Simple Git Desktop cannot offer it without an ssh \
             program, and none was found. Install OpenSSH, rename or remove the certificate, or use another key.",
            certificate.display(),
            private.display()
        ),
    );
    Some((refusal, "a certificate cannot be used"))
}

fn default_ssh_methods(ssh: Option<&SshSettings>, home: Option<&Path>) -> Vec<SshMethod> {
    let key_of = |path: &Path| {
        let mut public = path.as_os_str().to_os_string();
        public.push(".pub");
        let public = PathBuf::from(public);
        SshMethod::Key { private: path.to_path_buf(), public: public.is_file().then_some(public) }
    };
    let only = ssh.is_some_and(|ssh| ssh.identities_only);
    let configured = ssh.is_some_and(|ssh| ssh.identity_configured);
    let mut identities: Vec<SshMethod> = Vec::new();
    let add = |method: SshMethod, list: &mut Vec<SshMethod>| {
        if !list.contains(&method) {
            list.push(method);
        }
    };
    // a configured key file: the agent's key with its public half first, when that is known
    let add_file_key = |path: &Path, list: &mut Vec<SshMethod>| {
        let key = key_of(path);
        if list.contains(&key) {
            return;
        }
        let source = match &key {
            SshMethod::Key { public: Some(public), .. } => public.clone(),
            _ => path.to_path_buf(),
        };
        if let Ok(blob) = agent_key_of_public_file(&source).or_else(|_| agent_key_of_public_file(path)) {
            list.push(SshMethod::AgentKeyOf { private: path.to_path_buf(), blob });
        }
        list.push(key);
    };
    for path in ssh.iter().flat_map(|ssh| ssh.identity_files.iter()) {
        let is_public = path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("pub"));
        if is_public {
            let private = path.with_extension("");
            if private.is_file() {
                add_file_key(&private, &mut identities);
            } else {
                // only the agent can hold the private half
                add(SshMethod::AgentKey { public: path.clone() }, &mut identities);
            }
        } else if path.is_file() {
            add_file_key(path, &mut identities);
        } else {
            // OpenSSH also takes `key.pub` for an `IdentityFile key` that is no file: the agent holds the private half
            let mut public = path.as_os_str().to_os_string();
            public.push(".pub");
            let public = PathBuf::from(public);
            if public.is_file() {
                add(SshMethod::AgentKey { public }, &mut identities);
            }
        }
    }
    let mut defaults: Vec<SshMethod> = Vec::new();
    if !configured && let Some(home) = home {
        for name in ["id_ed25519", "id_ecdsa", "id_rsa"] {
            let path = home.join(".ssh").join(name);
            if path.is_file() {
                add(key_of(&path), &mut defaults);
            }
        }
    }
    let mut methods = Vec::new();
    // With `IdentitiesOnly yes` OpenSSH offers only the keys named by IdentityFile, the agent's among them when it matches
    // a `.pub` file: the rest of the agent is not offered then (its other keys could be another account's).
    let agent = !only;
    if !configured && agent {
        methods.push(SshMethod::Agent);
    }
    methods.extend(identities);
    methods.extend(defaults);
    if configured && agent {
        methods.push(SshMethod::Agent);
    }
    // the agent tries for a key file ask the server nothing when the agent lacks the key: they are not counted
    let mut counted = 0;
    let mut kept = Vec::new();
    for method in methods {
        if !matches!(method, SshMethod::AgentKeyOf { .. }) {
            if counted == MAXIMUM_SSH_TRIES {
                break;
            }
            counted += 1;
        }
        kept.push(method);
    }
    kept
}

/// What an agent needs to find the key of a public key file: the base64 text of its second field. The first field (the key
/// type) must be the type the key itself names. Any problem is a sentence naming the file.
pub(crate) fn agent_key_of_public_file(path: &Path) -> Result<String, String> {
    use base64::Engine as _;
    let name = path.display();
    let bytes = match std::fs::read(path) {
        Ok(bytes) if bytes.len() <= 64 * 1024 => bytes,
        Ok(_) => return Err(format!("The public key file {name} is larger than a public key can be.")),
        Err(error) => return Err(format!("The public key file {name} cannot be read ({error}).")),
    };
    if bytes.starts_with(b"-----BEGIN OPENSSH PRIVATE KEY-----") {
        return public_blob_of_private_header(&bytes)
            .ok_or_else(|| format!("The key file {name} does not show its public key."));
    }
    let text = String::from_utf8(bytes).map_err(|_| format!("The public key file {name} is not text."))?;
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .ok_or_else(|| format!("The public key file {name} is empty."))?;
    let mut fields = line.split_whitespace();
    let (Some(kind), Some(blob)) = (fields.next(), fields.next()) else {
        return Err(format!("The public key file {name} does not hold a key type and a key."));
    };
    let raw = base64::engine::general_purpose::STANDARD
        .decode(blob)
        .map_err(|_| format!("The key in the public key file {name} is not valid base64."))?;
    // the blob starts with its own key type, as a length and text
    let named = raw
        .get(..4)
        .map(|length| u32::from_be_bytes([length[0], length[1], length[2], length[3]]) as usize)
        .and_then(|length| raw.get(4..4 + length));
    if named != Some(kind.as_bytes()) {
        return Err(format!("The key in the public key file {name} is not a {kind} key."));
    }
    Ok(blob.to_string())
}

/// The public key in the unencrypted header of an `openssh-key-v1` private key file, as base64 (what a `.pub` file holds
/// in its second field).
fn public_blob_of_private_header(file: &[u8]) -> Option<String> {
    use base64::Engine as _;
    let text = std::str::from_utf8(file).ok()?;
    let body: String =
        text.lines().filter(|line| !line.starts_with("-----")).flat_map(|line| line.trim().chars()).collect();
    let raw = base64::engine::general_purpose::STANDARD.decode(body).ok()?;
    let mut rest = raw.strip_prefix(b"openssh-key-v1\0")?;
    fn take<'a>(rest: &mut &'a [u8], count: usize) -> Option<&'a [u8]> {
        let head = rest.get(..count)?;
        *rest = &rest[count..];
        Some(head)
    }
    fn string<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
        let length = u32::from_be_bytes(take(rest, 4)?.try_into().ok()?) as usize;
        take(rest, length)
    }
    string(&mut rest)?; // cipher
    string(&mut rest)?; // kdf
    string(&mut rest)?; // kdf options
    let keys = u32::from_be_bytes(take(&mut rest, 4)?.try_into().ok()?);
    if keys == 0 {
        return None;
    }
    let blob = string(&mut rest)?;
    Some(base64::engine::general_purpose::STANDARD.encode(blob))
}

/// The start of libgit2's message when the agent holds none of the key a public key file names (patched
/// `ssh_agent_auth`, `third_party/libgit2-sys/README.md`).
const NO_AGENT_KEY: &str = "no key of the ssh agent matches";

/// The start of libgit2's message when the agent could not be reached or listed (patched `ssh_agent_auth`): nothing was
/// offered to the server.
const AGENT_UNUSABLE: &str = "cannot use the ssh agent";

/// The most key and agent tries of one connection. A server allows a handful (OpenSSH: six) before it hangs up.
const MAXIMUM_SSH_TRIES: usize = 8;
/// One ask and one retry for a password or token.
const MAXIMUM_HTTP_TRIES: u32 = 2;

/// libgit2's `GIT_TIMEOUT` (git2 maps its code to a generic one, so it is read raw).
const GIT_TIMEOUT: i32 = -37;

#[derive(Default)]
struct LinkState {
    http_tries: Cell<u32>,
    ssh_next: Cell<usize>,
    methods: RefCell<Option<Vec<SshMethod>>>,
    /// The key a passphrase was just used for (a wrong one shows up as a file error).
    last_key: RefCell<Option<(PathBuf, bool)>>,
    needs_passphrase: RefCell<Option<NeedsPassphrase>>,
    /// The public key file whose agent key was offered last, until the next try shows whether the agent had it.
    agent_key_offered: RefCell<Option<(PathBuf, Option<PathBuf>)>>,
    /// Key files whose key the agent offered and the server refused: the file is not tried as well.
    agent_keys_refused: RefCell<Vec<PathBuf>>,
    /// Public key files none of whose keys the agent holds.
    agent_keys_missing: RefCell<Vec<PathBuf>>,
    error: RefCell<Option<anyhow::Error>>,
    tried_http: RefCell<Vec<StoredCredential>>,
    /// A certificate the system did not vouch for, kept in case the connection fails because of it.
    pending_certificate: RefCell<Option<(String, Vec<u8>)>>,
    /// The first certificate this link accepted (DER). Any other one in the same operation is refused.
    accepted_certificate: RefCell<Option<Vec<u8>>>,
    /// The address the credentials callback was asked about last (the connection's current one: a redirect from http
    /// to https changes it). A sign-in belongs to this address, not to the one the person typed.
    current_url: RefCell<Option<String>>,
    /// The user name the address carries, if it names one (libgit2 gives it to every credentials callback).
    address_user: RefCell<Option<String>>,
    /// What the repository says about its sign-ins.
    scope: RefCell<Scope>,
    /// The connection is the person's own clone: its questions can ask more.
    persons_clone: Cell<bool>,
    /// An `insteadOf` rewrites its address.
    rewritten: Cell<bool>,
    /// A push was given to the transport: from here every failure may have reached the remote, unless the transport knows
    /// better (`Link::is_pack_sent`).
    pack_sent: Cell<bool>,
}

/// What one connection to a remote needs.
pub(crate) struct Link<'a> {
    pub git: &'a Git,
    pub cancel: &'a Cancel,
    pub settings: RemoteSettings,
    /// The address as the repository names it, with no password (for messages and FETCH_HEAD).
    pub display_url: String,
    /// The address libgit2 connects to: the same, with `ssh_config`'s host name, user and port applied.
    pub connect_url: String,
    /// The folder on this computer that it is, for messages.
    folder: Option<String>,
    host: String,
    port: u16,
    ssh: Option<SshSettings>,
    ssh_user: Option<String>,
    /// The person's own ssh program makes the connection, not libssh2.
    program: Option<std::sync::Arc<Program>>,
    home: Option<PathBuf>,
    profile: Option<&'a GitAuthentication>,
    state: LinkState,
    /// The waits for the server on this thread ask for this operation.
    waits: crate::network_wait::Waits,
}

/// The pieces of an SSH address.
struct SshAddress {
    user: Option<String>,
    host: String,
    port: Option<u16>,
    /// The path as the server gets it (`/x` for `ssh://h/x`, `x` for `h:x`, `~ann/x` for both).
    path: Vec<u8>,
}

/// `Address` alone says which server and which path it is, for the settings, the questions and both ways of connecting.
fn parse_ssh_address(url: &str) -> Result<SshAddress> {
    let address = Address::read_for_the_built_in(url)?;
    let (user, host) = address.user_and_host();
    Ok(SshAddress {
        user: user.filter(|user| !user.is_empty()).map(str::to_string),
        host: if url.contains("://") { host.to_ascii_lowercase() } else { host.to_string() },
        port: address.port.as_ref().and_then(|port| port.trim_start().parse().ok()),
        path: address.path.clone(),
    })
}

/// The address with `ssh_config` applied: another host name, a user, a port.
///
/// libgit2 sends the path as it stands, without decoding it, and ends it in `ssh://` at a `?` or `#`. The short form has no such
/// end, and is the only one for a path that begins in the home folder. Fails when libgit2 could read another server, or none.
fn rewrite_ssh_url(address: &SshAddress, settings: &SshSettings) -> Result<String> {
    let host = settings.host_name.clone().unwrap_or_else(|| address.host.clone());
    let user = address.user.clone().or_else(|| settings.user.clone());
    let port = address.port.or(settings.port).filter(|port| *port != 22);
    let path = std::str::from_utf8(&address.path).ok().filter(|path| !path.contains(char::is_control));
    let Some(path) = path else {
        return Err(refused(
            "remote URL",
            "Its path holds a control character or is not valid text, which the built-in SSH connection can't send; nothing \
             was sent. Your own ssh program may: set core.sshCommand to ssh.",
        ));
    };
    let is_ipv6 = host.contains(':');
    let host_part = if is_ipv6 && !host.starts_with('[') { format!("[{host}]") } else { host.clone() };
    let is_whole = path.starts_with(['/', '~']);
    let is_long = is_whole && !path.contains(['?', '#']) || is_ipv6 && port.is_some();
    let made = if is_long {
        let path = match path.as_bytes().first() {
            Some(b'/') => path.to_string(),
            Some(b'~') => format!("/{path}"),
            // (no short form has both a port and colons in the host: the home folder by its name)
            _ => format!("/~/{path}"),
        };
        let user_part = user.as_ref().map(|user| format!("{}@", encoded_user(user))).unwrap_or_default();
        let port_part = port.map(|port| format!(":{port}")).unwrap_or_default();
        format!("ssh://{user_part}{host_part}{port_part}{path}")
    } else {
        // (the user stands as it is here)
        let user_part = user.as_ref().map(|user| format!("{user}@")).unwrap_or_default();
        match port {
            None => format!("{user_part}{host_part}:{path}"),
            Some(port) => format!("[{user_part}{host_part}:{port}]:{path}"),
        }
    };
    crate::one_server::check_built_in(&made, user.as_deref(), &host, port.unwrap_or(22))?;
    if is_long && path.contains(['?', '#']) {
        return Err(refused(
            "remote URL",
            "The built-in SSH connection can't send a path with ? or # to an IPv6 address with a port; nothing was sent. Your \
             own ssh program can: set core.sshCommand to ssh.",
        ));
    }
    Ok(made)
}

/// Everything that could mean something in an address as `%40`.
fn encoded_user(user: &str) -> String {
    let encoded = |c: u8| match c.is_ascii_alphanumeric() || b"-._~".contains(&c) {
        true => char::from(c).to_string(),
        false => format!("%{c:02X}"),
    };
    user.bytes().map(encoded).collect()
}

/// The address without the user name and the password, as Git writes it to FETCH_HEAD and a clone's log and shows it in messages:
/// of an address with a scheme, and of `user@host:path`. A folder stays as it is. (The test
/// `passwords_are_left_out_of_displayed_addresses` has what Git wrote for each kind.) Everything up to the last `@` of the
/// server's part goes: Git leaves what follows the first one, which can be the end of a password. For ssh the server is the one
/// that `Address` finds.
pub(crate) fn anonymize_url(url: &str) -> String {
    if let Some(shown) = Address::without_the_user(url) {
        return shown;
    }
    let (scheme, rest) = match url.find("://") {
        Some(at) => url.split_at(at + 3),
        None => ("", url),
    };
    let slash = rest.find('/').unwrap_or(rest.len());
    let Some(user) = rest[..slash].rfind('@') else { return url.to_string() };
    let shown = &rest[user + 1..];
    // (without a scheme an address has its colon before the first slash; anything else is a folder)
    if scheme.is_empty() && !rest[user + 1..slash].contains(':') {
        return url.to_string();
    }
    format!("{scheme}{shown}")
}

/// How the server of the SSH address `url` is reached: the address, what `ssh_config` says for the built-in ssh, and the program
/// when it is not the built-in one.
fn way_of_ssh(
    git: &Git,
    config: &Config,
    url: &str,
    profile: Option<&GitAuthentication>,
    home: Option<&Path>,
) -> Result<(SshAddress, SshSettings, Option<network_ssh_choice::Choice>)> {
    let address = parse_ssh_address(url)?;
    let files = DiskFiles;
    // (a name that is not text stands in the context as one no rule means, and is refused where it is needed)
    let local = local_user(git).unwrap_or_else(|_| Some(char::REPLACEMENT_CHARACTER.into())).unwrap_or_default();
    let context = Context {
        home,
        host: &address.host,
        user: address.user.as_deref(),
        local_user: &local,
        user_config: home.map(|home| home.join(".ssh").join("config")),
        system_config: system_ssh_directory(git.variable("ProgramData").as_deref())
            .map(|folder| folder.join("ssh_config")),
        files: &files,
    };
    let (resolved, needs_openssh) = match resolve(&context) {
        Ok(resolved) => (resolved, None),
        Err(error) if crate::network_error::network_refused(&error).is_some() => (SshSettings::default(), Some(error)),
        Err(error) => return Err(error),
    };
    // (without an `ssh` the other keys are still tried, and this one is refused when its turn comes)
    let needs_openssh = needs_openssh.or_else(|| {
        let methods = ssh_methods(profile, Some(&resolved), home);
        let key = |method: &SshMethod| match method {
            SshMethod::Key { private, .. } => only_openssh_can_use(private),
            _ => None,
        };
        let (refusal, _) = methods.iter().find_map(key)?;
        network_ssh_program::is_installed(git).then_some(refusal)
    });
    let choice = network_ssh_choice::choose(git, config, profile, needs_openssh)?;
    Ok((address, resolved, choice))
}

/// The person's ssh program for a command of its own on the server of a remote.
pub(crate) struct ForACommand {
    pub program: std::sync::Arc<Program>,
    /// The server, for a message.
    pub host: String,
    /// The connections to that server are the built-in ssh's: the program may know less than that one did.
    pub beside_the_built_in: bool,
}

/// The program that a connection to `url` starts, or where the built-in ssh makes it, the person's OpenSSH: that one is offered
/// `key` first, which signed in, and it asks through the app. None: there is none.
pub(crate) fn program_for_a_command(
    git: &Git,
    config: &Config,
    url: &str,
    profile: Option<&GitAuthentication>,
    key: Option<&Path>,
    cancel: &Cancel,
) -> Result<Option<ForACommand>> {
    check_remote(git, config, url)?;
    let home = home_directory(git);
    let (address, _, choice) = way_of_ssh(git, config, url, profile, home.as_deref())?;
    let beside_the_built_in = choice.is_none();
    let choice = match choice {
        Some(choice) => choice,
        None => {
            let Some(mut choice) = network_ssh_choice::beside_the_built_in(git, config, profile)? else {
                return Ok(None);
            };
            // (a profile that names a key has it already)
            if let Some(key) = key.and_then(Path::to_str).filter(|_| choice.own.is_empty()) {
                choice.own = vec!["-i".to_string(), key.to_string()];
            }
            choice
        }
    };
    let program = Program::new(git, choice, url, &address.host, cancel)?;
    if beside_the_built_in {
        program.asks_through_the_app();
    }
    Ok(Some(ForACommand { program, host: address.host, beside_the_built_in }))
}

impl<'a> Link<'a> {
    /// Checks the settings for `url` and works out the connection. Fails, naming the setting, for what the engine
    /// refuses.
    pub(crate) fn new(
        git: &'a Git,
        config: &Config,
        url: &str,
        profile: Option<&'a GitAuthentication>,
        cancel: &'a Cancel,
    ) -> Result<Link<'a>> {
        let settings = check_remote(git, config, url)?;
        if cfg!(windows) {
            // (a redirect that is followed takes the same headers along)
            crate::network_policy::one_authorization(&settings.extra_headers)?;
        }
        git.apply_network_timeouts();
        let waits = crate::network_wait::begin(cancel, git.server_work_limit());
        if let Some(least) = &settings.least_tls {
            waits.least_tls(least.minor);
        }
        let home = home_directory(git);
        let mut link = Link {
            git,
            cancel,
            settings,
            display_url: anonymize_url(&crate::config_value::shown_address(url)),
            connect_url: url.to_string(),
            folder: None,
            host: String::new(),
            port: 0,
            ssh: None,
            ssh_user: None,
            program: None,
            home,
            profile,
            state: LinkState::default(),
            waits,
        };
        let folder = crate::network_policy::local_path(url);
        if let Some(folder) = &folder {
            crate::network_policy::check_folder_is_there(url, folder)?;
            link.folder = Some(crate::network_policy::shown_folder(url, folder));
            link.connect_url = crate::network_policy::address_of_folder(url, folder).unwrap_or(link.connect_url);
        }
        if is_ssh(url) && folder.is_none() {
            let (address, resolved, choice) = way_of_ssh(git, config, url, profile, link.home.as_deref())?;
            if let Some(choice) = choice {
                // (ssh reads its own settings: it gets the address as it is written)
                let program = Program::new(git, choice, url, &address.host, cancel)?;
                link.connect_url = program.connect_url();
                link.host = address.host;
                link.port = address.port.unwrap_or(22);
                link.program = Some(program);
                if let Some(profile) = link.profile {
                    link.check_profile(profile, url)?;
                }
                return Ok(link);
            }
            link.connect_url = rewrite_ssh_url(&address, &resolved)?;
            link.host = resolved.host_name.clone().unwrap_or_else(|| address.host.clone());
            link.port = address.port.or(resolved.port).unwrap_or(22);
            link.ssh_user = match address.user.or_else(|| resolved.user.clone()) {
                Some(user) => Some(user),
                None => local_user(git).refused()?,
            };
            link.ssh = Some(resolved);
        } else if let Some(parsed) = Url::parse(url) {
            link.host = parsed.host.clone();
            link.port = parsed.port.or(parsed.default_port()).unwrap_or(0);
            if cfg!(windows) {
                link.waits.knows(git.network().known_certificates(link.port));
            }
        }
        // (until a repository says more: [`Link::signs_in_for`])
        link.state.scope.replace(Scope::of_nothing(config)?);
        if let Some(profile) = link.profile {
            link.check_profile(profile, url)?;
        }
        Ok(link)
    }

    fn check_profile(&self, profile: &GitAuthentication, url: &str) -> Result<()> {
        match profile.kind {
            GitAuthenticationKind::GitDefaults => {}
            GitAuthenticationKind::HttpsGcm => {
                if !is_http(url) {
                    return Err(crate::cancel::invalid_argument(
                        "Choose an HTTPS URL to sign in with an account name.",
                    ));
                }
            }
            kind => {
                if !is_ssh(url) {
                    return Err(crate::cancel::invalid_argument("Choose an SSH URL for this authentication method."));
                }
                if kind == GitAuthenticationKind::OpenSshKey {
                    let found = profile.key_path.as_deref().is_some_and(|path| Path::new(path).is_file());
                    if !found {
                        return Err(crate::cancel::invalid_argument("Choose an existing private key file."));
                    }
                }
            }
        }
        Ok(())
    }

    /// The folder an ssh program starts in: the top of the worktree, or the repository when it is bare.
    pub(crate) fn start_in(&self, repo: &git2::Repository) {
        if let Some(program) = &self.program {
            program.start_in(repo.workdir().unwrap_or_else(|| repo.path()));
        }
    }

    /// The person's ssh program ended with an error although everything was transferred: its words, for the message.
    pub(crate) fn ended_badly(&self) -> Option<String> {
        self.program.as_ref().and_then(|program| program.ended_badly())
    }

    /// What the repository says about the sign-ins of this connection's server.
    pub(crate) fn signs_in_for(&self, scope: Scope) {
        let is_set = self.profile.is_some_and(|profile| profile.kind == GitAuthenticationKind::HttpsGcm);
        self.network().note_account(&scope, service_of(&self.connect_url).and_then(|(_, user)| user), is_set);
        *self.state.scope.borrow_mut() = scope;
    }

    /// The connection is the person's own clone.
    pub(crate) fn is_the_persons_clone(&self, rewritten: bool) {
        self.state.persons_clone.set(true);
        self.state.rewritten.set(rewritten);
    }

    /// Where the answer to a question about `url` goes, outside a clone.
    fn usual_place(&self, url: &str) -> SignInPlace {
        let user = self.state.address_user.borrow();
        self.network().place_in(&self.state.scope.borrow(), url, user.as_deref(), self.state.persons_clone.get())
    }

    /// What a question of a clone about `url` says beside the reason. `sent`: the account that was just refused with 404 or
    /// 403.
    fn clone_question(&self, mut need: NeedsSignIn, url: &str, sent: Option<&str>) -> NeedsSignIn {
        let key = self.state.scope.borrow().at(url).keys.into_iter().next();
        let Some(repository) = key.filter(|_| self.state.persons_clone.get()) else { return need };
        if matches!(need.place, SignInPlace::NotSaved { .. }) {
            return need;
        }
        let mut fixed = false;
        if !need.username_locked
            && let Some((service, _)) = service_of(url)
        {
            // (a store that can't be read names nobody)
            let mut names = self.network().accounts(&service).unwrap_or_default();
            // A name can't be written into an address that an `insteadOf` rewrites: only the repository's own settings can
            // tell it from the others then.
            fixed = self.state.rewritten.get() && !names.is_empty();
            names.retain(|name| sent != Some(name.as_str()));
            need.other_accounts = names;
        }
        need.place = SignInPlace::Choice { repository, fixed, offered: self.network().has_a_store() };
        if need.reason == SignInReason::NothingStored {
            need.helper_not_used = self.state.scope.borrow().helpers.not_used(url);
        }
        need
    }

    /// Starts the counting of tries again: a new connection asks for its own sign-in.
    pub(crate) fn new_connection(&self) {
        self.state.http_tries.set(0);
        self.state.ssh_next.set(0);
        *self.state.methods.borrow_mut() = None;
        self.state.tried_http.borrow_mut().clear();
        *self.state.needs_passphrase.borrow_mut() = None;
        *self.state.agent_key_offered.borrow_mut() = None;
        self.state.agent_keys_missing.borrow_mut().clear();
        self.state.agent_keys_refused.borrow_mut().clear();
        *self.state.last_key.borrow_mut() = None;
        *self.state.error.borrow_mut() = None;
        self.state.pack_sent.set(false);
        self.waits.nothing_is_pushed();
    }

    /// A push that does something without a pack, or with the first bytes of one, goes to the transport now.
    pub(crate) fn mark_pack_sent(&self) {
        self.state.pack_sent.set(true);
    }

    /// How much of a push over http may stay in memory, to be sent again after a sign-in.
    pub(crate) fn keep_of_a_push(&self, config: &Config) -> Result<()> {
        if self.is_http() {
            self.waits.keep_of_a_push(crate::network_policy::push_kept_in_memory(config, &self.connect_url)?);
        }
        Ok(())
    }

    /// The key file that the server let in, when the built-in ssh made the connection with one. (An agent's key has no file that
    /// is known here.)
    pub(crate) fn signed_in_with(&self) -> Option<PathBuf> {
        self.state.last_key.borrow().as_ref().map(|(file, _)| file.clone())
    }

    fn is_http(&self) -> bool {
        crate::transport::Url::parse(&self.connect_url)
            .is_some_and(|url| matches!(url.scheme.as_str(), "http" | "https"))
    }

    /// The transport was given the push (it may still have it all: `is_pack_sent`).
    pub(crate) fn is_push_given(&self) -> bool {
        self.state.pack_sent.get()
    }

    /// The server answered with a success after it was given a sign-in (data came back, or the push goes on).
    pub(crate) fn confirm_sent(&self) {
        let url = self.state.current_url.borrow().clone().unwrap_or_else(|| self.display_url.clone());
        self.network().confirm_sent(&url);
    }

    /// Whether the remote may have got something of the push. Over http libgit2 says so itself (patches 54 and 55), from the
    /// first byte that can change something, and takes it back when that was refused for want of a sign-in. Of the other ways
    /// only what they were given is known.
    pub(crate) fn is_pack_sent(&self) -> bool {
        if self.is_http() {
            return self.waits.push_request() != crate::network_wait::PushRequest::Nothing;
        }
        self.state.pack_sent.get()
    }

    /// The push went out as one request on a connection that had been used before, and that ended without a byte of an answer.
    pub(crate) fn was_push_closed(&self) -> bool {
        self.is_http() && self.waits.push_request() == crate::network_wait::PushRequest::Closed
    }

    /// From here on a push doesn't go on the connection of the list.
    pub(crate) fn push_goes_alone(&self) {
        self.waits.push_goes_alone();
    }

    pub(crate) fn is_ssh(&self) -> bool {
        self.ssh.is_some()
    }

    fn network(&self) -> &NetworkSettings {
        self.git.network()
    }

    /// The files the host key is looked up in: the user's (`UserKnownHostsFile`, default `~/.ssh/known_hosts` and
    /// `known_hosts2`), then the system's (`GlobalKnownHostsFile`).
    fn known_hosts_files(&self) -> Vec<PathBuf> {
        let ssh = self.ssh.as_ref();
        let mut files = match ssh.and_then(|ssh| ssh.user_known_hosts_files.clone()) {
            Some(files) => files,
            None => self
                .home
                .iter()
                .flat_map(|home| [home.join(".ssh").join("known_hosts"), home.join(".ssh").join("known_hosts2")])
                .collect(),
        };
        match ssh.and_then(|ssh| ssh.global_known_hosts_files.clone()) {
            Some(global) => files.extend(global),
            None => {
                if let Some(folder) = system_ssh_directory(self.git.variable("ProgramData").as_deref()) {
                    files.extend([folder.join("ssh_known_hosts"), folder.join("ssh_known_hosts2")]);
                }
            }
        }
        files
    }

    /// The file a trusted key is added to: the first of the user's known_hosts files (None when `none` was set).
    fn trust_file(&self) -> Option<PathBuf> {
        match self.ssh.as_ref().and_then(|ssh| ssh.user_known_hosts_files.clone()) {
            Some(files) => files.into_iter().next(),
            None => self.home.as_ref().map(|home| home.join(".ssh").join("known_hosts")),
        }
    }

    /// What known_hosts calls the server: `HostKeyAlias`, else the host name.
    fn lookup_name(&self, host: &str) -> String {
        self.ssh.as_ref().and_then(|ssh| ssh.host_key_alias.clone()).unwrap_or_else(|| host.to_string())
    }

    /// The port known_hosts line is written with: with a `HostKeyAlias` OpenSSH looks the alias up as it is, without a
    /// port; otherwise a port other than 22 is part of the name (`[host]:port`).
    fn lookup_port(&self) -> u16 {
        if self.ssh.as_ref().is_some_and(|ssh| ssh.host_key_alias.is_some()) { 22 } else { self.port_or_default() }
    }

    fn fail(&self, error: impl Into<anyhow::Error>, message: &str) -> GitError {
        let mut slot = self.state.error.borrow_mut();
        if slot.is_none() {
            *slot = Some(error.into());
        }
        GitError::from_str(message)
    }

    /// The methods to try for SSH, in order.
    fn ssh_methods(&self) -> Vec<SshMethod> {
        ssh_methods(self.profile, self.ssh.as_ref(), self.home.as_deref())
    }

    /// Whether the store holds `sent` for this connection.
    fn is_saved(&self, url: &str, sent: &StoredCredential) -> bool {
        let user = self.state.address_user.borrow();
        self.network().is_saved_in(&self.state.scope.borrow(), url, user.as_deref(), sent)
    }

    /// Whether the sign-in sent last (and refused) is one the system's store holds.
    fn refused_one_is_saved(&self, url: &str) -> bool {
        let last = self.state.tried_http.borrow().last().cloned();
        last.is_some_and(|credential| self.is_saved(url, &credential))
    }

    fn http_credentials(&self, url: &str, username: Option<&str>, allowed: CredentialType) -> Result<Cred, GitError> {
        // Asked here, the server has refused the person's own header. Git sends no other sign-in with it (curl leaves its own
        // `Authorization` out when there is one), so a new try would be the same request.
        if self.has_own_authorization() {
            return Err(self.fail(
                refused(
                    "http.extraHeader",
                    format!(
                        "{} did not accept the Authorization header that http.extraHeader sets for it. No other sign-in was \
                         sent. Correct the header, or remove it to sign in another way.",
                        self.host
                    ),
                ),
                "the Authorization header of http.extraHeader was refused",
            ));
        }
        let tries = self.state.http_tries.get();
        self.state.http_tries.set(tries + 1);
        *self.state.current_url.borrow_mut() = Some(anonymize_url(url));
        if let Some(name) = username.filter(|name| !name.is_empty()) {
            *self.state.address_user.borrow_mut() = Some(name.to_string());
        }
        if let Err(unreadable) = self.network().is_store_off(&self.state.scope.borrow(), url, username) {
            return Err(self.fail(unreadable, "a credential helper setting can't be read"));
        }
        let needs = |reason: SignInReason, username: Option<String>| NeedsSignIn {
            url: anonymize_url(url),
            host: self.host.clone(),
            username,
            reason,
            saved_refused: reason == SignInReason::Rejected && self.refused_one_is_saved(url),
            username_locked: self.state.address_user.borrow().is_some(),
            password_allowed: allowed.contains(CredentialType::USER_PASS_PLAINTEXT),
            large_files: None,
            header_kept_back: None,
            place: self.usual_place(url),
            other_accounts: Vec::new(),
            helper_not_used: None,
            failure: None,
        };
        // libgit2 asks again only after the server refused what was sent last: that sign-in is not offered again in this
        // session (it stays saved until the person decides what to do with it)
        if let Some(last) = self.state.tried_http.borrow().last() {
            self.network().mark_rejected(url, last);
        }
        let last_user = self.state.tried_http.borrow().last().map(|tried| tried.username.clone());
        let refused_before = !self.state.tried_http.borrow().is_empty();
        let refusal = |reason: SignInReason| {
            let need = needs(reason, username.map(str::to_string).or(last_user.clone()));
            self.fail(self.clone_question(need, url, None), "sign-in refused")
        };
        if tries >= MAXIMUM_HTTP_TRIES {
            return Err(refusal(if refused_before { SignInReason::Rejected } else { SignInReason::NothingStored }));
        }
        if allowed.contains(CredentialType::USER_PASS_PLAINTEXT) {
            let candidates = match self.network().candidates_in(&self.state.scope.borrow(), url, username) {
                Ok(found) => found,
                Err(reason) => {
                    log::debug!("saved sign-ins could not be read: {reason}");
                    Vec::new()
                }
            };
            let next = {
                let tried = self.state.tried_http.borrow();
                candidates.into_iter().find(|candidate| !tried.contains(candidate))
            };
            if let Some(candidate) = next {
                self.state.tried_http.borrow_mut().push(candidate.clone());
                self.network().note_sent(url, &candidate);
                return Cred::userpass_plaintext(&candidate.username, &candidate.secret);
            }
        }
        if allowed.contains(CredentialType::DEFAULT) {
            if self.network().is_approved(url) {
                return Cred::default();
            }
            // NTLM takes a name and password as well: after one was refused, the question is for a new one (the Windows
            // account was not what the person chose); before that, the question about the account offers both.
            if allowed.contains(CredentialType::USER_PASS_PLAINTEXT) && refused_before {
                return Err(refusal(SignInReason::Rejected));
            }
            return Err(refusal(SignInReason::WindowsAccountNotApproved));
        }
        Err(refusal(if refused_before { SignInReason::Rejected } else { SignInReason::NothingStored }))
    }

    fn ssh_credentials(&self, username: Option<&str>, allowed: CredentialType) -> Result<Cred, GitError> {
        let user = username.map(str::to_string).or_else(|| self.ssh_user.clone()).unwrap_or_default();
        if allowed.contains(CredentialType::USERNAME) && !allowed.contains(CredentialType::SSH_KEY) {
            return Cred::username(&user);
        }
        if !allowed.contains(CredentialType::SSH_KEY) {
            return Err(self.fail(
                git_error(
                    format!(
                        "{} does not accept SSH keys here (it offers a password or an interactive prompt, which \
                         Simple Git Desktop does not support over SSH).",
                        self.host
                    ),
                    128,
                ),
                "the server accepts no key",
            ));
        }
        if let Some((file, for_private)) = self.state.agent_key_offered.borrow_mut().take() {
            // libgit2 keeps the message of the failed try until the next one starts: it says whether the agent had the key
            let message = GitError::last_error(0).message().to_string();
            let missing = message.starts_with(NO_AGENT_KEY) || message.starts_with(AGENT_UNUSABLE);
            match (missing, for_private) {
                (true, None) => self.state.agent_keys_missing.borrow_mut().push(file),
                // the agent had the key of a key file and the server refused it: the file would be refused as well
                (false, Some(private)) => self.state.agent_keys_refused.borrow_mut().push(private),
                _ => {}
            }
        }
        let mut methods = self.state.methods.borrow_mut();
        let methods = methods.get_or_insert_with(|| self.ssh_methods());
        // libgit2 asks again after each refused try: every call offers the next method
        while let Some(method) = methods.get(self.state.ssh_next.get()).cloned() {
            self.state.ssh_next.set(self.state.ssh_next.get() + 1);
            match method {
                SshMethod::Agent => {
                    *self.state.last_key.borrow_mut() = None;
                    return Cred::ssh_key_from_agent(&user);
                }
                SshMethod::AgentKey { public } => {
                    let blob = match agent_key_of_public_file(&public) {
                        Ok(blob) => blob,
                        Err(reason) => {
                            return Err(self.fail(
                                refused(
                                    "IdentityFile",
                                    format!(
                                        "{reason} The agent's keys were not offered instead, because another key could \
                                         sign in as another account. Fix or remove the IdentityFile line."
                                    ),
                                ),
                                "a public key file cannot be used",
                            ));
                        }
                    };
                    *self.state.last_key.borrow_mut() = None;
                    *self.state.agent_key_offered.borrow_mut() = Some((public, None));
                    return Cred::ssh_key_from_agent_matching(&user, &blob);
                }
                SshMethod::AgentKeyOf { private, blob } => {
                    *self.state.last_key.borrow_mut() = None;
                    *self.state.agent_key_offered.borrow_mut() = Some((private.clone(), Some(private)));
                    return Cred::ssh_key_from_agent_matching(&user, &blob);
                }
                SshMethod::Key { private, public } => {
                    if self.state.agent_keys_refused.borrow().contains(&private) {
                        continue;
                    }
                    if let Some((refusal, message)) = only_openssh_can_use(&private) {
                        return Err(self.fail(refusal, message));
                    }
                    let passphrase = self.network().passphrase(&private);
                    if passphrase.is_none() && key_needs_passphrase(&private) {
                        let needs = NeedsPassphrase {
                            key_path: private.clone(),
                            rejected: false,
                            purpose: SshPurpose::Connect,
                        };
                        *self.state.needs_passphrase.borrow_mut() = Some(needs.clone());
                        // The agent may hold this very key: it is tried before the person is asked. Nothing else is tried
                        // after this key (going on with other keys would sign in as another identity than the one asked
                        // for), and if the agent does not get in, the question about this key is what comes back.
                        let next = self.state.ssh_next.get();
                        if methods[next..].contains(&SshMethod::Agent) {
                            methods.truncate(next);
                            methods.push(SshMethod::Agent);
                            continue;
                        }
                        return Err(self.fail(needs, "the key needs its passphrase"));
                    }
                    *self.state.last_key.borrow_mut() = Some((private.clone(), passphrase.is_some()));
                    // With a passphrase, let libssh2 read the public key out of the private one: a wrong passphrase then
                    // fails there ("Unable to extract public key", see `map_error`) instead of as a refused sign-in, which
                    // cannot be told from a server that does not know the key.
                    let public = if passphrase.is_some() { None } else { public.as_deref() };
                    return Cred::ssh_key(&user, public, &private, passphrase.as_deref());
                }
            }
        }
        let missing = self.state.agent_keys_missing.borrow().clone();
        let error: anyhow::Error = match self.state.needs_passphrase.borrow().clone() {
            Some(needs) => needs.into(),
            None if !missing.is_empty() => refused(
                "IdentityFile",
                format!(
                    "The SSH agent holds no key that matches {} (or it cannot be reached). Add the key to the agent (ssh-add), or name the private \
                     key file in IdentityFile.",
                    missing.iter().map(|file| file.display().to_string()).collect::<Vec<_>>().join(" or ")
                ),
            ),
            None => git_error(
                format!(
                    "Permission denied: {} did not accept {}'s keys. Add the key to your SSH agent, or choose a key \
                     file for this remote.",
                    self.host, user
                ),
                128,
            ),
        };
        Err(self.fail(error, "no more keys to try"))
    }

    fn certificate(&self, cert: &Cert<'_>, host: &str) -> Result<CertificateCheckStatus, GitError> {
        if let Some(hostkey) = cert.as_hostkey() {
            let Some(key) = hostkey.hostkey() else {
                return Err(self.fail(
                    git_error("The server's host key could not be read.", 128),
                    "the host key could not be read",
                ));
            };
            let key_type = key_type_of(key).unwrap_or_else(|| "unknown".to_string());
            let entries = match read_known_hosts(&self.known_hosts_files()) {
                Ok(entries) => entries,
                Err((file, error)) => {
                    return Err(self.fail(
                        git_error(
                            format!(
                                "The SSH known_hosts file {} could not be read ({error}). Nothing was trusted and nothing \
                                 was sent.",
                                file.display()
                            ),
                            128,
                        ),
                        "known_hosts could not be read",
                    ));
                }
            };
            let name = self.lookup_name(host);
            let alias = self.ssh.as_ref().and_then(|ssh| ssh.host_key_alias.clone());
            let file = self.trust_file();
            let strict = file.is_none() || self.ssh.as_ref().is_some_and(|ssh| ssh.strict == Strict::Yes);
            return match check_host_key(&entries, &name, self.lookup_port(), &key_type, key) {
                HostKeyCheck::Trusted => Ok(CertificateCheckStatus::CertificateOk),
                HostKeyCheck::Revoked => Err(self.fail(
                    HostKeyChanged {
                        host: host.to_string(),
                        port: self.port_or_default(),
                        key_type,
                        fingerprint: fingerprint(key),
                        known_fingerprints: Vec::new(),
                        revoked: true,
                    },
                    "the host key is revoked",
                )),
                HostKeyCheck::Changed(known) => Err(self.fail(
                    HostKeyChanged {
                        host: host.to_string(),
                        port: self.port_or_default(),
                        key_type,
                        fingerprint: fingerprint(key),
                        known_fingerprints: known,
                        revoked: false,
                    },
                    "the host key has changed",
                )),
                HostKeyCheck::Unknown(known_types) => Err(self.fail(
                    UnknownHostKey {
                        host: host.to_string(),
                        port: self.port_or_default(),
                        key_type,
                        fingerprint: fingerprint(key),
                        key: key.to_vec(),
                        known_key_types: known_types,
                        known_hosts_file: file.unwrap_or_default(),
                        alias,
                        strict,
                    },
                    "the host key is not known",
                )),
            };
        }
        if let Some(x509) = cert.as_x509() {
            let der = x509.data();
            let port = self.port;
            let judged = judge(self.network(), &mut self.state.accepted_certificate.borrow_mut(), host, port, der);
            match judged {
                Err(changed) => return Err(self.fail(changed, "another certificate was shown")),
                Ok(Judged::Trusted) => {
                    self.waits.holds(host, der);
                    return Ok(CertificateCheckStatus::CertificateOk);
                }
                Ok(Judged::AskTheSystem) => {}
            }
            // The system's own verdict decides everything else (`valid` is not given here). If the connection then
            // fails because of the certificate, `map_error` turns this into `UntrustedCertificate`.
            *self.state.pending_certificate.borrow_mut() = Some((host.to_string(), der.to_vec()));
            return Ok(CertificateCheckStatus::CertificatePassthrough);
        }
        Ok(CertificateCheckStatus::CertificatePassthrough)
    }

    fn port_or_default(&self) -> u16 {
        if self.port == 0 { 22 } else { self.port }
    }

    /// The callbacks every connection needs (credentials and certificate checks). Callers add progress.
    pub(crate) fn callbacks(&self) -> RemoteCallbacks<'_> {
        let mut callbacks = RemoteCallbacks::new();
        callbacks.credentials(move |url, username, allowed| {
            if self.cancel.is_cancelled() {
                return Err(GitError::from_str("cancelled"));
            }
            if self.is_ssh() {
                self.ssh_credentials(username, allowed)
            } else {
                self.http_credentials(url, username, allowed)
            }
        });
        callbacks.certificate_check(move |cert, host| self.certificate(cert, host));
        callbacks
    }

    /// Finds the proxy for this connection, which belongs to the remote `remote`. Fails, naming the setting, when one is
    /// set and cannot be used.
    pub(crate) fn choose_proxy(&mut self, config: &Config, remote: &str) -> Result<()> {
        self.settings.proxy =
            Some(crate::network_policy::proxy::proxy_for(self.git, config, &self.connect_url, remote)?);
        // (all settings for the address, user name included, are read by now) libgit2 answers a refusal with the sign-in in
        // the address by itself; beside the person's own header Git sends none
        if self.has_own_authorization() && !self.is_ssh() {
            self.connect_url = anonymize_url(&self.connect_url);
        }
        Ok(())
    }

    /// The proxy for libgit2: the one that was chosen, or none. libgit2 never looks for one by itself, and a connection for
    /// which none was chosen is not made.
    pub(crate) fn proxy(&self) -> Result<ProxyOptions<'_>> {
        use crate::network_policy::proxy::ProxyChoice;
        let mut options = ProxyOptions::new();
        match &self.settings.proxy {
            Some(ProxyChoice::Direct | ProxyChoice::DirectWithoutRedirect(_)) => {}
            Some(ProxyChoice::Url(address)) => {
                options.url(address).map_err(|error| self.map_error(error))?;
            }
            None => anyhow::bail!("the proxy of the connection to {} was not looked up", self.display_url),
        }
        Ok(options)
    }

    /// What the settings say to the person, beside the result.
    pub(crate) fn notice(&self) -> Option<String> {
        self.settings.notice.clone()
    }

    /// Whether the first answer may send the connection to another address (of the same server).
    pub(crate) fn redirects(&self) -> git2::RemoteRedirect {
        match self.settings.proxy {
            Some(crate::network_policy::proxy::ProxyChoice::DirectWithoutRedirect(_)) => git2::RemoteRedirect::None,
            _ if self.settings.no_redirects.is_some() => git2::RemoteRedirect::None,
            _ => git2::RemoteRedirect::Initial,
        }
    }

    fn has_own_authorization(&self) -> bool {
        self.settings.extra_headers.iter().any(|line| crate::network_policy::is_authorization(line))
    }

    pub(crate) fn headers(&self) -> Vec<&str> {
        self.settings.extra_headers.iter().map(String::as_str).collect()
    }

    /// What a libgit2 failure means for the person: a typed error from a callback, a cancellation, or Git's own words.
    pub(crate) fn map_error(&self, error: GitError) -> anyhow::Error {
        if let Some(typed) = self.state.error.borrow_mut().take() {
            return typed;
        }
        if self.cancel.is_cancelled() {
            return anyhow::Error::new(Cancelled);
        }
        if let Some(theirs) = self.program.as_ref().and_then(|program| program.explain()) {
            return theirs;
        }
        // The code decides. Where libgit2 has none, its own words do, and only as a whole message or at its start: the rest
        // of a message can be an address, a redirect's target or what a server said, and any of them may hold "401".
        let message = error.message().to_string();
        // (an SSH server's words are its own, whatever they look like)
        if error.class() == git2::ErrorClass::Http
            && let Some(limited) = self.settings.retries.error_of(&message, &self.display_url)
        {
            return limited;
        }
        if let Some(folder) = &self.folder
            && error.class() == git2::ErrorClass::Repository
            && message.starts_with("could not find repository at '")
        {
            return crate::network_native::is_missing_remote(folder);
        }
        let ssh = libssh2_words(&error);
        let net = error.class() == git2::ErrorClass::Net;
        // libgit2 gives a code for a timeout of its own sockets and of WinHTTP (patched, see third_party), but not when it
        // connects, nor for libssh2's
        let words_of_a_timeout =
            ssh.as_ref().is_some_and(|(_, said)| said.contains("timed out") || said.contains("timeout"))
                || (net
                    && (message.ends_with(" socket: timed out") && message.starts_with("could not ")
                        || message.starts_with("failed to connect to ") && message.ends_with(": Operation timed out")));
        if error.raw_code() == GIT_TIMEOUT || (words_of_a_timeout && self.is_ssh()) {
            return TimedOut { host: self.host.clone(), port: self.port }.into();
        }
        if net && let Some(redirect) = redirect_refused_in(&message) {
            if let Some(crate::network_policy::proxy::ProxyChoice::DirectWithoutRedirect(setting)) =
                &self.settings.proxy
            {
                return refused(
                    setting.clone(),
                    format!(
                        "{} redirected the request to {}. The proxy set by {setting} is for https addresses, and a \
                         redirect would pass it by, so nothing was sent there. If you trust {}, change the remote's \
                         address to it.",
                        redirect.from, redirect.to, redirect.to
                    ),
                );
            }
            if let Some(setting) = &self.settings.no_redirects {
                return refused(
                    setting.clone(),
                    format!(
                        "{} redirected the request to {}. {setting} is off, so no redirect is followed, and nothing was \
                         sent there. If you trust that address, change the remote's address to it.",
                        redirect.from, redirect.to
                    ),
                );
            }
            return redirect.into();
        }
        if net && let Some(part) = control_characters_in(&message) {
            return refused(
                "remote URL",
                format!(
                    "The address of {} has an encoded control character, such as %00 or a line break, in its {part}. \
                     Such a character could add lines to what is sent to the server, so nothing was sent. Correct the \
                     remote's address and try again.",
                    self.display_url
                ),
            );
        }
        // A fetch or clone from a folder reads the trees it sends, so the refusal of a crafted tree comes from here too
        if error.class() != git2::ErrorClass::Ssh
            && let Some(refusal) = crate::native_write::duplicate_entries(&error)
        {
            return git_error(refusal, 128);
        }
        // (the same for an object it doesn't have; a server tells its own in its own words)
        if !self.is_http()
            && !self.is_ssh()
            && let Some(why) = unreadable_object(&error)
        {
            return git_error(format!("fatal: cannot take the objects from '{}': {why}", self.display_url), 128);
        }
        let ssh_says = |words: &str| ssh.as_ref().is_some_and(|(_, said)| said.contains(words));
        if ssh_says("wrong passphrase") || ssh_says("unable to extract public key") {
            if let Some((path, true)) = self.state.last_key.borrow().clone() {
                return NeedsPassphrase { key_path: path, rejected: true, purpose: SshPurpose::Connect }.into();
            }
            if let Some((path, false)) = self.state.last_key.borrow().clone() {
                return NeedsPassphrase { key_path: path, rejected: false, purpose: SshPurpose::Connect }.into();
            }
        }
        if ssh_says("unable to exchange encryption keys") {
            let known = self.known_key_types();
            let detail = if known.is_empty() {
                String::new()
            } else {
                format!(" Your known_hosts file lists only {} for it.", known.join(", "))
            };
            return refused(
                "known_hosts",
                format!(
                    "{} offers a host key of another type than the one your known_hosts file holds, so the SSH \
                     connection could not start.{detail} Remove that line from the known_hosts file, or connect \
                     once with OpenSSH so it lists the key type the server offers.",
                    self.host
                ),
            );
        }
        if error.code() == git2::ErrorCode::Certificate && message.starts_with("the certificate of the proxy ") {
            return git_error(
                format!(
                    "fatal: unable to access '{}': {}. Nothing was sent. An exception can't be made for a proxy: add \
                     its certificate authority to the ones your system trusts.",
                    self.display_url,
                    crate::config_value::said(&error)
                ),
                128,
            );
        }
        // The transport itself (WinHTTP, see third_party) stopped a request that would have gone to a server showing
        // another certificate than the one this operation accepted: nothing was sent to it.
        if error.code() == git2::ErrorCode::Certificate
            && message == "the server presented another certificate than the one that was accepted"
            && let Some(accepted) = self.state.accepted_certificate.borrow().as_ref()
        {
            return CertificateChanged {
                host: self.host.to_ascii_lowercase(),
                port: self.port,
                accepted: fingerprint(accepted),
                presented: "another certificate".to_string(),
            }
            .into();
        }
        // (WinHTTP offered connections of other operations only, see patch 158 in third_party: none of them was used)
        if message == "the connections were taken by other operations" {
            return git_error(
                format!(
                    "The connections to {} were taken by other operations, so this request was not sent. Try again.",
                    self.host
                ),
                128,
            );
        }
        // libgit2's OpenSSL and SecureTransport clients lose the code when the callback leaves the verdict to the system:
        // only their words are left
        let certificate_refused = error.code() == git2::ErrorCode::Certificate
            || (error.class() == git2::ErrorClass::Ssl
                && (message.starts_with("the SSL certificate is invalid")
                    || message == "hostname does not match certificate"
                    || message == "untrusted connection error"));
        if certificate_refused && let Some((host, der)) = self.state.pending_certificate.borrow().clone() {
            return Git::untrusted_certificate_error(&host, self.port, &der);
        }
        // (libgit2 tells it, patch 128: the words are the system's, in the person's language)
        if self.waits.no_tls() {
            let why = crate::network_policy::protections::no_common_tls(self.settings.least_tls.as_ref());
            return git_error(
                format!(
                    "fatal: unable to access '{}': {}. {why}.",
                    self.display_url,
                    crate::config_value::said(&error)
                ),
                128,
            );
        }
        // The proxy's own question (407). Its sign-in stands in the proxy's address; the server's is not asked for, and is
        // never sent to the proxy.
        let http = error.class() == git2::ErrorClass::Http;
        // (libgit2's http.c, patched, see third_party: on Windows it is WinHTTP that knows them)
        if http && message == "proxy requires a Windows or Kerberos sign-in that we do not support" {
            return refused(
                "proxy",
                format!(
                    "The proxy asks for a Windows or Kerberos sign-in, which Simple Git Desktop has on Windows only (HTTP 407). \
                     {} was not contacted. Use a proxy that takes a user name and password.",
                    self.host
                ),
            );
        }
        if http && message == "server requires a Windows or Kerberos sign-in that we do not support" {
            return refused(
                "sign-in",
                format!(
                    "{} asks for a Windows or Kerberos sign-in (HTTP 401), which Simple Git Desktop has on Windows only, and \
                     offers none that it has here. If the server has SSH, or HTTPS with a user name and a password or token, use that \
                     address.",
                    self.host
                ),
            );
        }
        // (Digest, which Git has; on Windows WinHTTP has it, too)
        if http && message == "proxy requires a sign-in with Digest that we do not support" {
            return refused(
                "proxy",
                format!(
                    "The proxy asks for a sign-in with Digest, which Simple Git Desktop has on Windows only (HTTP 407). {} was not \
                     contacted. Use a proxy that takes a user name and password with Basic.",
                    self.host
                ),
            );
        }
        if http && message == "server requires a sign-in with Digest that we do not support" {
            return refused(
                "sign-in",
                format!(
                    "{} asks for a sign-in with Digest (HTTP 401), which Simple Git Desktop has on Windows only, and offers none \
                     that it has here. If the server has SSH, or HTTPS with a token or a password sent with Basic, use that address.",
                    self.host
                ),
            );
        }
        // (before TLS began, so nothing was read from the server and nothing was sent to it: libgit2 patch 124)
        if http && message == "the proxy sent more than its answer" {
            return git_error(
                format!(
                    "fatal: unable to access '{}': the proxy sent something that does not belong there before the secure \
                     connection to {} began, so the connection was ended. Nothing was changed. Check the address of the \
                     proxy, or ask the people who run it.",
                    self.display_url, self.host
                ),
                128,
            );
        }
        if http && message.starts_with("proxy requires authentication") {
            return git_error(
                format!(
                    "fatal: unable to access '{}': the proxy asks for a kind of sign-in that Simple Git Desktop does not have \
                     here (HTTP 407).",
                    self.display_url
                ),
                128,
            );
        }
        if http
            && (message.starts_with("proxy authentication required")
                || message == "request failed with status code: 407")
        {
            return git_error(
                format!(
                    "fatal: unable to access '{}': the proxy asks for a sign-in, or did not accept the one in its address \
                     (HTTP 407). Set the user name and password in the address of the proxy.",
                    self.display_url
                ),
                128,
            );
        }
        // libgit2's http.c gives the code with every refusal. Its winhttp.c loses it when a request can't be set up, and when no
        // sign-in was found. The replays are counted for redirects too: they are about a sign-in only when one was asked for.
        let refused_without_a_code = match message.as_str() {
            "request failed with status code: 401" | "invalid authentication scheme" => http,
            "too many redirects or authentication replays" => http && self.state.http_tries.get() != 0,
            _ => ssh.as_ref().is_some_and(|(what, said)| {
                *what == "failed to authenticate SSH session" && said.contains("authentication")
            }),
        };
        if error.code() == git2::ErrorCode::Auth || refused_without_a_code {
            if !self.is_ssh() {
                let url = self.state.current_url.borrow().clone().unwrap_or_else(|| self.display_url.clone());
                // the server's last answer was a refusal: what was sent last was not accepted
                let sent_last = self.state.tried_http.borrow().last().cloned();
                if let Some(last) = &sent_last {
                    self.network().forget_sent(&url, last);
                }
                let need = NeedsSignIn {
                    place: self.usual_place(&url),
                    other_accounts: Vec::new(),
                    helper_not_used: None,
                    failure: None,
                    saved_refused: self.state.http_tries.get() != 0 && self.refused_one_is_saved(&url),
                    username_locked: self.state.address_user.borrow().is_some(),
                    password_allowed: false,
                    large_files: None,
                    header_kept_back: None,
                    url,
                    host: self.host.clone(),
                    username: self
                        .state
                        .tried_http
                        .borrow()
                        .last()
                        .map(|tried| tried.username.clone())
                        .or_else(|| self.state.address_user.borrow().clone()),
                    reason: if self.state.http_tries.get() == 0 {
                        SignInReason::NothingStored
                    } else {
                        SignInReason::Rejected
                    },
                };
                let asked = need.url.clone();
                return self.clone_question(need, &asked, None).into();
            }
            return git_error(format!("Permission denied: {} did not accept the sign-in ({message}).", self.host), 128);
        }
        // (a setting for packs, libgit2 patch 31: that has nothing to do with the address)
        if message.starts_with("configuration value '") {
            return git_error(format!("fatal: {message}"), 128);
        }
        // (nor have the references of this repository, libgit2 patch 123)
        if message.starts_with("the references cannot all be listed") {
            return git_error(format!("fatal: {message}"), 128);
        }
        if let Some(status) = http_status(&error) {
            let sent = self.state.tried_http.borrow().last().cloned();
            let user = sent.as_ref().map(|sent| sent.username.as_str());
            if let Some(words) = status_words(status, &self.host, user, self.has_own_authorization()) {
                let failure = format!("fatal: unable to access '{}': {words}", self.display_url);
                // A clone of the person's own, after a sign-in: maybe another account may read it.
                if let Some(sent) = &sent
                    && self.state.persons_clone.get()
                    && !self.has_own_authorization()
                {
                    return self.other_account_question(status, sent, failure);
                }
                return git_error(failure, 128);
            }
        }
        // (over SSH they are the server's own words)
        let words = if error.class() == git2::ErrorClass::Ssh { message } else { crate::config_value::said(&error) };
        git_error(format!("fatal: unable to access '{}': {words}", self.display_url), 128)
    }

    /// The question after a 404 or a 403 to a request that carried `sent`. The sign-in is not marked as refused: it is good
    /// for other repositories.
    fn other_account_question(&self, status: u16, sent: &StoredCredential, failure: String) -> anyhow::Error {
        let url = self.state.current_url.borrow().clone().unwrap_or_else(|| self.display_url.clone());
        let need = NeedsSignIn {
            saved_refused: self.is_saved(&url, sent),
            host: self.host.clone(),
            username: Some(sent.username.clone()),
            username_locked: self.state.address_user.borrow().is_some(),
            reason: if status == 404 { SignInReason::NotShown } else { SignInReason::NotAllowed },
            password_allowed: true,
            large_files: None,
            header_kept_back: None,
            place: self.usual_place(&url),
            other_accounts: Vec::new(),
            helper_not_used: None,
            failure: Some(failure),
            url: url.clone(),
        };
        self.clone_question(need, &url, Some(&sent.username)).into()
    }

    fn known_key_types(&self) -> Vec<String> {
        let Ok(entries) = read_known_hosts(&self.known_hosts_files()) else { return Vec::new() };
        match check_host_key(&entries, &self.lookup_name(&self.host), self.lookup_port(), "", &[]) {
            HostKeyCheck::Unknown(types) => types,
            _ => Vec::new(),
        }
    }
}

/// What libssh2 said (in small letters) after libgit2's own words, `<what>: <libssh2's>`. A message of the class SSH without
/// these words is what the server wrote to its error output, whatever it says.
fn libssh2_words(error: &GitError) -> Option<(&'static str, String)> {
    const WHAT: [&str; 7] = [
        "failed to authenticate SSH session",
        "failed to start SSH session",
        "failed to retrieve hostkey",
        "Failed to open SSH channel",
        "SSH could not execute request",
        "SSH could not read data",
        "SSH could not write data",
    ];
    if error.class() != git2::ErrorClass::Ssh {
        return None;
    }
    WHAT.iter().find_map(|what| {
        let said = error.message().strip_prefix(what)?.strip_prefix(": ")?;
        Some((*what, said.to_ascii_lowercase()))
    })
}

/// Why the repository that the objects come from could not give one while the pack was made: it has none, or no good copy of it
/// (libgit2 patch 31), or its pack was changed. A pack that was on its way then has no end, so nobody can have taken it.
pub(crate) fn unreadable_object(error: &GitError) -> Option<String> {
    if error.class() != git2::ErrorClass::Odb {
        return None;
    }
    let message = error.message();
    if message.ends_with(" is damaged, and there is no good copy of it")
        || (message.starts_with("the pack '") && message.ends_with("' changed while it was read"))
    {
        return Some(message.to_string());
    }
    // `object not found - no match for id (<id>)`
    let id = message.strip_prefix("object not found - ")?.strip_suffix(')')?.rsplit_once(" (")?.1;
    let is_id = !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_hexdigit());
    (error.code() == git2::ErrorCode::NotFound && is_id).then(|| format!("object {id} is missing"))
}

/// What to say when the answer to the request with a push, or to the small one before it, was a redirect. The answer was read, so
/// more is known than that the push may have arrived; what the server did with it is not said. Git does not follow it either
/// (exit code 1, `HTTP 301`).
pub(crate) fn redirect_of_a_push(error: &GitError) -> Option<String> {
    let message = error.message();
    let known =
        redirect_refused_in(message).map(|redirect| crate::config_value::shown_address(&anonymize_url(&redirect.to)));
    if known.is_none() && message != "unexpected redirect" {
        return None;
    }
    let (place, advice) = match &known {
        Some(to) => {
            let to = to.strip_suffix("/git-receive-pack").unwrap_or(to);
            (to, format!(" If you trust {to}, change the remote's address to it."))
        }
        None => ("another address", String::new()),
    };
    Some(format!(
        "The server sent the push to {place} and did not report taking it. Simple Git Desktop does not follow that, and nothing \
         was sent there.{advice}"
    ))
}

/// The `cannot redirect from '<from>' to '<to>'` of `git_net_url_apply_redirect` (libgit2, see third_party).
fn redirect_refused_in(message: &str) -> Option<RedirectRefused> {
    let rest = message.strip_prefix("cannot redirect from '")?;
    let (from, rest) = rest.split_once("' to '")?;
    let to = rest.split('\'').next()?;
    Some(RedirectRefused { from: from.to_string(), to: to.to_string() })
}

fn local_user(git: &Git) -> Read<Option<String>> {
    config_value::first_variable(git, &["USER", "USERNAME", "LOGNAME"])
}

impl Git {
    /// The certificate a TLS connection was refused with, as an error the workspace can show: used where a callback
    /// has the certificate (see `UntrustedCertificate`).
    pub(crate) fn untrusted_certificate_error(host: &str, port: u16, der: &[u8]) -> anyhow::Error {
        UntrustedCertificate { host: host.to_string(), port, fingerprint: fingerprint(der), der: der.to_vec() }.into()
    }

    /// Adds the host key of an `UnknownHostKey` error to its known_hosts file, after the person checked the
    /// fingerprint. Nothing else ever writes known_hosts, and a line is never replaced.
    pub fn trust_host_key(&self, key: &UnknownHostKey) -> std::io::Result<()> {
        if key.strict {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "StrictHostKeyChecking yes: the key has to be added to known_hosts by the person",
            ));
        }
        if key.key.is_empty() {
            self.network().approve_ssh_host(key); // the ssh program writes the file when the app says yes
            return Ok(());
        }
        let name = key.alias.as_deref().unwrap_or(&key.host);
        // an alias is written as it is, without a port (as OpenSSH looks it up)
        let port = if key.alias.is_some() { 22 } else { key.port };
        crate::network_ssh::append_known_host(&key.known_hosts_file, name, port, &key.key_type, &key.key)
    }
}

/// The part of an address libgit2 (1.9.8 and later) refused for a control character once decoded: "invalid url:
/// username contains control characters" (also password, host, port, path, query and fragment). Git connects with an
/// address whose user name is `%00` (it drops the empty name); the engine sends nothing, a known difference from Git
/// (docs/ARCHITECTURE.md).
fn control_characters_in(message: &str) -> Option<&'static str> {
    let part = message.strip_prefix("invalid url: ")?.strip_suffix(" contains control characters")?;
    Some(match part {
        "username" => "user name",
        "password" => "password",
        "host" => "host name",
        "port" => "port",
        "path" => "path",
        "query" => "query",
        "fragment" => "fragment",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_addresses_are_rewritten_with_the_settings() {
        let settings = SshSettings {
            host_name: Some("real.example.com".into()),
            user: Some("deploy".into()),
            port: Some(2222),
            ..Default::default()
        };
        let scp = parse_ssh_address("alias:owner/repo.git").unwrap();
        assert_eq!(rewrite_ssh_url(&scp, &settings).unwrap(), "[deploy@real.example.com:2222]:owner/repo.git");
        let scp_user = parse_ssh_address("me@alias:/srv/repo.git").unwrap();
        assert_eq!(rewrite_ssh_url(&scp_user, &settings).unwrap(), "ssh://me@real.example.com:2222/srv/repo.git");
        let url = parse_ssh_address("ssh://alias/owner/repo.git").unwrap();
        assert_eq!(rewrite_ssh_url(&url, &settings).unwrap(), "ssh://deploy@real.example.com:2222/owner/repo.git");
        let none = SshSettings::default();
        assert_eq!(rewrite_ssh_url(&scp, &none).unwrap(), "alias:owner/repo.git");
        let url_port = parse_ssh_address("ssh://git@h:2200/x").unwrap();
        assert_eq!(rewrite_ssh_url(&url_port, &settings).unwrap(), "ssh://git@real.example.com:2200/x");
    }

    /// The server is the one `Address` finds, and libgit2 gets it in a form that has one reading.
    #[test]
    fn the_built_in_ssh_connection_gets_a_plain_address() {
        let none = SshSettings::default();
        let made = |url: &str| parse_ssh_address(url).and_then(|address| rewrite_ssh_url(&address, &none));
        for (url, expected) in [
            ("ssh://h%2etest/a", "ssh://h.test/a"),
            ("ssh://[h.test]/a", "ssh://h.test/a"),
            ("ssh://[h.test:2222]/a", "ssh://h.test:2222/a"),
            ("ssh://[u@h.test]:2222/a", "ssh://u@h.test:2222/a"),
            ("[u@h.test:2222]:a", "[u@h.test:2222]:a"),
            ("[u@::1]:a", "u@[::1]:a"),
            ("ssh://u@[::1]/a", "ssh://u@[::1]/a"),
            ("ssh://u:s3cret@h.test:2222/a", "ssh://u@h.test:2222/a"),
            ("ssh://u:s3cret@[::1]:2222/a", "ssh://u@[::1]:2222/a"),
            ("ssh://u%40corp@h.test/a", "ssh://u%40corp@h.test/a"),
            ("ssh://CORP%5Cu@h.test/a", "ssh://CORP%5Cu@h.test/a"),
            ("ssh://x#@h.test/a", "ssh://x%23@h.test/a"),
            ("ssh://h.test:+22/a", "ssh://h.test/a"),
            ("ssh://h.test%2fb/a", "ssh://h.test/b/a"),
            ("u@h.test:a b", "u@h.test:a b"),
            ("u@h.test:~ann/a", "ssh://u@h.test/~ann/a"),
            ("ssh://h.test/a%20b%25c", "ssh://h.test/a b%c"),
            ("ssh://u@h.test/a?b#c", "u@h.test:/a?b#c"),
            ("ssh://u@h.test:2222/a%3Fb", "[u@h.test:2222]:/a?b"),
            ("ssh://h.test:2222/~ann/a#b", "[h.test:2222]:~ann/a#b"),
            ("[u@h.test:2222]:a%20b", "[u@h.test:2222]:a%20b"),
            ("ssh://CORP%5Cu@h.test/a?b", "CORP\\u@h.test:/a?b"),
            ("u@[::1]:a?b", "u@[::1]:a?b"),
        ] {
            assert_eq!(made(url).unwrap(), expected, "{url}");
        }
        for url in [
            "ssh://h.test:99999/a",
            "ssh://h.test:-1/a",
            "ssh://h.test:22x/a",
            "ssh://[fe80::1%25eth0]/a",
            "ssh://h.test%23x/a",
            "h!x:a",
            "a@b@h.test:a",
            "ssh://u%40corp@h.test/a?b",
            "ssh://[::1]:2222/a?b",
            "ssh://h.test/a%0Ab",
            "ssh://h.test/a%FFb",
        ] {
            let said = made(url).unwrap_err().to_string();
            assert!(said.contains("core.sshCommand") && !said.contains("h.test"), "{url}: {said}");
        }
        for url in ["ssh://-h/a", "-h:a", "ssh://-u:s3cret@h.test/a", "h.test:-a", "ssh://h.test"] {
            let said = made(url).unwrap_err().to_string();
            assert!(!said.contains("s3cret") && !said.contains("core.sshCommand"), "{url}: {said}");
        }
    }

    fn key_home(name: &str, keys: &[&str]) -> PathBuf {
        let home = std::env::temp_dir().join(format!("simplegit-keys-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        for key in keys {
            std::fs::write(home.join(".ssh").join(key), "key").unwrap();
        }
        home
    }

    fn private_of(method: &SshMethod) -> Option<&Path> {
        match method {
            SshMethod::Key { private, .. } => Some(private),
            SshMethod::Agent | SshMethod::AgentKey { .. } | SshMethod::AgentKeyOf { .. } => None,
        }
    }

    #[test]
    fn default_keys_are_tried_only_when_no_identity_file_is_configured() {
        let home = key_home("defaults", &["id_ed25519", "id_rsa", "work"]);
        let none = default_ssh_methods(None, Some(&home));
        assert_eq!(none.len(), 3, "the agent, then the two default keys");
        assert_eq!(none[0], SshMethod::Agent);
        assert_eq!(private_of(&none[1]), Some(home.join(".ssh").join("id_ed25519").as_path()));
        // an IdentityFile line: no default key, the configured one first, then the agent
        let configured = SshSettings {
            identity_files: vec![home.join(".ssh").join("work")],
            identity_configured: true,
            ..Default::default()
        };
        let methods = default_ssh_methods(Some(&configured), Some(&home));
        assert_eq!(methods.len(), 2);
        assert_eq!(private_of(&methods[0]), Some(home.join(".ssh").join("work").as_path()));
        assert_eq!(methods[1], SshMethod::Agent);
        // the configured file is missing: still no default key (OpenSSH tries none either)
        let missing = SshSettings {
            identity_files: vec![home.join(".ssh").join("absent")],
            identity_configured: true,
            ..Default::default()
        };
        assert_eq!(default_ssh_methods(Some(&missing), Some(&home)), vec![SshMethod::Agent]);
        // IdentitiesOnly: no agent
        let only = SshSettings { identities_only: true, ..configured.clone() };
        assert_eq!(default_ssh_methods(Some(&only), Some(&home)).len(), 1);
        // a public key file whose private half is in the agent: its key (not the whole agent) with IdentitiesOnly
        let public = home.join(".ssh").join("work-agent.pub");
        let only_public = SshSettings {
            identity_files: vec![public.clone()],
            identity_configured: true,
            identities_only: true,
            ..Default::default()
        };
        assert_eq!(
            default_ssh_methods(Some(&only_public), Some(&home)),
            vec![SshMethod::AgentKey { public: public.clone() }],
            "no agent, no default key"
        );
        let beside = SshSettings {
            identity_files: vec![home.join(".ssh").join("work.pub")],
            identity_configured: true,
            identities_only: true,
            ..Default::default()
        };
        let methods = default_ssh_methods(Some(&beside), Some(&home));
        assert_eq!(methods.len(), 1, "{methods:?}");
        assert_eq!(private_of(&methods[0]), Some(home.join(".ssh").join("work").as_path()));
        // without IdentitiesOnly: the matching key first, then the rest of the agent
        let loose = SshSettings { identities_only: false, ..only_public };
        assert_eq!(
            default_ssh_methods(Some(&loose), Some(&home)),
            vec![SshMethod::AgentKey { public }, SshMethod::Agent]
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    /// The https proxy's certificate is refused while the one of the server is still a question (it was shown on an earlier
    /// connection of the operation): the answer is about the proxy, and nobody is asked to trust anything for it.
    #[test]
    fn a_refused_certificate_of_the_proxy_is_never_a_question_about_the_server() {
        let git = engine();
        let config = git2::Config::new().unwrap();
        let cancel = Cancel::new();
        let link = Link::new(&git, &config, "https://git.example.test/r.git", None, &cancel).unwrap();
        *link.state.pending_certificate.borrow_mut() = Some(("git.example.test".to_string(), vec![1, 2, 3]));
        let error = |class, message: &str| GitError::new(git2::ErrorCode::Certificate, class, message);
        let of_the_proxy = link
            .map_error(error(git2::ErrorClass::Http, "the certificate of the proxy proxy.example.test is not valid"));
        assert!(crate::untrusted_certificate(&of_the_proxy).is_none(), "{of_the_proxy:#}");
        let said = format!("{of_the_proxy:#}");
        assert!(said.contains("the certificate of the proxy proxy.example.test"), "{said}");
        let of_the_server = link.map_error(error(git2::ErrorClass::Ssl, "the SSL certificate is invalid"));
        assert!(crate::untrusted_certificate(&of_the_server).is_some(), "{of_the_server:#}");
    }

    #[derive(Debug, Default)]
    struct Empty;

    impl crate::CredentialStore for Empty {
        fn find(&self, _: &str) -> Result<Option<StoredCredential>, String> {
            Ok(None)
        }

        fn names(&self, _: &str) -> Result<Vec<(String, String)>, String> {
            Ok(Vec::new())
        }

        fn read(&self, _: &str, _: &str) -> Result<Option<StoredCredential>, String> {
            Ok(None)
        }
    }

    fn engine() -> Git {
        let git = Git::native(Vec::new());
        git.set_credential_store(std::sync::Arc::new(Empty));
        git
    }

    /// R6 of the second recheck. A server that offers NTLM takes a name and password as well as the Windows account. Before
    /// anything was tried, the question about the account says so; after a password was refused, the account that was not
    /// chosen is not what is asked again.
    #[test]
    fn a_server_that_takes_a_password_and_the_windows_account_offers_both() {
        let url = "https://example.test/r.git";
        let git = engine();
        let both = CredentialType::USER_PASS_PLAINTEXT | CredentialType::DEFAULT;
        let config = git2::Config::new().unwrap();
        let cancel = Cancel::new();
        let link = Link::new(&git, &config, url, None, &cancel).unwrap();
        assert!(link.http_credentials(url, None, both).is_err());
        let needed = typed_sign_in(&link);
        assert_eq!(needed.reason, SignInReason::WindowsAccountNotApproved);
        assert!(needed.password_allowed, "the question can offer a name and password");
        // Negotiate alone takes no password
        let link = Link::new(&git, &config, url, None, &cancel).unwrap();
        assert!(link.http_credentials(url, None, CredentialType::DEFAULT).is_err());
        assert!(!typed_sign_in(&link).password_allowed);
        // a typed password is sent first, and once refused the question is for another one
        git.set_session_credential(url, "ann", "typed");
        let link = Link::new(&git, &config, url, None, &cancel).unwrap();
        assert!(link.http_credentials(url, None, both).is_ok());
        assert!(link.http_credentials(url, None, both).is_err());
        assert_eq!(typed_sign_in(&link).reason, SignInReason::Rejected);
    }

    /// A saved secret that cannot be read (it is not text) is no sign-in and no dead end: the question opens, and what the
    /// person then saves is found the next time, with the unreadable one still there.
    #[test]
    fn an_unreadable_saved_secret_leads_to_the_question_and_can_be_saved_again() {
        #[derive(Debug, Default)]
        struct Odd(Kept);

        impl crate::CredentialStore for Odd {
            fn writable(&self) -> bool {
                true
            }

            fn find(&self, service: &str) -> Result<Option<StoredCredential>, String> {
                if service == "https://example.test" { Err("not text".into()) } else { self.0.find(service) }
            }

            fn names(&self, prefix: &str) -> Result<Vec<(String, String)>, String> {
                self.0.names(prefix)
            }

            fn read(&self, service: &str, username: &str) -> Result<Option<StoredCredential>, String> {
                self.0.read(service, username)
            }

            fn save(&self, service: &str, credential: &StoredCredential) -> Result<(), String> {
                self.0.save(service, credential)
            }
        }

        let url = "https://example.test/r.git";
        let git = Git::native(Vec::new());
        git.set_credential_store(std::sync::Arc::new(Odd::default()));
        let config = git2::Config::new().unwrap();
        let cancel = Cancel::new();
        let password = CredentialType::USER_PASS_PLAINTEXT;
        let link = Link::new(&git, &config, url, None, &cancel).unwrap();
        assert!(link.http_credentials(url, None, password).is_err());
        assert_eq!(typed_sign_in(&link).reason, SignInReason::NothingStored);
        git.save_sign_in(url, "ann", "new").unwrap();
        let link = Link::new(&git, &config, url, None, &cancel).unwrap();
        assert!(link.http_credentials(url, None, password).is_ok(), "the saved sign-in is used");
    }

    /// A sign-in store in memory that can be written (no test touches a real one).
    #[derive(Debug, Default)]
    struct Kept {
        entries: std::sync::Mutex<Vec<(String, StoredCredential)>>,
    }

    impl crate::CredentialStore for Kept {
        fn writable(&self) -> bool {
            true
        }

        fn find(&self, service: &str) -> Result<Option<StoredCredential>, String> {
            Ok(self.entries.lock().unwrap().iter().find(|(known, _)| known == service).map(|(_, c)| c.clone()))
        }

        fn names(&self, prefix: &str) -> Result<Vec<(String, String)>, String> {
            let entries = self.entries.lock().unwrap();
            let fitting = entries.iter().filter(|(known, _)| known.starts_with(prefix));
            Ok(fitting.map(|(known, c)| (known.clone(), c.username.clone())).collect())
        }

        fn read(&self, service: &str, username: &str) -> Result<Option<StoredCredential>, String> {
            let entries = self.entries.lock().unwrap();
            Ok(entries.iter().find(|(known, c)| known == service && c.username == username).map(|(_, c)| c.clone()))
        }

        fn save(&self, service: &str, credential: &StoredCredential) -> Result<(), String> {
            let mut entries = self.entries.lock().unwrap();
            entries.retain(|(known, _)| known != service);
            entries.push((service.to_string(), credential.clone()));
            Ok(())
        }
    }

    fn account(user: &str, secret: &str) -> StoredCredential {
        StoredCredential { username: user.to_string(), secret: secret.to_string() }
    }

    /// R4 of the second recheck. "The operation succeeded" was taken for "the typed password was accepted": when the typed
    /// password was refused and a saved account then got in (the second of the two tries before the dialog), the refused
    /// password was saved over the old one. Only the sign-in the server accepted is saved.
    #[test]
    fn a_sign_in_another_account_got_in_with_is_not_taken_for_the_typed_one_that_was_refused() {
        let url = "https://example.test/r.git";
        let store = std::sync::Arc::new(Kept::default());
        store.entries.lock().unwrap().push(("https://bob@example.test".into(), account("bob", "pw-bob")));
        let git = Git::native(Vec::new());
        git.set_credential_store(store.clone());
        git.set_session_credential(url, "ann", "typed-and-refused");
        let config = git2::Config::new().unwrap();
        let cancel = Cancel::new();
        let link = Link::new(&git, &config, url, None, &cancel).unwrap();
        // the server refuses ann (the typed one, sent first) and lets bob (saved) in
        for _ in 0..2 {
            assert!(link.http_credentials(url, None, CredentialType::USER_PASS_PLAINTEXT).is_ok());
        }
        let sent: Vec<String> = link.state.tried_http.borrow().iter().map(|c| c.username.clone()).collect();
        assert_eq!(sent, ["ann", "bob"]);
        assert_eq!(git.save_session_sign_in(url, "ann", true).unwrap(), crate::SaveOutcome::NotAccepted);
        assert!(
            store.entries.lock().unwrap().iter().all(|(_, c)| c.username != "ann"),
            "the refused password was saved"
        );
        assert_eq!(git.rejected_sign_ins().len(), 1, "ann stays refused");
    }

    /// The typed sign-in that the server accepted is saved; one the server refused at the end of the operation is not,
    /// although the connection went on to another request.
    #[test]
    fn the_sign_in_the_server_accepted_is_saved_and_the_last_refused_one_is_not() {
        let url = "https://example.test/r.git";
        let store = std::sync::Arc::new(Kept::default());
        let git = Git::native(Vec::new());
        git.set_credential_store(store.clone());
        git.set_session_credential(url, "ann", "typed");
        let config = git2::Config::new().unwrap();
        let cancel = Cancel::new();
        let link = Link::new(&git, &config, url, None, &cancel).unwrap();
        assert!(link.http_credentials(url, None, CredentialType::USER_PASS_PLAINTEXT).is_ok());
        assert_eq!(git.save_session_sign_in(url, "ann", true).unwrap(), crate::SaveOutcome::Saved);
        assert_eq!(store.entries.lock().unwrap().len(), 1);
        // the server refused it on the next request and gave up: nothing is saved for a later attempt
        let git = Git::native(Vec::new());
        git.set_credential_store(std::sync::Arc::new(Kept::default()));
        git.set_session_credential(url, "ann", "typed");
        let link = Link::new(&git, &config, url, None, &cancel).unwrap();
        assert!(link.http_credentials(url, None, CredentialType::USER_PASS_PLAINTEXT).is_ok());
        let refused =
            link.map_error(git2::Error::new(git2::ErrorCode::Auth, git2::ErrorClass::Http, "authentication required"));
        assert!(crate::needs_sign_in(&refused).is_some());
        assert_eq!(git.save_session_sign_in(url, "ann", true).unwrap(), crate::SaveOutcome::NotAccepted);
    }

    /// The words of libgit2's OpenSSL client, which gives no code when the callback leaves the verdict to the system.
    #[test]
    fn a_certificate_refused_without_a_code_and_a_proxys_question_are_told_apart_from_other_failures() {
        let url = "https://example.test/r.git";
        let git = Git::native(Vec::new());
        let config = git2::Config::new().unwrap();
        let cancel = Cancel::new();
        let link = Link::new(&git, &config, url, None, &cancel).unwrap();
        *link.state.pending_certificate.borrow_mut() = Some(("example.test".to_string(), vec![1, 2, 3]));
        let ssl =
            |words: &str| link.map_error(git2::Error::new(git2::ErrorCode::GenericError, git2::ErrorClass::Ssl, words));
        assert!(crate::untrusted_certificate(&ssl("the SSL certificate is invalid")).is_some());
        assert!(crate::untrusted_certificate(&ssl("hostname does not match certificate")).is_some());
        assert!(crate::untrusted_certificate(&ssl("SSL error: unknown error")).is_none());
        let proxy = link.map_error(git2::Error::new(
            git2::ErrorCode::Auth,
            git2::ErrorClass::Http,
            "proxy authentication required but no callback set",
        ));
        assert!(crate::needs_sign_in(&proxy).is_none() && format!("{proxy:#}").contains("407"), "{proxy:#}");
    }

    /// The words of libgit2's WinHTTP client, when every connection that it was offered belongs to another operation.
    #[test]
    fn a_request_without_a_connection_of_its_own_says_that_it_was_not_sent() {
        let git = Git::native(Vec::new());
        let config = git2::Config::new().unwrap();
        let cancel = Cancel::new();
        let link = Link::new(&git, &config, "https://example.test:8443/r.git", None, &cancel).unwrap();
        let words = "the connections were taken by other operations";
        let error = link.map_error(git2::Error::new(git2::ErrorCode::GenericError, git2::ErrorClass::Http, words));
        let wanted =
            "The connections to example.test were taken by other operations, so this request was not sent. Try again.";
        assert_eq!(format!("{error:#}"), wanted);
    }

    /// An address, a redirect's target and a server's own text can hold any word this function looks for.
    #[test]
    fn a_word_in_an_address_or_in_a_servers_text_decides_nothing() {
        use git2::ErrorClass::{Http, Net, Ssh};
        use git2::ErrorCode::GenericError;
        let git = Git::native(Vec::new());
        let config = git2::Config::new().unwrap();
        let cancel = Cancel::new();
        let words = [
            "401",
            "407",
            "authentication",
            "invalid authentication scheme",
            "request failed with status code: 401",
            "proxy authentication required",
            "proxy requires authentication",
            "the certificate of the proxy x",
            "the SSL certificate is invalid",
            "hostname does not match certificate",
            "timed out",
            "timeout",
            "connection refused",
            "wrong passphrase",
            "unable to extract public key",
            "unable to exchange encryption keys",
            "cannot redirect from 'a' to 'b'",
            "invalid url: path contains control characters",
            "failed to parse tree: duplicate entries - a",
        ];
        for url in ["https://example.test/r.git", "ssh://git@example.test/r.git"] {
            for word in words {
                let link = Link::new(&git, &config, url, None, &cancel).unwrap();
                *link.state.pending_certificate.borrow_mut() = Some(("example.test".to_string(), vec![1]));
                *link.state.last_key.borrow_mut() = Some((PathBuf::from("key"), true));
                link.state.http_tries.set(1);
                let asked = format!(
                    "unable to update url base from redirection: asked for: https://example.test/{word}/info/refs, \
                     redirect: https://example.test/{word}"
                );
                let mut cases = vec![
                    (GenericError, Net, asked),
                    (GenericError, Net, format!("remote error: {word}")),
                    (GenericError, Http, format!("invalid content-type: '{word}'")),
                    (GenericError, Net, format!("failed to resolve address for {word}: unknown")),
                ];
                if url.starts_with("ssh:") {
                    // the server's error output is the whole message
                    cases.push((GenericError, Ssh, word.to_string()));
                    cases.push((GenericError, Ssh, format!("fatal: {word}")));
                }
                for (code, class, message) in cases {
                    let error = link.map_error(git2::Error::new(code, class, &message));
                    assert_eq!(
                        format!("{error:#}"),
                        format!("fatal: unable to access '{}': {message}", url.replacen("git@", "", 1)),
                        "{class:?}"
                    );
                }
            }
        }
    }

    /// The refusals themselves, with the codes and words of libgit2's http.c, winhttp.c and ssh_libssh2.c.
    #[test]
    fn a_refused_sign_in_is_still_known() {
        use git2::ErrorClass::{Http, Net, Ssh};
        use git2::ErrorCode::{Auth, GenericError};
        let git = Git::native(Vec::new());
        let config = git2::Config::new().unwrap();
        let cancel = Cancel::new();
        let link = |url| Link::new(&git, &config, url, None, &cancel).unwrap();
        let http = link("https://example.test/r.git");
        for (code, message) in [
            (Auth, "remote authentication required but no callback set"),
            (Auth, "server requires authentication that we do not support"),
            (Auth, "unexpected authentication failure"),
            (GenericError, "request failed with status code: 401"),
            (GenericError, "invalid authentication scheme"),
        ] {
            let error = http.map_error(git2::Error::new(code, Http, message));
            assert!(crate::needs_sign_in(&error).is_some(), "{message}: {error:#}");
        }
        // redirects in a circle, and refused sign-ins, end in the same words
        let replays = || git2::Error::new(GenericError, Http, "too many redirects or authentication replays");
        assert!(crate::needs_sign_in(&http.map_error(replays())).is_none());
        http.state.http_tries.set(2);
        assert!(crate::needs_sign_in(&http.map_error(replays())).is_some());
        for message in [
            "proxy authentication required but no callback set",
            "proxy requires authentication that we do not support",
            "request failed with status code: 407",
        ] {
            let error = http.map_error(git2::Error::new(Auth, Http, message));
            assert!(crate::needs_sign_in(&error).is_none(), "{message}");
            assert!(format!("{error:#}").contains("the proxy asks"), "{message}: {error:#}");
        }
        let ssh = link("ssh://git@example.test/r.git");
        let said = |class, message: &str| ssh.map_error(git2::Error::new(GenericError, class, message));
        let refused = said(Ssh, "failed to authenticate SSH session: Authentication failed (publickey)");
        assert!(format!("{refused:#}").starts_with("Permission denied: "), "{refused:#}");
        for (class, message) in [
            (Ssh, "failed to start SSH session: Timed out waiting for the banner"),
            (Net, "failed to connect to example.test: Operation timed out"),
            (Net, "could not read from socket: timed out"),
        ] {
            assert!(crate::timed_out(&said(class, message)).is_some(), "{message}");
        }
        let keys = said(Ssh, "failed to start SSH session: Unable to exchange encryption keys");
        assert!(crate::network_refused(&keys).is_some(), "{keys:#}");
        *ssh.state.last_key.borrow_mut() = Some((PathBuf::from("key"), true));
        let words = "Unable to extract public key from private key file: Wrong passphrase or invalid/unrecognized key";
        let phrase = said(Ssh, &format!("failed to authenticate SSH session: {words}"));
        assert!(crate::needs_passphrase(&phrase).is_some_and(|needed| needed.rejected), "{phrase:#}");
    }

    fn typed_sign_in(link: &Link<'_>) -> NeedsSignIn {
        let error = link.state.error.borrow_mut().take().expect("a typed error");
        crate::needs_sign_in(&error).expect("a sign-in error").clone()
    }

    /// N3 of the recheck. The sign-in belongs to the address the connection has now (a redirect from http to https
    /// changes the scheme), not to the one the person typed: it is asked about, found and saved under that one.
    #[test]
    fn a_sign_in_belongs_to_the_address_the_connection_has_now() {
        let git = engine();
        let cancel = Cancel::new();
        let config = git2::Config::new().unwrap();
        let link = Link::new(&git, &config, "http://example.test/r.git", None, &cancel).unwrap();
        // what libgit2 asks about after the server sent the connection to https
        let asked = link.http_credentials("https://example.test/r.git", None, CredentialType::USER_PASS_PLAINTEXT);
        assert!(asked.is_err());
        let needed = typed_sign_in(&link);
        assert_eq!(needed.url, "https://example.test/r.git", "the typed address is not the one to file it under");
        assert_eq!(needed.host, "example.test");

        // a sign-in for the plain address is not offered over the encrypted one, and the other way round
        let git = engine();
        git.set_session_credential("http://example.test/r.git", "ann", "typed-for-http");
        let link = Link::new(&git, &config, "https://example.test/r.git", None, &cancel).unwrap();
        assert!(
            link.http_credentials("https://example.test/r.git", None, CredentialType::USER_PASS_PLAINTEXT).is_err()
        );
        git.set_session_credential("https://example.test/r.git", "ann", "typed-for-https");
        let link = Link::new(&git, &config, "https://example.test/r.git", None, &cancel).unwrap();
        assert!(link.http_credentials("https://example.test/r.git", None, CredentialType::USER_PASS_PLAINTEXT).is_ok());
        let link = Link::new(&git, &config, "http://example.test/r.git", None, &cancel).unwrap();
        assert!(link.http_credentials("http://example.test/r.git", None, CredentialType::USER_PASS_PLAINTEXT).is_ok());
        let sent = link.state.tried_http.borrow().clone();
        assert_eq!(sent[0].secret, "typed-for-http", "never the one typed for https");
    }

    /// An `http` address that the server sends to `https`: what was typed for the repository is found on the next connection,
    /// which is sent on in the same way, and is never sent before that.
    #[test]
    fn a_sign_in_of_one_repository_goes_along_when_the_server_sends_http_to_https() {
        let (typed, now) = ("http://host.example/a.git", "https://host.example/a.git");
        let basic = CredentialType::USER_PASS_PLAINTEXT;
        let config = git2::Config::new().unwrap();
        let cancel = Cancel::new();
        for (exclusive, clones) in [(false, true), (true, false)] {
            let git = engine();
            let connect = || {
                let link = Link::new(&git, &config, typed, None, &cancel).unwrap();
                let key = crate::network_sign_in_scope::repository_key(typed).unwrap();
                link.signs_in_for(Scope { keys: vec![key], exclusive, ..Scope::default() });
                if clones {
                    link.is_the_persons_clone(false);
                }
                link
            };
            let link = connect();
            assert!(link.http_credentials(now, None, basic).is_err());
            let need = typed_sign_in(&link);
            match &need.place {
                SignInPlace::Choice { repository, .. } if clones => assert_eq!(repository, now),
                SignInPlace::Repository { repository } if exclusive => assert_eq!(repository, now),
                place => panic!("{place:?}"),
            }
            git.choose_sign_in(&need, "bob", "typed-for-https", clones);
            let link = connect();
            assert!(link.http_credentials(typed, None, basic).is_err(), "sent without encryption");
            let link = connect();
            assert!(link.http_credentials(now, None, basic).is_ok(), "asked again and again");
            assert_eq!(link.state.tried_http.borrow()[0].username, "bob");
        }
    }

    /// Where the helpers are off the store is not asked, also on a connection that no repository has said anything about.
    #[test]
    fn a_connection_without_a_repository_follows_the_helpers_too() {
        let url = "https://example.test/r.git";
        let git = engine();
        git.set_session_credential(url, "ann", "typed-for-the-server");
        let cancel = Cancel::new();
        let sandbox = crate::index_tests::common::Sandbox::new("conn_helpers");
        let repo = sandbox.init("repo");
        for off in [false, true] {
            if off {
                crate::index_tests::common::run(&repo, &["config", "credential.helper", ""]);
            }
            let config = git2::Repository::open(&repo).unwrap().config().unwrap().snapshot().unwrap();
            let link = Link::new(&git, &config, url, None, &cancel).unwrap();
            let answer = link.http_credentials(url, None, CredentialType::USER_PASS_PLAINTEXT);
            assert_eq!(answer.is_err(), off);
            if off {
                let need = typed_sign_in(&link);
                assert!(matches!(&need.place, SignInPlace::NotSaved { clone: false, .. }), "{:?}", need.place);
            }
        }
    }

    /// An address that names the user allows that account only: the dialog must not offer another name (a saved
    /// sign-in of any other name is never tried for that address, so the person would be asked for ever).
    #[test]
    fn an_address_that_names_the_user_locks_the_user_name() {
        let git = engine();
        let cancel = Cancel::new();
        let config = git2::Config::new().unwrap();
        let link = Link::new(&git, &config, "https://ann@example.test/r.git", None, &cancel).unwrap();
        let asked =
            link.http_credentials("https://ann@example.test/r.git", Some("ann"), CredentialType::USER_PASS_PLAINTEXT);
        assert!(asked.is_err());
        let needed = typed_sign_in(&link);
        assert_eq!((needed.username.as_deref(), needed.username_locked), (Some("ann"), true));
        assert_eq!(needed.url, "https://example.test/r.git", "the user name is not part of the shown address");
        let link = Link::new(&git, &config, "https://example.test/r.git", None, &cancel).unwrap();
        assert!(
            link.http_credentials("https://example.test/r.git", None, CredentialType::USER_PASS_PLAINTEXT).is_err()
        );
        let needed = typed_sign_in(&link);
        assert_eq!((needed.username, needed.username_locked), (None, false));
    }

    /// N4 of the recheck. OpenSSH looks a `HostKeyAlias` up as it is; a port is part of the name only without one.
    #[test]
    fn a_host_key_alias_is_looked_up_without_the_port() {
        let git = engine();
        let cancel = Cancel::new();
        let config = git2::Config::new().unwrap();
        let mut link = Link::new(&git, &config, "http://example.test/r.git", None, &cancel).unwrap();
        link.port = 2222;
        assert_eq!(link.lookup_port(), 2222);
        link.ssh = Some(SshSettings { host_key_alias: Some("alias.example".into()), ..Default::default() });
        assert_eq!(link.lookup_port(), 22);
        assert_eq!(link.lookup_name("host"), "alias.example");
    }

    /// A key that needs a passphrase is not asked about while the agent may hold it: the agent is tried first, and the
    /// question comes back only when the agent did not get in. Nothing else is tried after that key.
    #[test]
    fn the_agent_is_tried_before_the_passphrase_of_a_key_is_asked() {
        let home = key_home("agent-first", &[]);
        let key = home.join(".ssh").join("work");
        std::fs::write(&key, "Proc-Type: 4,ENCRYPTED\n-----BEGIN RSA PRIVATE KEY-----\nAAAA\n").unwrap();
        let other = home.join(".ssh").join("other");
        std::fs::write(&other, "-----BEGIN RSA PRIVATE KEY-----\nAAAA\n").unwrap();
        let git = engine();
        let cancel = Cancel::new();
        let config = git2::Config::new().unwrap();
        let link = Link::new(&git, &config, "http://example.test/r.git", None, &cancel).unwrap();
        let key_method = SshMethod::Key { private: key.clone(), public: None };
        let other_method = SshMethod::Key { private: other, public: None };
        *link.state.methods.borrow_mut() = Some(vec![key_method.clone(), other_method, SshMethod::Agent]);
        // the first try is the agent, not a question and not the other key
        assert!(link.ssh_credentials(Some("git"), CredentialType::SSH_KEY).is_ok());
        assert!(link.state.error.borrow().is_none());
        // the agent was refused: now the question about the key
        assert!(link.ssh_credentials(Some("git"), CredentialType::SSH_KEY).is_err());
        let error = link.state.error.borrow_mut().take().unwrap();
        assert_eq!(crate::needs_passphrase(&error).unwrap().key_path, key);
        // with no agent behind the key, the question comes at once
        let link = Link::new(&git, &config, "http://example.test/r.git", None, &cancel).unwrap();
        *link.state.methods.borrow_mut() = Some(vec![key_method]);
        assert!(link.ssh_credentials(Some("git"), CredentialType::SSH_KEY).is_err());
        let error = link.state.error.borrow_mut().take().unwrap();
        assert_eq!(crate::needs_passphrase(&error).unwrap().key_path, key);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// `IdentityFile key.pub` names a public key whose private half is in the agent: it is not a private key file. The
    /// agent's key with that public half is offered, in the order of the IdentityFile lines; with `IdentitiesOnly yes`
    /// nothing else of the agent is.
    #[test]
    fn an_identity_file_that_is_a_public_key_means_that_key_of_the_agent() {
        let home = key_home("public", &["a.pub", "b.pub", "with_private", "with_private.pub", "bare.pub", "plain"]);
        let ssh = home.join(".ssh");
        let settings = |files: Vec<PathBuf>, only: bool| SshSettings {
            identity_files: files,
            identity_configured: true,
            identities_only: only,
            ..Default::default()
        };
        // two agent keys and a key file, in the order of the lines; IdentitiesOnly offers just those
        let lines = vec![ssh.join("b.pub"), ssh.join("plain"), ssh.join("a.pub")];
        assert_eq!(
            default_ssh_methods(Some(&settings(lines.clone(), true)), Some(&home)),
            vec![
                SshMethod::AgentKey { public: ssh.join("b.pub") },
                SshMethod::Key { private: ssh.join("plain"), public: None },
                SshMethod::AgentKey { public: ssh.join("a.pub") },
            ]
        );
        // without IdentitiesOnly the rest of the agent follows
        let loose = default_ssh_methods(Some(&settings(lines, false)), Some(&home));
        assert_eq!(loose.len(), 4);
        assert_eq!(loose[3], SshMethod::Agent);
        assert_eq!(loose[0], SshMethod::AgentKey { public: ssh.join("b.pub") });
        // `IdentityFile bare` with only bare.pub beside it (OpenSSH matches the agent's key then)
        let named = default_ssh_methods(Some(&settings(vec![ssh.join("bare")], true)), Some(&home));
        assert_eq!(named, vec![SshMethod::AgentKey { public: ssh.join("bare.pub") }]);
        // with the private file beside the public one: that file
        let both = default_ssh_methods(Some(&settings(vec![ssh.join("with_private.pub")], true)), Some(&home));
        assert_eq!(both.len(), 1, "{both:?}");
        assert_eq!(private_of(&both[0]), Some(ssh.join("with_private").as_path()));
        // a public key file that cannot be read or parsed is refused by name, and the agent is not offered instead
        let git = engine();
        let cancel = Cancel::new();
        let config = git2::Config::new().unwrap();
        let link = Link::new(&git, &config, "ssh://git@example.test/r.git", None, &cancel).unwrap();
        *link.state.methods.borrow_mut() =
            Some(vec![SshMethod::AgentKey { public: ssh.join("a.pub") }, SshMethod::Agent]);
        assert!(link.ssh_credentials(Some("git"), CredentialType::SSH_KEY).is_err());
        let error = link.state.error.borrow_mut().take().unwrap();
        let refusal = crate::network_refused(&error).expect("refused by name");
        assert_eq!(refusal.setting, "IdentityFile");
        assert!(refusal.message.contains("a.pub") && refusal.message.contains("does not hold"), "{}", refusal.message);
        assert_eq!(link.state.ssh_next.get(), 1, "the whole agent was not tried after it");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// The agent is asked for the key the file names: the second field of a public key file, checked against the key
    /// type it names (a certificate or a damaged key is not offered under another name).
    #[test]
    fn a_public_key_file_is_read_into_what_the_agent_matches() {
        use base64::Engine as _;
        let dir = std::env::temp_dir().join(format!("simplegit-pubkey-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut blob = Vec::new();
        for part in [b"ssh-ed25519".as_slice(), &[7u8; 32]] {
            blob.extend((part.len() as u32).to_be_bytes());
            blob.extend(part);
        }
        let text = base64::engine::general_purpose::STANDARD.encode(&blob);
        let good = dir.join("good.pub");
        std::fs::write(&good, format!("# a comment\nssh-ed25519 {text} ann@example.com\n")).unwrap();
        assert_eq!(agent_key_of_public_file(&good), Ok(text.clone()));
        let problem = |name: &str, content: &str| {
            let path = dir.join(name);
            std::fs::write(&path, content).unwrap();
            let message = agent_key_of_public_file(&path).unwrap_err();
            assert!(message.contains(name), "the file is named: {message}");
            message
        };
        assert!(problem("empty.pub", "\n# nothing\n").contains("empty"));
        assert!(problem("short.pub", "ssh-ed25519\n").contains("key type and a key"));
        assert!(problem("base.pub", "ssh-ed25519 !!!!\n").contains("base64"));
        assert!(problem("kind.pub", &format!("ssh-rsa {text} x\n")).contains("not a ssh-rsa key"));
        let message = agent_key_of_public_file(&dir.join("absent.pub")).unwrap_err();
        assert!(message.contains("absent.pub") && message.contains("cannot be read"), "{message}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_refused_redirect_is_read_from_libgit2s_message() {
        let found = redirect_refused_in(
            "cannot redirect from 'http://127.0.0.1:8080' to 'https://other.example.com/a.git/info/refs'",
        )
        .unwrap();
        assert_eq!(found.from, "http://127.0.0.1:8080");
        assert_eq!(found.to, "https://other.example.com/a.git/info/refs");
        assert!(redirect_refused_in("failed to receive response").is_none());
    }

    #[test]
    fn passwords_are_left_out_of_displayed_addresses() {
        assert_eq!(anonymize_url("https://user:secret@example.com/r.git"), "https://example.com/r.git");
        assert_eq!(anonymize_url("https://user@example.com/r.git"), "https://example.com/r.git");
        // what Git 2.56.1 writes to FETCH_HEAD for each
        for (address, shown) in [
            ("ssh://git@example.com/r.git", "ssh://example.com/r.git"),
            ("ssh://git:secret@example.com:22/r.git", "ssh://example.com:22/r.git"),
            ("git@example.com:r.git", "example.com:r.git"),
            ("git@example.com:/a/r.git", "example.com:/a/r.git"),
            ("git@[::1]:/a/r.git", "[::1]:/a/r.git"),
            ("ssh://git@[::1]/a/r.git", "ssh://[::1]/a/r.git"),
            ("file://x@y/a/r.git", "file://y/a/r.git"),
            ("example.com:r.git", "example.com:r.git"),
            ("https://example.com/a@b/r.git", "https://example.com/a@b/r.git"),
            ("/a/b@c:d/r.git", "/a/b@c:d/r.git"),
            ("../a@b", "../a@b"),
            ("a@b", "a@b"),
            // (Git leaves half of the bracket, and an encoded user)
            ("ssh://[git@example.com]:22/a", "ssh://[example.com]:22/a"),
            ("[git@example.com:22]:a", "[example.com:22]:a"),
            ("ssh://git:secret%40example.com/a", "ssh://example.com/a"),
            ("a@b@example.com:r.git", "example.com:r.git"),
            // (no server for ssh here, but it can be a password)
            ("git:secret@example.com:r.git", "example.com:r.git"),
        ] {
            assert_eq!(anonymize_url(address), shown);
        }
        // (not as Git, which shows `ss@example.com`)
        assert_eq!(anonymize_url("https://user:secret@pa@ss@example.com/r.git"), "https://example.com/r.git");
    }
}
