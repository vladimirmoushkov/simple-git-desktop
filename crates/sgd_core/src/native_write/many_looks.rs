//! Something small that is done for many items, a look at each file of an index above all: by the calling thread, and by
//! helpers as far as the computer has processors for them.
//!
//! A look takes a few microseconds, a thread that is started on a busy computer waits for its processor for up to 20
//! milliseconds. So the calling thread takes portions of the items as the helpers do, gets through all of them when no
//! helper comes, and waits only for portions that a helper has begun. A helper that comes later finds nothing left. It has
//! then touched nothing but the memory that all threads own together (`Work`): no file is looked at after the call has
//! returned.
//!
//! The calling thread starts one helper, and each helper that begins starts two more. So a busy computer costs the start of
//! one thread, and a quiet one has all of them soon. When the time the first items took says that the rest pays for more
//! threads than there are ([`worth`]), the calling thread starts those that are missing.

use super::worktree_writer::{A_WORKERS_PRICE, given_workers, most_workers, new_worker, worth};
use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// So many helpers of the whole program may be waiting for a processor. With more, a call does without another.
const MOST_WAITING: usize = 8;
static WAITING: AtomicUsize = AtomicUsize::new(0);

/// What the calling thread and its helpers own together.
struct Work<T, R, I, W> {
    items: Arc<Vec<T>>,
    init: I,
    work: W,
    /// How many items a portion has (the last one can have fewer), and how many portions there are.
    size: usize,
    portions: usize,
    /// The first portion that nobody has taken; the number of portions or more when none is left.
    next: AtomicUsize,
    /// How many helpers may still be started for this call.
    more: AtomicUsize,
    waiting: &'static AtomicUsize,
    handed_in: Mutex<HandedIn<R>>,
    /// The portions the calling thread waits for are handed in.
    complete: Condvar,
    #[cfg(test)]
    gate: Option<tests::Gate>,
}

struct HandedIn<R> {
    portions: usize,
    answers: Vec<(usize, Vec<R>)>,
    /// Portions whose helper panicked.
    left: Vec<usize>,
    /// The number of portions that the calling thread waits for, once it waits.
    wanted: usize,
}

type Panic = Box<dyn Any + Send>;

/// Does `work` for every item and gives the answers in the order of the items. From `many` items on a helper is started at
/// once; with fewer, only when the time says that it pays. Each thread that takes a portion makes a state of its own
/// (`init`); a portion has at most `portion` items.
///
/// A helper that is not to be had is done without. What a helper left by a panic the calling thread does again, so that a
/// panic goes on there, as with one thread.
pub(super) fn look_at_many<T, R, S, I, W>(
    many: usize,
    items: &Arc<Vec<T>>,
    portion: usize,
    init: I,
    work: W,
) -> impl Iterator<Item = R>
where
    T: Send + Sync + 'static,
    R: Send + 'static,
    I: Fn() -> S + Send + Sync + 'static,
    W: Fn(&mut S, &T) -> R + Send + Sync + 'static,
{
    let count = items.len();
    let given = given_workers(count);
    let threads = given.unwrap_or_else(|| most_workers(count));
    // (small enough that nobody waits long for the last one)
    let size = portion.min(count / (threads * 4)).max(1);
    let shared = Arc::new(Work {
        items: Arc::clone(items),
        init,
        work,
        size,
        portions: count.div_ceil(size),
        next: AtomicUsize::new(0),
        more: AtomicUsize::new(threads - 1),
        waiting: waiting(),
        handed_in: Mutex::new(HandedIn { portions: 0, answers: Vec::new(), left: Vec::new(), wanted: usize::MAX }),
        complete: Condvar::new(),
        #[cfg(test)]
        gate: tests::gate(),
    });
    start(&shared, if given.is_some() { threads - 1 } else { usize::from(count >= many) });
    let begun = Instant::now();
    let panic = shared.take_portions(|done| {
        let more = shared.more.load(SeqCst);
        if more > 0 {
            let left = count.saturating_sub(shared.next.load(SeqCst) * size);
            // (`worth` counts the calling thread too, and can say 0; this is asked at every item, so those started count)
            let helpers = worth(left, done, time_of(done, begun), A_WORKERS_PRICE).min(left).saturating_sub(1);
            start(&shared, helpers.saturating_sub(threads - 1 - more));
        }
    });

    let taken = shared.next.swap(shared.portions, SeqCst).min(shared.portions);
    let mut handed_in = shared.handed_in();
    handed_in.wanted = taken;
    while handed_in.portions < taken {
        handed_in = shared.complete.wait(handed_in).unwrap_or_else(PoisonError::into_inner);
    }
    let mut answers = std::mem::take(&mut handed_in.answers);
    let left = std::mem::take(&mut handed_in.left);
    drop(handed_in);
    if let Some(panic) = panic {
        resume_unwind(panic);
    }
    for at in left {
        answers.push((at, shared.portion(at, &mut None, &mut |_| {})));
    }
    answers.sort_unstable_by_key(|(at, _)| *at);
    answers.into_iter().flat_map(|(_, answers)| answers)
}

