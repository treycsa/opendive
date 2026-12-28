//! A loopback-only, room-scoped bridge from the desktop's in-memory preview to its local MCP sidecar.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::roundtable::AgentRoundtable;

const MAX_REQUEST_BYTES: usize = 1024;
const MAX_FRAME_BYTES: usize = 512 * 1024;
static ACTIVE: OnceLock<Mutex<Option<CameraSnapshotServer>>> = OnceLock::new();

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Capability {
    session_id: String,
    port: u16,
    token: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SnapshotRequest {
    session_id: String,
    token: String,
}

struct CameraSnapshotServer {
    session_id: String,
    token: String,
    path: PathBuf,
    stop: Arc<AtomicBool>,
    active_stream: Arc<Mutex<Option<TcpStream>>>,
    worker: Option<JoinHandle<()>>,
}

impl CameraSnapshotServer {
    fn start(roundtable: Arc<AgentRoundtable>, session_id: &str) -> Result<Self, String> {
        if !roundtable.is_active(session_id) || crate::fleet::roundtable_context_frame(session_id).is_none() {
            return Err("The room does not have a current, user-shared camera still.".to_owned());
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|_| "The local camera snapshot bridge could not start.".to_owned())?;
        listener
            .set_nonblocking(true)
            .map_err(|_| "The local camera snapshot bridge could not start.".to_owned())?;
        let port = listener
            .local_addr()
            .map_err(|_| "The local camera snapshot bridge could not start.".to_owned())?
            .port();
        let token = random_token()?;
        let path = roundtable.camera_capability_path();
        write_capability(
            &path,
            &Capability {
                session_id: session_id.to_owned(),
                port,
                token: token.clone(),
            },
        )?;

        let stop = Arc::new(AtomicBool::default());
        let worker_stop = stop.clone();
        let active_stream = Arc::new(Mutex::new(None));
        let worker_active_stream = active_stream.clone();
        let worker_session = session_id.to_owned();
        let worker_token = token.clone();
        let worker_room = roundtable.clone();
        let worker_path = path.clone();
        let cleanup_session = session_id.to_owned();
        let cleanup_token = token.clone();
        let worker = match thread::Builder::new().name("opendive-roundtable-camera".to_owned()).spawn(move || {
            while !worker_stop.load(Ordering::Acquire)
                && worker_room.is_active(&worker_session)
                && crate::fleet::roundtable_share_enabled(&worker_session)
            {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let Ok(control_stream) = stream.try_clone() else { continue };
                        *worker_active_stream.lock().unwrap_or_else(|error| error.into_inner()) = Some(control_stream);
                        if worker_stop.load(Ordering::Acquire) {
                            interrupt_active_stream(&worker_active_stream);
                        } else {
                            serve_one(stream, &worker_room, &worker_session, &worker_token, &worker_stop);
                        }
                        worker_active_stream.lock().unwrap_or_else(|error| error.into_inner()).take();
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(50));
                    }
                    Err(_) => break,
                }
            }
            remove_capability_if_current(&worker_path, &cleanup_session, &cleanup_token);
        }) {
            Ok(worker) => worker,
            Err(_) => {
                remove_capability_if_current(&path, session_id, &token);
                return Err("The local camera snapshot bridge could not start.".to_owned());
            }
        };

        Ok(Self {
            session_id: session_id.to_owned(),
            token,
            path,
            stop,
            active_stream,
            worker: Some(worker),
        })
    }
}

impl Drop for CameraSnapshotServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        interrupt_active_stream(&self.active_stream);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        remove_capability_if_current(&self.path, &self.session_id, &self.token);
    }
}

fn interrupt_active_stream(active_stream: &Arc<Mutex<Option<TcpStream>>>) {
    let stream = active_stream.lock().unwrap_or_else(|error| error.into_inner()).take();
    if let Some(stream) = stream {
        let _ = stream.shutdown(Shutdown::Both);
    }
}

pub(crate) fn start(roundtable: Arc<AgentRoundtable>, session_id: &str) -> Result<(), String> {
    let active = ACTIVE.get_or_init(|| Mutex::new(None));
    let mut active = active.lock().unwrap_or_else(|error| error.into_inner());
    active.take();
    *active = Some(CameraSnapshotServer::start(roundtable, session_id)?);
    Ok(())
}

pub(crate) fn stop(session_id: &str) {
    let active = ACTIVE.get_or_init(|| Mutex::new(None));
    let mut active = active.lock().unwrap_or_else(|error| error.into_inner());
    if active.as_ref().is_some_and(|server| server.session_id == session_id) {
        active.take();
    }
}

