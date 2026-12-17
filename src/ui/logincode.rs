//! Login codes: a new verification mail shows its code in the notification, with a Copy button
//! where the desktop has one, and `C` copies the code of the open mail. The newest code of the
//! last 15 minutes also shows as a card in the sidebar and in the Ctrl+K home.

use super::{App, label};
use gtk::prelude::*;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long `C` still copies the code of a notified mail when the open mail has none.
const FRESH: Duration = Duration::from_secs(15 * 60);

/// The code of the newest login mail, with where it came from.
#[derive(Clone, Debug)]
pub struct LastCode {
    pub code: String,
    pub from: String,
    pub acct: String,
    pub at: Instant,
}

/// "482 913" for six or eight digits, the code as it is otherwise. Only for showing.
pub fn spaced(code: &str) -> String {
    let n = code.chars().count();
    if code.chars().all(|c| c.is_ascii_digit()) && (n == 6 || n == 8) {
        let (a, b) = code.split_at(n / 2);
        format!("{a} {b}")
    } else {
        code.to_owned()
    }
}

/// "now", "4m ago".
fn age(at: Instant) -> String {
    let m = at.elapsed().as_secs() / 60;
    if m == 0 { "now".into() } else { format!("{m}m ago") }
}

/// The green card with the newest code: code, a hint, "sender · account · 4m ago". A click
/// copies the code.
pub struct CodeCard {
    /// The card with its section label; hidden while there is no fresh code.
    pub wrap: gtk::Box,
    pub card: gtk::Box,
    code: gtk::Label,
    meta: gtk::Label,
}

impl CodeCard {
    /// `title` is the section label above it, `hint` the text on its right; `wide` puts
    /// everything on one line (the Ctrl+K home).
    pub fn new(title: &str, hint: &str, wide: bool) -> CodeCard {
        let wrap = gtk::Box::new(gtk::Orientation::Vertical, 0);
        wrap.append(&label(title, "sec-label"));
        let card = gtk::Box::new(if wide { gtk::Orientation::Horizontal } else { gtk::Orientation::Vertical }, 0);
        card.add_css_class("code-card");
        card.set_tooltip_text(Some("Click to copy the code"));
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let code = label("", "code-big");
        top.append(&code);
        card.append(&top);
        let meta = label("", "code-meta");
        meta.set_ellipsize(gtk::pango::EllipsizeMode::End);
        meta.set_width_chars(1);
        meta.set_hexpand(true);
        let hint = label(hint, "code-hint");
        hint.set_xalign(1.0);
        hint.set_valign(gtk::Align::Center);
        if wide {
            meta.set_margin_start(14);
            meta.set_valign(gtk::Align::Center);
            card.append(&meta);
            card.append(&hint);
        } else {
            code.set_hexpand(true);
            top.append(&hint);
            card.append(&meta);
        }
        wrap.append(&card);
        wrap.set_visible(false);
        CodeCard { wrap, card, code, meta }
    }

    /// Shows `c`, or hides the card without one.
    pub fn show(&self, c: Option<&LastCode>) {
        let Some(c) = c else {
            self.wrap.set_visible(false);
            return;
        };
        self.code.set_text(&spaced(&c.code));
        let mut parts = Vec::new();
        if !c.from.is_empty() {
            parts.push(c.from.clone());
        }
        if !c.acct.is_empty() {
            parts.push(c.acct.clone());
        }
        parts.push(age(c.at));
        self.meta.set_text(&parts.join(" · "));
        self.wrap.set_visible(true);
    }

    /// A click on the card runs `f`.
    pub fn on_click(&self, f: impl Fn() + 'static) {
        let click = gtk::GestureClick::new();
        click.connect_released(move |_, _, _, _| f());
        self.card.add_controller(click);
    }
}

impl App {
    /// The login code of the open mail.
    pub fn current_code(&self) -> Option<String> {
        self.current.borrow().as_ref().and_then(|(_, p)| p.as_deref()).and_then(crate::code::of_parsed)
    }

    /// The code of the newest notified login mail, while it is fresh.
    pub fn fresh_code(&self) -> Option<LastCode> {
        self.last_code.borrow().as_ref().filter(|c| c.at.elapsed() < FRESH).cloned()
    }

    /// `C`: the open mail's code, else the code of the last notified login mail, if fresh.
    pub fn copy_code(&self) {
        let code = self.current_code().or_else(|| self.fresh_code().map(|c| c.code));
        self.copy_text_code(code);
    }

    /// A click on a code card: its code, whatever mail is open.
    pub fn copy_fresh_code(&self) {
        self.copy_text_code(self.fresh_code().map(|c| c.code));
    }

    fn copy_text_code(&self, code: Option<String>) {
        match code {
            Some(c) => {
                self.win.clipboard().set_text(&c);
                self.toast(&format!("copied {c}"), false);
            }
            None => self.toast("no login code in this mail", true),
        }
    }

    /// Remembers a new login code for `C` and the cards.
    pub(super) fn keep_code(&self, code: &str, from: &str, account: &str) {
        *self.last_code.borrow_mut() =
            Some(LastCode { code: code.to_owned(), from: from.to_owned(), acct: account.to_owned(), at: Instant::now() });
        self.update_code_card();
    }

    /// The sidebar card follows the newest fresh code (also called by the clock).
    pub(super) fn update_code_card(&self) {
        self.side_code.show(self.fresh_code().as_ref());
    }

    /// A new login mail: the code goes into the notification and stays for `C`.
    pub(super) fn notify_code(self: &Rc<Self>, code: &str, from: &str, account: &str, subject: &str) {
        self.keep_code(code, from, account);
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

#[cfg(test)]
mod tests {
    use super::spaced;

    #[test]
    fn codes_group_in_halves() {
        assert_eq!(spaced("482913"), "482 913");
        assert_eq!(spaced("12345678"), "1234 5678");
        assert_eq!(spaced("AB12CD"), "AB12CD");
        assert_eq!(spaced("1234"), "1234");
    }
}
