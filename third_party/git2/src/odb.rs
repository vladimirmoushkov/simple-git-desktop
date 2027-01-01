use std::io;
use std::marker;
use std::path::Path;
use std::ptr;
use std::slice;

use std::ffi::{CStr, CString};

use libc::{c_char, c_int, c_uint, c_void, size_t};

use crate::panic;
use crate::util::{bytes2path, Binding};
use crate::ObjectFormat;
use crate::{
    raw, Error, IndexerProgress, Mempack, Object, ObjectType, OdbLookupFlags, Oid, Progress,
};

/// A structure to represent a git object database
pub struct Odb<'repo> {
    raw: *mut raw::git_odb,
    _marker: marker::PhantomData<Object<'repo>>,
}

// `git_odb` uses locking and atomics internally.
unsafe impl<'repo> Send for Odb<'repo> {}
unsafe impl<'repo> Sync for Odb<'repo> {}

impl<'repo> Binding for Odb<'repo> {
    type Raw = *mut raw::git_odb;

    unsafe fn from_raw(raw: *mut raw::git_odb) -> Odb<'repo> {
        Odb {
            raw,
            _marker: marker::PhantomData,
        }
    }
    fn raw(&self) -> *mut raw::git_odb {
        self.raw
    }
}

impl<'repo> Drop for Odb<'repo> {
    fn drop(&mut self) {
        unsafe { raw::git_odb_free(self.raw) }
    }
}

/// Simple Git Desktop: PATCHED.md. The type of an object, or an error when it isn't known.
fn known_type(raw: raw::git_object_t) -> Result<ObjectType, Error> {
    ObjectType::from_raw(raw).ok_or_else(|| {
        Error::new(crate::ErrorCode::GenericError, crate::ErrorClass::Odb, "the object has a type that does not exist")
    })
}

impl<'repo> Odb<'repo> {
    /// Creates an object database without any backends.
    ///
    /// This always creates a SHA1 object database.
    /// Use [`Odb::new_ext`] to create one with a specific object format.
    pub fn new<'a>() -> Result<Odb<'a>, Error> {
        Self::new_ext(ObjectFormat::Sha1)
    }

    /// Creates an object database without any backends,
    /// with a specific object format.
    ///
    /// See [`Odb::new`] for more details.
    pub fn new_ext<'a>(format: ObjectFormat) -> Result<Odb<'a>, Error> {
        crate::init();
        let mut out = ptr::null_mut();
        let mut opts: raw::git_odb_options = unsafe { std::mem::zeroed() };
        opts.version = raw::GIT_ODB_OPTIONS_VERSION;
        opts.oid_type = format.raw();
        unsafe {
            try_call!(raw::git_odb_new_ext(&mut out, &opts));
        }
        Ok(unsafe { Odb::from_raw(out) })
    }

    /// Opens the object database in `folder`, with the alternates that it names. It belongs to no repository, so nothing
    /// is read from a configuration.
    pub fn open_ext<'a>(folder: &std::path::Path, format: ObjectFormat) -> Result<Odb<'a>, Error> {
        crate::init();
        let folder = crate::util::IntoCString::into_c_string(folder)?;
        let mut out = ptr::null_mut();
        let mut opts: raw::git_odb_options = unsafe { std::mem::zeroed() };
        opts.version = raw::GIT_ODB_OPTIONS_VERSION;
        opts.oid_type = format.raw();
        unsafe {
            try_call!(raw::git_odb_open_ext(&mut out, folder, &opts));
        }
        Ok(unsafe { Odb::from_raw(out) })
    }

    /// Create object database reading stream.
    ///
    /// Note that most backends do not support streaming reads because they store their objects as compressed/delta'ed blobs.
    /// If the backend does not support streaming reads, use the `read` method instead.
    pub fn reader(&self, oid: Oid) -> Result<(OdbReader<'_>, usize, ObjectType), Error> {
        let mut out = ptr::null_mut();
        let mut size = 0usize;
        let mut otype: raw::git_object_t = ObjectType::Any.raw();
        unsafe {
            try_call!(raw::git_odb_open_rstream(
                &mut out,
                &mut size,
                &mut otype,
                self.raw,
                oid.raw()
            ));
            Ok((
                OdbReader::from_raw(out),
                size,
                known_type(otype)?,
            ))
        }
    }

