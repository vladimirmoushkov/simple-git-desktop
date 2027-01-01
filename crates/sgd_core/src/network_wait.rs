//! What a wait for a server asks the engine (libgit2 with patches 30 and 32, `third_party/libgit2-sys/README.md`): whether
//! the person has cancelled, and how long the server may be silent now. libgit2 waits in slices of 50 ms, for a name, a
//! connection, a TLS or SSH handshake, a sign-in, for room to send and for an answer, and asks after each.
//!
//! Silence is what a dead server does, so the read timeout counts, but for two moments in which a server has work that can
//! take it minutes without a word: it counts the objects of a fetch before the first byte of the pack, and it checks a pack
//! after its last byte came. Git waits then for as long as it takes, and so does the engine. That the other machine is gone
//! is noticed by TCP's keepalive, and the person can cancel.
//!
//! A push over http tells here, too, what has become of its request (patch 54): nothing is out, it is being sent, all of it is
//! out. Only from its first byte on can a push that ends badly have changed the remote.
//!
//! Before the first request to a server it asks here which certificate the person has accepted there (patch 157, Windows).
//!
//! libgit2 asks on the thread that waits, which is the one that started the operation, so what it needs is kept per thread:
//! an operation that is cancelled stops no other one.

use crate::cancel::Cancel;
use crate::network_certificates::{Hash, Known};
use std::cell::RefCell;
use std::ffi::{CStr, c_char, c_int, c_uchar};
use std::sync::Once;
use std::sync::atomic::{AtomicU64, Ordering};

const STOP: c_int = 0;
const LIMIT: c_int = 1;
const TALKS: c_int = 2;
const WORKS: c_int = 3;
const PUSH_NOTHING: c_int = 4;
const PUSH_SENDING: c_int = 5;
const PUSH_SENT: c_int = 6;
const PUSH_KEEP: c_int = 7;
const PUSH_CLOSED: c_int = 8;
const PUSH_ALONE: c_int = 9;
const LEAST_TLS: c_int = 10;
const NO_TLS: c_int = 11;

const ACCEPTED_KNOWN: c_int = 0;
const ACCEPTED_ANOTHER: c_int = 1;

/// What the server may have got of the request that carries a push.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PushRequest {
    /// Nothing, or all that went out was refused for want of a sign-in.
    Nothing,
    Sending,
    Sent,
    /// It went as one request on a connection that had been used before, and that ended without a byte of an answer.
    Closed,
}

unsafe extern "C" {
    fn git_server_wait_set_callback(callback: Option<extern "C" fn(c_int, c_int) -> c_int>);
    fn git_server_accepted_set_callback(callback: Option<extern "C" fn(c_int, *const c_char, *mut c_uchar) -> c_int>);
}

struct Waiting {
    /// Which `Waits` it belongs to: they need not end in the order they began.
    id: u64,
    cancel: Cancel,
    /// The server counts, or checks a pack.
    works: bool,
    /// How long it may do so in silence, in milliseconds (0: as long as it takes).
    work_limit: c_int,
    push: PushRequest,
    /// How many bytes of a push are kept in memory to be sent again after a sign-in; None: libgit2's own limit.
    push_keep: Option<c_int>,
    /// The push goes on a connection that had no request before it.
    push_alone: bool,
    /// The oldest version of TLS that a connection may have, as libgit2 counts them (13 is 1.3); 0: as libgit2 has it, 1.2.
    least_tls: c_int,
    /// The last connection failed because the server and this computer found no version of TLS for both.
    no_tls: bool,
    /// The certificates that the person has accepted.
    known: Known,
}

thread_local! {
    static WAITING: RefCell<Vec<Waiting>> = const { RefCell::new(Vec::new()) };
}

