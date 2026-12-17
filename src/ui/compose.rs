//! The composer page. Sending runs on a thread; on failure the draft comes back with the error.

use super::rich::Rich;
use super::{App, Mode, label};
use crate::imap::Cmd;
use crate::rich;
use crate::smtp::{self, Draft, Inline};
use crate::store::Row;
use crate::{mailto, message};
use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

pub struct Compose {
    pub root: gtk::Box,
    title: gtk::Label,
    /// The subject next to the title in the top line.
    head_subject: gtk::Label,
    /// "draft saved 11:52"
    saved: gtk::Label,
    /// One tile per account to send from; `from_sel` is the picked one.
    from: gtk::Box,
    from_sel: Cell<usize>,
    /// "5 s" or "off": the undo window after sending.
    undo_label: gtk::Label,
    to: gtk::Entry,
    cc: gtk::Entry,
    bcc: gtk::Entry,
    subject: gtk::Entry,
    files_label: gtk::Label,
    suggest: gtk::Label,
    pub body: gtk::TextView,
    pub rich: Rich,
    pub files: RefCell<Vec<PathBuf>>,
    in_reply_to: RefCell<String>,
    references: RefCell<String>,
    /// The message replied to, to flag it \Answered after sending.
    pub(super) reply_of: RefCell<Option<(usize, String, u32)>>,
    /// The draft this message was opened from (E), replaced when it is saved or sent.
    pub(super) draft_of: RefCell<Option<Row>>,
    esc_armed: Cell<bool>,
    pub(super) pristine: RefCell<String>,
}

/// A quiet row: lowercase label, the field, a line under both.
fn field(bx: &gtk::Box, name: &str, w: &impl IsA<gtk::Widget>) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.add_css_class("c-row");
    let l = label(name, "form-label");
    l.set_width_chars(8);
    row.append(&l);
    w.as_ref().set_hexpand(true);
    row.append(w);
    bx.append(&row);
}

impl Compose {
    pub fn new() -> Compose {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("compose");
        // ❯ reply · Re: subject ........ draft saved 11:52
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        top.add_css_class("compose-top");
        top.append(&label("❯", "prompt-caret"));
        let title = label("new message", "compose-title");
        top.append(&title);
        let head_subject = label("", "compose-subject");
        head_subject.set_ellipsize(gtk::pango::EllipsizeMode::End);
        head_subject.set_hexpand(true);
        head_subject.set_width_chars(1);
        top.append(&head_subject);
        let saved = label("", "compose-saved");
        top.append(&saved);
        root.append(&top);

        let cols = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        cols.set_vexpand(true);
        let main = gtk::Box::new(gtk::Orientation::Vertical, 0);
        main.set_hexpand(true);
        let head = gtk::Box::new(gtk::Orientation::Vertical, 0);
        head.add_css_class("compose-head");
        head.append(&label("from", "sec-label"));
        let from = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        from.add_css_class("from-tiles");
        head.append(&from);
        head.append(&label("message", "sec-label"));
        let fields = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let entry = |ph: &str| {
            let e = gtk::Entry::new();
            e.add_css_class("field");
            e.set_placeholder_text(Some(ph));
            e
        };
        let to = entry("name@example.com, …");
        let cc = entry("");
        let bcc = entry("");
        let subject = entry("");
        field(&fields, "to", &to);
        field(&fields, "cc", &cc);
        field(&fields, "bcc", &bcc);
        field(&fields, "subject", &subject);
        head.append(&fields);
        let suggest = label("", "suggest");
        suggest.set_margin_top(4);
        head.append(&suggest);
        main.append(&head);
        let rich = Rich::new();
        main.append(&rich.bar);
        main.append(&rich.area);
        cols.append(&main);

        // the right column: attachments and what happens after send
        let side = gtk::Box::new(gtk::Orientation::Vertical, 0);
        side.add_css_class("compose-side");
        side.append(&label("attachments", "sec-label"));
        let files_label = label("", "c-files");
        files_label.set_wrap(true);
        files_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        files_label.set_max_width_chars(30);
        side.append(&files_label);
        side.append(&label("after send", "sec-label"));
        let undo_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let undo_name = label("undo window", "c-side-name");
        undo_name.set_hexpand(true);
        undo_row.append(&undo_name);
        let undo_label = label("", "c-side-value");
        undo_row.append(&undo_label);
        side.append(&undo_row);
        // the labels in it expand; the column itself stays narrow
        side.set_hexpand(false);
        cols.append(&side);
        root.append(&cols);
        let body = rich.view.clone().upcast();
        Compose {
            root,
            title,
            head_subject,
            saved,
            from,
            from_sel: Cell::new(0),
            undo_label,
            to,
            cc,
            bcc,
            subject,
            files_label,
            suggest,
            body,
            rich,
            files: RefCell::new(Vec::new()),
            in_reply_to: RefCell::new(String::new()),
            references: RefCell::new(String::new()),
            reply_of: RefCell::new(None),
            draft_of: RefCell::new(None),
            esc_armed: Cell::new(false),
            pristine: RefCell::new(String::new()),
        }
    }