impl<T, R, S, I: Fn() -> S, W: Fn(&mut S, &T) -> R> Work<T, R, I, W> {
    fn handed_in(&self) -> MutexGuard<'_, HandedIn<R>> {
        self.handed_in.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The answers of one portion; `each` hears of every item.
    fn portion(&self, at: usize, state: &mut Option<S>, each: &mut dyn FnMut(usize)) -> Vec<R> {
        let state = state.get_or_insert_with(&self.init);
        let first = at * self.size;
        let items = &self.items[first..(first + self.size).min(self.items.len())];
        let answer = |(at, item)| {
            let answer = (self.work)(state, item);
            each(at + 1);
            answer
        };
        items.iter().enumerate().map(answer).collect()
    }

    /// Takes portions until none is left. `each` hears how many items this thread has done. A panic ends it and is given
    /// back; the portion is handed in as one that is left.
    fn take_portions(&self, mut each: impl FnMut(usize)) -> Option<Panic> {
        let mut state = None;
        let mut done = 0;
        loop {
            let at = self.next.fetch_add(1, SeqCst);
            if at >= self.portions {
                return None;
            }
            let answers =
                catch_unwind(AssertUnwindSafe(|| self.portion(at, &mut state, &mut |of_these| each(done + of_these))));
            done += self.size;
            let mut handed_in = self.handed_in();
            handed_in.portions += 1;
            let panic = match answers {
                Ok(answers) => {
                    handed_in.answers.push((at, answers));
                    None
                }
                Err(panic) => {
                    handed_in.left.push(at);
                    Some(panic)
                }
            };
            if handed_in.portions == handed_in.wanted {
                self.complete.notify_one();
            }
            if panic.is_some() {
                return panic;
            }
        }
    }
}

/// Starts at most `wanted` helpers, as long as there is something to take and as many are allowed.
fn start<T, R, S, I, W>(shared: &Arc<Work<T, R, I, W>>, wanted: usize)
where
    T: Send + Sync + 'static,
    R: Send + 'static,
    I: Fn() -> S + Send + Sync + 'static,
    W: Fn(&mut S, &T) -> R + Send + Sync + 'static,
{
    for _ in 0..wanted {
        if shared.next.load(SeqCst) >= shared.portions || !one_less(&shared.more) {
            return;
        }
        if !one_more(shared.waiting, MOST_WAITING) {
            shared.more.fetch_add(1, SeqCst);
            return;
        }
        let own = Arc::clone(shared);
        let helper = move || {
            #[cfg(test)]
            tests::pass(own.gate.as_ref());
            own.waiting.fetch_sub(1, SeqCst);
            start(&own, 2);
            own.take_portions(|_| {});
        };
        if new_worker().spawn(helper).is_err() {
            shared.waiting.fetch_sub(1, SeqCst);
            shared.more.store(0, SeqCst);
            return;
        }
    }
}

fn one_less(count: &AtomicUsize) -> bool {
    count.try_update(SeqCst, SeqCst, |count| count.checked_sub(1)).is_ok()
}

fn one_more(count: &AtomicUsize, most: usize) -> bool {
    count.try_update(SeqCst, SeqCst, |count| (count < most).then_some(count + 1)).is_ok()
}

#[cfg(not(test))]
fn waiting() -> &'static AtomicUsize {
    &WAITING
}

/// How long the calling thread took for its first `done` items.
#[cfg(not(test))]
fn time_of(_done: usize, begun: Instant) -> Duration {
    begun.elapsed()
}

#[cfg(test)]
use tests::{time_of, waiting};

#[cfg(test)]
mod tests {
    use super::super::worktree_writer::{NO_THREADS, set_workers};
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::sync::atomic::AtomicBool;
    use std::thread::ThreadId;

    /// Holds helpers back before they begin, as a computer without a free processor does.
    pub(super) type Gate = Arc<(Mutex<bool>, Condvar)>;

    thread_local! {
        static GATE: RefCell<Option<Gate>> = const { RefCell::new(None) };
        /// The count of this test, so that helpers of other tests are not in its way.
        static OWN_WAITING: Cell<Option<&'static AtomicUsize>> = const { Cell::new(None) };
        /// So long an item takes, whatever the clock says.
        static ONE_TAKES: Cell<Option<Duration>> = const { Cell::new(None) };
    }