    /// Reads a content of `size` bytes from `read`, which fills the buffer and says how much it gave (0 at the end). When the
    /// database has it as an object, that one is made young (its file or its pack) and its id returned. Nothing is written.
    ///
    /// The outer error is the database's, the inner one what `read` answered.
    pub fn freshen_content(
        &self,
        obj_type: ObjectType,
        size: u64,
        read: &mut dyn FnMut(&mut [u8]) -> io::Result<usize>,
    ) -> Result<io::Result<Option<Oid>>, Error> {
        struct Content<'a> {
            read: &'a mut dyn FnMut(&mut [u8]) -> io::Result<usize>,
            /// Up to the size, and one more, which shows a content that is longer.
            left: u64,
            failed: Option<io::Error>,
        }
        extern "C" fn read_cb(buffer: *mut c_char, len: size_t, payload: *mut c_void) -> c_int {
            panic::wrap(|| unsafe {
                let content = &mut *(payload as *mut Content<'_>);
                // (the buffer is new for each content, and most of it stays untouched for a small one)
                let len = content.left.min(len as u64) as usize;
                let buffer = slice::from_raw_parts_mut(buffer as *mut u8, len);
                buffer.fill(0);
                match (content.read)(buffer) {
                    Ok(count) => {
                        content.left -= count.min(len) as u64;
                        count as c_int
                    }
                    Err(error) => {
                        content.failed = Some(error);
                        -1
                    }
                }
            })
            .unwrap_or(-1)
        }
        let mut content = Content { read, left: size.saturating_add(1), failed: None };
        let mut out = crate::util::zeroed_raw_oid();
        let mut found = 0;
        let done = crate::call::c_try(unsafe {
            raw::git_odb_freshen_content(
                &mut out,
                &mut found,
                self.raw,
                size as raw::git_object_size_t,
                obj_type.raw(),
                read_cb,
                &mut content as *mut _ as *mut c_void,
            )
        });
        panic::check();
        if let Some(error) = content.failed {
            return Ok(Err(error));
        }
        done?;
        Ok(Ok((found != 0).then(|| unsafe { Oid::from_raw(&out) })))
    }

