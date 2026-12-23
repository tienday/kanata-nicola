//! The connection to the kanata TCP server (docs/design.md, TCP port), the same on every OS.
//!
//! Sends `{"ChangeLayer":{"new":"<layer>"}}`. When kanata closes the connection (it exited or restarted), the next
//! use connects again and the layer is sent again, since a new kanata starts on its first layer (docs/design.md,
//! resident services). kanata's notifications are read, so that its send buffer does not fill; those of a change of
//! layer ([`layer_change`]) tell which of the two layers of IME sync kanata is on ([`Kanata::layer`]).

use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::Res;

/// How long to wait for a connection: kanata listens on this PC, so it answers at once. On Windows, a connection to
/// a port that no one listens on fails only after about 2 s otherwise (the IME state is not read meanwhile).
const CONNECT_TIMEOUT: Duration = Duration::from_millis(300);

/// Connection to the kanata TCP server.
pub struct Kanata {
    port: u16,
    /// The two layers that IME sync switches between. kanata's reports of other layers (the thumb layers, held on
    /// top of them) do not change [`Kanata::layer`].
    base_layers: [String; 2],
    conn: Option<KanataConn>,
    /// The layer sent on the current connection.
    sent: Option<String>,
}

struct KanataConn {
    stream: TcpStream,
    /// Set when kanata closes the connection (kanata exited or restarted).
    closed: Arc<AtomicBool>,
    /// The base layer of kanata on this connection as far as known: the last one sent or reported by kanata.
    layer: Arc<Mutex<Option<String>>>,
}

impl Kanata {
    pub fn new(port: u16, base_layers: [&str; 2]) -> Self {
        Self { port, base_layers: base_layers.map(String::from), conn: None, sent: None }
    }

    /// Whether kanata closed the connection since the last [`sync`](Self::sync) or [`connect`](Self::connect).
    pub fn lost(&self) -> bool {
        self.conn.as_ref().is_some_and(|c| c.closed.load(Ordering::Relaxed))
    }

    pub fn connected(&self) -> bool {
        self.conn.is_some() && !self.lost()
    }

    /// Connects unless connected. On a new connection, kanata's layer is not known.
    pub fn connect(&mut self) -> Res<()> {
        if self.lost() {
            self.conn = None;
        }
        if self.conn.is_none() {
            self.sent = None;
            self.conn = Some(KanataConn::connect(self.port, &self.base_layers)?);
        }
        Ok(())
    }

    /// Makes kanata's layer `layer`. Sends it unless it was already sent on the current connection.
    /// A new connection always gets it: a kanata that restarted is back on its first layer. Used on Linux, where
    /// kanata has no toggle key with IME sync and so switches only when told to.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn sync(&mut self, layer: &str) -> Res<()> {
        self.connect()?;
        if self.sent.as_deref() == Some(layer) {
            return Ok(());
        }
        self.send(layer)
    }

    /// Sends `layer` on the current connection.
    pub fn send(&mut self, layer: &str) -> Res<()> {
        let Some(conn) = self.conn.as_mut() else { return Err("not connected to kanata".into()) };
        let msg = format!("{{\"ChangeLayer\":{{\"new\":\"{layer}\"}}}}\n");
        if let Err(e) = conn.stream.write_all(msg.as_bytes()) {
            self.conn = None;
            return Err(e.into());
        }
        *conn.layer.lock().unwrap() = Some(layer.to_string());
        self.sent = Some(layer.to_string());
        Ok(())
    }

    /// kanata's layer as far as known on the current connection: of the two [`base_layers`](Self::new), the one
    /// sent or reported by kanata last (kanata switches it itself with the NICOLA toggle key). None when not
    /// connected, or before either. Used on Windows, where the toggle key stays (crate::imm::Follow).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn layer(&self) -> Option<String> {
        self.conn.as_ref().filter(|_| !self.lost()).and_then(|c| c.layer.lock().unwrap().clone())
    }
}

impl KanataConn {
    fn connect(port: u16, base_layers: &[String; 2]) -> Res<Self> {
        let stream = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), CONNECT_TIMEOUT)?;
        stream.set_nodelay(true)?;
        let closed = Arc::new(AtomicBool::new(false));
        let layer = Arc::new(Mutex::new(None));
        // Read the notifications from kanata (LayerChange, etc.); otherwise kanata's send buffer fills up. The end of
        // the stream means kanata closed the connection.
        let reader = stream.try_clone()?;
        let (flag, reported, bases) = (Arc::clone(&closed), Arc::clone(&layer), base_layers.clone());
        std::thread::spawn(move || {
            for line in BufReader::new(reader).lines() {
                let Ok(line) = line else { break };
                if let Some(name) = layer_change(&line).filter(|name| bases.iter().any(|b| b == name)) {
                    *reported.lock().unwrap() = Some(name.to_string());
                }
            }
            flag.store(true, Ordering::Relaxed);
        });
        Ok(Self { stream, closed, layer })
    }
}

