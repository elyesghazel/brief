//! Small building blocks: emoji icons, sender avatars, icon buttons.

use crate::avatar;
use gtk::prelude::*;
use gtk::{gdk, gdk_pixbuf, glib, pango};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Sender;

/// The emoji for a folder role. It renders in whatever color emoji font fontconfig picks, which
/// is Apple's when ttf-apple-emoji is installed (see `apple_emoji` in platform/unix.rs).
fn emoji_char(name: &str) -> &'static str {
    match name {
        "inbox" => "📥",
        "sent" => "📤",
        "drafts" => "📝",
        "archive" => "🗄️",
        "trash" => "🗑️",
        "junk" => "🚫",
        "flagged" => "⭐",
        "all" => "📬",
        "unified" => "📨",
        "shield" => "🛡️",
        "clip" => "📎",
        "invoices" => "🧾",
        "money" => "🏦",
        "shipping" => "📦",
        "shopping" => "🛒",
        "server" => "🖥️",
        "work" => "💼",
        "accounts" => "🔑",
        "school" => "🎓",
        "news" => "📰",
        "social" => "💬",
        "gaming" => "🎮",
        "travel" => "🧳",
        "fitness" => "💪",
        "dev" => "🔧",
        "home" => "🏠",
        _ => "📁",
    }
}

/// Words in a folder's name (English and German) that give it its own icon.
#[rustfmt::skip]
const BY_NAME: &[(&str, &[&str])] = &[
    ("invoices", &["invoice", "invoices", "bill", "bills", "billing", "receipt", "receipts", "rechnung", "rechnungen", "quittungen"]),
    ("money", &["bank", "banking", "finance", "finances", "money", "tax", "taxes", "finanzen", "steuern"]),
    ("shipping", &["shipping", "shipment", "shipments", "delivery", "deliveries", "parcels", "orders", "versand", "bestellungen", "pakete"]),
    ("shopping", &["shopping", "shop", "shops", "einkauf"]),
    ("server", &["server", "servers", "infra", "monitoring", "alerts"]),
    ("work", &["work", "job", "jobs", "business", "arbeit"]),
    ("accounts", &["account", "accounts", "logins", "security", "konten", "konto"]),
    ("school", &["school", "study", "uni", "schule", "studium"]),
    ("news", &["news", "newsletter", "newsletters"]),
    ("social", &["social"]),
    ("gaming", &["game", "games", "gaming"]),
    ("travel", &["travel", "trips", "flights", "reisen"]),
    ("fitness", &["fitness", "gym", "sport", "training"]),
    ("dev", &["dev", "code", "github", "gitlab", "projects", "projekte"]),
    ("home", &["home", "family", "familie"]),
];

/// The icon for a folder the user made, from the words in its name; a plain folder otherwise.
pub fn folder_kind(name: &str) -> &'static str {
    let name = name.to_lowercase();
    name.split(|c: char| !c.is_alphanumeric())
        .find_map(|word| BY_NAME.iter().find(|(_, words)| words.contains(&word)).map(|(kind, _)| *kind))
        .unwrap_or("folder")
}

/// The app icon, drawn from the bundled 64px PNG so it is sharp on HiDPI too.
pub fn logo(px: i32) -> gtk::Image {
    let bytes = glib::Bytes::from_static(include_bytes!("../../assets/icons/hicolor/64x64/apps/ch.elyesghazel.brief.png"));
    let img = gtk::Image::from_paintable(gdk::Texture::from_bytes(&bytes).ok().as_ref());
    img.set_pixel_size(px);
    img.add_css_class("logo");
    img
}

/// An emoji icon about `px` pixels tall.
pub fn emoji(name: &str, px: i32) -> gtk::Label {
    let text = emoji_char(name);
    // Pango on Windows draws the U+FE0F of "🗑️" as a missing glyph box; Segoe UI Emoji, named
    // outright, colors the base character without it
    #[cfg(windows)]
    let text = text.trim_end_matches('\u{FE0F}');
    let l = gtk::Label::new(Some(text));
    let attrs = pango::AttrList::new();
    attrs.insert(pango::AttrSize::new_size_absolute(px * pango::SCALE * 4 / 5));
    #[cfg(windows)]
    attrs.insert(pango::AttrFontDesc::new(&pango::FontDescription::from_string("Segoe UI Emoji")));
    l.set_attributes(Some(&attrs));
    l.add_css_class("emoji");
    l
}

pub fn icon_button(icon: &str, text: &str, tip: &str) -> gtk::Button {
    let b = gtk::Button::new();
    b.set_focusable(false);
    b.set_tooltip_text(Some(tip));
    let bx = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    bx.append(&gtk::Image::from_icon_name(icon));
    if !text.is_empty() {
        bx.append(&gtk::Label::new(Some(text)));
    }
    b.set_child(Some(&bx));
    b
}

/// Decoded favicons by organisation domain; None = known to have none.
pub struct Icons {
    textures: RefCell<HashMap<String, Option<gdk::Texture>>>,
    asked: RefCell<HashSet<String>>,
    fetch: RefCell<Option<Sender<String>>>,
}

