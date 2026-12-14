//! Notifications on the desktop of this computer.
//!
//! They go to the system's own notification service: the notification centre on
//! Windows and macOS, the desktop's notification daemon on Linux. Nothing leaves
//! the computer.
//!
//! Windows wants a sender it knows, and knowing one takes an entry that an
//! installer makes. Until there is one, notifications come under the name of
//! PowerShell, and their title says who they are from.

use std::sync::mpsc;

/// One notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Message {
    /// What it is about, in a few words.
    pub(super) title: String,
    /// What happened.
    pub(super) text: String,
    /// The ledger it happened to: one person can run several daemons.
    pub(super) ledger: String,
}

/// Shows `message` now.
///
/// # Errors
///
/// Returns why the system did not take it. One that it took can still stay unseen,
/// for example while the user has asked not to be disturbed.
pub(super) fn show(message: &Message) -> Result<(), String> {
    let mut toast = notify_rust::Notification::new();
    toast
        .appname("Algo Pal")
        .summary(&format!("Algo Pal: {}", message.title));
    if cfg!(windows) {
        // A toast has three lines of its own here, and leaves the second one blank
        // when only the body is given.
        toast.subtitle(&message.text).body(&message.ledger);
    } else {
        toast.body(&format!("{}\n{}", message.text, message.ledger));
    }
    toast.show().map(drop).map_err(|error| error.to_string())
}

/// Shows messages one after the other, on a thread of its own.
///
/// The notification service is another program and may take its time, or hang.
/// Neither the trading loop nor the end of the daemon may wait for it, which rules
/// out a thread that the runtime joins.
#[derive(Debug)]
pub(super) struct Messenger(mpsc::Sender<Message>);

impl Messenger {
    /// Starts the thread.
    ///
    /// # Errors
    ///
    /// Returns the system's reason when it gives no thread.
    pub(super) fn start() -> std::io::Result<Self> {
        let (sender, messages) = mpsc::channel::<Message>();
        std::thread::Builder::new()
            .name("notifications".to_owned())
            .spawn(move || {
                for message in messages {
                    if let Err(error) = show(&message) {
                        tracing::warn!(%error, "an alert could not be shown on the desktop");
                    }
                }
            })?;
        Ok(Self(sender))
    }

    /// Hands a message over. It does not wait for it to be shown.
    pub(super) fn send(&self, message: Message) {
        // The thread ends only with the process.
        let _ = self.0.send(message);
    }
}