    /// One tile per account, the one at `sel` picked. A click picks another.
    fn fill_from(&self, accounts: &[crate::config::Account], sel: usize) {
        while let Some(c) = self.from.first_child() {
            self.from.remove(&c);
        }
        self.from_sel.set(sel);
        for (i, a) in accounts.iter().enumerate() {
            let b = gtk::Button::new();
            b.add_css_class("tile");
            if i == sel {
                b.add_css_class("on");
            }
            b.set_tooltip_text(Some(&format!("Send from {} <{}>", a.from_name(), a.email)));
            let v = gtk::Box::new(gtk::Orientation::Vertical, 0);
            v.append(&label(&a.name, "tile-title"));
            v.append(&label(&a.email, "tile-name"));
            b.set_child(Some(&v));
            b.connect_clicked(move |b| {
                let mut c = b.parent().and_then(|row| row.first_child());
                while let Some(w) = c {
                    w.remove_css_class("on");
                    c = w.next_sibling();
                }
                b.add_css_class("on");
                if let Some(app) = super::APP.with_borrow(std::rc::Weak::upgrade) {
                    app.compose.from_sel.set(i);
                }
            });
            self.from.append(&b);
        }
    }

    pub fn wire(&self, app: &Rc<App>) {
        self.rich.wire(app);
        let me = Rc::downgrade(app);
        self.subject.connect_changed(move |e| {
            if let Some(app) = me.upgrade() {
                let t = e.text();
                app.compose.head_subject.set_text(&if t.is_empty() { String::new() } else { format!("· {t}") });
            }
        });
        for e in [&self.to, &self.cc, &self.bcc] {
            let me = Rc::downgrade(app);
            e.connect_changed(move |e| {
                if let Some(app) = me.upgrade() {
                    app.update_suggest(e);
                }
            });
            let me = Rc::downgrade(app);
            let focus = gtk::EventControllerFocus::new();
            focus.connect_leave(move |_| {
                if let Some(app) = me.upgrade() {
                    app.compose.suggest.set_text("");
                }
            });
            e.add_controller(focus);
        }
    }

    fn state(&self) -> String {
        let body = if self.rich.on.get() { rich::to_html(&self.rich.read()) } else { self.rich.plain_text() };
        format!("{}|{}|{}|{}|{}|{}", self.to.text(), self.cc.text(), self.bcc.text(), self.subject.text(), body, self.files.borrow().len())
    }

    /// The message; HTML only when formatting is used.
    fn draft(&self) -> Draft {
        let mut d = Draft {
            to: self.to.text().into(),
            cc: self.cc.text().into(),
            bcc: self.bcc.text().into(),
            subject: self.subject.text().into(),
            body: self.rich.plain_text(),
            in_reply_to: self.in_reply_to.borrow().clone(),
            references: self.references.borrow().clone(),
            attachments: self.files.borrow().clone(),
            ..Default::default()
        };
        if self.rich.on.get() {
            let doc = self.rich.read();
            d.body = rich::to_plain(&doc, false);
            if !rich::is_plain(&doc) {
                d.html = Some(rich::to_html(&doc));
                d.inline = self.rich.inline_parts(&doc);
            }
        }
        d
    }

