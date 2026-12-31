//! Probe, not for joining (Windows): connections that WinHTTP opens ahead, over https, with a server that is 50 ms away. By
//! turns: the ways to set up WinHTTP. A transfer has four requests one after the other, as a fetch has, and each has its
//! time. For the first round also what the server saw of the connections.
//!
//! `ahead_probe <python> <server.py> <certificate> <key> <rounds>`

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
    use std::collections::BTreeMap;
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    const REQUESTS: [(&str, usize); 4] = [("/401", 0), ("/list", 1000), ("/post", 1000), ("/objects", 1000)];

    fn now() -> f64 {
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64()
    }

    fn middle(mut values: Vec<f64>) -> f64 {
        values.sort_by(f64::total_cmp);
        values[values.len() / 2]
    }

    /// (name, keep-alive off, given up, opened ahead, the first that is ready)
    type Set = (&'static str, bool, bool, u32, bool);

    const SETS: [Set; 12] = [
        ("one kept connection", false, false, 0, false),
        ("no keep-alive", true, false, 0, false),
        ("no keep-alive, 1 ahead", true, false, 1, false),
        ("no keep-alive, 2 ahead", true, false, 2, false),
        ("no keep-alive, 3 ahead", true, false, 3, false),
        ("no keep-alive, 4 ahead", true, false, 4, false),
        ("given up, 1 ahead", false, true, 1, false),
        ("given up, 2 ahead", false, true, 2, false),
        ("given up, 3 ahead", false, true, 3, false),
        ("given up, 4 ahead", false, true, 4, false),
        ("no keep-alive, 3 ahead, first ready", true, false, 3, true),
        ("given up, 3 ahead, first ready", false, true, 3, true),
    ];

    pub fn run() {
        let words: Vec<String> = std::env::args().collect();
        let rounds: usize = words[5].parse().unwrap();
        for distance in [50, 0] {
            let mut server = Command::new(&words[1])
                .args([&words[2], &words[3], &words[4], &distance.to_string()])
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut lines = BufReader::new(server.stdout.take().unwrap()).lines();
            let ready = lines.next().unwrap().unwrap();
            let port: u16 = ready.strip_prefix("READY ").unwrap().trim().parse().unwrap();
            let seen: Arc<Mutex<Vec<String>>> = Arc::default();
            let writes = seen.clone();
            std::thread::spawn(move || {
                for line in lines.map_while(Result::ok) {
                    writes.lock().unwrap().push(line);
                }
            });
            for trust in [Trust::Yes, Trust::Beforehand, Trust::Afterwards] {
                let mut times: BTreeMap<usize, Vec<Vec<f64>>> = BTreeMap::new();
                for round in 0..rounds {
                    for turn in 0..SETS.len() {
                        let which = (round + turn) % SETS.len();
                        let (name, off, up, ahead, any) = SETS[which];
                        let way = Way { name, own: true, new: false, up, off, ahead, any, trust: Some(trust) };
                        seen.lock().unwrap().clear();
                        let (begun, start) = (now(), Instant::now());
                        let mut session = Session::new(way, port);
                        let mut each = Vec::new();
                        for (path, length) in REQUESTS {
                            let start = Instant::now();
                            let answer = session.ask(Question { path, length }, Duration::ZERO);
                            each.push(start.elapsed().as_secs_f64() * 1000.0);
                            if let Err(error) = answer {
                                println!("AHEAD|{distance} ms|{trust:?}|{name}|{path}: ERROR {error}");
                            }
                        }
                        each.push(start.elapsed().as_secs_f64() * 1000.0);
                        times.entry(which).or_default().push(each);
                        drop(session);
                        // (what was opened ahead must be gone before the next one begins)
                        std::thread::sleep(Duration::from_millis(3 * distance + 20));
                        if round == 0 {
                            let mut lines = seen.lock().unwrap().clone();
                            lines.sort();
                            let least = lines
                                .iter()
                                .filter_map(|line| line.split(' ').nth(1)?.parse::<u64>().ok())
                                .min()
                                .unwrap_or(0);
                            let told: Vec<String> = lines
                                .iter()
                                .filter_map(|line| {
                                    let (at, rest) = line.split_once(' ')?;
                                    let (number, what) = rest.split_once(' ')?;
                                    let at = (at.parse::<f64>().ok()? - begun) * 1000.0;
                                    Some(format!("{at:.0}:{}:{what}", number.parse::<u64>().ok()? - least + 1))
                                })
                                .collect();
                            println!("SEEN|{distance} ms|{trust:?}|{name}|{}", told.join(", "));
                        }
                    }
                }
                for (which, all) in times {
                    let columns: Vec<String> = (0..=REQUESTS.len())
                        .map(|at| format!("{:.0}", middle(all.iter().map(|each| each[at]).collect())))
                        .collect();
                    println!("AHEAD|{distance} ms|{trust:?}|{}|{}", SETS[which].0, columns.join(" "));
                }
            }
            let _ = server.kill();
            let _ = server.wait();
        }
    }
}
