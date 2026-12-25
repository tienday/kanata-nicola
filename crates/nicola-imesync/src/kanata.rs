//! The connection to the kanata TCP server (docs/design.md, TCP port), the same on every OS.
//!
//! Sends `{"ChangeLayer":{"new":"<layer>"}}`, and on Windows a tap of a virtual key ([`Kanata::release_all`]). When
//! kanata closes the connection (it exited or restarted), the next use connects again and the layer is sent again,
//! since a new kanata starts on its first layer (docs/design.md, resident services). kanata's notifications are read,
//! so that its send buffer does not fill; those of a change of layer ([`layer_change`]) tell which of the two layers
//! of IME sync kanata is on ([`Kanata::layer`]).
//!
//! What kanata 1.13.0 reports (src/tcp_server.rs, src/kanata/mod.rs): its layer, as soon as a connection is made;
//! then a change of its layer at a tick, if it is not the layer that it reported last. A command wakes it to tick at
//! once, so a layer sent is reported within a few ms, and so is the NICOLA toggle key after it. Not while kanata
//! starts, though: for about a second after it starts taking connections, it drops what would wake it, and a layer
//! sent is reported only at the next key. If that key is the toggle key, kanata is back on the layer that it
//! reported last and reports nothing, so a layer that kanata does not report is sent again ([`Kanata::confirm`]).
//! The layer that kanata reported last is not waited for when sent: kanata may not report it (it is on it, or comes
//! back to it from a layer sent while it starts), but the toggle key after it is a change from it, and is reported.

use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::Res;

/// How long to wait for a connection: kanata listens on this PC, so it answers at once. On Windows, a connection to
/// a port that no one listens on fails only after about 2 s otherwise (the IME state is not read meanwhile).
const CONNECT_TIMEOUT: Duration = Duration::from_millis(300);

/// How often to try connecting while kanata cannot be reached.
pub const RETRY: Duration = Duration::from_secs(1);

/// How long to wait for kanata to report a layer sent before sending it again (kanata takes a few ms, but while it
/// starts).
const RESEND: Duration = Duration::from_millis(500);

/// How long to send a layer again that kanata does not report, before it is taken as kanata's layer anyway: longer
/// than kanata takes to start. kanata also does not report a layer sent while a thumb key holds another one on top
/// of it (until the key is released).
const GIVE_UP: Duration = Duration::from_secs(10);

/// The virtual key of the generated configuration that releases every key that kanata takes as held, and the thumb
/// layers (`RELEASE_ALL` of nicola-kbdgen; a test checks that the names agree).
#[cfg_attr(not(windows), allow(dead_code))]
const RELEASE_ALL: &str = "nicola-release-all";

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
    /// What is known of kanata's base layer on this connection.
    known: Arc<Mutex<Known>>,
    /// When the layer that kanata has not reported yet was sent first, and last ([`Kanata::confirm`]).
    sent_at: (Instant, Instant),
}

/// kanata's base layer as far as known on a connection.
#[derive(Default)]
struct Known {
    /// The last one sent or reported by kanata.
    layer: Option<String>,
    /// The last one reported by kanata (the report of the connection too).
    reported: Option<String>,
    /// The layer sent that kanata has not reported yet. Meanwhile, kanata's reports of the other base layer are
    /// older than it (the one of the connection, or one on the way) and not taken.
    unconfirmed: Option<String>,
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

    /// Connects unless connected: true when the connection is new. kanata reports its layer on a new connection
    /// ([`layer`](Self::layer)).
    pub fn connect(&mut self) -> Res<bool> {
        if self.lost() {
            self.conn = None;
        }
        if self.conn.is_some() {
            return Ok(false);
        }
        self.sent = None;
        self.conn = Some(KanataConn::connect(self.port, &self.base_layers)?);
        Ok(true)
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
        // Before it is written: kanata reports it within a few ms, maybe before this thread goes on.
        conn.known.lock().unwrap().sent(layer);
        let now = Instant::now();
        conn.sent_at = (now, now);
        self.write(&change_layer(layer))?;
        self.sent = Some(layer.to_string());
        Ok(())
    }

