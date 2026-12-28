//! The one file that talks to the network engine for sign-in: it turns the engine's typed errors into
//! `SignInRequest`s and gives the person's answers back. Everything else in the sign-in flow goes through
//! `SignInEngine` and knows no engine type, so a change in the engine's API touches this file only.

use sgd_core::{Git, SaveOutcome, SignInPlace, SignInReason};

use super::engine::SignInEngine;
use super::request::{
    CertificatePrompt, CredentialsExtras, CredentialsPlace, CredentialsPrompt, CredentialsReason, EngineToken,
    HostKeyChangedPrompt, LargeFilesServer, PassphrasePrompt, RedirectPrompt, SignInAnswer, SignInRequest,
    SshQuestionPrompt, UnknownHostPrompt, WindowsAccountPrompt,
};

/// The built-in engine of one `Git` (its sign-in state is shared by every clone of that value).
pub struct CoreEngine {
    git: Git,
}

impl CoreEngine {
    pub fn new(git: Git) -> Self {
        CoreEngine { git }
    }
}

/// A new engine for `git`, as the app hands out to the flow.
pub fn engine_for(git: &Git) -> std::sync::Arc<dyn SignInEngine> {
    std::sync::Arc::new(CoreEngine::new(git.clone()))
}

/// Gives the engine the servers the person approved for the Windows account in an earlier run (call at start). Each is
/// an origin (`https://host[:port]`); a row that is not one (a bare host name) approves nothing.
pub fn restore_windows_accounts(git: &Git, origins: &[String]) {
    git.set_approved_windows_sign_ins(origins.iter().cloned());
}

/// Gives the engine the certificates the person trusted in an earlier run (call at start): only by exact host, port and
/// full SHA-256 fingerprint; a row that does not parse is ignored.
pub fn restore_trusted_certificates(git: &Git, servers: &[crate::settings::TrustedServer]) {
    git.set_trusted_certificate_fingerprints(
        servers.iter().map(|server| (server.host.clone(), server.port, server.fingerprint.clone())),
    );
}

fn credentials_prompt(need: &sgd_core::NeedsSignIn, reason: CredentialsReason) -> CredentialsPrompt {
    CredentialsPrompt {
        url: need.url.clone(),
        host: need.host.clone(),
        username: need.username.clone(),
        reason,
        saved_refused: need.saved_refused,
        username_locked: need.username_locked,
        large_files: need.large_files.map(|which| match which {
            sgd_core::LargeFiles::Expected => LargeFilesServer::Expected,
            sgd_core::LargeFiles::OfAnSshRemote => LargeFilesServer::OverHttpsForSsh,
            sgd_core::LargeFiles::AskedByTheRepository => LargeFilesServer::NamedByRepository,
        }),
        header_kept_back: need.header_kept_back.clone(),
        extras: CredentialsExtras {
            place: match &need.place {
                SignInPlace::Server => CredentialsPlace::Server,
                SignInPlace::Choice { repository, fixed, offered } => {
                    CredentialsPlace::Choice { repository: repository.clone(), fixed: *fixed, offered: *offered }
                }
                SignInPlace::Repository { repository } => {
                    CredentialsPlace::Repository { repository: repository.clone() }
                }
                SignInPlace::NotSaved { repository, .. } => {
                    CredentialsPlace::NotSaved { repository: repository.clone() }
                }
            },
            other_accounts: need.other_accounts.clone(),
            helper_note: need.helper_not_used.clone(),
            failure: need.failure.clone(),
            in_a_clone: matches!(need.place, SignInPlace::Choice { .. } | SignInPlace::NotSaved { clone: true, .. })
                || need.failure.is_some(),
            need: Some(EngineToken::new(need.clone())),
        },
    }
}

/// The engine's question of a prompt, when the engine asked it.
fn asked(prompt: &CredentialsPrompt) -> Option<&sgd_core::NeedsSignIn> {
    prompt.extras.need.as_ref().and_then(EngineToken::get)
}

