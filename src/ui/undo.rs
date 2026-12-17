//! Undo send. Ctrl+Enter holds the message for `undo_send` seconds with a bar in the status
//! line; Ctrl+Z or its button brings it back into the composer as it was. The message is built
//! once, before the wait, and that exact message (same Message-ID) is what goes out.
//!
//! Nothing gets lost or sent twice: the message is in `outbox` on disk for the whole wait and
//! the send; closing the window sends what is waiting right away and closes once the server took
//! it (an update installs after that); a crash or kill leaves it on disk and the next start
//! opens it in the composer, never sends it by itself.

use super::{App, Mode, label};
use crate::config::Account;
use crate::imap::Cmd;
use crate::outbox::{self, Entry, State};
use crate::smtp::{self, Draft, Inline};
use crate::store::Row;
use gtk::glib;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// A message on its way, with what the composer needs to bring it back.
pub struct Outgoing {
    id: String,
    acc: Account,
    draft: Draft,
    msg: lettre::Message,
    title: String,
    reply_of: Option<(usize, String, u32)>,
    draft_of: Option<Row>,
    due: Instant,
    /// The whole wait, for the countdown bar.
    total: Duration,
    /// The disk copy failed: nothing survives a crash, said once.
    unsaved: bool,
}

/// A message that was not sent and waits to be opened again (Ctrl+K → Unsent).
pub struct Kept {
    id: String,
    acct: String,
    draft: Draft,
    title: String,
    reply_of: Option<(usize, String, u32)>,
    draft_of: Option<Row>,
}

pub struct Undo {
    pub bar: gtk::Box,
    text: gtk::Label,
    progress: gtk::ProgressBar,
    secs: gtk::Label,
    button: gtk::Button,
    waiting: RefCell<Vec<Outgoing>>,
    pub kept: RefCell<Vec<Kept>>,
    /// The outbox entry of a message brought back into the composer: it stays on disk until
    /// the composer closes, so quitting or a crash meanwhile does not lose it.
    pub open_id: RefCell<Option<String>>,
    in_flight: Cell<usize>,
    /// The window asked to close: it does once nothing is waiting or in flight.
    closing: Cell<bool>,
    ticking: Cell<bool>,
}

impl Undo {
    pub fn new() -> Undo {
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        bar.add_css_class("undo-bar");
        bar.set_visible(false);
        let text = label("", "undo-text");
        text.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text.set_max_width_chars(40);
        bar.append(&text);
        // time left, shrinking towards the send
        let progress = gtk::ProgressBar::new();
        progress.add_css_class("undo-progress");
        progress.set_valign(gtk::Align::Center);
        bar.append(&progress);
        let secs = label("", "undo-secs");
        bar.append(&secs);
        let button = gtk::Button::new();
        let keys = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        keys.append(&label("^Z", "key"));
        keys.append(&label("undo", "desc"));
        button.set_child(Some(&keys));
        button.set_tooltip_text(Some("Undo send (Ctrl+Z)"));
        button.add_css_class("undo-button");
        button.set_focusable(false);
        bar.append(&button);
        Undo {
            bar,
            text,
            progress,
            secs,
            button,
            waiting: RefCell::new(Vec::new()),
            kept: RefCell::new(Vec::new()),
            open_id: RefCell::new(None),
            in_flight: Cell::new(0),
            closing: Cell::new(false),
            ticking: Cell::new(false),
        }
    }

    pub fn wire(&self, app: &Rc<App>) {
        let me = Rc::downgrade(app);
        self.button.connect_clicked(move |_| {
            if let Some(app) = me.upgrade() {
                app.undo_send();
            }
        });
        // closing sends what waits first, then closes for real
        let me = Rc::downgrade(app);
        app.win.connect_close_request(move |_| {
            let Some(app) = me.upgrade() else { return glib::Propagation::Proceed };
            if app.undo.waiting.borrow().is_empty() && app.undo.in_flight.get() == 0 {
                return glib::Propagation::Proceed;
            }
            app.undo.closing.set(true);
            let now: Vec<Outgoing> = app.undo.waiting.borrow_mut().drain(..).collect();
            for o in now {
                app.deliver(o);
            }
            app.update_undo_bar();
            let n = app.undo.in_flight.get();
            app.toast(&format!("sending {n} message{} before closing…", if n == 1 { "" } else { "s" }), false);
            glib::Propagation::Stop
        });
    }
}