    /// Sends the layer sent last again, every [`RESEND`], while kanata does not report it (kanata starts: see the
    /// top of this file). After [`GIVE_UP`], it is taken as kanata's layer (one line in the log). Called on Windows,
    /// where the toggle key stays, at each read that sends nothing.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn confirm(&mut self, now: Instant) -> Res<()> {
        let Some(conn) = self.conn.as_mut() else { return Ok(()) };
        let mut known = conn.known.lock().unwrap();
        let Some(layer) = known.unconfirmed.clone() else { return Ok(()) };
        let (first, last) = conn.sent_at;
        if now.duration_since(first) >= GIVE_UP {
            known.unconfirmed = None;
            log_err!("note: kanata did not report the layer {layer} sent to it; taking it as its layer");
            return Ok(());
        }
        drop(known);
        if now.duration_since(last) < RESEND {
            return Ok(());
        }
        conn.sent_at.1 = now;
        self.write(&change_layer(&layer))
    }

    /// Asks kanata to release every key that it takes as held, and the thumb layers: taps [`RELEASE_ALL`]. Used on
    /// Windows, where kanata does not see the keys released on another desktop (the lock screen). kanata answers a
    /// name that its configuration lacks with an error, which the reader passes over, and keeps the connection.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn release_all(&mut self) -> Res<()> {
        self.write(&format!(r#"{{"ActOnFakeKey":{{"name":"{RELEASE_ALL}","action":"Tap"}}}}"#))
    }

    /// Writes `command` (a line of JSON) on the current connection, at once. A connection that cannot be written on
    /// is dropped (kanata exited or restarted), to be made again.
    fn write(&mut self, command: &str) -> Res<()> {
        let Some(conn) = self.conn.as_mut() else { return Err("not connected to kanata".into()) };
        if let Err(e) = conn.stream.write_all(format!("{command}\n").as_bytes()) {
            self.conn = None;
            return Err(e.into());
        }
        Ok(())
    }

    /// kanata's layer as far as known on the current connection: of the two [`base_layers`](Self::new), the one
    /// sent or reported by kanata last (kanata switches it itself with the NICOLA toggle key). None when not
    /// connected, or before either. Used on Windows, where the toggle key stays (crate::imm::Follow).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn layer(&self) -> Option<String> {
        self.conn.as_ref().filter(|_| !self.lost()).and_then(|c| c.known.lock().unwrap().layer.clone())
    }
}

impl KanataConn {
    fn connect(port: u16, base_layers: &[String; 2]) -> Res<Self> {
        let stream = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), CONNECT_TIMEOUT)?;
        stream.set_nodelay(true)?;
        let closed = Arc::new(AtomicBool::new(false));
        let known = Arc::new(Mutex::new(Known::default()));
        // Read the notifications from kanata (LayerChange, etc.); otherwise kanata's send buffer fills up. The end of
        // the stream means kanata closed the connection.
        let reader = stream.try_clone()?;
        let (flag, reported, bases) = (Arc::clone(&closed), Arc::clone(&known), base_layers.clone());
        std::thread::spawn(move || {
            for line in BufReader::new(reader).lines() {
                let Ok(line) = line else { break };
                if let Some(name) = layer_change(&line).filter(|name| bases.iter().any(|b| b == name)) {
                    reported.lock().unwrap().reported(name);
                }
            }
            flag.store(true, Ordering::Relaxed);
        });
        let now = Instant::now();
        Ok(Self { stream, closed, known, sent_at: (now, now) })
    }
}

