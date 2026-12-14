//! A local wakeup contains no repository data. The socket name identifies the window.
//! Lock the private directory only while claiming or removing a name, including crash recovery.

use std::fs::{self, DirBuilder, File};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt};
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_io::Async;

pub(super) struct Instance {
    path: PathBuf,
    socket_id: (u64, u64),
    socket: Arc<Async<UnixDatagram>>,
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
        let uid = rustix::process::geteuid().as_raw();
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

        // The socket queues launches until the first window attaches. Use the async reactor
        // already used by GPUI instead of creating a polling thread per checkout.
        let info = fs::symlink_metadata(&path)?;
        let socket = Async::new(socket).inspect_err(|_| {
            let _ = fs::remove_file(&path);
        })?;
        Ok(Some(Self { path, socket_id: (info.dev(), info.ino()), socket: Arc::new(socket) }))
    }

    pub(super) fn attach(&mut self, window: &mut gpui::Window, cx: &mut gpui::App) {
        let socket = self.socket.clone();
        window
            .spawn(cx, async move |cx| {
                let mut bytes = [0; 2];
                loop {
                    match socket.recv(&mut bytes).await {
                        Ok(1) if bytes[0] == 1 => {}
                        Ok(_) => continue,
                        Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                        Err(error) => {
                            log::warn!("Failed to receive window activations: {error}");
                            break;
                        }
                    }
                    if cx
                        .update(|window, cx| {
                            cx.activate(true);
                            window.activate_window();
                        })
                        .is_err()
                    {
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use std::thread;

    fn owner(root: &Path, key: u64) -> Instance {
        Instance::acquire_in(root, key).unwrap().expect("expected ownership")
    }

    fn expect_activation(owner: &Instance) {
        // Delivery to the bound datagram socket is synchronous. A missing message returns WouldBlock.
        let mut bytes = [0; 2];
        assert_eq!(owner.socket.get_ref().recv(&mut bytes).unwrap(), 1);
        assert_eq!(bytes[0], 1);
    }

    #[test]
    fn repeats_queue_before_attach_and_distinct_keys_remain_independent() {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let first = owner(root.path(), 42);
        let second = owner(root.path(), 43);
        assert!(Instance::acquire_in(root.path(), 42).unwrap().is_none());
        expect_activation(&first);
        assert_eq!(second.socket.get_ref().recv(&mut [0; 2]).unwrap_err().kind(), ErrorKind::WouldBlock);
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
