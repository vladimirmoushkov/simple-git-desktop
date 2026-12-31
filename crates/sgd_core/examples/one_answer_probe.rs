//! Probe, not for joining (Windows): each request has its own answer. The server is in this program, and says more behind
//! some of its answers. By turns: the ways to set up WinHTTP. First one transfer after the other, then eight at once, then
//! what WinHTTP reports.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
#[path = "probe_winhttp/mod.rs"]
mod winhttp;

#[cfg(windows)]
fn main() {
    probe::run();
}

#[cfg(windows)]
mod probe {
    use super::winhttp::*;
    use std::collections::{BTreeMap, HashMap};
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// The bytes that stand behind the first answer: a whole answer, which nobody has asked for.
    const BEHIND: &str = "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nB";

    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
    enum Behind {
        Nothing,
        InOnePiece,
        /// Milliseconds after the answer.
        Later(u64),
    }

    /// The connection on which the first request of a try came.
    type Firsts = Arc<Mutex<HashMap<u64, usize>>>;

    fn serve(mut connection: TcpStream, number: usize, firsts: &Firsts) {
        connection.set_nodelay(true).unwrap();
        let mut asked = 0;
        loop {
            let (mut head, mut byte) = (Vec::new(), [0]);
            while !head.ends_with(b"\r\n\r\n") {
                match connection.read(&mut byte) {
                    Ok(1) => head.push(byte[0]),
                    _ => return,
                }
            }
            asked += 1;
            // GET /first/<try>/<body>/<behind>, GET /second/<try>
            let head = String::from_utf8_lossy(&head).into_owned();
            let words: Vec<&str> = head.split(' ').nth(1).unwrap().split('/').collect();
            let id: u64 = words[2].parse().unwrap();
            if words[1] == "second" {
                // S: on the connection of the first one; O: on that of another transfer; N: on a new one
                let on = match firsts.lock().unwrap().remove(&id) == Some(number) {
                    true => "S",
                    false if asked > 1 => "O",
                    false => "N",
                };
                let answer = format!("HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n{on}");
                if connection.write_all(answer.as_bytes()).is_err() {
                    return;
                }
                continue;
            }
            firsts.lock().unwrap().insert(id, number);
            let mut answer = match words[3] {
                "true" => format!("HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n{}", "x".repeat(1000)),
                _ => "HTTP/1.1 301 Moved\r\nLocation: /x\r\nContent-Length: 0\r\n\r\n".to_string(),
            };
            let late: i64 = words[4].parse().unwrap();
            if late == 0 {
                answer += BEHIND;
            }
            if connection.write_all(answer.as_bytes()).is_err() {
                return;
            }
            if late > 0 {
                std::thread::sleep(Duration::from_millis(late as u64));
                if connection.write_all(BEHIND.as_bytes()).is_err() {
                    return;
                }
            }
        }
    }

