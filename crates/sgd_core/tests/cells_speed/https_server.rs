//! The HTTPS server of `https_transfer_speed.rs`: `native_transport/http_backend_server.py` on 127.0.0.1 with a test
//! authority and a server certificate made by the openssl program. Its folder is in the tests' temporary folder, and the
//! server ends with the returned value (or with the test binary, which holds its standard input).

use super::common;
use super::support::*;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// The variable that turns the transport tests on, and with them this cell.
pub const GATE: &str = "SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS";

pub fn enabled() -> bool {
    std::env::var(GATE).is_ok_and(|value| value == "1")
}

/// No Git for Windows installation for the engine to read a system file from (as the transport tests set it).
pub fn engine_variables() -> Vec<(String, String)> {
    let empty = environment().root.join("no-programs").display().to_string();
    vec![("ProgramFiles".to_string(), empty.clone()), ("LOCALAPPDATA".to_string(), empty)]
}

pub struct Server {
    pub port: u16,
    /// The authority's certificate (PEM), which Git is told to trust.
    pub authority: PathBuf,
    /// The server's certificate (DER), which the engine is told to trust.
    pub certificate: Vec<u8>,
    root: PathBuf,
    child: Child,
}

fn openssl(dir: &Path, args: &[&str]) {
    let output = Command::new("openssl").args(args).current_dir(dir).output().expect("run openssl");
    assert!(output.status.success(), "openssl {args:?}: {}", String::from_utf8_lossy(&output.stderr));
}

/// Who signs in where the server asks for it.
pub const SIGN_IN: (&str, &str) = ("person", "a-word");

impl Server {
    /// `secure`: https, not http. `asks`: the server wants a sign-in for every request. `distance`: so many milliseconds
    /// there and back.
    pub fn start(secure: bool, asks: bool, distance: u32) -> Server {
        let folder = environment().root.join(format!("https-{secure}-{asks}-{distance}"));
        let root = folder.join("repositories");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            folder.join("server.ext"),
            "subjectAltName=DNS:localhost,IP:127.0.0.1\nbasicConstraints=critical,CA:FALSE\n\
             extendedKeyUsage=serverAuth\n",
        )
        .unwrap();
        // a CA and a certificate signed by it: a certificate that is itself a CA is refused as a server's
        // (SGD_TEST_AUTHORITY: a folder with an authority that this computer trusts, as it does a public server's)
        if let Some(trusted) = std::env::var_os("SGD_TEST_AUTHORITY") {
            for name in ["ca.key", "ca.pem"] {
                std::fs::copy(Path::new(&trusted).join(name), folder.join(name)).expect("the authority");
            }
        } else {
            openssl(
                &folder,
                &[
                    "req",
                    "-x509",
                    "-newkey",
                    "rsa:2048",
                    "-nodes",
                    "-days",
                    "2",
                    "-subj",
                    "/CN=sgd-test-ca",
                    "-addext",
                    "basicConstraints=critical,CA:TRUE",
                    "-keyout",
                    "ca.key",
                    "-out",
                    "ca.pem",
                ],
            );
        }
        openssl(
            &folder,
            &[
                "req",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-subj",
                "/CN=localhost",
                "-keyout",
                "key.pem",
                "-out",
                "server.csr",
            ],
        );
        openssl(
            &folder,
            &[
                "x509",
                "-req",
                "-in",
                "server.csr",
                "-CA",
                "ca.pem",
                "-CAkey",
                "ca.key",
                "-CAcreateserial",
                "-days",
                "2",
                "-extfile",
                "server.ext",
                "-out",
                "cert.pem",
            ],
        );
        openssl(&folder, &["x509", "-in", "cert.pem", "-outform", "der", "-out", "cert.der"]);

        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/native_transport/http_backend_server.py");
        let python = std::env::var("SGD_TEST_PYTHON")
            .unwrap_or_else(|_| if cfg!(windows) { "python".into() } else { "python3".into() });
        let mut command = Command::new(python);
        command.arg("-I").arg(script).arg("--git").arg(common::git_executable()).arg("--root").arg(&root);
        if secure {
            command.arg("--tls-cert").arg(folder.join("cert.pem")).arg("--tls-key").arg(folder.join("key.pem"));
        }
        command.args(["--distance", &distance.to_string()]);
        if asks {
            command.args(["--user", SIGN_IN.0, "--password", SIGN_IN.1]);
        }
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = command.spawn().expect("start the HTTPS server");
        let mut line = String::new();
        BufReader::new(child.stdout.take().expect("stdout")).read_line(&mut line).unwrap();
        let port = line.strip_prefix("READY ").and_then(|rest| rest.trim().parse().ok());
        let port = port.unwrap_or_else(|| panic!("the HTTPS server did not start: {line:?}"));
        let certificate = std::fs::read(folder.join("cert.der")).expect("the certificate");
        Server { port, authority: folder.join("ca.pem"), certificate, root, child }
    }

    /// A new bare repository `name.git` of the server; returns its path.
    pub fn bare(&self, name: &str) -> PathBuf {
        let path = self.root.join(format!("{name}.git"));
        std::fs::create_dir_all(&path).unwrap();
        git_ok(&path, &["init", "-q", "--bare", "--initial-branch=main"]);
        path
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