    pub fn update_files(&self) {
        let files = self.files.borrow();
        if files.is_empty() {
            self.files_label.set_text("none yet · ^O adds");
            return;
        }
        let names: Vec<String> = files
            .iter()
            .map(|p| {
                let size = std::fs::metadata(p).map(|m| super::human_size(m.len() as usize)).unwrap_or_default();
                format!("{}  {size}", p.file_name().unwrap_or_default().to_string_lossy())
            })
            .collect();
        self.files_label.set_text(&(names.join("\n") + "\n^O adds · ^⇧O removes the last"));
    }
}

/// The part after the last comma, which the suggestion completes.
fn last_part(text: &str) -> (&str, &str) {
    match text.rfind([',', ';']) {
        Some(i) => (&text[..=i], text[i + 1..].trim_start()),
        None => ("", text.trim_start()),
    }
}

impl App {
    pub(super) fn open_compose(self: &Rc<Self>, acct: usize, d: Draft, title: &str) {
        let c = &self.compose;
        let accounts = self.accounts.borrow();
        if accounts.is_empty() {
            drop(accounts);
            self.toast("add an account first (A)", true);
            return;
        }
        c.fill_from(&accounts, acct.min(accounts.len() - 1));
        drop(accounts);
        c.title.set_text(title);
        c.saved.set_text("");
        let undo = self.cfg.borrow().undo_send;
        c.undo_label.set_text(&if undo == 0 { "off".to_owned() } else { format!("{undo} s") });
        c.to.set_text(&d.to);
        c.cc.set_text(&d.cc);
        c.bcc.set_text(&d.bcc);
        c.subject.set_text(&d.subject);
        let rich_on = d.html.is_some() || self.cfg.borrow().compose != "plain";
        c.rich.set_on(rich_on);
        c.rich.bar.set_visible(self.cfg.borrow().toolbar);
        if rich_on {
            let doc = match &d.html {
                Some(h) => rich::from_html(h),
                None => rich::from_plain(&d.body, false),
            };
            let parts: Vec<(String, String, Vec<u8>)> = d.inline.iter().map(|i| (i.cid.clone(), i.mime.clone(), i.data.clone())).collect();
            c.rich.load(&doc, Rich::images_from(&parts));
        } else {
            c.rich.load_plain(&d.body);
        }
        *c.files.borrow_mut() = d.attachments.clone();
        *c.in_reply_to.borrow_mut() = d.in_reply_to.clone();
        *c.references.borrow_mut() = d.references.clone();
        c.update_files();
        c.suggest.set_text("");
        c.esc_armed.set(false);
        *c.pristine.borrow_mut() = c.state();
        self.stack.set_visible_child_name("compose");
        self.set_mode(Mode::Compose);
        // write above the signature and the quote
        let buf = c.body.buffer();
        buf.place_cursor(&buf.start_iter());
        if d.to.is_empty() {
            c.to.grab_focus();
        } else {
            c.body.grab_focus();
        }
    }

    /// Whether the composer holds nothing that would be lost.
    pub(super) fn compose_pristine(&self) -> bool {
        self.compose.state() == *self.compose.pristine.borrow()
    }

    fn close_compose(self: &Rc<Self>) {
        if let Some(id) = self.undo.open_id.take() {
            crate::outbox::remove(&id);
        }
        self.toast("", false);
        self.compose.rich.link_pop.popdown();
        self.stack.set_visible_child_name("main");
        self.set_mode(Mode::Normal);
        self.set_focus(self.focus.get());
    }

    fn current_acct(&self) -> usize {
        let from_row = self.current.borrow().as_ref().map(|(r, _)| r.acct.clone());
        let from_view = match &*self.view.borrow() {
            crate::store::View::Folder { acct, .. } => Some(acct.clone()),
            _ => None,
        };
        from_row.or(from_view).and_then(|a| self.acct_idx(&a)).unwrap_or(0)
    }

    fn signature(&self, acct: usize) -> String {
        let sig = self.accounts.borrow().get(acct).map(|a| a.signature.clone()).unwrap_or_default();
        if sig.is_empty() { String::new() } else { format!("\n\n{}", sig.replace("\\n", "\n")) }
    }

