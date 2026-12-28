//! libgit2 without one piece of the memory that it asks for.

use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_int, c_void};

type Take = extern "C" fn(usize, *const c_char, c_int) -> *mut c_void;
type TakeAgain = extern "C" fn(*mut c_void, usize, *const c_char, c_int) -> *mut c_void;

/// `git_allocator`
#[repr(C)]
struct Allocator {
    take: Take,
    take_again: TakeAgain,
    give: extern "C" fn(*mut c_void),
}

unsafe extern "C" {
    fn git_libgit2_opts(option: c_int, ...) -> c_int;
    fn malloc(size: usize) -> *mut c_void;
    fn realloc(at: *mut c_void, size: usize) -> *mut c_void;
    fn free(at: *mut c_void);
}

/// `GIT_OPT_SET_ALLOCATOR`
const SET_ALLOCATOR: c_int = 23;

/// The piece that a thread does not get.
struct Refusal {
    /// How many are asked for until then, of this size or of any; `usize::MAX`: none is given at all.
    left: usize,
    size: Option<usize>,
    look: Box<dyn Fn() -> bool>,
    seen: Option<bool>,
}

thread_local! {
    static REFUSAL: RefCell<Option<Refusal>> = const { RefCell::new(None) };
    /// (what `look` asks for itself is not counted)
    static IS_LOOKING: Cell<bool> = const { Cell::new(false) };
}

fn is_refused(size: usize) -> bool {
    if IS_LOOKING.get() {
        return false;
    }
    REFUSAL.with_borrow_mut(|refusal| {
        let Some(refusal) = refusal.as_mut().filter(|refusal| refusal.size.is_none_or(|only| only == size)) else {
            return false;
        };
        if refusal.left != 1 && refusal.left != usize::MAX {
            refusal.left = refusal.left.saturating_sub(1);
            return false;
        }
        if refusal.left == 1 {
            refusal.left = 0;
        }
        IS_LOOKING.set(true);
        refusal.seen = Some((refusal.look)());
        IS_LOOKING.set(false);
        true
    })
}

extern "C" fn take(size: usize, _: *const c_char, _: c_int) -> *mut c_void {
    if is_refused(size) { std::ptr::null_mut() } else { unsafe { malloc(size) } }
}

extern "C" fn take_again(at: *mut c_void, size: usize, _: *const c_char, _: c_int) -> *mut c_void {
    if is_refused(size) { std::ptr::null_mut() } else { unsafe { realloc(at, size) } }
}

extern "C" fn give(at: *mut c_void) {
    unsafe { free(at) }
}

/// What `job` says when libgit2 does not get the `piece`-th piece of memory (from 1; of `size` bytes, or of any size) that it asks
/// for on this thread, and what `look` said then. `None`: it asked for fewer.
pub fn without_piece<T>(
    piece: usize,
    size: Option<usize>,
    look: impl Fn() -> bool + 'static,
    job: impl FnOnce() -> T,
) -> (T, Option<bool>) {
    static ALLOCATOR: Allocator = Allocator { take, take_again, give };
    static SET: std::sync::Once = std::sync::Once::new();
    // (its memory comes from the same place as before, so what it has can be given back)
    SET.call_once(|| {
        drop(git2::Buf::new());
        assert_eq!(unsafe { git_libgit2_opts(SET_ALLOCATOR, &raw const ALLOCATOR) }, 0);
    });
    REFUSAL.set(Some(Refusal { left: piece, size, look: Box::new(look), seen: None }));
    let result = job();
    let refusal = REFUSAL.take();
    (result, refusal.and_then(|refusal| refusal.seen))
}

/// [`without_piece`], when libgit2 gets no memory at all on this thread.
#[allow(dead_code)]
pub fn without_any<T>(job: impl FnOnce() -> T) -> (T, Option<bool>) {
    without_piece(usize::MAX, None, || true, job)
}