    /// A server of its own, so that nothing comes from the rows before.
    fn server() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let firsts = Firsts::default();
            for (number, connection) in listener.incoming().enumerate() {
                let Ok(connection) = connection else { continue };
                let firsts = firsts.clone();
                std::thread::spawn(move || serve(connection, number, &firsts));
            }
        });
        port
    }

    fn first(id: u64, body: bool, behind: Behind) -> (String, usize) {
        let late = match behind {
            Behind::Nothing => -1,
            Behind::InOnePiece => 0,
            Behind::Later(late) => late as i64,
        };
        (format!("/first/{id}/{body}/{late}"), if body { 1000 } else { 0 })
    }

    fn number() -> u64 {
        static NUMBER: AtomicU64 = AtomicU64::new(0);
        NUMBER.fetch_add(1, Ordering::Relaxed)
    }

    fn got(answer: Result<Answer, u32>) -> String {
        match answer.map(|answer| answer.first) {
            Ok(b'S') => "same connection".to_string(),
            Ok(b'O') => "another one's connection".to_string(),
            Ok(b'N') => "new connection".to_string(),
            Ok(b'B') => "WRONG ANSWER".to_string(),
            Ok(other) => format!("byte {other}"),
            Err(error) => format!("ERROR {error}"),
        }
    }

    const NOT: Duration = Duration::ZERO;

    /// Two questions: `apart`, each in a transfer of its own, one after the other.
    fn two(way: Way, body: bool, behind: Behind, pause: u64, port: u16, apart: bool) -> String {
        let id = number();
        let (path, length) = first(id, body, behind);
        let mut session = Session::new(way, port);
        if let Err(error) = session.ask(Question { path: &path, length }, NOT) {
            return format!("first: error {error}");
        }
        if apart {
            drop(session);
            session = Session::new(way, port);
        }
        if pause > 0 {
            std::thread::sleep(Duration::from_millis(pause));
        }
        got(session.ask(Question { path: &format!("/second/{id}"), length: 1 }, NOT))
    }

    pub fn run() {
        let rounds: usize = std::env::args().nth(1).map_or(10, |rounds| rounds.parse().unwrap());
        let all = [Behind::Nothing, Behind::InOnePiece, Behind::Later(1)];
        for apart in [true, false] {
            for way in WAYS {
                for body in [false, true] {
                    for behind in all {
                        for pause in [0, 1, 10] {
                            let mut said = BTreeMap::new();
                            for _ in 0..12 {
                                *said.entry(two(way, body, behind, pause, server(), apart)).or_insert(0) += 1;
                            }
                            let transfers = if apart { "first transfer, second transfer" } else { "one transfer" };
                            println!("ONE|{}|{transfers}, body {body}, {behind:?}, pause {pause}|{said:?}", way.name);
                        }
                    }
                }
            }
        }
        type Row = (usize, bool, Behind, u64);
        let counts: Mutex<BTreeMap<Row, BTreeMap<String, u32>>> = Mutex::default();
        for round in 0..rounds {
            for turn in 0..WAYS.len() {
                let way = (round + turn) % WAYS.len();
                for body in [false, true] {
                    for behind in all {
                        for pause in [0, 3] {
                            // (eight at once, as when several folders are fetched)
                            let (port, done) = (server(), AtomicUsize::new(0));
                            std::thread::scope(|scope| {
                                for _ in 0..8 {
                                    scope.spawn(|| {
                                        while done.fetch_add(1, Ordering::Relaxed) < 40 {
                                            let said = two(WAYS[way], body, behind, pause, port, false);
                                            let mut counts = counts.lock().unwrap();
                                            *counts
                                                .entry((way, body, behind, pause))
                                                .or_default()
                                                .entry(said)
                                                .or_default() += 1;
                                        }
                                    });
                                }
                            });
                        }
                    }
                }
            }
        }
        for ((way, body, behind, pause), said) in &*counts.lock().unwrap() {
            println!("ALL|{}|body {body}, {behind:?}, pause {pause}|{said:?}", WAYS[*way].name);
        }
        for way in &WAYS[..2] {
            for body in [false, true] {
                for behind in [Behind::Nothing, Behind::InOnePiece] {
                    for _ in 0..3 {
                        let (path, length) = first(number(), body, behind);
                        let mut session = Session::new(*way, server());
                        let question = Question { path: &path, length };
                        let answer = session.ask(question, Duration::from_millis(100));
                        let said = answer.map(|answer| {
                            let end = answer.reports.iter().position(|&(code, _)| code == 0).unwrap();
                            let after = &answer.reports[end.saturating_sub(2)..];
                            format!(
                                "brought {:?}; {}",
                                answer.brought,
                                after.iter().map(|(code, at)| format!("{code:x}@{at} ")).collect::<String>()
                            )
                        });
                        println!("SIGN|{}|body {body}, {behind:?}|{said:?}", way.name);
                    }
                }
            }
        }
    }
}
