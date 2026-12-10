//! Serving the live channel's Unix domain socket: the JSON-lines wire protocol, with the
//! announcement's token in every request, into the queue the app drains each frame. (`--control`
//! uses the framework's loopback server; see `control_server.rs`.)

use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use craft::automation::control::REPLY_DEADLINE;
use filmcraft_ui_egui::ControlRequest;
use serde_json::json;
use std::io::Write;

/// Longest accepted request line (bytes, without the newline). Requests are small JSON objects;
/// anything longer is refused and the connection closed.
const MAX_LINE: usize = 4 * 1024 * 1024;
/// Connections served at once; further ones get an error line and are closed.
const MAX_CONNECTIONS: usize = 16;
/// A peer that stops sending or reading must eventually give back its connection slot.
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(120);

/// Serve `listener` on a thread of its own.
pub(super) fn spawn(listener: UnixListener, tx: Sender<ControlRequest>, ctx: egui::Context, token: String, ready: Arc<AtomicBool>) {
    let spawned = std::thread::Builder::new().name("live-accept".into()).spawn(move || accept_loop(&listener, &tx, &ctx, &token, &ready));
    if let Err(e) = spawned {
        log::warn!("live channel could not start its thread: {e}");
    }
}

fn accept_loop(listener: &UnixListener, tx: &Sender<ControlRequest>, ctx: &egui::Context, token: &str, ready: &Arc<AtomicBool>) {
    let open = Arc::new(AtomicUsize::new(0));
    loop {
        let mut stream = match listener.accept() {
            Ok((s, _)) => s,
            Err(e) => {
                // out of file descriptors and the like: try again shortly instead of spinning
                log::debug!("live channel: accept failed: {e}");
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
        };
        if open.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            open.fetch_sub(1, Ordering::SeqCst);
            let _ = writeln!(stream, "{}", json!({"ok": false, "error": "too many control connections"}));
            continue;
        }
        let (tx, ctx, token, ready) = (tx.clone(), ctx.clone(), token.to_string(), Arc::clone(ready));
        // The slot is given back when the guard drops: after `serve` returns, if it panics, or if
        // the thread can't be started (the closure, and with it the guard, is dropped).
        let slot = Slot(Arc::clone(&open));
        let spawned = std::thread::Builder::new().name("live-conn".into()).spawn(move || {
            let _slot = slot;
            if let Err(e) = serve(stream, &tx, &ctx, &token, CONNECTION_TIMEOUT, &ready) {
                log::warn!("could not configure live channel connection: {e}");
            }
        });
        if let Err(e) = spawned {
            log::warn!("live channel could not start a connection thread: {e}");
        }
    }
}

/// One counted connection; decrements the open-connection count when dropped.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn serve(stream: UnixStream, tx: &Sender<ControlRequest>, ctx: &egui::Context, token: &str, timeout: Duration, ready: &AtomicBool) -> std::io::Result<()> {
    match stream.set_read_timeout(Some(timeout)).and_then(|()| stream.set_write_timeout(Some(timeout))) {
        Ok(()) => {}
        // macOS refuses socket options (EINVAL) once the peer has hung up. `filmcraft-cli`
        // checks that the live channel answers by connecting and closing at once: nothing to
        // serve, and nothing to warn about.
        Err(e) if peer_gone(&e) => return Ok(()),
        Err(e) => return Err(e),
    }
    let read = stream.try_clone()?;
    craft::control_protocol::serve_lines(read, stream, token, MAX_LINE, |method, params| {
        // Until the app can drain the queue, a request would outlive its reply wait and still run
        // after startup: reject it instead, so a client retry is the only copy (#3436).
        if !ready.load(Ordering::Relaxed) {
            return Some(json!({"ok": false, "error": "FilmCraft is still starting; send the request again"}));
        }
        let (mut req, replies) = ControlRequest::new(method, params);
        req.deadline = Some(Instant::now() + REPLY_DEADLINE);
        let dispatch = req.dispatch.clone();
        tx.send(req).ok()?;
        ctx.request_repaint_of(egui::ViewportId::ROOT);
        Some(replies.recv_timeout(REPLY_DEADLINE).unwrap_or_else(|_| json!({"ok": false, "error": dispatch.give_up()})))
    });
    Ok(())
}

/// The system's EINVAL from a socket option: on macOS, the socket's peer has already closed.
/// (Rust's own checks, such as a zero timeout, report `InvalidInput` with no OS error.)
fn peer_gone(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::InvalidInput && e.raw_os_error().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn a_probe_that_hangs_up_at_once_is_not_an_error() {
        // `filmcraft-cli` checks the live channel answers by connecting and closing at once; on macOS
        // the socket options then fail with EINVAL, which was logged as a warning on every check.
        let (server, client) = UnixStream::pair().unwrap();
        drop(client);
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let served = serve(server, &tx, &ctx, TOKEN, Duration::from_secs(5), &AtomicBool::new(true));
        assert!(served.is_ok(), "{served:?}");
        assert!(rx.try_recv().is_err(), "nothing was asked");
        assert!(!peer_gone(&std::io::Error::new(std::io::ErrorKind::InvalidInput, "zero timeout")));
    }

    /// A request sent before the app drains its queue is refused at once, never run later (#3436).
    #[test]
    fn a_request_before_the_app_is_ready_is_refused() {
        use std::io::{BufRead, BufReader};
        let (server, mut client) = UnixStream::pair().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = egui::Context::default();
        let thread = std::thread::spawn(move || serve(server, &tx, &ctx, TOKEN, Duration::from_secs(5), &AtomicBool::new(false)));
        writeln!(client, "{}", json!({"id": 1, "token": TOKEN, "method": "app.ping"})).unwrap();
        let mut line = String::new();
        BufReader::new(client.try_clone().unwrap()).read_line(&mut line).unwrap();
        assert!(line.contains("still starting"), "{line}");
        client.shutdown(std::net::Shutdown::Both).unwrap();
        drop(client);
        thread.join().unwrap().unwrap();
        assert!(rx.try_recv().is_err(), "nothing reached the app");
    }
}
