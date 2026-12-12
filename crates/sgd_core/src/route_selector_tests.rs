//! The per-repository status route choice. Port of `RouteSelectorTests.cs`.

use crate::native::RouteSelector;

#[test]
fn a_slow_first_native_read_is_a_warm_up_and_the_next_read_measures_native_again() {
    let routes = RouteSelector::new(50.0);
    assert!(routes.prefer_native("r"));
    routes.record("r", true, 900.0); // cold: library load, index cache, startup contention
    assert!(routes.prefer_native("r")); // measured again instead of switching to a process start
    routes.record("r", true, 40.0);
    assert_eq!(routes.snapshot("r").0, Some(40.0)); // replaced, not blended with the warm-up
    for _ in 0..40 {
        assert!(routes.prefer_native("r")); // fast enough: Git's status is never started
    }
}

#[test]
fn a_native_route_that_stays_slow_is_compared_with_git_after_the_warm_up() {
    let routes = RouteSelector::new(50.0);
    routes.record("r", true, 900.0);
    assert!(routes.prefer_native("r"));
    routes.record("r", true, 400.0);
    assert!(!routes.prefer_native("r")); // no Git timing yet: measure it
    routes.record("r", false, 100.0);
    assert!(!routes.prefer_native("r")); // Git is cheaper
}

#[test]
fn a_declined_native_read_is_not_retried_as_a_warm_up() {
    let routes = RouteSelector::new(50.0);
    routes.record("r", true, f64::INFINITY);
    assert!(!routes.prefer_native("r"));
}