    /// Create object database writing stream.
    ///
    /// The type and final length of the object must be specified when opening the stream.
    /// If the backend does not support streaming writes, use the `write` method instead.
    pub fn writer(&self, size: usize, obj_type: ObjectType) -> Result<OdbWriter<'_>, Error> {
        let mut out = ptr::null_mut();
        unsafe {
            try_call!(raw::git_odb_open_wstream(
                &mut out,
                self.raw,
                size as raw::git_object_size_t,
                obj_type.raw()
            ));
            Ok(OdbWriter::from_raw(out))
        }
    }

    /// Iterate over all objects in the object database.s
    pub fn foreach<C>(&self, mut callback: C) -> Result<(), Error>
    where
        C: FnMut(&Oid) -> bool,
    {
        let mut data = ForeachCbData {
            callback: &mut callback,
        };
        let cb: raw::git_odb_foreach_cb = Some(foreach_cb);
        unsafe {
            try_call!(raw::git_odb_foreach(
                self.raw(),
                cb,
                &mut data as *mut _ as *mut _
            ));
        }
        Ok(())
    }

    /// Read an object from the database.
    pub fn read(&self, oid: Oid) -> Result<OdbObject<'_>, Error> {
        let mut out = ptr::null_mut();
        unsafe {
            try_call!(raw::git_odb_read(&mut out, self.raw, oid.raw()));
            Ok(OdbObject::from_raw(out))
        }
    }

    /// As `read`, without the look whether the content is that of the name, and without putting the object into the
    /// cache that the whole process shares, so that nobody else can be handed an object that was not looked at. (One
    /// that is in that cache already comes from there.)
    ///
    /// Only for reads that show something, as `git log` and `git blame` show what they read: never for one that decides
    /// what is written. An object that cannot be unpacked is an error here as well, which need not name it.
    ///
    /// Added by Simple Git Desktop: `third_party/libgit2-sys/README.md`, section 139.
    pub fn read_unchecked(&self, oid: Oid) -> Result<OdbObject<'_>, Error> {
        let mut out = ptr::null_mut();
        unsafe {
            try_call!(raw::git_odb__read_unchecked(&mut out, self.raw, oid.raw()));
            Ok(OdbObject::from_raw(out))
        }
    }

    /// Reads the header of an object from the database
    /// without reading the full content.
    pub fn read_header(&self, oid: Oid) -> Result<(usize, ObjectType), Error> {
        let mut size: usize = 0;
        let mut kind_id: i32 = ObjectType::Any.raw();

        unsafe {
            try_call!(raw::git_odb_read_header(
                &mut size as *mut size_t,
                &mut kind_id as *mut raw::git_object_t,
                self.raw,
                oid.raw()
            ));
        }
        Ok((size, known_type(kind_id)?))
    }

    /// Write an object to the database.
    pub fn write(&self, kind: ObjectType, data: &[u8]) -> Result<Oid, Error> {
        let mut out = crate::util::zeroed_raw_oid();
        unsafe {
            try_call!(raw::git_odb_write(
                &mut out,
                self.raw,
                data.as_ptr() as *const c_void,
                data.len(),
                kind.raw()
            ));
            Ok(Oid::from_raw(&mut out))
        }
    }

    /// [`Odb::write`], which also says whether it has written the object. `false`: a file of that name was there, or a pack has
    /// the name, and it was made young. Nobody has looked into it then. Added by Simple Git Desktop.
    pub fn write_told(&self, kind: ObjectType, data: &[u8]) -> Result<(Oid, bool), Error> {
        let mut out = crate::util::zeroed_raw_oid();
        let mut is_written = 0;
        unsafe {
            try_call!(raw::git_odb__write_told(
                &mut is_written,
                &mut out,
                self.raw,
                data.as_ptr() as *const c_void,
                data.len(),
                kind.raw()
            ));
            Ok((Oid::from_raw(&mut out), is_written != 0))
        }
    }

    /// Whether the packs written from now on, also by a fetch through this database's repository, come from a remote
    /// that has the objects missing here (a partial clone). Each gets a `.promisor` file (added by Simple Git Desktop).
    pub fn set_promisor(&self, promisor: bool) {
        unsafe { raw::git_odb_set_promisor(self.raw, promisor as libc::c_int) }
    }

    /// Notes, from now until the value is dropped, what the objects of the packs written to this database name and their
    /// pack does not have; a fetch through its repository writes one, too (added by Simple Git Desktop).
    pub fn follow_packs(self) -> Result<PackOutside<'repo>, Error> {
        let mut raw = ptr::null_mut();
        unsafe {
            try_call!(raw::git_pack_outside_new(&mut raw, self.raw));
            raw::git_odb_set_pack_outside(self.raw, raw);
        }
        Ok(PackOutside { raw, odb: Some(self) })
    }

    /// Calls `tell` for each pack that is complete, before its index is there for others to see it by, with the name that both
    /// get, without its ending; until the value is dropped. After an error nothing of the pack stays. A fetch through this
    /// database's repository writes one, too. An [`OdbPackwriter`] that was made meanwhile must not outlive the value (added by
    /// Simple Git Desktop).
    pub fn before_new_packs(
        self,
        tell: impl FnMut(&Path) -> Result<(), Error> + 'static,
    ) -> NewPacks<'repo> {
        extern "C" fn told(path: *const c_char, payload: *mut c_void) -> c_int {
            let said = panic::wrap(|| unsafe {
                // SAFETY: the payload is the `tell` of the value below, which takes it back before it goes. What writes a pack
                // has it for as long as it lives: that of a fetch ends within the fetch, and an `OdbPackwriter` must not
                // outlive the value.
                let tell = &mut *(payload as *mut TellPack);
                match tell(bytes2path(CStr::from_ptr(path).to_bytes())) {
                    Ok(()) => 0,
                    Err(error) => {
                        error.raw_set_git_error();
                        -1
                    }
                }
            });
            said.unwrap_or(-1)
        }
        let tell: *mut TellPack = Box::into_raw(Box::new(Box::new(tell)));
        unsafe { raw::git_odb_set_new_pack(self.raw, Some(told), tell as *mut c_void) };
        NewPacks { odb: self, tell }
    }

    /// Create stream for writing a pack file to the ODB
    pub fn packwriter(&self) -> Result<OdbPackwriter<'_>, Error> {
        let mut out = ptr::null_mut();
        let progress_cb: raw::git_indexer_progress_cb = Some(write_pack_progress_cb);
        let progress_payload = Box::new(OdbPackwriterCb { cb: None });
        let progress_payload_ptr = Box::into_raw(progress_payload);

        // TODO: Use DropGuard once MSRV is 1.100+
        // and/or use Box::as_mut_ptr() once MSRV is 1.98+
        struct DropGuard<F: FnMut()>(F);
        impl<F: FnMut()> Drop for DropGuard<F> {
            fn drop(&mut self) {
                (self.0)();
            }
        }
        let guard = DropGuard(|| {
            // SAFETY: Extracted with Box::into_raw() a few lines above
            let _ = unsafe { Box::from_raw(progress_payload_ptr) };
        });

        // If this call returns, the DropGuard will run
        unsafe {
            try_call!(raw::git_odb_write_pack(
                &mut out,
                self.raw,
                progress_cb,
                progress_payload_ptr as *mut c_void
            ));
        }

        // We are going to track the payload pointer in OdbPackwriter, no need
        // to restore it
        std::mem::forget(guard);

        Ok(OdbPackwriter {
            raw: out,
            progress: Default::default(),
            progress_payload_ptr,
        })
    }

    /// Checks if the object database has an object.
    pub fn exists(&self, oid: Oid) -> bool {
        unsafe { raw::git_odb_exists(self.raw, oid.raw()) != 0 }
    }

    /// Checks if the object database has an object, with extended flags.
    pub fn exists_ext(&self, oid: Oid, flags: OdbLookupFlags) -> bool {
        unsafe { raw::git_odb_exists_ext(self.raw, oid.raw(), flags.bits() as c_uint) != 0 }
    }

    /// Potentially finds an object that starts with the given prefix.
    pub fn exists_prefix(&self, short_oid: Oid, len: usize) -> Result<Oid, Error> {
        let mut out = crate::util::zeroed_raw_oid();
        unsafe {
            try_call!(raw::git_odb_exists_prefix(
                &mut out,
                self.raw,
                short_oid.raw(),
                len
            ));
            Ok(Oid::from_raw(&out))
        }
    }

    /// Refresh the object database.
    /// This should never be needed, and is
    /// provided purely for convenience.
    /// The object database will automatically
    /// refresh when an object is not found when
    /// requested.
    pub fn refresh(&self) -> Result<(), Error> {
        unsafe {
            try_call!(raw::git_odb_refresh(self.raw));
        }
        Ok(())
    }

    /// Adds an alternate disk backend to the object database.
    pub fn add_disk_alternate(&self, path: &str) -> Result<(), Error> {
        let path = CString::new(path)?;
        unsafe {
            try_call!(raw::git_odb_add_disk_alternate(self.raw, path));
        }
        Ok(())
    }

    /// Create a new mempack backend, and add it to this odb with the given
    /// priority. Higher values give the backend higher precedence. The default
    /// loose and pack backends have priorities 1 and 2 respectively (hard-coded
    /// in libgit2). A reference to the new mempack backend is returned on
    /// success. The lifetime of the backend must be contained within the
    /// lifetime of this odb, since deletion of the odb will also result in
    /// deletion of the mempack backend.
    ///
    /// Here is an example that fails to compile because it tries to hold the
    /// mempack reference beyond the Odb's lifetime:
    ///
    /// ```compile_fail
    /// use git2::Odb;
    /// let mempack = {
    ///     let odb = Odb::new().unwrap();
    ///     odb.add_new_mempack_backend(1000).unwrap()
    /// };
    /// ```
    pub fn add_new_mempack_backend<'odb>(
        &'odb self,
        priority: i32,
    ) -> Result<Mempack<'odb>, Error> {
        let mut mempack = ptr::null_mut();
        unsafe {
            // The mempack backend object in libgit2 is only ever freed by an
            // odb that has the backend in its list. So to avoid potentially
            // leaking the mempack backend, this API ensures that the backend
            // is added to the odb before returning it. The lifetime of the
            // mempack is also bound to the lifetime of the odb, so that users
            // can't end up with a dangling reference to a mempack object that
            // was actually freed when the odb was destroyed.
            try_call!(raw::git_mempack_new(&mut mempack));
            try_call!(raw::git_odb_add_backend(
                self.raw,
                mempack,
                priority as c_int
            ));
            Ok(Mempack::from_raw(mempack))
        }
    }
}

