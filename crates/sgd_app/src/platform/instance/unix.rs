//! A local wakeup contains no repository data. The socket name identifies the window.
//! Lock the private directory only while claiming or removing a name, including crash recovery.

use std::cell::RefCell;
use std::fs::{self, DirBuilder, File};
use std::io::{self, ErrorKind};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt};
use std::os::unix::net::{UnixDatagram, UnixStream};
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};

use futures::{StreamExt as _, channel::mpsc};

pub(super) struct Instance {
    path: PathBuf,
    socket_id: (u64, u64),
    activations: RefCell<Option<mpsc::Receiver<()>>>,
    stop: Option<UnixStream>,
    worker: Option<JoinHandle<()>>,
}

impl Instance {
    pub(super) fn acquire(key: u64) -> io::Result<Option<Self>> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        let root = runtime
            .as_deref()
            .filter(|path| path.is_absolute() && path.as_os_str().len() <= 70 && path.is_dir())
            .unwrap_or(Path::new("/tmp"));
        Self::acquire_in(root, key)
    }

    fn acquire_in(root: &Path, key: u64) -> io::Result<Option<Self>> {
        // With a 70-byte root, even a ten-digit uid fits macOS's 104-byte sun_path including NUL.
        // SAFETY: geteuid takes no arguments and returns a 32-bit uid on Linux and macOS.
        let uid = unsafe { geteuid() };
        let dir = root.join(format!("sgd-{uid}"));
        match DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let info = fs::symlink_metadata(&dir)?;
        if !info.is_dir() || info.uid() != uid || info.mode() & 0o077 != 0 {
            return Err(io::Error::new(ErrorKind::PermissionDenied, "Expected a private instance directory"));
        }
        // A single, stable lock across all keys. No per-launch lock files or PID checks.
        let guard = File::open(&dir)?;
        guard.lock()?;
        let path = dir.join(format!("{key:016x}"));
        let socket = match UnixDatagram::bind(&path) {
            Ok(socket) => socket,
            Err(error) if error.kind() == ErrorKind::AddrInUse => {
                let info = fs::symlink_metadata(&path)?;
                if !info.file_type().is_socket() || info.uid() != uid {
                    return Err(error);
                }
                let sender = UnixDatagram::unbound()?;
                sender.set_nonblocking(true)?;
                match sender.send_to(&[1], &path) {
                    Ok(_) => return Ok(None),
                    // A queued wakeup already covers this request.
                    Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(None),
                    // The owner died. Only the holder of the directory lock can replace the socket.
                    Err(error) if error.kind() == ErrorKind::ConnectionRefused => {
                        fs::remove_file(&path)?;
                        UnixDatagram::bind(&path)?
                    }
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        };

        // Bind before the window opens. Keep one wakeup pending even when the owner is still starting.
        let start = || -> io::Result<Self> {
            let info = fs::symlink_metadata(&path)?;
            socket.set_nonblocking(true)?;
            let (stop, closed) = UnixStream::pair()?;
            let (sender, activations) = mpsc::channel(0);
            let worker = thread::Builder::new().name("window-activation".into()).spawn(move || {
                if let Err(error) = listen(socket, closed, sender) {
                    log::warn!("Failed to receive window activations: {error}");
                }
            })?;
            Ok(Self {
                path: path.clone(),
                socket_id: (info.dev(), info.ino()),
                activations: RefCell::new(Some(activations)),
                stop: Some(stop),
                worker: Some(worker),
            })
        };
        match start() {
            Ok(instance) => Ok(Some(instance)),
            Err(error) => {
                let _ = fs::remove_file(path);
                Err(error)
            }
        }
    }

    pub(super) fn attach(&self, window: &mut gpui::Window, cx: &mut gpui::App) {
        let Some(mut activations) = self.activations.borrow_mut().take() else { return };
        window
            .spawn(cx, async move |cx| {
                while activations.next().await.is_some() {
                    let activated = cx.update(|window, cx| {
                        cx.activate(true);
                        window.activate_window();
                    });
                    if activated.is_err() {
                        break;
                    }
                }
            })
            .detach();
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        // Never unlink a replacement if the runtime directory was cleared while the app was open.
        if let Some(dir) = self.path.parent()
            && let Ok(guard) = File::open(dir)
            && guard.lock().is_ok()
            && let Ok(info) = fs::symlink_metadata(&self.path)
            && info.file_type().is_socket()
            && (info.dev(), info.ino()) == self.socket_id
        {
            let _ = fs::remove_file(&self.path);
        }
        drop(self.stop.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

#[cfg(target_os = "linux")]
type FdCount = std::ffi::c_ulong;
#[cfg(not(target_os = "linux"))]
type FdCount = std::ffi::c_uint;

unsafe extern "C" {
    fn geteuid() -> u32;
    fn poll(fds: *mut PollFd, count: FdCount, timeout: i32) -> i32;
}

/// Sleep in the kernel until a launch arrives or the private shutdown stream closes. The latter also
/// works when the socket has been unlinked or its receive queue is full.
fn listen(socket: UnixDatagram, closed: UnixStream, mut activations: mpsc::Sender<()>) -> io::Result<()> {
    const POLLIN: i16 = 1;
    let mut fds = [
        PollFd { fd: socket.as_raw_fd(), events: POLLIN, revents: 0 },
        PollFd { fd: closed.as_raw_fd(), events: POLLIN, revents: 0 },
    ];
    loop {
        // SAFETY: both descriptors stay alive and the two writable pollfd records match the platform ABI.
        if unsafe { poll(fds.as_mut_ptr(), 2, -1) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if fds[1].revents != 0 {
            return Ok(());
        }
        if fds[0].revents & POLLIN == 0 {
            return Err(io::Error::other("Window activation socket closed"));
        }
        let mut bytes = [0; 2];
        match socket.recv(&mut bytes) {
            Ok(1) if bytes[0] == 1 => {
                // Capacity is one sender slot. Multiple launches can share the same activation.
                let _ = activations.try_send(());
            }
            Ok(_) => {}
            Err(error) if matches!(error.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) => continue,
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};
    use std::time::{Duration, Instant};

    fn owner(root: &Path, key: u64) -> Instance {
        Instance::acquire_in(root, key).unwrap().expect("expected ownership")
    }

    fn expect_activation(owner: &Instance) {
        let until = Instant::now() + Duration::from_secs(10);
        let mut activations = owner.activations.borrow_mut();
        let receiver = activations.as_mut().unwrap();
        loop {
            match receiver.try_recv() {
                Ok(()) => return,
                Err(mpsc::TryRecvError::Empty) if Instant::now() < until => thread::sleep(Duration::from_millis(5)),
                Err(error) => panic!("missing activation: {error:?}"),
            }
        }
    }

    #[test]
    fn repeats_queue_before_attach_and_distinct_keys_remain_independent() {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let first = owner(root.path(), 42);
        let second = owner(root.path(), 43);
        assert!(Instance::acquire_in(root.path(), 42).unwrap().is_none());
        expect_activation(&first);
        assert!(matches!(second.activations.borrow_mut().as_mut().unwrap().try_recv(), Err(mpsc::TryRecvError::Empty)));
        let path = first.path.clone();
        drop(first);
        assert!(!path.exists());
        assert_eq!(owner(root.path(), 42).path, path);
    }

    #[test]
    fn simultaneous_launches_reclaim_a_stale_socket_once() {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let path = owner(root.path(), 12).path.clone();
        drop(UnixDatagram::bind(&path).unwrap());
        let start = Arc::new(Barrier::new(4));
        let instances = thread::scope(|scope| {
            let launches: Vec<_> = (0..4)
                .map(|_| {
                    let start = Arc::clone(&start);
                    let root = root.path();
                    scope.spawn(move || {
                        start.wait();
                        Instance::acquire_in(root, 12).unwrap()
                    })
                })
                .collect();
            launches.into_iter().filter_map(|launch| launch.join().unwrap()).collect::<Vec<_>>()
        });
        assert_eq!(instances.len(), 1);
        expect_activation(&instances[0]);
        drop(instances);
        assert!(!path.exists());
    }

    #[test]
    fn never_remove_a_foreign_file_or_a_replacement_socket() {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let first = owner(root.path(), 8);
        let path = first.path.clone();
        fs::remove_file(&path).unwrap();
        let replacement = owner(root.path(), 8);
        drop(first);
        assert!(Instance::acquire_in(root.path(), 8).unwrap().is_none());
        expect_activation(&replacement);
        drop(replacement);
        fs::write(&path, "unrelated").unwrap();
        assert!(Instance::acquire_in(root.path(), 8).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "unrelated");
    }

    #[test]
    fn a_symlink_cannot_substitute_for_the_private_runtime_directory() {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let owner = owner(root.path(), 17);
        let dir = owner.path.parent().unwrap().to_path_buf();
        drop(owner);
        fs::remove_dir(&dir).unwrap();
        let elsewhere = tempfile::tempdir_in("/tmp").unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), &dir).unwrap();
        assert!(
            matches!(Instance::acquire_in(root.path(), 17), Err(error) if error.kind() == ErrorKind::PermissionDenied)
        );
        assert!(elsewhere.path().read_dir().unwrap().next().is_none());
    }
}
