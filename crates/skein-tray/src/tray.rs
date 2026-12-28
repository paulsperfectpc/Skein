//! The icon itself. Mac and Windows have one way to show it, the bars on Linux have another.

use crate::icon::{self, Look};

/// One line of the menu.
pub enum Entry {
    Info(String),
    Item { id: String, text: String },
    Check { id: String, text: String, on: bool },
    Line,
    Sub(&'static str, Vec<Entry>),
}

#[cfg(not(target_os = "linux"))]
mod system {
    use super::*;
    use std::sync::Arc;
    use tray_icon::menu::{CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

    pub struct Tray(TrayIcon);

    fn line(entry: &Entry) -> Box<dyn IsMenuItem> {
        match entry {
            Entry::Info(text) => Box::new(MenuItem::new(text, false, None)),
            Entry::Item { id, text } => Box::new(MenuItem::with_id(id, text, true, None)),
            Entry::Check { id, text, on } => Box::new(CheckMenuItem::with_id(id, text, true, *on, None)),
            Entry::Line => Box::new(PredefinedMenuItem::separator()),
            Entry::Sub(text, inside) => {
                let sub = Submenu::new(text, true);
                for entry in inside {
                    let _ = sub.append(&*line(entry));
                }
                Box::new(sub)
            }
        }
    }

    impl Tray {
        pub fn new(on_click: impl Fn(String) + Send + Sync + 'static) -> Option<Self> {
            MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| on_click(e.id.0))));
            TrayIconBuilder::new().build().ok().map(Self)
        }

        pub fn show(&self, text: &str, look: Look, entries: Vec<Entry>) {
            let mask = cfg!(target_os = "macos");
            let icon = Icon::from_rgba(icon::pixels(look, mask), icon::SIZE, icon::SIZE).ok();
            #[cfg(target_os = "macos")]
            let _ = self.0.set_icon_templated(icon);
            #[cfg(not(target_os = "macos"))]
            let _ = self.0.set_icon(icon);
            let _ = self.0.set_tooltip(Some(text));
            let menu = Menu::new();
            for entry in &entries {
                let _ = menu.append(&*line(entry));
            }
            self.0.set_menu(Some(Box::new(menu)));
        }
    }
}

#[cfg(target_os = "linux")]
mod system {
    use super::*;
    use ksni::blocking::{Handle, TrayMethods};
    use ksni::menu::{CheckmarkItem, StandardItem, SubMenu};
    use ksni::{Icon, MenuItem, ToolTip};

    pub struct Tray(Handle<Item>);

    struct Item {
        on_click: Box<dyn Fn(String) + Send>,
        text: String,
        look: Look,
        entries: Vec<Entry>,
    }

    /// The bar takes an underscore for the mark of a shortcut key. Two of them are one real one.
    fn plain(text: &str) -> String {
        text.replace('_', "__")
    }

    fn line(entry: &Entry) -> MenuItem<Item> {
        match entry {
            Entry::Info(text) => StandardItem { label: plain(text), enabled: false, ..Default::default() }.into(),
            Entry::Item { id, text } => {
                let id = id.clone();
                let activate = Box::new(move |item: &mut Item| (item.on_click)(id.clone()));
                StandardItem { label: plain(text), activate, ..Default::default() }.into()
            }
            Entry::Check { id, text, on } => {
                let id = id.clone();
                let activate = Box::new(move |item: &mut Item| (item.on_click)(id.clone()));
                CheckmarkItem { label: plain(text), checked: *on, activate, ..Default::default() }.into()
            }
            Entry::Line => MenuItem::Separator,
            Entry::Sub(text, inside) => {
                SubMenu { label: plain(text), submenu: inside.iter().map(line).collect(), ..Default::default() }.into()
            }
        }
    }

    impl ksni::Tray for Item {
        /// A left click opens the menu too, as on Mac and Windows.
        const MENU_ON_ACTIVATE: bool = true;

        /// Always the same, because bars remember by it where an icon belongs.
        fn id(&self) -> String {
            "skein".into()
        }
        fn title(&self) -> String {
            self.text.clone()
        }
        fn tool_tip(&self) -> ToolTip {
            ToolTip { title: self.text.clone(), ..Default::default() }
        }
        fn icon_pixmap(&self) -> Vec<Icon> {
            let mut data = icon::pixels(self.look, false);
            for pixel in data.chunks_mut(4) {
                pixel.rotate_right(1); // the bar wants the opacity first
            }
            vec![Icon { width: icon::SIZE as i32, height: icon::SIZE as i32, data }]
        }
        fn menu(&self) -> Vec<MenuItem<Self>> {
            self.entries.iter().map(line).collect()
        }
    }

    impl Tray {
        pub fn new(on_click: impl Fn(String) + Send + Sync + 'static) -> Option<Self> {
            let item = Item { on_click: Box::new(on_click), text: "Skein".into(), look: Look::Off, entries: vec![] };
            // After login this program can be faster than the bar. Then the icon appears as soon as the bar is there.
            item.assume_sni_available(true).spawn().ok().map(Self)
        }

        pub fn show(&self, text: &str, look: Look, entries: Vec<Entry>) {
            let text = text.to_string();
            self.0.update(move |item| (item.text, item.look, item.entries) = (text, look, entries));
        }
    }
}

pub use system::Tray;
