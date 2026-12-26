//! The IME state of a window as Windows reports it (IMM32, `WM_IME_CONTROL`), and when to send kanata the layer
//! for it (docs/design.md, the implementation of IME sync for each OS). Used on Windows (`windows.rs`); nothing in
//! it calls Windows, so its tests run on every OS.

use std::fmt;
use std::time::{Duration, Instant};

/// The bit of the conversion mode for a kana mode, IME_CMODE_NATIVE (imm.h). Hiragana is 0x19, katakana 0x1B
/// (with IME_CMODE_KATAKANA), half-width katakana 0x13; full-width alphanumeric is 0x18, and the mode of a closed
/// IME is often 0x10 or 0x19 (the mode is kept while closed). On Windows, a test checks the value against the SDK's.
pub const IME_CMODE_NATIVE: u32 = 0x0001;

/// The IME state of the focused window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ime {
    /// Open, in this conversion mode.
    Open(u32),
    Closed,
    /// It could not be read: the layer is left as it is.
    Unreadable(Why),
}

/// Why the IME state could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// No window is in the foreground (while windows are switched, on the lock screen).
    NoForeground,
    /// The focused window has no IME window.
    NoIme,
    /// The window did not take the message: an administrator's window, to which a process with the usual rights
    /// may not send messages (UIPI).
    Denied,
    /// No answer in time (a busy or hung window).
    NoAnswer,
    /// Another error, with its Win32 error code.
    Error(u32),
}

impl Ime {
    /// Whether NICOLA is to be ON: the IME is open and in a kana mode. None when the state is not known.
    pub fn wants_nicola(self) -> Option<bool> {
        match self {
            Ime::Open(mode) => Some(mode & IME_CMODE_NATIVE != 0),
            Ime::Closed => Some(false),
            Ime::Unreadable(_) => None,
        }
    }
}

/// As in the log: `ime=open mode=0x19`, `ime=closed`, `ime=unreadable (no IME window)`.
impl fmt::Display for Ime {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Ime::Open(mode) => write!(f, "ime=open mode=0x{mode:X}"),
            Ime::Closed => write!(f, "ime=closed"),
            Ime::Unreadable(why) => write!(f, "ime=unreadable ({why})"),
        }
    }
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Why::NoForeground => write!(f, "no foreground window"),
            Why::NoIme => write!(f, "no IME window"),
            Why::Denied => write!(f, "access denied: an administrator's window?"),
            Why::NoAnswer => write!(f, "no answer"),
            Why::Error(code) => write!(f, "error {code}"),
        }
    }
}

/// How long kanata may stay on another layer than that of the IME after it switched it itself (the NICOLA toggle
/// key, which also goes to the IME) before it is made that of the IME again: the IME takes a moment to follow the
/// key, and it is read only every `--poll-ms`.
pub const GRACE: Duration = Duration::from_millis(500);

/// Why kanata is sent the layer of the IME.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Send {
    /// The IME state or the foreground window changed, the connection to kanata is new
    /// ([`Follow::new_connection`]), or kanata's layer is not known (the connection was lost just before the layer
    /// was read).
    Follow,
    /// kanata switched to another layer itself, and the IME did not follow within [`GRACE`].
    Correct,
}

/// When to send kanata the layer of the IME. kanata switches its layer itself when the NICOLA toggle key is
/// pressed, and the IME switches with the key too, so a difference that lasts means that the IME did not take the
/// key (docs/design.md, the implementation of IME sync for each OS).
#[derive(Default)]
pub struct Follow<'a> {
    /// The layer of the IME state read last.
    last: Option<&'a str>,
    /// The foreground window read last (also when its IME state could not be read): the IME state is that of a
    /// window in it. A move of the focus inside it does not count, since the IME may be still following the toggle
    /// key then. Neither does one back from a window in it whose IME cannot be read (a child window of another
    /// thread or process): a toggle key pressed there is corrected only after [`GRACE`].
    window: usize,
    /// Since when kanata has been on another layer, while the IME state did not change.
    differs_since: Option<Instant>,
}