fn serve_one(mut stream: TcpStream, roundtable: &AgentRoundtable, session_id: &str, token: &str, stop: &AtomicBool) {
    if stream.set_nonblocking(true).is_err() {
        return;
    }
    let Some(request) = read_request(&mut stream, stop) else {
        if !stop.load(Ordering::Acquire) {
            let _ = write_all_until_stopped(&mut stream, &0u32.to_be_bytes(), stop);
        }
        return;
    };
    if request.session_id != session_id
        || request.token != token
        || !roundtable.is_active(session_id)
        || !crate::fleet::roundtable_share_enabled(session_id)
    {
        let _ = write_all_until_stopped(&mut stream, &0u32.to_be_bytes(), stop);
        return;
    }
    let Some(frame) = crate::fleet::roundtable_context_frame(session_id) else {
        let _ = write_all_until_stopped(&mut stream, &0u32.to_be_bytes(), stop);
        return;
    };
    if frame.jpeg.is_empty() || frame.jpeg.len() > MAX_FRAME_BYTES {
        let _ = write_all_until_stopped(&mut stream, &0u32.to_be_bytes(), stop);
        return;
    }
    if write_all_until_stopped(&mut stream, &(frame.jpeg.len() as u32).to_be_bytes(), stop) {
        let _ = write_all_until_stopped(&mut stream, &frame.jpeg, stop);
    }
}

fn read_request(stream: &mut TcpStream, stop: &AtomicBool) -> Option<SnapshotRequest> {
    let mut length = [0u8; 2];
    read_exact_until_stopped(stream, &mut length, stop).then_some(())?;
    let length = usize::from(u16::from_be_bytes(length));
    if length == 0 || length > MAX_REQUEST_BYTES {
        return None;
    }
    let mut bytes = vec![0u8; length];
    read_exact_until_stopped(stream, &mut bytes, stop).then_some(())?;
    serde_json::from_slice(&bytes).ok()
}

fn read_exact_until_stopped(stream: &mut TcpStream, bytes: &mut [u8], stop: &AtomicBool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut offset = 0;
    while offset < bytes.len() {
        if stop.load(Ordering::Acquire) || Instant::now() >= deadline {
            return false;
        }
        match stream.read(&mut bytes[offset..]) {
            Ok(0) => return false,
            Ok(read) => offset += read,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(10)),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return false,
        }
    }
    true
}

fn write_all_until_stopped(stream: &mut TcpStream, bytes: &[u8], stop: &AtomicBool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut offset = 0;
    while offset < bytes.len() {
        if stop.load(Ordering::Acquire) || Instant::now() >= deadline {
            return false;
        }
        match stream.write(&bytes[offset..]) {
            Ok(0) => return false,
            Ok(written) => offset += written,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(10)),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return false,
        }
    }
    true
}

fn random_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| "A secure camera room token could not be generated.".to_owned())?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn write_capability(path: &PathBuf, capability: &Capability) -> Result<(), String> {
    let bytes = serde_json::to_vec(capability).map_err(|_| "The camera room capability could not be created.".to_owned())?;
    let temporary = path.with_extension("json.tmp");
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temporary)
        .map_err(|_| "The camera room capability could not be saved.".to_owned())?;
    if file.write_all(&bytes).and_then(|()| file.sync_all()).is_err() {
        let _ = fs::remove_file(&temporary);
        return Err("The camera room capability could not be saved.".to_owned());
    }
    drop(file);
    #[cfg(windows)]
    if path.exists() && fs::remove_file(path).is_err() {
        let _ = fs::remove_file(&temporary);
        return Err("The previous camera room capability could not be cleared.".to_owned());
    }
    fs::rename(temporary, path).map_err(|_| "The camera room capability could not be published.".to_owned())
}

fn remove_capability_if_current(path: &PathBuf, session_id: &str, token: &str) {
    let Ok(bytes) = fs::read(path) else { return };
    let Ok(capability) = serde_json::from_slice::<Capability>(&bytes) else {
        return;
    };
    if capability.session_id == session_id && capability.token == token {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn stopping_the_bridge_interrupts_a_client_stalled_mid_request() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut server, _) = listener.accept().unwrap();
        server.set_nonblocking(true).unwrap();
        let control = server.try_clone().unwrap();
        let active_stream = Arc::new(Mutex::new(Some(control)));
        let stop = Arc::new(AtomicBool::default());
        let worker_stop = stop.clone();
        let worker = thread::spawn(move || read_request(&mut server, &worker_stop));

        thread::sleep(Duration::from_millis(25));
        let started = std::time::Instant::now();
        stop.store(true, Ordering::Release);
        interrupt_active_stream(&active_stream);
        assert!(worker.join().unwrap().is_none());
        assert!(started.elapsed() < Duration::from_millis(500));
        drop(client);
    }
}
