use crate::util::Binding;
use crate::{panic, raw, ObjectType, Oid};
use libc::{c_int, c_void, size_t};
use std::marker;
use std::slice;

/// What a push sends, as it is listed, and what the remote named before.
pub struct PushObjects<'a> {
    pack: *mut raw::git_packbuilder,
    heads: &'a [*const raw::git_remote_head],
    _marker: marker::PhantomData<&'a raw::git_packbuilder>,
}

type ObjectCb<'a> = dyn FnMut(Oid, Option<ObjectType>, usize) -> bool + 'a;

impl<'a> PushObjects<'a> {
    pub(crate) unsafe fn from_raw_parts(
        pack: *mut raw::git_packbuilder,
        heads: *mut *const raw::git_remote_head,
        len: size_t,
    ) -> PushObjects<'a> {
        PushObjects {
            pack,
            heads: match len {
                0 => &[],
                _ => slice::from_raw_parts(heads, len),
            },
            _marker: marker::PhantomData,
        }
    }

    /// How many objects go out.
    pub fn len(&self) -> usize {
        unsafe { raw::git_packbuilder_object_count(self.pack) }
    }

    /// Whether no object goes out.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Calls `cb` with each object: its id, its kind when the list has one,
    /// and its size. No object is read. `false` ends it, and is returned.
    pub fn foreach<F>(&self, mut cb: F) -> bool
    where
        F: FnMut(Oid, Option<ObjectType>, usize) -> bool,
    {
        let mut cb: &mut ObjectCb<'_> = &mut cb;
        let code = unsafe {
            raw::git_packbuilder_foreach_object(
                self.pack,
                Some(object_cb),
                &mut cb as *mut _ as *mut c_void,
            )
        };
        panic::check();
        code == 0
    }

    /// What the references are at that the remote named.
    pub fn remote_ids(&self) -> impl ExactSizeIterator<Item = Oid> + '_ {
        self.heads
            .iter()
            .map(|head| unsafe { Binding::from_raw(&(**head).oid as *const _) })
    }
}

extern "C" fn object_cb(
    id: *const raw::git_oid,
    kind: raw::git_object_t,
    size: size_t,
    payload: *mut c_void,
) -> c_int {
    let goes_on = panic::wrap(|| unsafe {
        let cb = &mut *(payload as *mut &mut ObjectCb<'_>);
        cb(Binding::from_raw(id), ObjectType::from_raw(kind), size)
    });
    match goes_on {
        Some(true) => 0,
        _ => 1,
    }
}