impl SignInEngine for CoreEngine {
    fn classify(&self, error: &anyhow::Error) -> Option<SignInRequest> {
        if let Some(need) = sgd_core::needs_sign_in(error) {
            return Some(match need.reason {
                SignInReason::WindowsAccountNotApproved => SignInRequest::WindowsAccount(WindowsAccountPrompt {
                    host: need.host.clone(),
                    origin: sgd_core::origin_of(&need.url).unwrap_or_else(|| format!("https://{}", need.host)),
                    password: need.password_allowed.then(|| credentials_prompt(need, CredentialsReason::NothingStored)),
                }),
                reason => SignInRequest::Credentials(credentials_prompt(
                    need,
                    match reason {
                        SignInReason::Rejected => CredentialsReason::Rejected,
                        SignInReason::NotShown => CredentialsReason::NotShown,
                        SignInReason::NotAllowed => CredentialsReason::NotAllowed,
                        _ => CredentialsReason::NothingStored,
                    },
                )),
            });
        }
        if let Some(need) = sgd_core::needs_passphrase(error) {
            return Some(SignInRequest::Passphrase(PassphrasePrompt {
                key_path: need.key_path.clone(),
                rejected: need.rejected,
                signing: need.purpose == sgd_core::SshPurpose::Sign,
            }));
        }
        if let Some(question) = sgd_core::ssh_question(error) {
            return Some(SignInRequest::SshQuestion(SshQuestionPrompt {
                host: question.host.clone(),
                port: question.port,
                password: match &question.kind {
                    sgd_core::SshQuestionKind::Password { user, host } => Some((user.clone(), host.clone())),
                    sgd_core::SshQuestionKind::Other => None,
                },
                text: question.text.clone(),
                rejected: question.rejected,
                token: EngineToken::new(question.clone()),
            }));
        }
        if let Some(key) = sgd_core::unknown_host_key(error) {
            return Some(SignInRequest::UnknownHostKey(UnknownHostPrompt {
                host: key.host.clone(),
                port: key.port,
                key_type: key.key_type.clone(),
                fingerprint: key.fingerprint.clone(),
                known_key_types: key.known_key_types.clone(),
                known_hosts_file: key.known_hosts_file.clone(),
                alias: key.alias.clone(),
                strict: key.strict,
                token: EngineToken::new(key.clone()),
            }));
        }
        if let Some(changed) = sgd_core::host_key_changed(error) {
            return Some(SignInRequest::HostKeyChanged(HostKeyChangedPrompt {
                host: changed.host.clone(),
                port: changed.port,
                key_type: changed.key_type.clone(),
                fingerprint: changed.fingerprint.clone(),
                known_fingerprints: changed.known_fingerprints.clone(),
                revoked: changed.revoked,
                known_hosts_file: None,
            }));
        }
        if let Some(certificate) = sgd_core::untrusted_certificate(error) {
            return Some(SignInRequest::Certificate(CertificatePrompt {
                host: certificate.host.clone(),
                port: Some(certificate.port),
                fingerprint: certificate.fingerprint.clone(),
                replaces: None,
                token: EngineToken::new(certificate.clone()),
            }));
        }
        if let Some(redirect) = sgd_core::redirect_refused(error) {
            return Some(SignInRequest::RedirectRefused(RedirectPrompt {
                from: redirect.from.clone(),
                to: redirect.to.clone(),
            }));
        }
        // A certificate that changed during the operation, a timeout and a hook that failed are ordinary failures: the
        // caller shows their text.
        None
    }

    fn can_save_credentials(&self) -> bool {
        self.git.can_save_sign_ins()
    }

