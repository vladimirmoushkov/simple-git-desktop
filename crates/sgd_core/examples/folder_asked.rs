//! For a probe: what it takes on Windows to ask a folder whether capitals count in it, beside asking the disk for one name in it.
//!
//!   folder_asked <folder>

#[cfg(not(windows))]
fn main() {
    println!("only on Windows");
}

#[cfg(windows)]
fn main() {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;
    use std::time::Instant;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        FileCaseSensitiveInfo, FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW,
        GetFileInformationByHandleEx, WIN32_FIND_DATAW,
    };

    /// As the app asks: opened for the attributes only (FILE_READ_ATTRIBUTES, FILE_FLAG_BACKUP_SEMANTICS).
    fn folder_says(folder: &Path) -> Result<u32, i32> {
        let error = |error: std::io::Error| error.raw_os_error().unwrap_or(-1);
        let open = std::fs::File::options().access_mode(0x80).custom_flags(0x0200_0000).open(folder).map_err(error)?;
        let mut flags = u32::MAX;
        let to = std::ptr::from_mut(&mut flags).cast();
        // SAFETY: the handle is open for the length of the call, and the answer is one number of four bytes.
        let said = unsafe { GetFileInformationByHandleEx(open.as_raw_handle(), FileCaseSensitiveInfo, to, 4) };
        if said == 0 { Err(error(std::io::Error::last_os_error())) } else { Ok(flags) }
    }

    fn is_there(path: &Path) -> bool {
        let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: a structure of plain numbers, for which zero is a value.
        let mut found: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
        let (to, filter) = (std::ptr::from_mut(&mut found).cast(), std::ptr::null());
        // SAFETY: the path ends with a zero, and `to` is the structure that this level fills.
        let handle = unsafe { FindFirstFileExW(path.as_ptr(), FindExInfoBasic, to, FindExSearchNameMatch, filter, 0) };
        if handle != INVALID_HANDLE_VALUE {
            // SAFETY: the handle was opened just now.
            unsafe { FindClose(handle) };
        }
        handle != INVALID_HANDLE_VALUE
    }

    let words: Vec<String> = std::env::args().collect();
    for count in [10_000, 100_000] {
        let folder = Path::new(&words[1]).join(format!("folder-{count}"));
        std::fs::create_dir_all(&folder).unwrap();
        let name = |number: usize| folder.join(format!("file_name_{number:06}.txt"));
        (0..count).for_each(|number| std::fs::write(name(number), b"x\n").unwrap());
        let (mut says, mut asks) = (Vec::new(), Vec::new());
        for turn in 0..1_000 {
            let file = name(turn * (count / 1_000));
            let begun = Instant::now();
            assert_eq!(folder_says(&folder), Ok(0));
            says.push(begun.elapsed().as_secs_f64() * 1e6);
            let begun = Instant::now();
            assert!(is_there(&file));
            asks.push(begun.elapsed().as_secs_f64() * 1e6);
        }
        let first = says[0];
        let [says, asks] = [says, asks].map(|mut times| {
            times.sort_by(f64::total_cmp);
            (times[0], times[times.len() / 2])
        });
        println!(
            "EVIDENCE|a folder of {count} names says whether capitals count: first {first:.1}, least {:.1}, median {:.1} us; \
             one name asked of the disk: least {:.1}, median {:.1} us",
            says.0, says.1, asks.0, asks.1
        );
    }
}