extern "C" fn answer(what: c_int, value: c_int) -> c_int {
    // (never a panic into C: a thread that ends, or a list in use, leaves the usual limit)
    WAITING
        .try_with(|waiting| {
            let Ok(mut waiting) = waiting.try_borrow_mut() else { return None };
            let now = waiting.last_mut()?;
            match what {
                STOP => Some(c_int::from(now.cancel.is_cancelled())),
                LIMIT => Some(if now.works { now.work_limit } else { value }),
                // (what stood before: whoever sends while an answer is awaited puts it back)
                TALKS | WORKS => Some(c_int::from(std::mem::replace(&mut now.works, what == WORKS))),
                PUSH_NOTHING | PUSH_SENDING | PUSH_SENT | PUSH_CLOSED => {
                    now.push = match what {
                        PUSH_NOTHING => PushRequest::Nothing,
                        PUSH_SENDING => PushRequest::Sending,
                        PUSH_CLOSED => PushRequest::Closed,
                        _ => PushRequest::Sent,
                    };
                    Some(0)
                }
                PUSH_ALONE => Some(c_int::from(now.push_alone)),
                PUSH_KEEP => Some(now.push_keep.unwrap_or(value)),
                LEAST_TLS => {
                    now.no_tls = false;
                    Some(now.least_tls.max(value))
                }
                NO_TLS => {
                    now.no_tls = true;
                    Some(0)
                }
                _ => Some(0),
            }
        })
        .ok()
        .flatten()
        .unwrap_or(if matches!(what, LIMIT | PUSH_KEEP | LEAST_TLS) { value } else { 0 })
}

/// libgit2 gives a name that ends in a NUL, and room for 32 bytes. (Never a panic into C, as above: then nothing is known.)
extern "C" fn accepted(what: c_int, host: *const c_char, hash: *mut c_uchar) -> c_int {
    if host.is_null() || hash.is_null() {
        return 0;
    }
    // SAFETY: see above; both are there until this returns, and nobody else has them.
    let (host, hash) = unsafe { (CStr::from_ptr(host), &mut *hash.cast::<Hash>()) };
    let Ok(host) = host.to_str() else { return 0 };
    let answer = WAITING.try_with(|waiting| {
        let waiting = waiting.try_borrow().ok()?;
        let known = &waiting.last()?.known;
        match what {
            ACCEPTED_KNOWN => {
                *hash = known.of(host)?;
                Some(true)
            }
            ACCEPTED_ANOTHER => Some(known.begins_again_without(host, *hash)),
            _ => None,
        }
    });
    c_int::from(answer.ok().flatten().unwrap_or(false))
}

/// The answer of the engine, for a test that stands between libgit2 and it.
#[doc(hidden)]
pub fn server_wait_answer_for_tests(what: c_int, value: c_int) -> c_int {
    answer(what, value)
}

/// How long the server may be silent now, for a wait that is not libgit2's (the pipes of the person's own ssh program): the
/// usual limit, or None while it works for as long as that takes.
pub(crate) fn silence_allowed(usual: std::time::Duration) -> Option<std::time::Duration> {
    let millis = c_int::try_from(usual.as_millis()).unwrap_or(c_int::MAX).max(1);
    match answer(LIMIT, millis) {
        0 => None,
        now if now == millis => Some(usual),
        now => Some(std::time::Duration::from_millis(now as u64)),
    }
}

/// The waits of this thread belong to one operation until this is dropped.
pub(crate) struct Waits {
    id: u64,
    // (it must be dropped by the thread that made it)
    _here: std::marker::PhantomData<*const ()>,
}

pub(crate) fn begin(cancel: &Cancel, work_limit: Option<std::time::Duration>) -> Waits {
    static CALLBACK: Once = Once::new();
    static NEXT: AtomicU64 = AtomicU64::new(0);
    // SAFETY: two plain functions that live as long as the process; they are set before the first connection of any thread,
    // as every connection begins here.
    CALLBACK.call_once(|| unsafe {
        git_server_wait_set_callback(Some(answer));
        git_server_accepted_set_callback(Some(accepted));
    });
    let work_limit = work_limit.map_or(0, |limit| limit.as_millis().clamp(1, c_int::MAX as u128) as c_int);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    WAITING.with(|waiting| {
        waiting.borrow_mut().push(Waiting {
            id,
            cancel: cancel.clone(),
            works: false,
            work_limit,
            push: PushRequest::Nothing,
            push_keep: None,
            push_alone: false,
            least_tls: 0,
            no_tls: false,
            known: Known::default(),
        });
    });
    Waits { id, _here: std::marker::PhantomData }
}