impl Drop for KanataConn {
    fn drop(&mut self) {
        // Ends the reader thread too.
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// The layer that a notification of kanata names as its new layer: `{"LayerChange":{"new":"<layer>"}}`. None for
/// other notifications. A name with an escape in it is not taken: none of the layers of IME sync has one
/// (`layer_name` in main.rs).
fn layer_change(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix('{')?.trim_start().strip_prefix(r#""LayerChange""#)?;
    let rest = rest.trim_start().strip_prefix(':')?.trim_start().strip_prefix('{')?.trim_start();
    let rest = rest.strip_prefix(r#""new""#)?.trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    let name = &rest[..rest.find('"')?];
    (!name.contains('\\')).then_some(name)
}

/// Logs the changes of the connection to kanata, each once: connected (with the first layer sent), kanata closed
/// the connection, a send failed. Nothing is logged while kanata cannot be reached, so the log does not flood when
/// IME sync runs before kanata.
pub struct ConnLog {
    port: u16,
    /// Whether the last send to kanata succeeded (None before the first success).
    ok: Option<bool>,
}

impl ConnLog {
    pub fn new(port: u16) -> Self {
        Self { port, ok: None }
    }

    /// Before using the connection: notes that kanata closed it.
    pub fn check(&mut self, kanata: &Kanata) {
        if kanata.lost() && self.ok == Some(true) {
            log_err!("kanata closed the connection (it exited or restarted); connecting again");
            self.ok = Some(false);
        }
    }

    /// kanata's layer is `layer` now (sent, or sent before on this connection).
    pub fn ok(&mut self, layer: &str) {
        if self.ok != Some(true) {
            log!("connected to kanata (port {}); layer {layer}", self.port);
        }
        self.ok = Some(true);
    }

    /// Connecting or sending failed.
    pub fn failed(&mut self, e: &dyn std::error::Error) {
        if self.ok == Some(true) {
            log_err!("failed to send to kanata (is kanata running with -p 127.0.0.1:{}?): {e}", self.port);
        }
        self.ok = Some(false);
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::{Duration, Instant};

    use super::{layer_change, Kanata};

    fn read_line(s: &TcpStream) -> String {
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).unwrap();
        line.trim_end().to_string()
    }

    /// Waits until `cond` holds (the reader thread takes kanata's notifications).
    fn wait_for(what: &str, cond: impl Fn() -> bool) {
        let t0 = Instant::now();
        while !cond() {
            assert!(t0.elapsed() < Duration::from_secs(2), "{what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A kanata that restarted is back on its first layer, so the layer is sent again.
    #[test]
    fn layer_is_sent_again_to_a_restarted_kanata() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut kanata = Kanata::new(port, ["nicola", "base"]);
        kanata.sync("nicola").unwrap();
        let (conn, _) = listener.accept().unwrap();
        assert_eq!(read_line(&conn), r#"{"ChangeLayer":{"new":"nicola"}}"#);
        // Not sent again on the same connection.
        kanata.sync("nicola").unwrap();

        // kanata exits: the connection closes. A new kanata listens on the same port.
        drop(conn);
        drop(listener);
        wait_for("closed connection not noticed", || kanata.lost());
        assert!(kanata.sync("nicola").is_err(), "no kanata listening yet");
        let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
        kanata.sync("nicola").unwrap();
        let (conn, _) = listener.accept().unwrap();
        assert_eq!(read_line(&conn), r#"{"ChangeLayer":{"new":"nicola"}}"#);
        kanata.sync("base").unwrap();
        assert_eq!(read_line(&conn), r#"{"ChangeLayer":{"new":"base"}}"#);
    }

    /// kanata's layer: unknown on a new connection, then the one sent or reported last of the two base layers.
    #[test]
    fn layer_of_kanata_as_sent_and_reported() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut kanata = Kanata::new(listener.local_addr().unwrap().port(), ["nicola", "base"]);
        assert_eq!(kanata.layer(), None);
        kanata.connect().unwrap();
        let (mut conn, _) = listener.accept().unwrap();
        assert_eq!(kanata.layer(), None, "not known on a new connection");
        kanata.send("base").unwrap();
        assert_eq!(read_line(&conn), r#"{"ChangeLayer":{"new":"base"}}"#);
        assert_eq!(kanata.layer().as_deref(), Some("base"));
        // kanata switches itself (the NICOLA toggle key); a thumb layer held on top of it does not count.
        conn.write_all(b"{\"LayerChange\":{\"new\":\"nicola\"}}\n{\"LayerChange\":{\"new\":\"lthumb\"}}\n").unwrap();
        conn.write_all(b"{\"MessagePush\":{\"message\":\"x\"}}\n").unwrap();
        wait_for("the report of kanata not taken", || kanata.layer().as_deref() == Some("nicola"));
        conn.write_all(b"{\"LayerChange\":{\"new\":\"base\"}}\n").unwrap();
        wait_for("the report of kanata not taken", || kanata.layer().as_deref() == Some("base"));
        drop(conn);
        wait_for("closed connection not noticed", || kanata.lost());
        assert_eq!(kanata.layer(), None, "not known once kanata closed the connection");
    }

    #[test]
    fn layer_changes_in_the_notifications_of_kanata() {
        assert_eq!(layer_change(r#"{"LayerChange":{"new":"nicola"}}"#), Some("nicola"));
        assert_eq!(layer_change(r#" { "LayerChange" : { "new" : "base" } }"#), Some("base"));
        assert_eq!(layer_change(r#"{"LayerChange":{"new":"にこら"}}"#), Some("にこら"));
        assert_eq!(layer_change(r#"{"LayerChange":{"new":"a\"b"}}"#), None);
        assert_eq!(layer_change(r#"{"MessagePush":{"message":"{\"LayerChange\":{\"new\":\"x\"}}"}}"#), None);
        assert_eq!(layer_change(r#"{"status":"Ok"}"#), None);
        assert_eq!(layer_change(r#"{"LayerChange":{"new":"unterminated}}"#), None);
        assert_eq!(layer_change(""), None);
    }
}
