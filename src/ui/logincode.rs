//! Login codes: a new verification mail shows its code in the notification, with a Copy button
//! where the desktop has one, and `C` copies the code of the open mail.

use super::App;
use gtk::prelude::*;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long `C` still copies the code of a notified mail when the open mail has none.
const FRESH: Duration = Duration::from_secs(15 * 60);

impl App {
    /// The login code of the open mail.
    pub fn current_code(&self) -> Option<String> {
        self.current.borrow().as_ref().and_then(|(_, p)| p.as_deref()).and_then(crate::code::of_parsed)
    }

    /// `C`: the open mail's code, else the code of the last notified login mail, if fresh.
    pub fn copy_code(&self) {
        let code = self.current_code().or_else(|| {
            self.last_code.borrow().as_ref().filter(|(_, at)| at.elapsed() < FRESH).map(|(c, _)| c.clone())
        });
        match code {
            Some(c) => {
                self.win.clipboard().set_text(&c);
                self.toast(&format!("copied {c}"), false);
            }
            None => self.toast("no login code in this mail", true),
        }
    }

    /// A new login mail: the code goes into the notification and stays for `C`.
    pub(super) fn notify_code(self: &Rc<Self>, code: &str, from: &str, account: &str, subject: &str) {
        *self.last_code.borrow_mut() = Some((code.to_owned(), Instant::now()));
        let title = format!("{code} · login code");
        let body = format!("{from} · {account}\n{subject}");
        // copied from the notification by wl-copy/xclip; without them by the window, which a
        // Wayland compositor may refuse while brief is in the background
        let (tx, rx) = async_channel::bounded::<String>(1);
        let c = code.to_owned();
        crate::platform::notify_action(
            &title,
            &body,
            "Copy",
            Box::new(move || {
                if !crate::platform::copy_text(&c) {
                    let _ = tx.send_blocking(c);
                }
            }),
        );
        let me = Rc::downgrade(self);
        gtk::glib::spawn_future_local(async move {
            if let Ok(c) = rx.recv().await
                && let Some(app) = me.upgrade()
            {
                app.win.clipboard().set_text(&c);
            }
        });
    }
}