    pub fn compose_new(self: &Rc<Self>) {
        self.compose.draft_of.borrow_mut().take();
        let acct = self.current_acct();
        *self.compose.reply_of.borrow_mut() = None;
        self.open_compose(acct, Draft { body: self.signature(acct), ..Default::default() }, "new message");
    }

    /// A `mailto:` link from a mail or the command line, sent from the account on screen. An
    /// open message with changes is never replaced.
    pub fn compose_mailto(self: &Rc<Self>, url: &str) {
        let Some(mut d) = mailto::parse(url) else { return };
        match self.mode.get() {
            Mode::Form => {
                self.toast("finish or cancel the account form first", true);
                return;
            }
            Mode::Palette => {
                self.palette_key("Escape");
            }
            Mode::Help => self.hide_overlay(),
            _ => {}
        }
        let c = &self.compose;
        if self.stack.visible_child_name().as_deref() == Some("compose") && c.state() != *c.pristine.borrow() {
            self.toast("send or discard the open message first, then open the link again", true);
            return;
        }
        let acct = self.current_acct();
        d.body += &self.signature(acct);
        self.compose.draft_of.borrow_mut().take();
        *c.reply_of.borrow_mut() = None;
        self.open_compose(acct, d, "new message");
    }

    pub fn compose_reply(self: &Rc<Self>, all: bool) {
        let Some((row, Some(p))) = self.current.borrow().clone() else {
            self.toast("open a message first", true);
            return;
        };
        let acct = self.acct_idx(&row.acct).unwrap_or(0);
        let me = self.accounts.borrow().get(acct).map(|a| a.email.to_lowercase()).unwrap_or_default();
        let sender = if p.from.is_empty() || p.from == p.from_addr { p.from_addr.clone() } else { format!("{} <{}>", p.from, p.from_addr) };
        let not_me = |a: &String| !a.to_lowercase().contains(&me);
        let mut to: Vec<String> = if !p.reply_to.is_empty() { p.reply_to.clone() } else { vec![sender] };
        // replying to your own sent mail goes to its recipients
        if p.from_addr.to_lowercase() == me {
            to = p.to.clone();
        }
        let mut cc = Vec::new();
        if all {
            for a in p.to.iter().chain(&p.cc) {
                if not_me(a) && !to.contains(a) {
                    cc.push(a.clone());
                }
            }
        }
        let d = Draft {
            to: to.join(", "),
            cc: cc.join(", "),
            subject: message::prefixed("Re:", &p.subject),
            body: self.signature(acct) + &message::quote(&p),
            in_reply_to: p.msgid.clone(),
            references: p.references.clone(),
            ..Default::default()
        };
        self.compose.draft_of.borrow_mut().take();
        *self.compose.reply_of.borrow_mut() = Some((acct, row.folder.clone(), row.uid));
        self.open_compose(acct, d, if all { "reply all" } else { "reply" });
    }

    pub fn compose_forward(self: &Rc<Self>) {
        let Some((row, Some(p))) = self.current.borrow().clone() else {
            self.toast("open a message first", true);
            return;
        };
        let acct = self.acct_idx(&row.acct).unwrap_or(0);
        // the attachments travel along, written to a private temp dir
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join(format!("brief/fwd-{}", row.uid));
        let _ = std::fs::create_dir_all(&dir);
        let files: Vec<PathBuf> = p
            .attachments
            .iter()
            .filter_map(|a| {
                let path = dir.join(a.name.replace(['/', '\\'], "_"));
                std::fs::write(&path, &a.data).ok().map(|_| path)
            })
            .collect();
        let when = super::long_date(p.date);
        let body = format!(
            "{}\n\n---------- Forwarded message ----------\nFrom: {} <{}>\nDate: {when}\nSubject: {}\nTo: {}\n\n{}",
            self.signature(acct),
            p.from,
            p.from_addr,
            p.subject,
            p.to.join(", "),
            p.text
        );
        let d = Draft { subject: message::prefixed("Fwd:", &p.subject), body, attachments: files, ..Default::default() };
        self.compose.draft_of.borrow_mut().take();
        *self.compose.reply_of.borrow_mut() = None;
        self.open_compose(acct, d, "forward");
    }