fn entry(id: &str, acc: &Account, d: &Draft, state: State) -> Entry {
    Entry {
        id: id.to_owned(),
        owner: String::new(),
        state,
        acct: acc.name.clone(),
        email: acc.email.clone(),
        to: d.to.clone(),
        cc: d.cc.clone(),
        bcc: d.bcc.clone(),
        subject: d.subject.clone(),
        body: d.body.clone(),
        html: d.html.clone(),
        in_reply_to: d.in_reply_to.clone(),
        references: d.references.clone(),
    }
}

/// The draft of a message saved in the outbox: the fields from the entry, attachments and
/// inline images from the `.eml`, written to a private temp folder like a forward's.
fn draft_of_entry(e: &Entry, raw: &[u8]) -> Draft {
    let mut d = Draft {
        to: e.to.clone(),
        cc: e.cc.clone(),
        bcc: e.bcc.clone(),
        subject: e.subject.clone(),
        body: e.body.clone(),
        html: e.html.clone(),
        in_reply_to: e.in_reply_to.clone(),
        references: e.references.clone(),
        ..Default::default()
    };
    if let Some(p) = crate::message::parse(raw) {
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join(format!("brief/unsent-{}", e.id));
        let _ = std::fs::create_dir_all(&dir);
        d.attachments = p
            .attachments
            .iter()
            .filter_map(|a| {
                let path = dir.join(a.name.replace(['/', '\\'], "_"));
                std::fs::write(&path, &a.data).ok().map(|_| path)
            })
            .collect();
        d.inline = p.inline.iter().map(|(cid, mime, data)| Inline { cid: cid.clone(), mime: mime.clone(), data: data.clone() }).collect();
    }
    d
}

