//! Single-instance messages for systems without a D-Bus session bus.
//!
//! The resident holds a lock file and listens on a loopback port. The port, a
//! random token and the process id are written to a file only this user can
//! read; a request without the token is ignored.
use anyhow::{ensure, Context, Result};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_millis(1500);
const MAX_REQUEST: u64 = 64 * 1024;

/// An action name plus its optional string parameter.
pub type Request = (String, Option<String>);

/// Owned by the resident for its whole lifetime.
pub struct Server { _lock: File }

fn address_file(dir: &Path) -> std::path::PathBuf { dir.join("resident.addr") }

/// Become the resident. Returns None if another process already is.
pub fn serve(dir: &Path, handler: impl Fn(Request) + Send + 'static) -> Result<Option<Server>> {
    fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let lock = File::options().create(true).truncate(false).write(true).open(dir.join("resident.lock"))
        .context("cannot open the resident lock file")?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => return Ok(None),
        Err(fs::TryLockError::Error(error)) => return Err(error).context("cannot lock the resident lock file"),
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).context("cannot open the resident port")?;
    let port = listener.local_addr()?.port();
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| anyhow::anyhow!("no random token available: {error}"))?;
    let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();

    // NamedTempFile is created with owner-only permissions; persisting it
    // means a client never sees a half-written address.
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    write!(file, "{port}\n{token}\n{}\n", std::process::id())?;
    file.flush()?;
    file.persist(address_file(dir)).map_err(|error| error.error)
        .context("cannot publish the resident address")?;

    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if let Some(request) = accept(stream, &token) { handler(request); }
        }
    });
    Ok(Some(Server { _lock: lock }))
}

fn accept(stream: TcpStream, token: &str) -> Option<Request> {
    stream.set_read_timeout(Some(TIMEOUT)).ok()?;
    stream.set_write_timeout(Some(TIMEOUT)).ok()?;
    let mut lines = BufReader::new((&stream).take(MAX_REQUEST)).lines();
    if lines.next()?.ok()? != token { return None; }
    let action = lines.next()?.ok()?;
    let parameter = match lines.next()?.ok()? {
        line if line.is_empty() => None,
        line => Some(line.strip_prefix('=')?.to_owned()),
    };
    (&stream).write_all(b"ok\n").ok()?;
    Some((action, parameter))
}

/// Process id of the resident named in the address file.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn resident_pid(dir: &Path) -> Option<u32> {
    fs::read_to_string(address_file(dir)).ok()?.lines().nth(2)?.parse().ok()
}

/// Send an action to the resident. Returns false when none is running.
pub fn send(dir: &Path, action: &str, parameter: Option<&str>) -> Result<bool> {
    ensure!(!action.contains('\n') && !parameter.is_some_and(|value| value.contains(['\n', '\r'])),
        "requests cannot contain line breaks");
    let Ok(address) = fs::read_to_string(address_file(dir)) else { return Ok(false); };
    let mut lines = address.lines();
    let (Some(port), Some(token)) = (lines.next().and_then(|port| port.parse::<u16>().ok()), lines.next())
        else { return Ok(false); };
    // The file outlives a crashed resident, so a refused connection or a
    // missing reply means there is no resident rather than an error.
    let target = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let Ok(mut stream) = TcpStream::connect_timeout(&target, TIMEOUT) else { return Ok(false); };
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let parameter = parameter.map(|value| format!("={value}")).unwrap_or_default();
    if stream.write_all(format!("{token}\n{action}\n{parameter}\n").as_bytes()).is_err() { return Ok(false); }
    let mut reply = String::new();
    Ok(BufReader::new(stream).read_line(&mut reply).is_ok() && reply == "ok\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn requests_reach_the_only_resident() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!send(dir.path(), "quit", None).unwrap(), "no resident yet");
        let (tx, rx) = mpsc::channel();
        let server = serve(dir.path(), move |request| tx.send(request).unwrap()).unwrap();
        assert!(server.is_some());
        assert!(serve(dir.path(), |_| {}).unwrap().is_none(), "second resident is refused");
        assert!(send(dir.path(), "quit", None).unwrap());
        assert_eq!(rx.recv_timeout(TIMEOUT).unwrap(), ("quit".into(), None));
        assert!(send(dir.path(), "screenshot-request", Some("save\t1\t0\t")).unwrap());
        assert_eq!(rx.recv_timeout(TIMEOUT).unwrap(),
            ("screenshot-request".into(), Some("save\t1\t0\t".into())));
        assert!(send(dir.path(), "quit", Some("a\nb")).is_err());
        assert_eq!(resident_pid(dir.path()), Some(std::process::id()));
    }

    #[test]
    fn wrong_token_and_stale_address_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::channel();
        let _server = serve(dir.path(), move |request| tx.send(request).unwrap()).unwrap().unwrap();
        let address = fs::read_to_string(address_file(dir.path())).unwrap();
        let port = address.lines().next().unwrap().to_owned();
        fs::write(address_file(dir.path()), format!("{port}\nwrong\n1\n")).unwrap();
        assert!(!send(dir.path(), "quit", None).unwrap());
        assert!(rx.try_recv().is_err());
        // Nothing listens on this port once the probe listener is dropped.
        let free = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
        fs::write(address_file(dir.path()), format!("{free}\nabc\n1\n")).unwrap();
        assert!(!send(dir.path(), "quit", None).unwrap());
    }
}
