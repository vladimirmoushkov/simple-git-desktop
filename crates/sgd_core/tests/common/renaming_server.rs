//! For the tests of the engine and of the window.

use std::path::Path;

/// A server that offers the branches and tags of `repository` with other names: `git://`, each
/// pair is what the list of references says instead (of the same length), which no Git server would: it leaves such names out.
pub fn renaming_server(repository: &Path, names: &'static [(&'static str, &'static str)]) -> u16 {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let repository = repository.to_path_buf();
    fn packet(from: &mut impl Read) -> Option<Vec<u8>> {
        let mut head = [0u8; 4];
        from.read_exact(&mut head).ok()?;
        let length = usize::from_str_radix(std::str::from_utf8(&head).unwrap(), 16).unwrap();
        let mut packet = head.to_vec();
        packet.resize(length.max(4), 0);
        from.read_exact(&mut packet[4..]).ok()?;
        Some(packet)
    }
    // (`std::io::copy` hands bytes from a connection to a pipe only when there are many)
    fn pass_on(from: &mut impl Read, to: &mut impl Write) {
        let mut buffer = [0u8; 8192];
        while let Ok(length @ 1..) = from.read(&mut buffer) {
            if to.write_all(&buffer[..length]).is_err() {
                break;
            }
        }
    }
    let serve = move |mut connection: std::net::TcpStream| -> Option<()> {
        packet(&mut connection)?;
        let mut server = super::common::command()
            .arg("upload-pack")
            .arg(&repository)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let (mut input, mut output) = (server.stdin.take().unwrap(), server.stdout.take().unwrap());
        let mut asked = connection.try_clone().unwrap();
        std::thread::spawn(move || pass_on(&mut asked, &mut input));
        while let Some(mut line) = packet(&mut output) {
            for (from, to) in names {
                assert_eq!(from.len(), to.len());
                if let Some(at) = line.windows(from.len()).position(|part| part == from.as_bytes()) {
                    line[at..at + to.len()].copy_from_slice(to.as_bytes());
                }
            }
            if connection.write_all(&line).is_err() || line == b"0000" {
                break;
            }
        }
        pass_on(&mut output, &mut connection);
        let _ = connection.shutdown(std::net::Shutdown::Both);
        drop(output);
        server.wait().ok().map(drop)
    };
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let serve = serve.clone();
            std::thread::spawn(move || serve(connection.unwrap()));
        }
    });
    port
}