/// The command that makes `layer` kanata's base layer.
fn change_layer(layer: &str) -> String {
    format!(r#"{{"ChangeLayer":{{"new":"{layer}"}}}}"#)
}

impl Known {
    /// `layer` is sent to kanata: it is waited for, unless it is the one that kanata reported last (see the top of
    /// this file).
    fn sent(&mut self, layer: &str) {
        self.layer = Some(layer.to_string());
        self.unconfirmed = (self.reported.as_deref() != Some(layer)).then(|| layer.to_string());
    }

    /// kanata reported that it is on the base layer `name`.
    fn reported(&mut self, name: &str) {
        self.reported = Some(name.to_string());
        match self.unconfirmed.as_deref() {
            Some(sent) if sent != name => {}
            _ => {
                self.unconfirmed = None;
                self.layer = Some(name.to_string());
            }
        }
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

/// Logs the changes of the connection to kanata, each once: connected (on Linux, with the first layer sent), kanata
/// closed the connection, a send failed. Nothing is logged while kanata cannot be reached, so the log does not flood
/// when IME sync runs before kanata.
pub struct ConnLog {
    port: u16,
    /// Whether the connection worked last (None before the first success).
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

    /// kanata's layer is `layer` now (sent, or sent before on this connection). Linux, which sends on connecting.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn ok(&mut self, layer: &str) {
        if self.ok != Some(true) {
            log!("connected to kanata (port {}); layer {layer}", self.port);
        }
        self.ok = Some(true);
    }

    /// A new connection. Windows, which sends only when kanata is not on the layer of the IME.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn connected(&mut self) {
        if self.ok != Some(true) {
            log!("connected to kanata (port {})", self.port);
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

    use super::{layer_change, Kanata, GIVE_UP, RELEASE_ALL, RESEND};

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

    /// What is known on the connection, also once kanata closed it: (layer, the layer not reported yet).
    fn known(k: &Kanata) -> (Option<String>, Option<String>) {
        let known = k.conn.as_ref().unwrap().known.lock().unwrap();
        (known.layer.clone(), known.unconfirmed.clone())
    }

    /// When the layer was sent last ([`Kanata::confirm`] counts from it).
    fn sent_at(k: &Kanata) -> Instant {
        k.conn.as_ref().unwrap().sent_at.0
    }

    /// kanata on one connection, reporting its layer as kanata 1.13.0 does (see the top of kanata.rs): on the
    /// connection, then at a tick if the layer is not the one reported last (which the report of the connection does
    /// not change). It ticks at once on a command, but not while it starts.
    struct FakeKanata {
        conn: TcpStream,
        commands: BufReader<TcpStream>,
        layer: String,
        /// The layer reported last at a tick.
        reported: String,
        starting: bool,
    }

    impl FakeKanata {
        fn accept(listener: &TcpListener, layer: &str, starting: bool) -> Self {
            let (conn, _) = listener.accept().unwrap();
            conn.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let commands = BufReader::new(conn.try_clone().unwrap());
            let mut k = Self { conn, commands, layer: layer.into(), reported: layer.into(), starting };
            k.write(&format!(r#"{{"LayerChange":{{"new":"{layer}"}}}}"#));
            k
        }

        /// Takes the next command, as it is.
        fn command(&mut self) -> String {
            let mut line = String::new();
            self.commands.read_line(&mut line).unwrap();
            line.trim_end().to_string()
        }

        /// Takes the next command, which is to be a ChangeLayer: the layer sent.
        fn take(&mut self) -> String {
            let line = self.command();
            let layer = line.strip_prefix(r#"{"ChangeLayer":{"new":""#).and_then(|l| l.strip_suffix(r#""}}"#));
            self.layer = layer.unwrap_or_else(|| panic!("not a ChangeLayer: {line:?}")).to_string();
            if !self.starting {
                self.tick();
            }
            self.layer.clone()
        }

        fn tick(&mut self) {
            if self.layer != self.reported {
                self.reported = self.layer.clone();
                self.write(&format!(r#"{{"LayerChange":{{"new":"{}"}}}}"#, self.layer));
            }
        }

        /// The NICOLA toggle key: kanata switches to `layer` itself.
        fn toggle(&mut self, layer: &str) {
            self.layer = layer.into();
            self.tick();
        }

        fn write(&mut self, line: &str) {
            self.conn.write_all(format!("{line}\n").as_bytes()).unwrap();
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

    /// A new connection is told from one that is kept, so that only a new one starts the following of kanata again
    /// (crate::imm::Follow::new_connection), however often connect() is called.
    #[test]
    fn connect_tells_a_new_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut kanata = Kanata::new(listener.local_addr().unwrap().port(), ["nicola", "base"]);
        assert!(kanata.connect().unwrap(), "the first connection");
        let fake = FakeKanata::accept(&listener, "base", false);
        assert!(!kanata.connect().unwrap(), "kept");
        // kanata exits or restarts: the connection closes.
        drop(fake);
        wait_for("closed connection not noticed", || kanata.lost());
        assert!(kanata.connect().unwrap(), "made again");
        let _fake = FakeKanata::accept(&listener, "base", false);
        assert!(!kanata.connect().unwrap(), "kept");
    }

    /// kanata's layer: the one reported on a new connection, then the one sent or reported last of the two base
    /// layers.
    #[test]
    fn layer_of_kanata_as_reported_and_sent() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut kanata = Kanata::new(listener.local_addr().unwrap().port(), ["nicola", "base"]);
        assert_eq!(kanata.layer(), None);
        kanata.connect().unwrap();
        let mut fake = FakeKanata::accept(&listener, "base", false);
        wait_for("the layer of the connection not taken", || kanata.layer().as_deref() == Some("base"));
        kanata.send("nicola").unwrap();
        assert_eq!(kanata.layer().as_deref(), Some("nicola"));
        assert_eq!(fake.take(), "nicola");
        wait_for("the layer sent not reported", || known(&kanata).1.is_none());
        // kanata switches itself with the NICOLA toggle key, also as the first key after the layer sent.
        fake.toggle("base");
        wait_for("the toggle key not reported", || kanata.layer().as_deref() == Some("base"));
        // A thumb layer held on top of it does not count, nor do other notifications.
        fake.toggle("nicola");
        fake.write(r#"{"LayerChange":{"new":"lthumb"}}"#);
        fake.write(r#"{"MessagePush":{"message":"x"}}"#);
        drop(fake);
        wait_for("closed connection not noticed", || kanata.lost());
        assert_eq!(known(&kanata).0.as_deref(), Some("nicola"));
        assert_eq!(kanata.layer(), None, "not known once kanata closed the connection");
    }

    /// The report of a new connection can come after the first layer sent; it is older, and not taken.
    #[test]
    fn report_of_the_connection_after_a_send_is_older() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut kanata = Kanata::new(listener.local_addr().unwrap().port(), ["nicola", "base"]);
        kanata.connect().unwrap();
        kanata.send("nicola").unwrap();
        // kanata takes the connection only now, and reports base; it is starting, so it does not report nicola.
        let mut fake = FakeKanata::accept(&listener, "base", true);
        assert_eq!(fake.take(), "nicola");
        drop(fake);
        wait_for("closed connection not noticed", || kanata.lost());
        assert_eq!(known(&kanata), (Some("nicola".into()), Some("nicola".into())));
    }

    /// The layer that kanata reported last is not waited for when sent, and the toggle key after it is taken.
    #[test]
    fn layer_that_kanata_reported_last_is_not_waited_for() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut kanata = Kanata::new(listener.local_addr().unwrap().port(), ["nicola", "base"]);
        kanata.connect().unwrap();
        let mut fake = FakeKanata::accept(&listener, "base", false);
        wait_for("the layer of the connection not taken", || kanata.layer().as_deref() == Some("base"));
        kanata.send("base").unwrap();
        assert_eq!(known(&kanata), (Some("base".into()), None));
        let t = sent_at(&kanata);
        assert_eq!(fake.take(), "base");
        fake.toggle("nicola");
        wait_for("the toggle key not reported", || kanata.layer().as_deref() == Some("nicola"));
        kanata.confirm(t + RESEND).unwrap();
        kanata.send("nicola").unwrap();
        assert_eq!(fake.take(), "nicola", "base was not sent again");
    }

    /// The first layer sent on a connection, before kanata's report of the connection, can be the one that kanata
    /// is on: that report ends the wait.
    #[test]
    fn report_of_the_connection_can_be_the_layer_sent() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut kanata = Kanata::new(listener.local_addr().unwrap().port(), ["nicola", "base"]);
        kanata.connect().unwrap();
        kanata.send("base").unwrap();
        let mut fake = FakeKanata::accept(&listener, "base", false);
        assert_eq!(fake.take(), "base");
        wait_for("the report of the connection not taken", || known(&kanata).1.is_none());
        fake.toggle("nicola");
        wait_for("the toggle key not reported", || kanata.layer().as_deref() == Some("nicola"));
    }

    /// While kanata starts, it does not report a layer sent: the layer is sent again until kanata reports it, so
    /// that kanata reports the toggle key after it.
    #[test]
    fn layer_is_sent_again_until_kanata_reports_it() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut kanata = Kanata::new(listener.local_addr().unwrap().port(), ["nicola", "base"]);
        kanata.connect().unwrap();
        let mut fake = FakeKanata::accept(&listener, "base", true);
        wait_for("the layer of the connection not taken", || kanata.layer().as_deref() == Some("base"));
        kanata.send("nicola").unwrap();
        let t = sent_at(&kanata);
        assert_eq!(fake.take(), "nicola");
        kanata.confirm(t + RESEND - Duration::from_millis(1)).unwrap();
        kanata.confirm(t + RESEND).unwrap();
        assert_eq!(fake.take(), "nicola", "sent again");
        fake.starting = false;
        kanata.confirm(t + RESEND * 2).unwrap();
        assert_eq!(fake.take(), "nicola", "sent again");
        wait_for("the layer sent not reported", || known(&kanata).1.is_none());
        kanata.confirm(t + RESEND * 3).unwrap();
        fake.toggle("base");
        wait_for("the toggle key not reported", || kanata.layer().as_deref() == Some("base"));
        kanata.send("base").unwrap();
        assert_eq!(fake.take(), "base", "nicola was not sent again");
    }

    /// A layer that kanata does not report is taken as its layer after a while, and not sent again.
    #[test]
    fn layer_that_kanata_does_not_report_is_taken_after_a_while() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut kanata = Kanata::new(listener.local_addr().unwrap().port(), ["nicola", "base"]);
        kanata.connect().unwrap();
        let mut fake = FakeKanata::accept(&listener, "base", true);
        wait_for("the layer of the connection not taken", || kanata.layer().as_deref() == Some("base"));
        kanata.send("nicola").unwrap();
        let t = sent_at(&kanata);
        assert_eq!(fake.take(), "nicola");
        kanata.confirm(t + GIVE_UP).unwrap();
        assert_eq!(known(&kanata), (Some("nicola".into()), None));
        kanata.confirm(t + GIVE_UP + RESEND).unwrap();
        kanata.send("base").unwrap();
        assert_eq!(fake.take(), "base", "nicola was not sent again");
    }

    /// Releasing the keys taps the virtual key of the generated configuration, on the current connection. A kanata
    /// whose configuration lacks it answers with an error and keeps the connection, which goes on working.
    #[test]
    fn release_all_taps_the_virtual_key_of_the_configuration() {
        assert_eq!(RELEASE_ALL, nicola_kbdgen::RELEASE_ALL);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut kanata = Kanata::new(listener.local_addr().unwrap().port(), ["nicola", "base"]);
        assert!(kanata.release_all().is_err(), "not connected");
        kanata.connect().unwrap();
        let mut fake = FakeKanata::accept(&listener, "base", false);
        kanata.release_all().unwrap();
        assert_eq!(fake.command(), r#"{"ActOnFakeKey":{"name":"nicola-release-all","action":"Tap"}}"#);
        fake.write(r#"{"Error":{"msg":"unknown virtual/fake key: nicola-release-all"}}"#);
        kanata.send("nicola").unwrap();
        assert_eq!(fake.take(), "nicola");
        wait_for("the layer sent not reported", || known(&kanata) == (Some("nicola".into()), None));
        assert!(kanata.connected());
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