    pub(super) fn time_of(done: usize, begun: Instant) -> Duration {
        ONE_TAKES.get().map_or_else(|| begun.elapsed(), |one| one * u32::try_from(done).unwrap())
    }

    pub(super) fn gate() -> Option<Gate> {
        GATE.with_borrow(Clone::clone)
    }

    pub(super) fn pass(gate: Option<&Gate>) {
        if let Some(gate) = gate {
            drop(gate.1.wait_while(gate.0.lock().unwrap(), |closed| *closed).unwrap());
        }
    }

    pub(super) fn waiting() -> &'static AtomicUsize {
        OWN_WAITING.get().unwrap_or(&WAITING)
    }

    fn own_waiting() -> &'static AtomicUsize {
        let own: &'static AtomicUsize = Box::leak(Box::default());
        OWN_WAITING.set(Some(own));
        own
    }

    fn numbers(count: usize) -> Arc<Vec<usize>> {
        Arc::new((0..count).collect())
    }

    /// Waits until no helper of a call with these items is there any more.
    fn all_gone(items: &Arc<Vec<usize>>) {
        let begun = Instant::now();
        while Arc::strong_count(items) > 1 {
            assert!(begun.elapsed() < Duration::from_secs(60), "helpers are still there");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Who did each item, when each takes `one`: how many the calling thread did, and how many threads there were.
    fn who(count: usize, one: Duration) -> (usize, usize) {
        let items = numbers(count);
        let work = move |_: &mut (), number: &usize| {
            std::thread::sleep(one);
            (*number, std::thread::current().id())
        };
        let answers: Vec<(usize, ThreadId)> = look_at_many(200, &items, 8, || (), work).collect();
        assert!(answers.iter().map(|(number, _)| *number).eq(0..count), "the order of {count}");
        let own = std::thread::current().id();
        let threads: std::collections::HashSet<ThreadId> = answers.iter().map(|(_, thread)| *thread).collect();
        (answers.iter().filter(|(_, thread)| *thread == own).count(), threads.len())
    }

    #[test]
    fn many_items_are_shared_and_few_when_they_take_long() {
        own_waiting();
        assert_eq!(who(0, Duration::ZERO), (0, 0));
        assert_eq!(who(1, Duration::from_millis(2)), (1, 1));
        // (tried again: this thread can lose its processor for a while just then)
        assert!((0..5).any(|_| who(199, Duration::ZERO) == (199, 1)), "too few to be shared");
        if most_workers(200) > 1 {
            for (count, one) in [(2_000, 100), (100, 5_000)] {
                let (own, threads) = who(count, Duration::from_micros(one));
                assert!((1..count).contains(&own) && threads > 1, "{count}: {own} by the caller, {threads} threads");
            }
        }
        // (a number that a measurement gives counts here too)
        for threads in [1, 3] {
            set_workers(Some(threads));
            let (own, seen) = who(1_000, Duration::from_micros(200));
            assert!(own > 0 && seen <= threads && (threads > 1) == (seen > 1), "{own} by the caller, {seen} threads");
            set_workers(None);
        }
    }

    /// The calling thread starts no more helpers than the rest pays for, and counts itself and those it has started. None of
    /// them begins here, so all that were started are still waiting.
    #[test]
    fn no_more_helpers_are_started_than_the_rest_pays_for() {
        let waiting = own_waiting();
        ONE_TAKES.set(Some(Duration::from_micros(15)));
        let most = most_workers(1_000) - 1;
        // After 67 items (1 millisecond) the caller says how many threads the rest pays for, 3 milliseconds each. It says so
        // again at each item.
        for (count, helpers, what) in [
            (150, 0, "less than one thread is left"),
            (400, 1, "first one thread, later less: the helper of the beginning stays the only one"),
            (600, 1, "two threads: the caller and the helper of the beginning"),
            (1_000, 3, "four threads"),
            (10_000, 7, "all"),
        ] {
            let gate = Gate::new((Mutex::new(true), Condvar::new()));
            GATE.set(Some(Arc::clone(&gate)));
            let items = numbers(count);
            assert!(look_at_many(200, &items, 64, || (), |_, number| *number).eq(0..count));
            let started = waiting.load(SeqCst);
            *gate.0.lock().unwrap() = false;
            gate.1.notify_all();
            all_gone(&items);
            assert_eq!(started, helpers.min(most), "{count} items: {what}");
        }
        GATE.set(None);
        ONE_TAKES.set(None);
    }

    /// Helpers that get no processor are not waited for. When they come at last, they look at nothing.
    #[test]
    fn a_helper_that_has_not_begun_is_not_waited_for() {
        let waiting = own_waiting();
        let gate = Gate::new((Mutex::new(true), Condvar::new()));
        GATE.set(Some(Arc::clone(&gate)));
        let (made, looked) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let items = numbers(2_000);
        // each call leaves helpers behind, all of them together no more than are allowed
        for call in 1..=20 {
            let (made_here, looked_here) = (Arc::clone(&made), Arc::clone(&looked));
            let answers = look_at_many(
                200,
                &items,
                64,
                move || made_here.fetch_add(1, SeqCst),
                move |_, number| {
                    looked_here.fetch_add(1, SeqCst);
                    (number * 2, std::thread::current().id())
                },
            );
            let own = std::thread::current().id();
            assert!(answers.eq((0..2_000).map(|number| (number * 2, own))), "call {call}");
            assert_eq!((made.load(SeqCst), looked.load(SeqCst)), (call, call * 2_000));
            let here = waiting.load(SeqCst);
            assert!(here <= MOST_WAITING && (most_workers(200) == 1 || here >= call.min(MOST_WAITING)), "{here}");
        }
        *gate.0.lock().unwrap() = false;
        gate.1.notify_all();
        GATE.set(None);
        all_gone(&items);
        assert_eq!((made.load(SeqCst), looked.load(SeqCst), waiting.load(SeqCst)), (20, 40_000, 0));
    }

    /// A helper that has begun with a portion is waited for: nobody looks at anything when the call has returned.
    #[test]
    fn a_helper_that_has_begun_is_waited_for() {
        own_waiting();
        set_workers(Some(4));
        let own = std::thread::current().id();
        for _ in 0..20 {
            let (inside, helped) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
            let (inside_here, helped_here) = (Arc::clone(&inside), Arc::clone(&helped));
            let items = numbers(400);
            let answers = look_at_many(
                200,
                &items,
                4,
                || (),
                move |_, number| {
                    inside_here.fetch_add(1, SeqCst);
                    if std::thread::current().id() == own {
                        // (the calling thread is through long before its helpers)
                        std::thread::sleep(Duration::from_micros(if helped_here.load(SeqCst) { 0 } else { 200 }));
                    } else {
                        helped_here.store(true, SeqCst);
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    inside_here.fetch_sub(1, SeqCst);
                    *number
                },
            );
            assert_eq!(inside.load(SeqCst), 0, "a look goes on after the return");
            assert!(answers.eq(0..400));
            assert!(helped.load(SeqCst), "no helper came");
        }
        set_workers(None);
    }

    /// What a helper leaves by a panic is done by the calling thread. A panic of its own goes on, after the others.
    #[test]
    fn a_panic_of_a_helper_is_made_good_and_one_of_the_caller_goes_on() {
        own_waiting();
        set_workers(Some(4));
        let own = std::thread::current().id();
        for caller_panics in [false, true] {
            let (inside, fell) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
            let (inside_here, fell_here) = (Arc::clone(&inside), Arc::clone(&fell));
            let items = numbers(400);
            let run = || {
                look_at_many(
                    200,
                    &items,
                    4,
                    || (),
                    move |_, number| {
                        let is_own = std::thread::current().id() == own;
                        if is_own {
                            std::thread::sleep(Duration::from_micros(200));
                        }
                        if is_own == caller_panics && (is_own || number % 2 == 1) {
                            fell_here.fetch_add(1, SeqCst);
                            panic!("made for the test");
                        }
                        inside_here.fetch_add(1, SeqCst);
                        std::thread::sleep(Duration::from_micros(if is_own { 0 } else { 500 }));
                        inside_here.fetch_sub(1, SeqCst);
                        *number
                    },
                )
                .collect::<Vec<_>>()
            };
            let answers = catch_unwind(AssertUnwindSafe(run));
            assert_eq!(inside.load(SeqCst), 0, "a look goes on after the return");
            assert_eq!(answers.is_err(), caller_panics);
            assert!(fell.load(SeqCst) > 0, "nobody panicked");
            if let Ok(answers) = answers {
                assert!(answers.into_iter().eq(0..400));
            }
            all_gone(&items);
        }
        set_workers(None);
    }

    #[test]
    fn a_helper_that_is_not_to_be_had_is_done_without() {
        let waiting = own_waiting();
        NO_THREADS.set(true);
        assert_eq!(who(2_000, Duration::from_micros(20)), (2_000, 1));
        NO_THREADS.set(false);
        assert_eq!(waiting.load(SeqCst), 0);
    }
}