/// An object from the Object Database.
pub struct OdbObject<'a> {
    raw: *mut raw::git_odb_object,
    _marker: marker::PhantomData<Object<'a>>,
}

impl<'a> Binding for OdbObject<'a> {
    type Raw = *mut raw::git_odb_object;

    unsafe fn from_raw(raw: *mut raw::git_odb_object) -> OdbObject<'a> {
        OdbObject {
            raw,
            _marker: marker::PhantomData,
        }
    }

    fn raw(&self) -> *mut raw::git_odb_object {
        self.raw
    }
}

impl<'a> Drop for OdbObject<'a> {
    fn drop(&mut self) {
        unsafe { raw::git_odb_object_free(self.raw) }
    }
}

impl<'a> OdbObject<'a> {
    /// Get the object type.
    pub fn kind(&self) -> ObjectType {
        unsafe { ObjectType::from_raw(raw::git_odb_object_type(self.raw)).unwrap() }
    }

    /// Get the object size.
    pub fn len(&self) -> usize {
        unsafe { raw::git_odb_object_size(self.raw) }
    }

    /// Check if the data is empty
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Get the object data.
    pub fn data(&self) -> &[u8] {
        let size = self.len();
        unsafe {
            let ptr: *const u8 = raw::git_odb_object_data(self.raw) as *const u8;
            slice::from_raw_parts(ptr, size)
        }
    }

    /// Get the object id.
    pub fn id(&self) -> Oid {
        unsafe { Oid::from_raw(raw::git_odb_object_id(self.raw)) }
    }
}

type TellPack = Box<dyn FnMut(&Path) -> Result<(), Error>>;

