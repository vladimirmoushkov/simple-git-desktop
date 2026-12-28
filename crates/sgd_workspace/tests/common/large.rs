//! A made-up Git LFS server: a large file, and the ways a download of it goes wrong.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{App, Entity, Subscription, Task, TestAppContext};
use sgd_workspace::header::NoHeaderHooks;
use sgd_workspace::operations::{OperationEvent, OperationTracker};
use sgd_workspace::platform::{FileFilter, FilePicker};

pub const LARGE: &str = "large content\n";
pub const LARGE_ID: &str = "ca27f3a1fa46b52b9b770c0f09ec44d48b0f6a1e6b0c8955b8ac1976b6d6c3cb";
/// A second file, which the server gives in every mode but [`LargeServer::GoneAndMineStalls`], and without a sign-in.
#[allow(dead_code)]
pub const MINE: &str = "mine\n";
pub const MINE_ID: &str = "fcbc800db3f1867000b852f1ce0044b8f1584f76ade1ed6e65189824f95c3cda";
const LARGE_SIGN_IN: &str = "basic yw5uom5vdc1hlxjlywwtcgfzc3dvcmq=";

#[derive(Clone, Copy, PartialEq)]
// (each test program uses its own choice of these)
#[allow(dead_code)]
pub enum LargeServer {
    /// The server does not have the file.
    Gone,
    /// It begins to send the file and stops.
    Stalls,
    /// It wants a sign-in first.
    SignIn,
    /// It wants a sign-in first; then it begins to send the file and stops.
    SignInThenStalls,
    /// It gives the file.
    Gives,
    /// It answers the first request by asking for a sign-in, and gives the file after that.
    AsksOnce,
    /// It does not have the file, and begins to send [`MINE`] and stops.
    GoneAndMineStalls,
    /// It lacks the file and takes an upload of it.
    Lacks,
    /// It lacks the file, begins to take an upload of it and never answers.
    UploadStalls,
}

/// A Git LFS server on this machine. The flag says that the file itself has been asked for.
pub fn large_file_server(mode: LargeServer) -> (u16, Arc<std::sync::atomic::AtomicBool>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let asked: Arc<std::sync::atomic::AtomicBool> = Arc::default();
    let flag = asked.clone();
    let has_asked: Arc<AtomicBool> = Arc::default();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (flag, has_asked) = (flag.clone(), has_asked.clone());
            std::thread::spawn(move || -> Option<()> {
                let mut to = stream.try_clone().ok()?;
                let mut from = BufReader::new(stream);
                loop {
                    let mut line = String::new();
                    if from.read_line(&mut line).ok()? == 0 {
                        return None;
                    }
                    let path = line.split_whitespace().nth(1)?.to_string();
                    let (mut length, mut signed_in) = (0, false);
                    loop {
                        let mut header = String::new();
                        from.read_line(&mut header).ok()?;
                        let header = header.trim_end().to_ascii_lowercase();
                        let Some((name, value)) = header.split_once(':') else { break };
                        length = if name == "content-length" { value.trim().parse().ok()? } else { length };
                        signed_in |= name == "authorization" && value.trim() == LARGE_SIGN_IN;
                    }
                    let mut request = vec![0; length];
                    from.read_exact(&mut request).ok()?;
                    let request = String::from_utf8(request).ok()?;
                    let is_about_mine = path == "/mine" || request.contains(MINE_ID) && !request.contains(LARGE_ID);
                    let mut answer = |status: &str, extra: &str, body: &str, length: usize| {
                        write!(to, "HTTP/1.1 {status}\r\n{extra}Content-Length: {length}\r\n\r\n{body}").ok()
                    };
                    let json = "Content-Type: application/vnd.git-lfs+json\r\n";
                    let asks_now = mode == LargeServer::AsksOnce && !has_asked.swap(true, Ordering::SeqCst);
                    if asks_now
                        || matches!(mode, LargeServer::SignIn | LargeServer::SignInThenStalls)
                            && !signed_in
                            && !is_about_mine
                    {
                        let extra = format!("{json}WWW-Authenticate: Basic realm=\"x\"\r\n");
                        answer("401 No", &extra, "{}", 2)?;
                    } else if path.ends_with("/objects/batch") {
                        let (oid, size, place) = match is_about_mine {
                            true => (MINE_ID, MINE.len(), "mine"),
                            false => (LARGE_ID, LARGE.len(), "object"),
                        };
                        let what = match mode {
                            LargeServer::Gone | LargeServer::GoneAndMineStalls if !is_about_mine => {
                                "\"error\":{\"code\":404,\"message\":\"gone\"}".to_string()
                            }
                            LargeServer::Lacks | LargeServer::UploadStalls => format!(
                                "\"size\":{size},\"actions\":{{\"upload\":{{\"href\":\"http://127.0.0.1:{port}/{place}\"}}}}"
                            ),
                            _ => format!(
                                "\"size\":{size},\"actions\":{{\"download\":{{\"href\":\"http://127.0.0.1:{port}/{place}\"}}}}"
                            ),
                        };
                        let body = format!("{{\"transfer\":\"basic\",\"objects\":[{{\"oid\":\"{oid}\",{what}}}]}}");
                        answer("200 OK", json, &body, body.len())?;
                    } else if path == "/mine" && mode != LargeServer::GoneAndMineStalls {
                        answer("200 OK", "", MINE, MINE.len())?;
                    } else if path == "/mine" {
                        flag.store(true, Ordering::SeqCst);
                        answer("200 OK", "", &MINE[..3], MINE.len())?;
                        std::thread::sleep(std::time::Duration::from_secs(20));
                        return None;
                    } else if path == "/object" {
                        flag.store(true, std::sync::atomic::Ordering::SeqCst);
                        if mode == LargeServer::UploadStalls {
                            std::thread::sleep(std::time::Duration::from_secs(20));
                            return None;
                        }
                        if matches!(mode, LargeServer::Stalls | LargeServer::SignInThenStalls) {
                            answer("200 OK", "", &LARGE[..3], LARGE.len())?;
                            std::thread::sleep(std::time::Duration::from_secs(20));
                            return None;
                        }
                        answer("200 OK", "", LARGE, LARGE.len())?;
                    } else {
                        answer("404 Not Found", json, "{}", 2)?;
                    }
                }
            });
        }
    });
    (port, asked)
}