impl Waits {
    fn with<T>(&self, use_it: impl FnOnce(&mut Waiting) -> T) -> Option<T> {
        WAITING.with(|waiting| waiting.borrow_mut().iter_mut().find(|one| one.id == self.id).map(use_it))
    }

    pub(crate) fn push_request(&self) -> PushRequest {
        self.with(|one| one.push).unwrap_or(PushRequest::Nothing)
    }

    /// Before a new connection.
    pub(crate) fn nothing_is_pushed(&self) {
        self.with(|one| one.push = PushRequest::Nothing);
    }

    pub(crate) fn keep_of_a_push(&self, bytes: Option<c_int>) {
        self.with(|one| one.push_keep = bytes);
    }

    pub(crate) fn push_goes_alone(&self) {
        self.with(|one| one.push_alone = true);
    }

    /// The connections of this operation have TLS 1.`minor` or later.
    pub(crate) fn least_tls(&self, minor: u8) {
        self.with(|one| one.least_tls = 10 + c_int::from(minor));
    }

    /// The certificates that the person has accepted, for the first request to each server.
    pub(crate) fn knows(&self, known: Known) {
        self.with(|one| one.known = known);
    }

    /// The operation goes by this one (DER) from now on.
    pub(crate) fn holds(&self, host: &str, der: &[u8]) {
        self.with(|one| one.known.hold(host, der));
    }

    /// The last connection failed because the server and this computer found no version of TLS for both.
    pub(crate) fn no_tls(&self) -> bool {
        self.with(|one| one.no_tls).unwrap_or(false)
    }
}

