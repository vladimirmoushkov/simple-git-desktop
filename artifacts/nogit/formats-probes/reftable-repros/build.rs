fn main() {
    let include = "../pristine/sys/libgit2/include";
    for name in ["windows_path", "reflog_write"] {
        cc::Build::new().file(format!("src/{name}.c")).include(include).define("main", Some(format!("{name}_main").as_str()))
            .compile(name);
        println!("cargo:rerun-if-changed=src/{name}.c");
    }
}