    fn apply(&self, request: &SignInRequest, answer: SignInAnswer) -> anyhow::Result<Option<String>> {
        match (request, answer) {
            (SignInRequest::UnknownHostKey(prompt), SignInAnswer::TrustHostKey) => {
                let key = prompt
                    .token
                    .get::<sgd_core::UnknownHostKey>()
                    .ok_or_else(|| anyhow::anyhow!("The server's key is no longer known."))?;
                self.git.trust_host_key(key)?;
                Ok(None)
            }
            (SignInRequest::Passphrase(prompt), SignInAnswer::Passphrase(secret)) => {
                if prompt.signing {
                    self.git.set_signing_passphrase(&prompt.key_path, Some(secret.expose()));
                } else {
                    self.git.set_ssh_passphrase(&prompt.key_path, Some(secret.expose()));
                }
                Ok(None)
            }
            (SignInRequest::SshQuestion(prompt), SignInAnswer::SshAnswer(secret)) => {
                let question = prompt
                    .token
                    .get::<sgd_core::SshQuestion>()
                    .ok_or_else(|| anyhow::anyhow!("The question is no longer known."))?;
                self.git.answer_ssh_question_with(question, secret.expose());
                Ok(None)
            }
            (SignInRequest::Credentials(prompt), SignInAnswer::Credentials { username, secret, only_here, .. }) => {
                // In memory only: saving waits until the server accepted it (`save_accepted`).
                match asked(prompt) {
                    Some(need) => self.git.choose_sign_in(need, &username, secret.expose(), only_here),
                    None => self.git.set_session_credential(&prompt.url, &username, secret.expose()),
                }
                Ok(None)
            }
            (SignInRequest::WindowsAccount(prompt), SignInAnswer::ApproveWindowsAccount) => {
                if !self.git.approve_windows_sign_in(&prompt.origin) {
                    anyhow::bail!("{} is not an address that can be approved.", prompt.origin);
                }
                Ok(None)
            }
            (SignInRequest::Certificate(prompt), SignInAnswer::TrustCertificate) => {
                let certificate = prompt
                    .token
                    .get::<sgd_core::UntrustedCertificate>()
                    .ok_or_else(|| anyhow::anyhow!("The server's certificate is no longer known."))?;
                self.git.trust_certificate(&certificate.host, certificate.port, &certificate.der);
                Ok(None)
            }
            _ => anyhow::bail!("That answer does not fit the question."),
        }
    }

    fn save_accepted(
        &self,
        prompt: &CredentialsPrompt,
        username: &str,
        save: bool,
        operation_succeeded: bool,
    ) -> anyhow::Result<Option<String>> {
        let outcome = match asked(prompt) {
            Some(need) => self.git.finish_chosen_sign_in(need, username, save, operation_succeeded)?,
            None if save => self.git.save_session_sign_in(&prompt.url, username, operation_succeeded)?,
            None => SaveOutcome::NotAsked,
        };
        Ok(match outcome {
            SaveOutcome::Saved | SaveOutcome::NotAsked => None,
            SaveOutcome::NotFinished => {
                Some("The sign-in was not saved, because the clone did not finish.".to_string())
            }
            SaveOutcome::KeptForSession => {
                Some("No password store is available here. Your sign-in is kept until the app closes.".to_string())
            }
            SaveOutcome::NotAccepted => {
                Some("The sign-in was not saved: the server did not accept it in this operation.".to_string())
            }
        })
    }

    fn forget_windows_account(&self, origin: &str) {
        self.git.forget_windows_sign_in(origin);
    }

    fn forget_certificate(&self, host: &str, port: u16) {
        self.git.forget_trusted_certificate(host, port);
    }
}

/// The saved GitHub sign-ins of the engine's store.
pub struct CoreGitHubAccounts {
    git: Git,
}

/// The accounts of `git`'s store, for the GitHub accounts dialog.
pub fn github_accounts(git: &Git) -> std::sync::Arc<dyn crate::settings::GitHubAccounts> {
    std::sync::Arc::new(CoreGitHubAccounts { git: git.clone() })
}

impl crate::settings::GitHubAccounts for CoreGitHubAccounts {
    fn list(&self, cancel: &sgd_core::Cancel) -> anyhow::Result<Vec<String>> {
        self.git.list_github_accounts(cancel)
    }

    fn forget(&self, account: &str) -> anyhow::Result<()> {
        self.git.forget_github_account(account)
    }

    fn can_save(&self) -> bool {
        self.git.can_save_sign_ins()
    }

    /// Saves the sign-in at once: this dialog has no operation whose success could vouch for the token first, so
    /// GitHub is the one to say whether it works, the next time an operation uses it.
    fn sign_in(&self, username: &str, token: &crate::secret::Secret) -> anyhow::Result<()> {
        self.git.set_session_credential("https://github.com/", username, token.expose());
        self.git.save_sign_in("https://github.com/", username, token.expose())
    }
}