impl<'a> Follow<'a> {
    /// Whether to send kanata `want`, the layer of the IME state read in `window` (the foreground window, as a number
    /// that tells windows apart) at `now`; `kanata` is kanata's layer as far as known
    /// ([`crate::kanata::Kanata::layer`]).
    pub fn decide(&mut self, want: &'a str, window: usize, kanata: Option<&str>, now: Instant) -> Option<Send> {
        let changed = self.last != Some(want) || self.window != window;
        self.last = Some(want);
        self.window = window;
        if kanata == Some(want) {
            self.differs_since = None;
            return None;
        }
        if changed || kanata.is_none() {
            self.differs_since = None;
            return Some(Send::Follow);
        }
        let since = *self.differs_since.get_or_insert(now);
        if now.duration_since(since) < GRACE {
            return None;
        }
        self.differs_since = None;
        Some(Send::Correct)
    }

    /// The IME state in `window` could not be read: kanata's layer is left as it is, and the wait for the IME to
    /// follow starts again when it can be read.
    pub fn unknown(&mut self, window: usize) {
        self.window = window;
        self.differs_since = None;
    }

    /// A new connection to kanata. kanata reports its layer as soon as the connection is made, often before the IME
    /// state is read again: that is the layer that kanata is on (its first layer, if it restarted), not one that it
    /// switched itself, so it is made that of the IME at once.
    pub fn new_connection(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{Follow, Ime, Send, Why, GRACE};

    /// The modes that the Microsoft IME reports (docs/design.md): NICOLA in hiragana and katakana only.
    #[test]
    fn nicola_when_open_in_a_kana_mode() {
        assert_eq!(Ime::Open(0x19).wants_nicola(), Some(true), "hiragana");
        assert_eq!(Ime::Open(0x1B).wants_nicola(), Some(true), "katakana");
        assert_eq!(Ime::Open(0x13).wants_nicola(), Some(true), "half-width katakana");
        assert_eq!(Ime::Open(0x18).wants_nicola(), Some(false), "full-width alphanumeric");
        assert_eq!(Ime::Open(0x10).wants_nicola(), Some(false), "half-width alphanumeric");
        assert_eq!(Ime::Closed.wants_nicola(), Some(false));
        assert_eq!(Ime::Unreadable(Why::Denied).wants_nicola(), None);
    }

    #[test]
    fn ime_state_in_the_log() {
        assert_eq!(Ime::Open(0x1B).to_string(), "ime=open mode=0x1B");
        assert_eq!(Ime::Closed.to_string(), "ime=closed");
        assert_eq!(Ime::Unreadable(Why::NoIme).to_string(), "ime=unreadable (no IME window)");
        assert_eq!(Ime::Unreadable(Why::Error(87)).to_string(), "ime=unreadable (error 87)");
    }

    /// Foreground windows.
    const A: usize = 0x1001;
    const B: usize = 0x1002;

    #[test]
    fn kanata_follows_the_ime_at_once() {
        let t = Instant::now();
        let mut f = Follow::default();
        // A new connection, before kanata reports its layer.
        assert_eq!(f.decide("base", A, None, t), Some(Send::Follow));
        assert_eq!(f.decide("base", A, Some("base"), t), None);
        // The IME was switched without the toggle key (the mouse, another window): at once.
        assert_eq!(f.decide("nicola", A, Some("base"), t), Some(Send::Follow));
        assert_eq!(f.decide("nicola", A, Some("nicola"), t), None);
        // The connection was lost just before kanata's layer was read: the layer is not known.
        assert_eq!(f.decide("nicola", A, None, t), Some(Send::Follow));
    }

    /// The layer that kanata reports on a new connection is the one that it is on, not one that it switched itself:
    /// kanata follows the IME at once, also when the IME state and the window are as before.
    #[test]
    fn kanata_follows_the_ime_at_once_on_a_new_connection() {
        let t = Instant::now();
        let mut f = Follow::default();
        assert_eq!(f.decide("nicola", A, Some("nicola"), t), None);
        // kanata restarted on its first layer, and reported it before the IME state was read again.
        f.new_connection();
        assert_eq!(f.decide("nicola", A, Some("base"), t + Duration::from_secs(3)), Some(Send::Follow));
        assert_eq!(f.decide("nicola", A, Some("nicola"), t + Duration::from_secs(3)), None);
        // A kanata on the layer of the IME is sent nothing.
        f.new_connection();
        assert_eq!(f.decide("nicola", A, Some("nicola"), t + Duration::from_secs(6)), None);
    }

    #[test]
    fn toggle_key_followed_by_the_ime_sends_nothing() {
        let t = Instant::now();
        let mut f = Follow::default();
        assert_eq!(f.decide("base", A, Some("base"), t), None);
        // kanata switched to nicola with the toggle key; the IME is still closed when read, then opens.
        assert_eq!(f.decide("base", A, Some("nicola"), t + Duration::from_millis(5)), None);
        assert_eq!(f.decide("base", A, Some("nicola"), t + Duration::from_millis(105)), None);
        assert_eq!(f.decide("nicola", A, Some("nicola"), t + Duration::from_millis(205)), None);
        // Long after: still nothing to send.
        assert_eq!(f.decide("nicola", A, Some("nicola"), t + Duration::from_secs(5)), None);
    }

    #[test]
    fn toggle_key_not_followed_by_the_ime_is_corrected_after_the_grace() {
        let t = Instant::now();
        let mut f = Follow::default();
        assert_eq!(f.decide("base", A, Some("base"), t), None);
        let t1 = t + Duration::from_millis(100);
        assert_eq!(f.decide("base", A, Some("nicola"), t1), None);
        assert_eq!(f.decide("base", A, Some("nicola"), t1 + GRACE - Duration::from_millis(1)), None);
        assert_eq!(f.decide("base", A, Some("nicola"), t1 + GRACE), Some(Send::Correct));
        assert_eq!(f.decide("base", A, Some("base"), t1 + GRACE), None);
        // Another press, again not followed: a new grace from then.
        let t2 = t1 + Duration::from_secs(3);
        assert_eq!(f.decide("base", A, Some("nicola"), t2), None);
        assert_eq!(f.decide("base", A, Some("nicola"), t2 + GRACE), Some(Send::Correct));
    }

    /// Another window has its own IME state: kanata follows it at once, also when it is the same as before.
    #[test]
    fn kanata_follows_another_window_at_once() {
        let t = Instant::now();
        let mut f = Follow::default();
        assert_eq!(f.decide("base", A, Some("base"), t), None);
        // The toggle key in A, then another window before the IME of A follows.
        assert_eq!(f.decide("base", A, Some("nicola"), t), None);
        assert_eq!(f.decide("base", B, Some("nicola"), t), Some(Send::Follow));
    }

    /// While the IME cannot be read, kanata's layer stays; the grace starts again when it can be read, and kanata
    /// follows at once when another window is read.
    #[test]
    fn after_the_ime_could_not_be_read() {
        let t = Instant::now();
        let mut f = Follow::default();
        assert_eq!(f.decide("base", A, Some("base"), t), None);
        assert_eq!(f.decide("base", A, Some("nicola"), t), None);
        f.unknown(A);
        let t1 = t + Duration::from_secs(2);
        assert_eq!(f.decide("base", A, Some("nicola"), t1), None, "a new grace");
        assert_eq!(f.decide("base", A, Some("nicola"), t1 + GRACE), Some(Send::Correct));
        // The toggle key in a window whose IME cannot be read; then back to A, in the same state as before.
        assert_eq!(f.decide("base", A, Some("base"), t1 + GRACE), None);
        f.unknown(B);
        assert_eq!(f.decide("base", A, Some("nicola"), t1 + GRACE * 2), Some(Send::Follow));
    }
}
