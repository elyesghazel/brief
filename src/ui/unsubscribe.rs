//! `-`: leave the mailing list of the open mail, after a question that shows where the request
//! goes. One-click POST (RFC 8058) when the list offers it, else a mail to its unsubscribe
//! address, else its page in the browser.

use super::{App, open_uri};
use crate::imap::Cmd;
use crate::smtp::{self, Draft};
use crate::unsub::{self, Unsub};
use gtk::glib;
use std::rc::Rc;

impl App {
    /// The unsubscribe of the open message, if it has one.
    pub fn current_unsub(&self) -> Option<Unsub> {
        self.current.borrow().as_ref().and_then(|(_, p)| p.as_ref()).and_then(|p| p.unsubscribe.clone())
    }

    pub fn unsubscribe(self: &Rc<Self>) {
        let Some((row, Some(p))) = self.current.borrow().clone() else {
            self.toast("open a message first", true);
            return;
        };
        let Some(u) = p.unsubscribe.clone() else {
            self.toast("this mail has no unsubscribe link (List-Unsubscribe)", true);
            return;
        };
        let who = if p.from_addr.is_empty() { p.from.clone() } else { p.from_addr.clone() };
        let from = self.acct_idx(&row.acct).and_then(|i| self.accounts.borrow().get(i).map(|a| a.email.clone())).unwrap_or_default();
        let (text, verb) = match &u {
            Unsub::OneClick(url) => (
                format!(
                    "Sends a one-click unsubscribe (RFC 8058) to {}.\n\nPOST {}\n\nNothing about you goes along: no cookies, no login. The address comes from the mail's own header.",
                    u.target(),
                    unsub::shown(url)
                ),
                "unsubscribe",
            ),
            Unsub::Mail { to, subject, .. } => (
                format!("Sends a mail from {from} to {to} with the subject “{subject}”. That is how this list takes unsubscribes."),
                "send it",
            ),
            Unsub::Link(url) => (
                format!("This list has no one-click unsubscribe. Opens its page on {} in the browser:\n\n{}", u.target(), unsub::shown(url)),
                "open",
            ),
        };
        self.confirm(&format!("unsubscribe from {who}?"), &text, verb, move |a| a.run_unsub(row.acct.clone(), &who, u.clone()));
    }

    fn run_unsub(self: &Rc<Self>, acct: String, who: &str, u: Unsub) {
        let who = who.to_owned();
        match u {
            Unsub::Link(url) => {
                open_uri(&url);
                self.toast(&format!("opened the unsubscribe page of {who}"), false);
            }
            Unsub::OneClick(url) => {
                self.toast(&format!("unsubscribing from {who}…"), false);
                self.off_thread(move || unsub::post(&url), move |app, r| match r {
                    Ok(status) => app.toast(&format!("unsubscribed from {who} ✓  {status}"), false),
                    Err(e) => {
                        crate::log::warn(&format!("unsubscribe: {e}"));
                        app.toast(&format!("unsubscribe failed: {e} · L lists the mail's links"), true);
                    }
                });
            }
            Unsub::Mail { to, subject, body } => {
                let Some(i) = self.acct_idx(&acct) else { return };
                let Some(acc) = self.accounts.borrow().get(i).cloned() else { return };
                let d = Draft { to: to.clone(), subject, body, ..Default::default() };
                self.toast(&format!("sending the unsubscribe to {to}…"), false);
                let send_acc = acc.clone();
                self.off_thread(move || smtp::send(&send_acc, &d), move |app, r| match r {
                    Ok(raw) => {
                        if !smtp::server_saves_sent(&acc) {
                            app.send(i, Cmd::Append { role: "sent", raw });
                        }
                        app.toast(&format!("unsubscribe sent to {to} ✓"), false);
                    }
                    Err(e) => {
                        crate::log::warn(&format!("[{}] unsubscribe mail: {e}", acc.name));
                        app.toast(&format!("unsubscribe not sent: {e}"), true);
                    }
                });
            }
        }
    }

    /// Runs `work` on a thread and `done` with its result back on the UI thread.
    pub fn off_thread<T: Send + 'static>(self: &Rc<Self>, work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(&Rc<App>, T) + 'static) {
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send_blocking(work());
        });
        let app = self.clone();
        glib::spawn_future_local(async move {
            if let Ok(r) = rx.recv().await {
                done(&app, r);
            }
        });
    }
}