fn decode(bytes: &[u8]) -> Option<gdk::Texture> {
    let loader = gdk_pixbuf::PixbufLoader::new();
    loader.write(bytes).ok()?;
    loader.close().ok()?;
    let pb = loader.pixbuf()?;
    // tiny or blank icons look worse than initials
    if pb.width() < 16 {
        return None;
    }
    let pb = if pb.width() > 96 { pb.scale_simple(96, 96 * pb.height() / pb.width().max(1), gdk_pixbuf::InterpType::Hyper)? } else { pb };
    #[allow(deprecated)]
    Some(gdk::Texture::for_pixbuf(&pb))
}

impl Icons {
    pub fn new(fetch: Option<Sender<String>>) -> Icons {
        Icons { textures: RefCell::new(HashMap::new()), asked: RefCell::new(HashSet::new()), fetch: RefCell::new(fetch) }
    }

    /// A new fetcher (another `favicons` mode), or none; domains are asked again.
    pub fn set_fetch(&self, fetch: Option<Sender<String>>) {
        self.asked.borrow_mut().clear();
        self.textures.borrow_mut().retain(|_, t| t.is_some());
        *self.fetch.borrow_mut() = fetch;
    }

    /// The sender's icon if there is one now; asks the fetcher once otherwise.
    pub fn get(&self, addr: &str) -> Option<gdk::Texture> {
        let domain = avatar::org_domain(addr)?;
        if let Some(t) = self.textures.borrow().get(&domain) {
            return t.clone();
        }
        let tex = match avatar::cached(&domain) {
            avatar::Cached::Icon(bytes) => decode(&bytes),
            avatar::Cached::None => None,
            avatar::Cached::Unknown => {
                if let Some(f) = &*self.fetch.borrow()
                    && self.asked.borrow_mut().insert(domain.clone()) {
                        let _ = f.send(domain);
                    }
                return None;
            }
        };
        self.textures.borrow_mut().insert(domain, tex.clone());
        tex
    }

    /// Forget a domain so the next `get` reads the fresh download.
    pub fn arrived(&self, domain: &str) {
        self.textures.borrow_mut().remove(domain);
    }
}

/// Round avatar: the favicon on a white disc, or initials on a colored one.
pub struct Avatar {
    pub root: gtk::Stack,
    initials: gtk::Label,
    image: gtk::Image,
    slot: RefCell<usize>,
}

impl Avatar {
    pub fn new(size: i32) -> Avatar {
        let root = gtk::Stack::new();
        // the size comes from the CSS (.avatar, .avatar-large, .conv-line .avatar), so it zooms
        root.add_css_class("avatar");
        root.set_valign(gtk::Align::Start);
        root.set_halign(gtk::Align::Center);
        root.set_overflow(gtk::Overflow::Hidden);
        let initials = gtk::Label::new(None);
        initials.add_css_class("avatar-initials");
        let image = gtk::Image::new();
        image.add_css_class("avatar-icon");
        root.add_named(&initials, Some("initials"));
        root.add_named(&image, Some("icon"));
        if size >= 40 {
            root.add_css_class("avatar-large");
        }
        Avatar { root, initials, image, slot: RefCell::new(0) }
    }

    pub fn set(&self, icons: &Icons, name: &str, addr: &str) {
        let old = *self.slot.borrow();
        self.root.remove_css_class(&format!("avatar-c{old}"));
        self.root.remove_css_class("avatar-favicon");
        match icons.get(addr) {
            Some(t) => {
                self.image.set_paintable(Some(&t));
                self.root.add_css_class("avatar-favicon");
                self.root.set_visible_child_name("icon");
            }
            None => {
                let slot = avatar::color_slot(addr);
                *self.slot.borrow_mut() = slot;
                self.root.add_css_class(&format!("avatar-c{slot}"));
                self.initials.set_text(&avatar::initials(name, addr));
                self.root.set_visible_child_name("initials");
            }
        }
    }

    /// Finds the Avatar's widgets again from a row that was built with `new`.
    pub fn from_widget(root: &gtk::Stack) -> Avatar {
        let initials = root.child_by_name("initials").and_downcast::<gtk::Label>().unwrap();
        let image = root.child_by_name("icon").and_downcast::<gtk::Image>().unwrap();
        let slot = (0..8).find(|i| root.has_css_class(&format!("avatar-c{i}"))).unwrap_or(0);
        Avatar { root: root.clone(), initials, image, slot: RefCell::new(slot) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_get_icons_by_name() {
        assert_eq!(folder_kind("Invoices"), "invoices");
        assert_eq!(folder_kind("Server 2026"), "server");
        assert_eq!(folder_kind("Online-Shopping"), "shopping");
        assert_eq!(folder_kind("Workshop"), "folder");
        assert_eq!(folder_kind(""), "folder");
        // every kind has its own emoji
        for (kind, _) in BY_NAME {
            assert_ne!(emoji_char(kind), "📁", "{kind}");
        }
    }
}