impl App {
    /// Ctrl+Enter, after the composer checked and closed: built once, held for the undo delay
    /// (0 sends at once), on disk all along.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn queue_send(
        self: &Rc<Self>,
        acc: Account,
        draft: Draft,
        msg: lettre::Message,
        title: String,
        reply_of: Option<(usize, String, u32)>,
        draft_of: Option<Row>,
    ) {
        let delay = self.cfg.borrow().undo_send;
        let id = outbox::random_id();
        let state = if delay == 0 { State::Sending } else { State::Waiting };
        let mut e = entry(&id, &acc, &draft, state);
        let unsaved = match outbox::save(&mut e, &msg.formatted()) {
            Ok(()) => false,
            Err(err) => {
                crate::log::warn(&format!("outbox: {err}"));
                true
            }
        };
        let o = Outgoing { id, acc, draft, msg, title, reply_of, draft_of, due: Instant::now() + Duration::from_secs(delay), total: Duration::from_secs(delay), unsaved };
        if delay == 0 {
            return self.deliver(o);
        }
        self.undo.waiting.borrow_mut().push(o);
        self.update_undo_bar();
        self.start_undo_ticker();
    }

    fn start_undo_ticker(self: &Rc<Self>) {
        if self.undo.ticking.replace(true) {
            return;
        }
        let me = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(200), move || {
            let Some(app) = me.upgrade() else { return glib::ControlFlow::Break };
            let now = Instant::now();
            let due: Vec<Outgoing> = {
                let mut w = app.undo.waiting.borrow_mut();
                let (due, rest): (Vec<_>, Vec<_>) = w.drain(..).partition(|o| o.due <= now);
                *w = rest;
                due
            };
            for o in due {
                app.deliver(o);
            }
            app.update_undo_bar();
            if app.undo.waiting.borrow().is_empty() {
                app.undo.ticking.set(false);
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }

    /// The bar for the newest waiting message: who it goes to and the seconds left.
    fn update_undo_bar(&self) {
        let w = self.undo.waiting.borrow();
        let Some(o) = w.last() else {
            self.undo.bar.set_visible(false);
            return;
        };
        let left = o.due.saturating_duration_since(Instant::now());
        let more = if w.len() > 1 { format!(" (+{} more)", w.len() - 1) } else { String::new() };
        let what = if o.draft.subject.trim().is_empty() { format!("to {}", o.draft.to) } else { o.draft.subject.clone() };
        self.undo.text.set_text(&format!("sending {what}{more}"));
        self.undo.text.set_tooltip_text(Some(&format!("to {}", o.draft.to)));
        let total = o.total.as_secs_f64().max(0.1);
        self.undo.progress.set_fraction((left.as_secs_f64() / total).clamp(0.0, 1.0));
        self.undo.secs.set_text(&format!("{}s", left.as_secs_f64().ceil() as u64));
        self.undo.bar.set_visible(true);
    }

    /// Hands a message to the server. From here on it cannot be taken back.
    fn deliver(self: &Rc<Self>, o: Outgoing) {
        outbox::set_state(&o.id, State::Sending);
        self.undo.in_flight.set(self.undo.in_flight.get() + 1);
        if o.unsaved {
            self.toast("could not keep a copy on disk, sending anyway", true);
        } else {
            self.toast(&format!("sending to {}…", o.draft.to), false);
        }
        let (acc, msg) = (o.acc.clone(), o.msg.clone());
        self.off_thread(move || smtp::send_message(&acc, &msg), move |app, r| {
            app.undo.in_flight.set(app.undo.in_flight.get() - 1);
            app.delivered(o, r);
            if app.undo.closing.get() && app.undo.in_flight.get() == 0 && app.undo.waiting.borrow().is_empty() {
                app.win.close();
            }
        });
    }

    fn delivered(self: &Rc<Self>, o: Outgoing, r: Result<Vec<u8>, String>) {
        let acct_idx = self.acct_idx(&o.acc.name);
        match r {
            Ok(raw) => {
                outbox::remove(&o.id);
                self.toast(&format!("sent ✓  {}", o.draft.subject), false);
                if let Some(i) = acct_idx
                    && !smtp::server_saves_sent(&o.acc)
                {
                    self.send(i, Cmd::Append { role: "sent", raw });
                }
                if let Some(row) = o.draft_of {
                    self.drop_draft(row);
                }
                if let Some((i, folder, uid)) = o.reply_of {
                    if let Some(name) = self.accounts.borrow().get(i).map(|a| a.name.clone()) {
                        self.store.borrow().set_flag(&name, &folder, uid, "answered", true);
                    }
                    self.send(i, Cmd::Flag { folder, uids: vec![uid], flag: "\\Answered", on: true });
                    self.schedule_reload();
                }
            }
            Err(e) => {
                crate::log::error(&format!("[{}] not sent: {e}", o.acc.name));
                // a failure stops the close: the message comes back instead
                self.undo.closing.set(false);
                let k = Kept {
                    id: o.id,
                    acct: o.acc.name.clone(),
                    draft: o.draft,
                    title: format!("not sent: {e}"),
                    reply_of: o.reply_of,
                    draft_of: o.draft_of,
                };
                self.bring_back(k, &format!("not sent: {e}"));
            }
        }
    }

    /// Ctrl+Z or the bar's button: the newest waiting message back into the composer.
    pub fn undo_send(self: &Rc<Self>) -> bool {
        let Some(o) = self.undo.waiting.borrow_mut().pop() else { return false };
        self.update_undo_bar();
        let k = Kept { id: o.id, acct: o.acc.name, draft: o.draft, title: o.title, reply_of: o.reply_of, draft_of: o.draft_of };
        self.bring_back(k, "send undone");
        true
    }

    /// Opens a message that did not go out in the composer, or keeps it for later when another
    /// one is open there.
    fn bring_back(self: &Rc<Self>, k: Kept, why: &str) {
        let busy = self.stack.visible_child_name().as_deref() == Some("compose") && !self.compose_pristine();
        if busy || !matches!(self.mode.get(), Mode::Normal | Mode::Search | Mode::Compose) {
            outbox::set_state(&k.id, State::Kept);
            let subject = if k.draft.subject.is_empty() { "(no subject)".to_owned() } else { k.draft.subject.clone() };
            self.undo.kept.borrow_mut().push(k);
            self.toast(&format!("{why} · kept “{subject}”: Ctrl+K → Unsent"), true);
            return;
        }
        self.reopen(k);
        self.toast(why, why.starts_with("not sent"));
    }

    fn reopen(self: &Rc<Self>, k: Kept) {
        let acct = self.acct_idx(&k.acct).unwrap_or(0);
        self.open_compose(acct, k.draft, &k.title);
        let c = &self.compose;
        *c.reply_of.borrow_mut() = k.reply_of;
        *c.draft_of.borrow_mut() = k.draft_of;
        // not sent yet: Esc asks before throwing it away
        c.pristine.borrow_mut().clear();
        // on disk until the composer closes (sent again or discarded)
        outbox::set_state(&k.id, State::Kept);
        if let Some(old) = self.undo.open_id.replace(Some(k.id)) {
            outbox::remove(&old);
        }
    }

    /// Ctrl+K → Unsent: a kept message back into the composer.
    pub fn reopen_kept(self: &Rc<Self>, id: &str) {
        if self.stack.visible_child_name().as_deref() == Some("compose") && !self.compose_pristine() {
            self.toast("send or close the open message first", true);
            return;
        }
        let pos = self.undo.kept.borrow().iter().position(|k| k.id == id);
        let Some(pos) = pos else { return };
        let k = self.undo.kept.borrow_mut().remove(pos);
        self.reopen(k);
    }

    /// Palette entries for kept messages.
    pub fn kept_items(&self) -> Vec<(String, String, String)> {
        self.undo
            .kept
            .borrow()
            .iter()
            .map(|k| {
                let subject = if k.draft.subject.is_empty() { "(no subject)" } else { &k.draft.subject };
                (format!("Unsent: {subject}"), format!("to {}", k.draft.to), k.id.clone())
            })
            .collect()
    }

    /// At start: messages a crashed or killed brief left in the outbox. The first opens in the
    /// composer, the rest wait in Ctrl+K. None is sent without you.
    pub fn recover_outbox(self: &Rc<Self>) {
        if self.accounts.borrow().is_empty() {
            return;
        }
        let found = outbox::orphans();
        let n = found.len();
        for (e, raw) in found {
            let acct = {
                let accounts = self.accounts.borrow();
                accounts.iter().find(|a| a.name == e.acct).or_else(|| accounts.iter().find(|a| a.email == e.email)).map(|a| a.name.clone())
            }
            .unwrap_or_default();
            let title = match e.state {
                State::Sending => "maybe sent: brief stopped while sending, check Sent first".to_owned(),
                State::Waiting => "not sent: brief closed during undo send".to_owned(),
                State::Kept => "not sent: kept from last time".to_owned(),
            };
            outbox::set_state(&e.id, State::Kept);
            let draft = draft_of_entry(&e, &raw);
            self.undo.kept.borrow_mut().push(Kept { id: e.id.clone(), acct, draft, title, reply_of: None, draft_of: None });
        }
        if n == 0 {
            return;
        }
        let first = self.undo.kept.borrow_mut().remove(0);
        let title = first.title.clone();
        self.reopen(first);
        let more = if n > 1 { format!(" · {} more in Ctrl+K → Unsent", n - 1) } else { String::new() };
        self.toast(&format!("{title}{more}"), true);
    }

    /// Ctrl+Z outside the composer.
    pub fn undo_key(self: &Rc<Self>) -> bool {
        if self.undo.waiting.borrow().is_empty() {
            self.toast("nothing to undo", false);
            return true;
        }
        self.undo_send()
    }
}