impl Drop for Waits {
    fn drop(&mut self) {
        let _ = WAITING.try_with(|waiting| waiting.borrow_mut().retain(|one| one.id != self.id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn silence_is_allowed_only_while_the_server_works_and_only_for_the_operation_that_waits() {
        let cancel = Cancel::new();
        assert_eq!((answer(LIMIT, 7), answer(STOP, 0)), (7, 0), "nobody waits");
        let outer = begin(&cancel, None);
        assert_eq!(answer(LIMIT, 7), 7, "connecting");
        answer(WORKS, 0);
        assert_eq!(answer(LIMIT, 7), 0, "as long as it takes");
        {
            let other = Cancel::new();
            let _inner = begin(&other, Some(Duration::from_millis(30)));
            assert_eq!(answer(LIMIT, 7), 7, "a connection of its own");
            answer(WORKS, 0);
            assert_eq!(answer(LIMIT, 7), 30);
            cancel.cancel();
            assert_eq!(answer(STOP, 0), 0, "the other operation was cancelled");
        }
        assert_eq!((answer(LIMIT, 7), answer(STOP, 0)), (0, 1));
        let usual = Duration::from_millis(7);
        assert_eq!(silence_allowed(usual), None, "the ssh program's pipes, the same");
        assert_eq!(answer(TALKS, 0), 1, "it was at work until then");
        assert_eq!(answer(LIMIT, 7), 7, "a new connection");
        assert_eq!(answer(TALKS, 0), 0);
        assert_eq!(silence_allowed(usual), Some(usual));
        drop(outer);
        assert_eq!((answer(LIMIT, 7), answer(STOP, 0)), (7, 0));
    }

    #[test]
    fn what_became_of_a_push_is_known_for_the_operation_that_pushes() {
        assert_eq!(answer(PUSH_KEEP, 9), 9, "nobody pushes");
        answer(PUSH_SENT, 0);
        let outer = begin(&Cancel::new(), None);
        assert_eq!((outer.push_request(), answer(PUSH_KEEP, 9)), (PushRequest::Nothing, 9));
        outer.keep_of_a_push(Some(0));
        answer(PUSH_SENDING, 0);
        let inner = begin(&Cancel::new(), None);
        assert_eq!((inner.push_request(), answer(PUSH_KEEP, 9)), (PushRequest::Nothing, 9), "one of its own");
        answer(PUSH_SENT, 0);
        assert_eq!((outer.push_request(), inner.push_request()), (PushRequest::Sending, PushRequest::Sent));
        inner.push_goes_alone();
        assert_eq!(answer(PUSH_ALONE, 0), 1);
        drop(inner);
        assert_eq!((answer(PUSH_KEEP, 9), answer(PUSH_ALONE, 0)), (0, 0));
        answer(PUSH_CLOSED, 0);
        assert_eq!(outer.push_request(), PushRequest::Closed);
        answer(PUSH_NOTHING, 0);
        assert_eq!(outer.push_request(), PushRequest::Nothing);
    }

    #[test]
    fn an_older_tls_is_allowed_by_nobody_s_setting() {
        assert_eq!(answer(LEAST_TLS, 12), 12, "nobody connects");
        let outer = begin(&Cancel::new(), None);
        assert_eq!(answer(LEAST_TLS, 12), 12, "nothing is set");
        outer.least_tls(1);
        assert_eq!(answer(LEAST_TLS, 12), 12, "libgit2's own limit stays");
        outer.least_tls(3);
        assert_eq!((answer(LEAST_TLS, 12), outer.no_tls()), (13, false));
        answer(NO_TLS, 0);
        assert!(outer.no_tls());
        assert_eq!((answer(LEAST_TLS, 12), outer.no_tls()), (13, false), "another connection");
        answer(NO_TLS, 0);
        let inner = begin(&Cancel::new(), None);
        assert_eq!(
            (answer(LEAST_TLS, 12), inner.no_tls(), outer.no_tls()),
            (12, false, true),
            "a connection of its own"
        );
    }

    /// What libgit2 gets, by its own way of asking.
    fn asked(what: c_int, host: &CStr, mut hash: Hash) -> Option<Hash> {
        (accepted(what, host.as_ptr(), hash.as_mut_ptr()) == 1).then_some(hash)
    }

    #[test]
    fn the_accepted_certificate_is_asked_for_by_the_operation_that_connects() {
        use crate::network_certificates::{Accepted, hash_of};
        let (host, none) = (c"one.test", [0; 32]);
        assert_eq!(asked(ACCEPTED_KNOWN, host, none), None, "nobody connects");
        let a = Accepted { host: "one.test".into(), port: 8443, hash: hash_of(b"a") };
        let known = || Known::new(8443, vec![a.clone()], Default::default());
        let outer = begin(&Cancel::new(), None);
        assert_eq!(asked(ACCEPTED_KNOWN, host, none), None, "nothing is accepted");
        outer.knows(known());
        assert_eq!(asked(ACCEPTED_KNOWN, host, none), Some(a.hash));
        assert_eq!(asked(ACCEPTED_KNOWN, c"two.test", none), None);
        assert_eq!(asked(ACCEPTED_KNOWN, c"\xff", none), None);
        {
            let _inner = begin(&Cancel::new(), None);
            assert_eq!(asked(ACCEPTED_KNOWN, host, none), None, "an operation of its own");
        }
        outer.holds("one.test", b"a");
        assert_eq!(asked(ACCEPTED_ANOTHER, host, a.hash), None, "it has gone by one: no way back");
        assert_eq!(asked(ACCEPTED_KNOWN, host, none), Some(a.hash));
        outer.knows(known());
        assert_eq!(asked(ACCEPTED_ANOTHER, host, a.hash), Some(a.hash), "it had gone by none yet");
        assert_eq!(asked(ACCEPTED_KNOWN, host, none), None);
    }

    #[test]
    fn a_cancel_stops_the_waits_of_its_own_operation_only() {
        let (one, other) = (Cancel::new(), Cancel::new());
        assert_eq!(answer(STOP, 0), 0, "nobody waits");
        let first = begin(&one, None);
        one.cancel();
        assert_eq!(answer(STOP, 0), 1);
        std::thread::spawn(|| assert_eq!(answer(STOP, 0), 0, "another thread")).join().unwrap();
        let second = begin(&other, None);
        assert_eq!(answer(STOP, 0), 0, "the operation inside goes on");
        // (they need not end in the order they began)
        drop(first);
        assert_eq!(answer(STOP, 0), 0);
        other.cancel();
        assert_eq!(answer(STOP, 0), 1);
        drop(second);
        assert_eq!(answer(STOP, 0), 0);
    }
}