/// While it lives somebody is told of each new pack (`Odb::before_new_packs`; added by Simple Git Desktop).
pub struct NewPacks<'repo> {
    odb: Odb<'repo>,
    tell: *mut TellPack,
}

impl Drop for NewPacks<'_> {
    fn drop(&mut self) {
        unsafe {
            raw::git_odb_set_new_pack(self.odb.raw, None, ptr::null_mut());
            drop(Box::from_raw(self.tell));
        }
    }
}

/// What new packs name and do not have (`Odb::follow_packs`; added by Simple Git Desktop).
pub struct PackOutside<'repo> {
    raw: *mut raw::git_pack_outside,
    /// `None`: libgit2's own, which it frees.
    odb: Option<Odb<'repo>>,
}

impl PackOutside<'_> {
    /// What libgit2 noted itself.
    ///
    /// # Safety
    /// `raw` is a valid `git_pack_outside`, and libgit2 keeps it for longer than the value is used.
    pub unsafe fn borrowed(raw: *mut raw::git_pack_outside) -> PackOutside<'static> {
        PackOutside { raw, odb: None }
    }

    /// The packs, as in `pack-<name>.idx`. `None` when one did not come to its end, or when an object could not be read.
    pub fn packs(&self) -> Option<Vec<String>> {
        unsafe {
            if raw::git_pack_outside_known(self.raw) == 0 {
                return None;
            }
            let mut packs = Vec::new();
            loop {
                let name = raw::git_pack_outside_pack(self.raw, packs.len());
                if name.is_null() {
                    return Some(packs);
                }
                packs.push(CStr::from_ptr(name).to_str().ok()?.to_string());
            }
        }
    }

    /// The objects that are named and not in the pack that names them. Another of the packs can have them.
    pub fn outside(&self) -> Vec<Outside> {
        extern "C" fn each(
            id: *const raw::git_oid,
            kinds: libc::c_uint,
            parents: size_t,
            payload: *mut c_void,
        ) -> libc::c_int {
            // SAFETY: the payload is the list below, and libgit2 gives a valid id. (An allocation that fails ends the
            // program: nothing here unwinds.)
            let (list, id) = unsafe { (&mut *(payload as *mut Vec<Outside>), Oid::from_raw(id)) };
            if kinds & raw::GIT_PACK_OUTSIDE_TREE != 0 {
                list.push(Outside { id, kind: Some(ObjectType::Tree), parents: 0 });
            }
            if kinds & raw::GIT_PACK_OUTSIDE_COMMIT != 0 {
                list.push(Outside { id, kind: Some(ObjectType::Commit), parents });
            }
            if kinds & raw::GIT_PACK_OUTSIDE_ANY != 0 {
                list.push(Outside { id, kind: None, parents: 0 });
            }
            0
        }
        let mut list: Vec<Outside> = Vec::new();
        unsafe {
            list.reserve(raw::git_pack_outside_count(self.raw));
            raw::git_pack_outside_foreach(self.raw, Some(each), &mut list as *mut _ as *mut c_void);
        }
        list
    }
}

/// One of `PackOutside::outside`; an object that is named in several ways is there once for each.
#[derive(Debug, Clone, Copy)]
pub struct Outside {
    /// The object.
    pub id: Oid,
    /// What it has to be. `None`: a file, or what a tag names.
    pub kind: Option<ObjectType>,
    /// Of a commit: how often a new commit has it as a parent.
    pub parents: usize,
}

impl Drop for PackOutside<'_> {
    fn drop(&mut self) {
        let Some(odb) = &self.odb else { return };
        unsafe {
            raw::git_odb_set_pack_outside(odb.raw, ptr::null_mut());
            raw::git_pack_outside_free(self.raw);
        }
    }
}

/// A structure to represent a git ODB rstream
pub struct OdbReader<'repo> {
    raw: *mut raw::git_odb_stream,
    _marker: marker::PhantomData<Object<'repo>>,
}

// `git_odb_stream` is not thread-safe internally, so it can't use `Sync`, but moving it to another
// thread and continuing to read will work.
unsafe impl<'repo> Send for OdbReader<'repo> {}

impl<'repo> Binding for OdbReader<'repo> {
    type Raw = *mut raw::git_odb_stream;

    unsafe fn from_raw(raw: *mut raw::git_odb_stream) -> OdbReader<'repo> {
        OdbReader {
            raw,
            _marker: marker::PhantomData,
        }
    }
    fn raw(&self) -> *mut raw::git_odb_stream {
        self.raw
    }
}

impl<'repo> Drop for OdbReader<'repo> {
    fn drop(&mut self) {
        unsafe { raw::git_odb_stream_free(self.raw) }
    }
}