struct NoFiles;

impl FilePicker for NoFiles {
    fn pick_folder(&self, _: &str, _: Option<&str>, _: &mut App) -> Task<anyhow::Result<Option<String>>> {
        Task::ready(Ok(None))
    }

    fn pick_file(
        &self,
        _: &str,
        _: Option<&str>,
        _: &[FileFilter],
        _: &mut App,
    ) -> Task<anyhow::Result<Option<String>>> {
        Task::ready(Ok(None))
    }

    fn pick_save_file(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
        _: &[FileFilter],
        _: &mut App,
    ) -> Task<anyhow::Result<Option<String>>> {
        Task::ready(Ok(None))
    }
}

/// The header's actions, as the app attaches them: the sign-in dialogs are theirs.
#[allow(dead_code)]
pub fn attach_header(shell: &Entity<sgd_workspace::shell::ShellViewModel>, cx: &mut TestAppContext) {
    shell.update(cx, |shell, cx| {
        shell.attach_header_actions(Rc::new(NoFiles), Rc::new(NoHeaderHooks), cx);
    });
}

/// Cancels the operation whose text has `needle` once the server has been `asked` for the file. (The download runs on
/// the test thread: the token the Cancel button cancels is cancelled from another one.)
#[allow(dead_code)]
pub fn cancel_once_asked(
    operations: &Entity<OperationTracker>,
    cx: &mut TestAppContext,
    asked: Arc<AtomicBool>,
    needle: &'static str,
) -> Subscription {
    let done = Rc::new(std::cell::Cell::new(false));
    cx.update(|cx| {
        cx.subscribe(operations, move |tracker, _: &OperationEvent, cx| {
            let running = tracker.read(cx).running().iter().find(|op| op.text().contains(needle));
            if let Some(operation) = running.filter(|_| !done.replace(true)) {
                let (token, later, asked) = (operation.cancel_token().clone(), operation.step_cancel(), asked.clone());
                std::thread::spawn(move || {
                    while !asked.load(Ordering::SeqCst) {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    // (a later step that brought its own token is what the Cancel button cancels then)
                    later().unwrap_or(token).cancel();
                });
            }
        })
    })
}

/// A sign-in engine that takes the server's refusal for an SSH server nobody has trusted yet: what the app does with
/// that question, without an SSH server to ask it.
#[allow(dead_code)]
pub struct AsksAboutTheHostKey;

impl sgd_workspace::signin::SignInEngine for AsksAboutTheHostKey {
    fn classify(&self, error: &anyhow::Error) -> Option<sgd_workspace::signin::SignInRequest> {
        sgd_core::needs_sign_in(error)?;
        Some(sgd_workspace::signin::SignInRequest::UnknownHostKey(sgd_workspace::signin::UnknownHostPrompt {
            host: "large.example.com".into(),
            port: 22,
            key_type: "ssh-ed25519".into(),
            fingerprint: "SHA256:not-a-real-fingerprint".into(),
            known_key_types: Vec::new(),
            known_hosts_file: "known_hosts".into(),
            alias: None,
            strict: false,
            token: sgd_workspace::signin::EngineToken::none(),
        }))
    }

    fn can_save_credentials(&self) -> bool {
        false
    }

    fn apply(
        &self,
        _: &sgd_workspace::signin::SignInRequest,
        _: sgd_workspace::signin::SignInAnswer,
    ) -> anyhow::Result<Option<String>> {
        Ok(None)
    }

    fn save_accepted(
        &self,
        _: &sgd_workspace::signin::CredentialsPrompt,
        _: &str,
        _: bool,
        _: bool,
    ) -> anyhow::Result<Option<String>> {
        Ok(None)
    }

    fn forget_windows_account(&self, _: &str) {}

    fn forget_certificate(&self, _: &str, _: u16) {}
}

/// Makes the header actions of `title` ask with [`AsksAboutTheHostKey`].
#[allow(dead_code)]
pub fn ask_about_the_host_key(title: &Entity<sgd_workspace::shell::TitleBarViewModel>, cx: &mut TestAppContext) {
    let actions = title.read_with(cx, |title, _| title.actions().cloned()).expect("header actions");
    actions.update(cx, |actions, _| {
        actions.set_sign_in_engine(Rc::new(|_| {
            Arc::new(AsksAboutTheHostKey) as Arc<dyn sgd_workspace::signin::SignInEngine>
        }))
    });
}

/// What the person types into the sign-in dialog of this server.
#[allow(dead_code)]
pub fn type_the_sign_in(dialog: &Entity<sgd_workspace::signin::CredentialsDialog>, cx: &mut TestAppContext) {
    dialog.update(cx, |dialog, _| {
        dialog.set_username("ann");
        dialog.set_secret(sgd_workspace::secret::Secret::from_text("not-a-real-password"));
        dialog.set_save(false);
    });
}
