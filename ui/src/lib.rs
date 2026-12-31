use cliprust_core::{ClipEntry, ClipKind, Store};
use cliprust_platform::{
    spawn_hotkey_watcher, spawn_ipc_listener, try_notify_existing_instance, ClipboardPayload,
    SystemClipboard,
};
use gtk4::gdk_pixbuf::{Pixbuf, PixbufLoader};
use gtk4::prelude::*;
use gtk4::{
    Application, ApplicationWindow, Box as GtkBox, Button, CheckButton, Entry, Label, ListBox,
    Orientation, Picture, ScrolledWindow, SpinButton, ToggleButton,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let toggle_only = args.iter().any(|a| a == "--toggle");

    if try_notify_existing_instance() {
        if toggle_only {
            return;
        }
        return;
    }

    let store = Arc::new(Mutex::new(
        Store::open_default().expect("falha ao abrir base de dados"),
    ));
    let clipboard = Arc::new(SystemClipboard::new().expect("falha ao iniciar clipboard"));

    let app = Application::builder()
        .application_id("org.cliprust.app")
        .build();

    let store_ui = Arc::clone(&store);
    let clip_ui = Arc::clone(&clipboard);

    app.connect_activate(move |app| {
        let win = ApplicationWindow::builder()
            .application(app)
            .title("ClipRust")
            .default_width(520)
            .default_height(600)
            .build();

        let root = GtkBox::new(Orientation::Vertical, 8);
        root.set_margin_top(10);
        root.set_margin_bottom(10);
        root.set_margin_start(10);
        root.set_margin_end(10);

        let search_entry = Entry::builder()
            .placeholder_text("Pesquisar texto, código...")
            .build();

        let controls = GtkBox::new(Orientation::Horizontal, 6);
        let pause_btn = ToggleButton::with_label("Pausar");
        let clear_btn = Button::with_label("Limpar");
        let keep_fav_chk = CheckButton::with_label("Manter favs");
        keep_fav_chk.set_active(true);

        let limit_spin = SpinButton::with_range(10.0, 5000.0, 10.0);
        if let Ok(s) = store_ui.lock() {
            pause_btn.set_active(s.is_paused().unwrap_or(false));
            limit_spin.set_value(s.max_entries().unwrap_or(500) as f64);
        }

        controls.append(&pause_btn);
        controls.append(&clear_btn);
        controls.append(&keep_fav_chk);
        controls.append(&Label::new(Some("Limite:")));
        controls.append(&limit_spin);

        let list = ListBox::new();
        let scroll = ScrolledWindow::builder()
            .vexpand(true)
            .child(&list)
            .build();

        root.append(&search_entry);
        root.append(&controls);
        root.append(&scroll);
        win.set_child(Some(&root));

        let entries_cache: Rc<RefCell<Vec<ClipEntry>>> = Rc::new(RefCell::new(Vec::new()));

        let refresh = {
            let store = Arc::clone(&store_ui);
            let list = list.clone();
            let search_entry = search_entry.clone();
            let entries_cache = Rc::clone(&entries_cache);
            Rc::new(move || {
                let query = search_entry.text().to_string();
                let items = {
                    let s = store.lock().unwrap();
                    s.search(&query, 100).unwrap_or_default()
                };
                *entries_cache.borrow_mut() = items.clone();

                while let Some(child) = list.first_child() {
                    list.remove(&child);
                }

                for entry in items {
                    let row = GtkBox::new(Orientation::Horizontal, 8);
                    row.set_margin_top(4);
                    row.set_margin_bottom(4);

                    if entry.kind == ClipKind::Image {
                        if let Some(blob) = &entry.image_blob {
                            if let Some(pixbuf) = pixbuf_from_png(blob) {
                                let pic = Picture::for_pixbuf(&pixbuf);
                                pic.set_size_request(72, 48);
                                row.append(&pic);
                            }
                        }
                    }

                    let preview = entry.content.lines().take(2).collect::<Vec<_>>().join(" ");
                    let tag = match entry.kind {
                        ClipKind::Code => "[COD]",
                        ClipKind::Image => "[IMG]",
                        ClipKind::Text => "[TXT]",
                    };
                    let lbl = Label::new(Some(&format!("{tag} {preview}")));
                    lbl.set_xalign(0.0);
                    lbl.set_hexpand(true);
                    lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);

                    let fav_btn = Button::with_label(if entry.favorite { "★" } else { "☆" });
                    let entry_id = entry.id;
                    let store_fav = Arc::clone(&store);
                    let refresh_fav = search_entry.clone();
                    fav_btn.connect_clicked(move |_| {
                        if let Ok(s) = store_fav.lock() {
                            let _ = s.toggle_favorite(entry_id);
                        }
                        refresh_fav.emit_by_name::<()>("changed", &[]);
                    });

                    row.append(&lbl);
                    row.append(&fav_btn);
                    list.append(&row);
                }
            })
        };

        {
            let refresh_c = Rc::clone(&refresh);
            search_entry.connect_changed(move |_| refresh_c());
        }

        {
            let store = Arc::clone(&store_ui);
            pause_btn.connect_toggled(move |btn| {
                if let Ok(s) = store.lock() {
                    let _ = s.set_paused(btn.is_active());
                }
            });
        }

        {
            let store = Arc::clone(&store_ui);
            let refresh_c = Rc::clone(&refresh);
            clear_btn.connect_clicked(move |_| {
                if let Ok(s) = store.lock() {
                    let _ = s.clear_history(keep_fav_chk.is_active());
                }
                refresh_c();
            });
        }

        {
            let store = Arc::clone(&store_ui);
            limit_spin.connect_value_changed(move |spin| {
                if let Ok(s) = store.lock() {
                    let _ = s.set_max_entries(spin.value() as usize);
                }
            });
        }

        {
            let clip = Arc::clone(&clip_ui);
            let entries_cache = Rc::clone(&entries_cache);
            let win_c = win.clone();
            list.connect_row_activated(move |_, row| {
                let idx = row.index() as usize;
                if let Some(entry) = entries_cache.borrow().get(idx) {
                    match entry.kind {
                        ClipKind::Image => {
                            if let Some(blob) = &entry.image_blob {
                                let _ = clip.write_image_png(blob);
                            }
                        }
                        ClipKind::Text | ClipKind::Code => {
                            let _ = clip.write_text(&entry.content);
                        }
                    }
                    win_c.hide();
                }
            });
        }

        // Watcher periódico do clipboard
        {
            let store = Arc::clone(&store_ui);
            let clip = Arc::clone(&clip_ui);
            let refresh_c = Rc::clone(&refresh);
            let last_hash: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
            glib::timeout_add_local(Duration::from_millis(800), move || {
                if let Some(payload) = clip.read() {
                    let inserted = match payload {
                        ClipboardPayload::Text(text) => {
                            let h = blake3::hash(text.as_bytes()).to_hex().to_string();
                            if *last_hash.borrow() != h {
                                *last_hash.borrow_mut() = h;
                                store.lock().ok().and_then(|s| s.insert_text(&text).ok()).unwrap_or(false)
                            } else {
                                false
                            }
                        }
                        ClipboardPayload::ImagePng(png) => {
                            let h = blake3::hash(&png).to_hex().to_string();
                            if *last_hash.borrow() != h {
                                *last_hash.borrow_mut() = h;
                                store
                                    .lock()
                                    .ok()
                                    .and_then(|s| s.insert_image_png(&png, "Imagem").ok())
                                    .unwrap_or(false)
                            } else {
                                false
                            }
                        }
                    };
                    if inserted {
                        refresh_c();
                    }
                }
                glib::ControlFlow::Continue
            });
        }

        // IPC para --toggle
        let app_weak = app.downgrade();
        let win_weak = win.downgrade();
        spawn_ipc_listener(move || {
            let app_w = app_weak.clone();
            let win_w = win_weak.clone();
            glib::idle_add_local_once(move || {
                if let (Some(_app), Some(win)) = (app_w.upgrade(), win_w.upgrade()) {
                    if win.is_visible() {
                        win.hide();
                    } else {
                        win.present();
                    }
                }
            });
        });

        spawn_hotkey_watcher("Control+Alt+V", || {});

        refresh();
        win.present();
    });

    app.run();
}

fn pixbuf_from_png(png: &[u8]) -> Option<Pixbuf> {
    let loader = PixbufLoader::new();
    loader.write(png).ok()?;
    loader.close().ok()?;
    loader.pixbuf()
}
