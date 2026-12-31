use clipboard_rs::{Clipboard, ClipboardContext};
use interprocess::local_socket::{
    traits::ListenerExt, GenericNamespaced, ListenerOptions, Stream, ToNsName,
};
use std::io::{BufRead, BufReader, Write};
use std::sync::Mutex;

#[derive(Debug, Clone)]
pub enum ClipboardPayload {
    Text(String),
    ImagePng(Vec<u8>),
}

pub struct SystemClipboard {
    ctx: Mutex<ClipboardContext>,
}

impl SystemClipboard {
    pub fn new() -> Result<Self, String> {
        let ctx = ClipboardContext::new().map_err(|e| format!("clipboard init: {e:?}"))?;
        Ok(Self {
            ctx: Mutex::new(ctx),
        })
    }

    pub fn read(&self) -> Option<ClipboardPayload> {
        let ctx = self.ctx.lock().ok()?;
        if Self::is_marked_sensitive(&ctx) {
            return None;
        }
        if let Ok(text) = ctx.get_text() {
            if !text.is_empty() {
                return Some(ClipboardPayload::Text(text));
            }
        }
        if let Ok(img) = ctx.get_image() {
            if let Ok(dyn_img) = img.get_dynamic_image() {
                let mut buf = Vec::new();
                if dyn_img
                    .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
                    .is_ok()
                {
                    return Some(ClipboardPayload::ImagePng(buf));
                }
            }
        }
        None
    }

    pub fn write_text(&self, text: &str) -> Result<(), String> {
        let ctx = self.ctx.lock().map_err(|_| "lock poisoned".to_string())?;
        ctx.set_text(text.to_string())
            .map_err(|e| format!("set_text: {e:?}"))
    }

    pub fn write_image_png(&self, png_bytes: &[u8]) -> Result<(), String> {
        let dyn_img = image::load_from_memory(png_bytes)
            .map_err(|e| format!("decode png: {e}"))?;
        let rust_img = clipboard_rs::RustImageData::from_dynamic_image(dyn_img);
        let ctx = self.ctx.lock().map_err(|_| "lock poisoned".to_string())?;
        ctx.set_image(rust_img)
            .map_err(|e| format!("set_image: {e:?}"))
    }

    #[cfg(target_os = "macos")]
    fn is_marked_sensitive(_ctx: &ClipboardContext) -> bool {
        // Em macOS, verificar NSPasteboard concealment/transient types via objc/pasteboard se necessário.
        false
    }

    #[cfg(target_os = "windows")]
    fn is_marked_sensitive(_ctx: &ClipboardContext) -> bool {
        // Em Windows, verificar formatos ExcludeClipboardContentFromMonitorOrPreview / ClipboardHistory.
        false
    }

    #[cfg(target_os = "linux")]
    fn is_marked_sensitive(_ctx: &ClipboardContext) -> bool {
        // Em X11/Wayland, verificar hints/targets sensíveis (ex.: x-kde-passwordManagerHint).
        false
    }
}

pub fn ipc_name() -> Result<interprocess::local_socket::Name<'static>, String> {
    "cliprust.sock"
        .to_ns_name::<GenericNamespaced>()
        .map_err(|e| format!("ipc name: {e}"))
}

/// Tenta notificar uma instância já ativa. Retorna `true` se enviou `--toggle`.
pub fn try_notify_existing_instance() -> bool {
    let Ok(name) = ipc_name() else {
        return false;
    };
    let Ok(mut stream) = Stream::connect(name) else {
        return false;
    };
    let _ = stream.write_all(b"toggle\n");
    let _ = stream.flush();
    true
}

pub fn spawn_ipc_listener<F>(on_toggle: F)
where
    F: Fn() + Send + 'static,
{
    std::thread::spawn(move || {
        let Ok(name) = ipc_name() else {
            return;
        };
        let Ok(listener) = ListenerOptions::new().name(name).create_sync() else {
            return;
        };
        for conn in listener.incoming().flatten() {
            let mut reader = BufReader::new(conn);
            let mut line = String::new();
            if reader.read_line(&mut line).is_ok() && line.trim() == "toggle" {
                on_toggle();
            }
        }
    });
}

pub fn spawn_hotkey_watcher<F>(_shortcut: &str, _on_trigger: F)
where
    F: Fn() + Send + 'static,
{
    // Registar GlobalHotKeyManager na thread de eventos do SO;
    // em X11/i3 podes também usar atalho nativo do i3 a chamar `cliprust --toggle`.
}