    /// E: the open message in the composer with its formatting, images and attachments. A draft
    /// is replaced by the next save or send.
    pub fn compose_edit(self: &Rc<Self>) {
        let Some((row, Some(p))) = self.current.borrow().clone() else {
            self.toast("open a message first", true);
            return;
        };
        let acct = self.acct_idx(&row.acct).unwrap_or(0);
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join(format!("brief/edit-{}", row.uid));
        let _ = std::fs::create_dir_all(&dir);
        let files: Vec<PathBuf> = p
            .attachments
            .iter()
            .filter_map(|a| {
                let path = dir.join(a.name.replace(['/', '\\'], "_"));
                std::fs::write(&path, &a.data).ok().map(|_| path)
            })
            .collect();
        // References of a reply end with the message it answers
        let mut refs: Vec<&str> = p.references.split_whitespace().collect();
        let in_reply_to = refs.pop().unwrap_or_default().to_owned();
        let d = Draft {
            to: p.to.join(", "),
            cc: p.cc.join(", "),
            subject: if p.subject == "(no subject)" { String::new() } else { p.subject.clone() },
            body: p.text.clone(),
            html: p.html.clone().filter(|h| rich::is_ours(h)),
            inline: p.inline.iter().map(|(cid, mime, data)| Inline { cid: cid.clone(), mime: mime.clone(), data: data.clone() }).collect(),
            in_reply_to,
            references: refs.join(" "),
            attachments: files,
            ..Default::default()
        };
        let is_draft = self.folder_with_role(acct, "drafts").as_deref() == Some(row.folder.as_str());
        *self.compose.reply_of.borrow_mut() = None;
        *self.compose.draft_of.borrow_mut() = is_draft.then(|| row.clone());
        self.open_compose(acct, d, if is_draft { "draft" } else { "edit as new" });
    }

    /// The saved draft a message replaced: off the server and the list.
    pub(super) fn drop_draft(self: &Rc<Self>, row: Row) {
        if let Some(i) = self.acct_idx(&row.acct) {
            self.send(i, Cmd::Delete { folder: row.folder.clone(), uids: vec![row.uid] });
        }
        self.remove_rows(&[row]);
    }

    fn update_suggest(&self, e: &gtk::Entry) {
        let text = e.text();
        let (_, part) = last_part(&text);
        if part.len() < 2 || part.contains('<') {
            self.compose.suggest.set_text("");
            return;
        }
        let found = self.store.borrow().contacts(part, 3);
        if found.is_empty() {
            self.compose.suggest.set_text("");
        } else {
            self.compose.suggest.set_text(&format!("Tab ⇥ {}", found.join("   ")));
        }
    }

    /// Tab in an address field with a suggestion completes it.
    fn accept_suggest(&self) -> bool {
        let focus = gtk::prelude::GtkWindowExt::focus(&self.win);
        let c = &self.compose;
        let Some(entry) = [&c.to, &c.cc, &c.bcc].into_iter().find(|e| focus.as_ref().is_some_and(|f| f.is_ancestor(*e))) else {
            return false;
        };
        let text = entry.text().to_string();
        let (head, part) = last_part(&text);
        if part.len() < 2 {
            return false;
        }
        let Some(first) = self.store.borrow().contacts(part, 1).into_iter().next() else { return false };
        let sep = if head.is_empty() { "" } else { " " };
        entry.set_text(&format!("{head}{sep}{first}, "));
        entry.set_position(-1);
        c.suggest.set_text("");
        true
    }

    pub fn compose_key(self: &Rc<Self>, k: &str) -> bool {
        let c = &self.compose;
        if k != "Escape" {
            c.esc_armed.set(false);
        }
        if let Some(used) = self.rich_key(k) {
            return used;
        }
        match k {
            "C-Return" | "C-KP_Enter" => self.send_draft(),
            "Escape" => {
                if c.state() == *c.pristine.borrow() || c.esc_armed.get() {
                    self.close_compose();
                } else {
                    c.esc_armed.set(true);
                    self.toast("Esc again to discard · Ctrl+S saves a draft", true);
                }
            }
            "C-s" => self.save_draft(),
            "C-e" => self.external_editor(),
            "C-o" => self.pick_files(),
            "C-S-o" => {
                c.files.borrow_mut().pop();
                c.update_files();
            }
            "Tab" => return self.accept_suggest(),
            "C-k" => self.open_palette_main(),
            _ => return false,
        }
        true
    }