impl<'repo> io::Read for OdbReader<'repo> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let ptr = buf.as_ptr() as *mut c_char;
        let len = buf.len();
        let res = unsafe { raw::git_odb_stream_read(self.raw, ptr, len) };
        if res < 0 {
            Err(io::Error::other("Read error"))
        } else {
            Ok(res as _)
        }
    }
}

/// A structure to represent a git ODB wstream
pub struct OdbWriter<'repo> {
    raw: *mut raw::git_odb_stream,
    _marker: marker::PhantomData<Object<'repo>>,
}

// `git_odb_stream` is not thread-safe internally, so it can't use `Sync`, but moving it to another
// thread and continuing to write will work.
unsafe impl<'repo> Send for OdbWriter<'repo> {}

impl<'repo> OdbWriter<'repo> {
    /// Finish writing to an ODB stream
    ///
    /// This method can be used to finalize writing object to the database and get an identifier.
    /// The object will take its final name and will be available to the odb.
    /// This method will fail if the total number of received bytes differs from the size declared with odb_writer()
    pub fn finalize(self) -> Result<Oid, Error> {
        let mut raw = crate::util::zeroed_raw_oid();
        unsafe {
            try_call!(raw::git_odb_stream_finalize_write(&mut raw, self.raw));
            Ok(Binding::from_raw(&raw as *const _))
        }
    }
}

impl<'repo> Binding for OdbWriter<'repo> {
    type Raw = *mut raw::git_odb_stream;

    unsafe fn from_raw(raw: *mut raw::git_odb_stream) -> OdbWriter<'repo> {
        OdbWriter {
            raw,
            _marker: marker::PhantomData,
        }
    }
    fn raw(&self) -> *mut raw::git_odb_stream {
        self.raw
    }
}

impl<'repo> Drop for OdbWriter<'repo> {
    fn drop(&mut self) {
        unsafe { raw::git_odb_stream_free(self.raw) }
    }
}

impl<'repo> io::Write for OdbWriter<'repo> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let ptr = buf.as_ptr() as *const c_char;
        let len = buf.len();
        let res = unsafe { raw::git_odb_stream_write(self.raw, ptr, len) };
        if res < 0 {
            Err(io::Error::other(Error::last_error(res).message()))
        } else {
            Ok(buf.len())
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) struct OdbPackwriterCb<'repo> {
    pub(crate) cb: Option<Box<IndexerProgress<'repo>>>,
}

/// A stream to write a packfile to the ODB
pub struct OdbPackwriter<'repo> {
    raw: *mut raw::git_odb_writepack,
    progress: raw::git_indexer_progress,
    progress_payload_ptr: *mut OdbPackwriterCb<'repo>,
}

impl<'repo> OdbPackwriter<'repo> {
    /// Finish writing the packfile
    pub fn commit(&mut self) -> Result<i32, Error> {
        let writepack = unsafe { &*self.raw };
        let res = match writepack.commit {
            Some(commit) => unsafe { commit(self.raw, &mut self.progress) },
            None => -1,
        };

        if res < 0 {
            Err(Error::last_error(res))
        } else {
            Ok(res)
        }
    }

