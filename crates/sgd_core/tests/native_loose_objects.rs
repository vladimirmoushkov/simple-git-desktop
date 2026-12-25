//! What reading a loose object answers when something else is at its place, or nothing: only an object that is not there is
//! "not found". One that is damaged, held or closed to this program is there, and must never be fetched or repaired as if
//! it were missing (third_party/libgit2-sys/README.md, patch 77).

use git2::{ErrorCode, ObjectFormat, ObjectType, Oid, Repository, RepositoryInitOptions};
use std::path::PathBuf;

struct Place {
    top: PathBuf,
    repo: Repository,
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.top);
    }
}

fn place(name: &str, format: ObjectFormat) -> Place {
    let top = std::env::temp_dir().join(format!("sgd-loose-{name}-{format:?}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    let mut options = RepositoryInitOptions::new();
    options.object_format(format);
    let repo = Repository::init_opts(&top, &options).unwrap();
    Place { top, repo }
}

impl Place {
    fn file(&self, id: Oid) -> PathBuf {
        let id = id.to_string();
        self.repo.path().join("objects").join(&id[..2]).join(&id[2..])
    }

    /// The code of the whole reading and that of the header's, by a repository that has read nothing before.
    fn answers(&self, id: Oid) -> [Option<ErrorCode>; 2] {
        let odb = Repository::open(&self.top).unwrap();
        let odb = odb.odb().unwrap();
        [odb.read(id).err().map(|e| e.code()), odb.read_header(id).err().map(|e| e.code())]
    }
}

const FORMATS: [ObjectFormat; 2] = [ObjectFormat::Sha1, ObjectFormat::Sha256];

fn replace(file: &std::path::Path, bytes: &[u8]) {
    // (Git's objects are read-only, which Windows takes seriously)
    let mut rights = std::fs::metadata(file).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    rights.set_readonly(false);
    std::fs::set_permissions(file, rights).unwrap();
    std::fs::write(file, bytes).unwrap();
}

#[test]
fn a_loose_object_is_read_whole() {
    for format in FORMATS {
        let place = place("whole", format);
        let large: Vec<u8> =
            (0..3_000_000u32).flat_map(|n| (n.wrapping_mul(2_654_435_761) >> 7).to_le_bytes()).collect();
        for content in [&b""[..], b"a", &large] {
            let id = place.repo.blob(content).unwrap();
            let odb = Repository::open(&place.top).unwrap();
            let odb = odb.odb().unwrap();
            assert_eq!(odb.read(id).unwrap().data(), content);
            assert_eq!(odb.read_header(id).unwrap(), (content.len(), ObjectType::Blob));
        }
    }
}

#[test]
fn only_an_object_that_is_not_there_is_not_found() {
    for format in FORMATS {
        let place = place("missing", format);
        let id = place.repo.blob(b"some content").unwrap();
        let (file, content) = (place.file(id), std::fs::read(place.file(id)).unwrap());
        assert_eq!(place.answers(id), [None, None]);

        for damaged in [&b""[..], &content[..1], &content[..content.len() / 2]] {
            replace(&file, damaged);
            let [whole, header] = place.answers(id);
            assert!(whole.is_some_and(|code| code != ErrorCode::NotFound), "{format:?}, {} bytes", damaged.len());
            // (half of the file can hold the header)
            assert_ne!(header, Some(ErrorCode::NotFound), "{format:?}, {} bytes", damaged.len());
        }

        replace(&file, b"");
        std::fs::remove_file(&file).unwrap();
        assert_eq!(place.answers(id), [Some(ErrorCode::NotFound); 2], "nothing is there");
        std::fs::create_dir(&file).unwrap();
        assert_eq!(place.answers(id)[0], Some(ErrorCode::NotFound), "a folder is no object");
        std::fs::remove_dir(&file).unwrap();
        let folder = file.parent().unwrap();
        std::fs::remove_dir(folder).unwrap();
        assert_eq!(place.answers(id), [Some(ErrorCode::NotFound); 2], "not even its folder");
        std::fs::write(folder, "a file").unwrap();
        assert_eq!(place.answers(id), [Some(ErrorCode::NotFound); 2], "a file in the place of its folder");
    }
}

/// Not "not found" where the right to read the file is missing. In a folder that this program may not enter nothing is found.
#[cfg(unix)]
#[test]
fn an_object_without_the_right_to_read_it_is_there() {
    use std::os::unix::fs::PermissionsExt;
    let rights = |path: &std::path::Path, mode| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    for format in FORMATS {
        let place = place("rights", format);
        let id = place.repo.blob(b"some content").unwrap();
        let file = place.file(id);
        rights(&file, 0);
        if std::fs::File::open(&file).is_ok() {
            eprintln!("not run: this user may read everything");
            return;
        }
        assert_eq!(place.answers(id), [Some(ErrorCode::Locked); 2], "the file");
        rights(&file, 0o444);
        rights(file.parent().unwrap(), 0);
        let answers = place.answers(id);
        rights(file.parent().unwrap(), 0o755);
        // (as before patch 77: the other places are asked then, and one of them may have it)
        assert_eq!(answers, [Some(ErrorCode::NotFound); 2], "its folder");
        assert_eq!(place.answers(id), [None, None]);
    }
}

/// What nothing can be found of here is taken from an alternate that has it.
#[cfg(unix)]
#[test]
fn an_alternate_is_asked_for_what_a_closed_folder_hides() {
    use std::os::unix::fs::PermissionsExt;
    for format in FORMATS {
        let (place, other) = (place("closed", format), place("alternate", format));
        let id = place.repo.blob(b"some content").unwrap();
        assert_eq!(other.repo.blob(b"some content").unwrap(), id);
        let alternates = place.repo.path().join("objects/info/alternates");
        std::fs::write(alternates, format!("{}\n", other.repo.path().join("objects").display())).unwrap();
        let folder = place.file(id).parent().unwrap().to_path_buf();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o000)).unwrap();
        let answers = place.answers(id);
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(answers, [None, None]);
    }
}

/// Held by another program without sharing: said after the time libgit2 waits for it, also when an object that is really
/// missing was asked for before.
#[cfg(windows)]
#[test]
fn an_object_that_another_program_holds_is_there() {
    use std::os::windows::fs::OpenOptionsExt;
    for format in FORMATS {
        let place = place("held", format);
        let id = place.repo.blob(b"some content").unwrap();
        let missing = place.repo.blob(b"another").unwrap();
        replace(&place.file(missing), b"");
        std::fs::remove_file(place.file(missing)).unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(place.file(id)).unwrap();
        assert_eq!(place.answers(missing), [Some(ErrorCode::NotFound); 2]);
        assert_eq!(place.answers(id), [Some(ErrorCode::Locked); 2]);
        drop(held);
        assert_eq!(place.answers(id), [None, None]);
    }
}