    /// Ctrl+Enter: built and checked now, then held for undo (see undo.rs) and sent.
    pub(super) fn send_draft(self: &Rc<Self>) {
        let c = &self.compose;
        let d = c.draft();
        let acct_idx = c.from_sel.get();
        let Some(acc) = self.accounts.borrow().get(acct_idx).cloned() else { return };
        let msg = match smtp::build(&acc, &d) {
            Ok(m) => m,
            Err(e) => {
                self.toast(&e, true);
                return;
            }
        };
        let title = c.title.text().to_string();
        let reply_of = c.reply_of.borrow().clone();
        let draft_of = c.draft_of.borrow_mut().take();
        self.close_compose();
        self.queue_send(acc, d, msg, title, reply_of, draft_of);
    }

    pub(super) fn save_draft(self: &Rc<Self>) {
        let c = &self.compose;
        let mut d = c.draft();
        let acct = c.from_sel.get();
        let Some(acc) = self.accounts.borrow().get(acct).cloned() else { return };
        if d.to.trim().is_empty() {
            d.to = acc.email.clone();
        }
        match smtp::build(&acc, &d) {
            Ok(m) => {
                if self.folder_with_role(acct, "drafts").is_none() {
                    self.toast(&format!("{} has no drafts folder", acc.name), true);
                    return;
                }
                self.send(acct, Cmd::Append { role: "drafts", raw: m.formatted() });
                if let Some(row) = c.draft_of.borrow_mut().take() {
                    self.drop_draft(row);
                }
                *c.pristine.borrow_mut() = c.state();
                c.saved.set_text(&chrono::Local::now().format("draft saved %H:%M").to_string());
                self.toast("draft saved", false);
            }
            Err(e) => self.toast(&e, true),
        }
    }

    /// Ctrl+E: the body in $EDITOR, in a terminal window, read back when it closes.
    pub(super) fn external_editor(self: &Rc<Self>) {
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("brief");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("compose.eml.txt");
        let r = &self.compose.rich;
        let rich_on = r.on.get();
        let text = if rich_on {
            let doc = r.read();
            if rich::has_inline(&doc) {
                self.toast("$EDITOR is plain text only: Ctrl+Shift+M first", true);
                return;
            }
            rich::to_plain(&doc, true)
        } else {
            r.plain_text()
        };
        if std::fs::write(&path, text).is_err() {
            return;
        }
        let mut cmd = crate::platform::editor(&self.cfg.borrow().editor, &path);
        self.toast("editing in $EDITOR… save and quit to come back", false);
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let ok = cmd.status().is_ok_and(|s| s.success());
            let _ = tx.send_blocking((ok, std::fs::read_to_string(&path).ok()));
        });
        let app = self.clone();
        glib::spawn_future_local(async move {
            if let Ok((ok, text)) = rx.recv().await {
                match text {
                    Some(t) if ok => {
                        // lists, quotes and headings come back from their `- `, `> `, `# ` lines
                        if rich_on {
                            app.compose.rich.load(&rich::from_plain(&t, true), Vec::new());
                        } else {
                            app.compose.rich.load_plain(&t);
                        }
                        app.toast("", false);
                    }
                    _ => app.toast("editor failed; set `editor` in the config", true),
                }
                app.win.present();
                app.compose.body.grab_focus();
            }
        });
    }

    pub(super) fn pick_files(self: &Rc<Self>) {
        let dialog = gtk::FileDialog::builder().title("Attach").modal(true).build();
        let app = self.clone();
        dialog.open_multiple(Some(&self.win), None::<&gio::Cancellable>, move |res| {
            if let Ok(list) = res {
                for i in 0..list.n_items() {
                    if let Some(path) = list.item(i).and_downcast::<gio::File>().and_then(|f| f.path()) {
                        app.compose.files.borrow_mut().push(path);
                    }
                }
                app.compose.update_files();
            }
        });
    }
}
