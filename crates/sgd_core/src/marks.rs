//! Marks of a measurement, not for joining.
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Instant;

static SEEN: Mutex<BTreeMap<&'static str, (usize, u128)>> = Mutex::new(BTreeMap::new());

pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("SGD_MARKS").is_some())
}

pub(crate) fn timed<T>(name: &'static str, work: impl FnOnce() -> T) -> T {
    if !on() {
        return work();
    }
    let begun = Instant::now();
    let done = work();
    add(name, begun);
    done
}

pub(crate) fn add(name: &'static str, begun: Instant) {
    let mut seen = SEEN.lock().unwrap();
    let entry = seen.entry(name).or_default();
    entry.0 += 1;
    entry.1 += begun.elapsed().as_nanos();
}

pub(crate) fn tell(what: &str) {
    if on() {
        let seen = std::mem::take(&mut *SEEN.lock().unwrap());
        let all: Vec<String> =
            seen.iter().map(|(name, (n, ns))| format!("{name}={n}x/{:.2}ms", *ns as f64 / 1e6)).collect();
        println!("MARK {what}: {}", all.join(" "));
    }
}