    /// The callback through which progress is monitored. Be aware that this is
    /// called inline, so performance may be affected.
    pub fn progress<F>(&mut self, cb: F) -> &mut OdbPackwriter<'repo>
    where
        F: FnMut(Progress<'_>) -> bool + 'repo,
    {
        let progress_payload =
            unsafe { &mut *(self.progress_payload_ptr as *mut OdbPackwriterCb<'_>) };

        progress_payload.cb = Some(Box::new(cb) as Box<IndexerProgress<'repo>>);
        self
    }
}

impl<'repo> io::Write for OdbPackwriter<'repo> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let ptr = buf.as_ptr() as *mut c_void;
        let len = buf.len();
        let writepack = unsafe { &*self.raw };
        let res = match writepack.append {
            Some(append) => append(self.raw, ptr, len, &mut self.progress),
            None => -1,
        };
        if res < 0 {
            Err(io::Error::other("Write error"))
        } else {
            Ok(buf.len())
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'repo> Drop for OdbPackwriter<'repo> {
    fn drop(&mut self) {
        let writepack = unsafe { &*self.raw };
        if let Some(free) = writepack.free {
            unsafe { free(self.raw) };
        };

        drop(unsafe { Box::from_raw(self.progress_payload_ptr) });
    }
}

pub type ForeachCb<'a> = dyn FnMut(&Oid) -> bool + 'a;

struct ForeachCbData<'a> {
    pub callback: &'a mut ForeachCb<'a>,
}

extern "C" fn foreach_cb(id: *const raw::git_oid, payload: *mut c_void) -> c_int {
    panic::wrap(|| {
        let data = unsafe { &mut *(payload as *mut ForeachCbData<'_>) };
        let res = {
            let callback = &mut data.callback;
            callback(unsafe { &Binding::from_raw(id) })
        };

        if res {
            0
        } else {
            1
        }
    })
    .unwrap_or(1)
}

pub(crate) extern "C" fn write_pack_progress_cb(
    stats: *const raw::git_indexer_progress,
    payload: *mut c_void,
) -> c_int {
    let ok = panic::wrap(|| {
        let payload = unsafe { &mut *(payload as *mut OdbPackwriterCb<'_>) };

        let callback = match payload.cb {
            Some(ref mut cb) => cb,
            None => return true,
        };

        let progress: Progress<'_> = unsafe { Binding::from_raw(stats) };
        callback(progress)
    });
    if ok == Some(true) {
        0
    } else {
        -1
    }
}

#[cfg(test)]
mod tests {
    use crate::{Buf, ObjectType, Oid, Repository};
    use std::io::prelude::*;
    use tempfile::TempDir;

    #[test]
    fn read() {
        let td = TempDir::new().unwrap();
        let repo = Repository::init(td.path()).unwrap();
        let dat = [4, 3, 5, 6, 9];
        let id = repo.blob(&dat).unwrap();
        let db = repo.odb().unwrap();
        let obj = db.read(id).unwrap();
        let data = obj.data();
        let size = obj.len();
        assert_eq!(size, 5);
        assert_eq!(dat, data);
        assert_eq!(id, obj.id());
    }

    #[test]
    fn read_header() {
        let td = TempDir::new().unwrap();
        let repo = Repository::init(td.path()).unwrap();
        let dat = [4, 3, 5, 6, 9];
        let id = repo.blob(&dat).unwrap();
        let db = repo.odb().unwrap();
        let (size, kind) = db.read_header(id).unwrap();

        assert_eq!(size, 5);
        assert_eq!(kind, ObjectType::Blob);
    }

    #[test]
    fn write() {
        let td = TempDir::new().unwrap();
        let repo = Repository::init(td.path()).unwrap();
        let dat = [4, 3, 5, 6, 9];
        let db = repo.odb().unwrap();
        let id = db.write(ObjectType::Blob, &dat).unwrap();
        let blob = repo.find_blob(id).unwrap();
        assert_eq!(blob.content(), dat);
    }

    #[test]
    fn writer() {
        let td = TempDir::new().unwrap();
        let repo = Repository::init(td.path()).unwrap();
        let dat = [4, 3, 5, 6, 9];
        let db = repo.odb().unwrap();
        let mut ws = db.writer(dat.len(), ObjectType::Blob).unwrap();
        let wl = ws.write(&dat[0..3]).unwrap();
        assert_eq!(wl, 3);
        let wl = ws.write(&dat[3..5]).unwrap();
        assert_eq!(wl, 2);
        let id = ws.finalize().unwrap();
        let blob = repo.find_blob(id).unwrap();
        assert_eq!(blob.content(), dat);
    }

    #[test]
    fn exists() {
        let td = TempDir::new().unwrap();
        let repo = Repository::init(td.path()).unwrap();
        let dat = [4, 3, 5, 6, 9];
        let db = repo.odb().unwrap();
        let id = db.write(ObjectType::Blob, &dat).unwrap();
        assert!(db.exists(id));
    }

    #[test]
    fn exists_prefix() {
        let td = TempDir::new().unwrap();
        let repo = Repository::init(td.path()).unwrap();
        let dat = [4, 3, 5, 6, 9];
        let db = repo.odb().unwrap();
        let id = db.write(ObjectType::Blob, &dat).unwrap();
        let id_prefix_str = &id.to_string()[0..10];
        let id_prefix = Oid::from_str_ext(id_prefix_str, repo.object_format()).unwrap();
        let found_oid = db.exists_prefix(id_prefix, 10).unwrap();
        assert_eq!(found_oid, id);
    }

    #[test]
    fn packwriter() {
        let (_td, repo_source) = crate::test::repo_init();
        let (_td, repo_target) = crate::test::repo_init();
        let mut builder = t!(repo_source.packbuilder());
        let mut buf = Buf::new();
        let (commit_source_id, _tree) = crate::test::commit(&repo_source);
        t!(builder.insert_object(commit_source_id, None));
        t!(builder.write_buf(&mut buf));
        let db = repo_target.odb().unwrap();
        let mut packwriter = db.packwriter().unwrap();
        let expected_len = buf.len();
        let written_bytes = packwriter.write(&buf).unwrap();
        assert_eq!(expected_len, written_bytes);
        packwriter.commit().unwrap();
        let commit_target = repo_target.find_commit(commit_source_id).unwrap();
        assert_eq!(commit_target.id(), commit_source_id);
    }

    #[test]
    fn packwriter_progress() {
        let mut progress_called = false;
        {
            let (_td, repo_source) = crate::test::repo_init();
            let (_td, repo_target) = crate::test::repo_init();
            let mut builder = t!(repo_source.packbuilder());
            let mut buf = Buf::new();
            let (commit_source_id, _tree) = crate::test::commit(&repo_source);
            t!(builder.insert_object(commit_source_id, None));
            t!(builder.write_buf(&mut buf));
            let db = repo_target.odb().unwrap();
            let mut packwriter = db.packwriter().unwrap();
            packwriter.progress(|_| {
                progress_called = true;
                true
            });
            let expected_len = buf.len();
            let written_bytes = packwriter.write(&buf).unwrap();
            assert_eq!(expected_len, written_bytes);
            packwriter.commit().unwrap();
        }
        assert!(progress_called);
    }

    #[test]
    fn write_with_mempack() {
        use crate::{Buf, ResetType};
        use std::io::Write;
        use std::path::Path;

        // Create a repo, add a mempack backend
        let (_td, repo) = crate::test::repo_init();
        let odb = repo.odb().unwrap();
        let mempack = odb.add_new_mempack_backend(1000).unwrap();

        // Sanity check that foo doesn't exist initially
        let foo_file = Path::new(repo.workdir().unwrap()).join("foo");
        assert!(!foo_file.exists());

        // Make a commit that adds foo. This writes new stuff into the mempack
        // backend.
        let (oid1, _id) = crate::test::commit(&repo);
        let commit1 = repo.find_commit(oid1).unwrap();
        t!(repo.reset(commit1.as_object(), ResetType::Hard, None));
        assert!(foo_file.exists());

        // Dump the mempack modifications into a buf, and reset it. This "erases"
        // commit-related objects from the repository. Ensure the commit appears
        // to have become invalid, by checking for failure in `reset --hard`.
        let mut buf = Buf::new();
        mempack.dump(&repo, &mut buf).unwrap();
        mempack.reset().unwrap();
        assert!(repo
            .reset(commit1.as_object(), ResetType::Hard, None)
            .is_err());

        // Write the buf into a packfile in the repo. This brings back the
        // missing objects, and we verify everything is good again.
        let mut packwriter = odb.packwriter().unwrap();
        let expected_len = buf.len();
        let written_bytes = packwriter.write(&buf).unwrap();
        assert_eq!(expected_len, written_bytes);
        packwriter.commit().unwrap();
        t!(repo.reset(commit1.as_object(), ResetType::Hard, None));
        assert!(foo_file.exists());
    }

    #[test]
    fn stream_read() {
        // Test for read impl of OdbReader.
        const FOO_TEXT: &[u8] = b"this is a test";
        let (_td, repo) = crate::test::repo_init();
        let p = repo.path().parent().unwrap().join("foo");
        std::fs::write(&p, FOO_TEXT).unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(std::path::Path::new("foo")).unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let sig = repo.signature().unwrap();
        let head_id = repo.refname_to_id("HEAD").unwrap();
        let parent = repo.find_commit(head_id).unwrap();
        let _commit = repo
            .commit(Some("HEAD"), &sig, &sig, "commit", &tree, &[&parent])
            .unwrap();

        // Try reading from a commit object.
        let odb = repo.odb().unwrap();
        let oid = repo.refname_to_id("HEAD").unwrap();
        let (mut reader, size, ty) = odb.reader(oid).unwrap();
        assert!(ty == ObjectType::Commit);
        let mut x = [0; 10000];
        let r = reader.read(&mut x).unwrap();
        assert!(r == size);

        // Try reading from a blob. This assumes it is a loose object (packed
        // objects can't read).
        let commit = repo.find_commit(oid).unwrap();
        let tree = commit.tree().unwrap();
        let entry = tree.get_name("foo").unwrap();
        let (mut reader, size, ty) = odb.reader(entry.id()).unwrap();
        assert_eq!(size, FOO_TEXT.len());
        assert!(ty == ObjectType::Blob);
        let mut x = [0; 10000];
        let r = reader.read(&mut x).unwrap();
        assert_eq!(r, 14);
        assert_eq!(&x[..FOO_TEXT.len()], FOO_TEXT);
    }

    #[test]
    fn packwriter_leak() {
        // Regression test for https://github.com/rust-lang/git2-rs/issues/1346
        let odb = crate::Odb::new().expect("Should be able to create new Odb");
        let packwriter_err = match odb.packwriter() {
            Err(e) => e,
            Ok(_) => panic!("Expected packwriter() to fail"),
        };
        assert_eq!(
            crate::Error::new(
                crate::ErrorCode::GenericError,
                crate::ErrorClass::Odb,
                "cannot write pack - unsupported in the loaded odb backends"
            ),
            packwriter_err
        );
    }
}
