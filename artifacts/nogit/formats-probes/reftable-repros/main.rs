extern crate libgit2_sys;
extern "C" { fn windows_path_main() -> i32; fn reflog_write_main() -> i32; }
fn main() {
    let which = std::env::args().nth(1).unwrap();
    let code = unsafe { if which == "path" { windows_path_main() } else { reflog_write_main() } };
    std::process::exit(code);
}
