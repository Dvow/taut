//! What differs per system: opening a window, input, drawing text, the clipboard. Everything
//! else is the same code everywhere.
use std::path::PathBuf;

/// The window to open.
#[must_use]
pub struct Window<'a> {
    /// Its title bar text.
    pub title: &'a str,
    /// Width of the client area, in units.
    pub width: f32,
    /// Height of the client area, in units.
    pub height: f32,
    /// Least width the person can resize it to.
    pub min_width: f32,
    /// Least height.
    pub min_height: f32,
    /// Where the top left of its frame goes, in screen pixels: on the screen at that place, or
    /// if none is there any more, the nearest one. The whole window is put on its screen as far
    /// as it fits. Left to the system when `None`.
    pub position: Option<(i32, i32)>,
    /// The screen it opens centred on while `at` is `None`: its index in
    /// [`Ui::screens`](crate::Ui::screens), the main screen being 0.
    pub screen: Option<usize>,
    /// It opens maximized, with the size above to restore to.
    pub maximized: bool,
    /// It opens minimized and without focus: what a program started with the computer does.
    pub minimized: bool,
    /// The program's icon in the window frame, task bar and window list: square pictures in as
    /// many sizes as given, each its width in pixels and its pixels in rows from the top,
    /// `0xAARRGGBB` not premultiplied (as [`Ui::add_picture`](crate::Ui::add_picture) takes).
    /// The system shows the one that fits. With none, the system's default: on Windows the
    /// first icon in the program's file.
    pub icons: &'a [(usize, &'a [u32])],
    /// No system frame: no title bar or border. The app draws its own and says which box moves
    /// the window ([`Ui::set_title_bar`](crate::Ui::set_title_bar)); the person resizes it by
    /// its edges and corners, and the app's own buttons minimize, maximize and close it
    /// ([`Ui::minimize`](crate::Ui::minimize), [`Ui::set_maximized`](crate::Ui::set_maximized),
    /// [`Ui::quit`](crate::Ui::quit)). Its size and place above then include all of it.
    pub frameless: bool,
    /// See-through wherever its interface is: where nothing is drawn (it opens on a page of
    /// [`Color::NONE`](crate::Color::NONE)), and through what is drawn as far as that is
    /// transparent. For a desktop widget, or a shaped splash picture. It has no system frame
    /// either, and keeps its opening size unless also `bare`, which makes it resizable by its
    /// edges.
    pub transparent: bool,
    /// Native OS translucent window material behind clear/semi-transparent areas of the page
    /// (Mica / Acrylic on Windows 11, vibrancy on macOS; ignored where unsupported).
    pub backdrop: Backdrop,
    /// What shows its pixels: a GPU path or the CPU. Same pixels either way.
    pub renderer: Renderer,
}

/// Native OS backdrop vibrancy for a window ([`Window::backdrop`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Backdrop {
    /// Standard opaque window background.
    #[default]
    None,
    /// The system's default translucent window material.
    System,
    /// Windows 11 Mica (desktop-tinted backdrop); under-window vibrancy on macOS.
    Mica,
    /// Windows 11 tabbed/alt Mica; header vibrancy on macOS.
    MicaAlt,
    /// Windows 11 blurred Acrylic; HUD vibrancy on macOS.
    Acrylic,
}

impl std::fmt::Debug for Window<'_> {
    /// All its fields, but only the number of icon sizes.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut said = f.debug_struct("Window");
        said.field("title", &self.title).field("width", &self.width).field("height", &self.height).field("min_width", &self.min_width).field("min_height", &self.min_height);
        said.field("position", &self.position).field("screen", &self.screen).field("maximized", &self.maximized).field("minimized", &self.minimized);
        said.field("icons", &self.icons.len()).field("frameless", &self.frameless).field("transparent", &self.transparent).field("backdrop", &self.backdrop).field("renderer", &self.renderer).finish()
    }
}

impl Default for Window<'_> {
    fn default() -> Self {
        Window {
            title: "",
            width: 900.0,
            height: 600.0,
            min_width: 200.0,
            min_height: 120.0,
            position: None,
            screen: None,
            maximized: false,
            minimized: false,
            icons: &[],
            frameless: false,
            transparent: false,
            backdrop: Backdrop::None,
            renderer: Renderer::Auto,
        }
    }
}

/// What shows a window's pixels. The CPU draws them either way, so a window looks the same,
/// byte for byte; the GPU only shows them. `TAUT_RENDERER=cpu|gpu|d3d11|d3d12|vulkan|opengl|metal`
/// overrides the app's choice. With the feature `gpu-draw`, every GPU path draws them too, within
/// a few levels of 255 at edges: `Auto` large parts of a window, a path named all
/// (`TAUT_DRAW=cpu|gpu|auto` overrides).
///
/// | | GPU, best first | CPU |
/// | --- | --- | --- |
/// | Windows | Direct3D 11, Direct3D 12, Vulkan, OpenGL (WGL) | GDI |
/// | Linux (X11) | OpenGL (EGL), Vulkan | X11 images |
/// | Linux (Wayland) | Vulkan (dmabufs), never for `Auto` | shared memory |
/// | macOS | Metal | Core Animation |
/// | iOS | Metal | Core Animation |
/// | Android | Vulkan, OpenGL ES (EGL) | the window's buffer |
///
/// A path that is missing falls back along that order, then to the CPU. The GPU paths need the
/// feature `gpu`; without it the CPU shows every window, and none of their code is compiled in.
/// They present whole frames in step with the screen, and upload only what changed. The device
/// is made on a thread of its own: the CPU shows the first frames (on Android it is made as the
/// window first shows). A window opens cloaked until its first frame. See-through windows
/// ([`Window::transparent`]) stay on the CPU.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Renderer {
    /// The best GPU path where the feature `gpu` is on and the computer has a GPU of its own (not
    /// a software adapter, not over a remote desktop); else the CPU.
    #[default]
    Auto,
    /// Always the CPU.
    Cpu,
    /// The best GPU path where the feature `gpu` is on and there is a GPU, over a remote desktop
    /// too; else the CPU.
    Gpu,
    /// Direct3D 11 and a DXGI flip-model swap chain (Windows).
    Direct3D11,
    /// Direct3D 12 and a DXGI flip-model swap chain (Windows).
    Direct3D12,
    /// Vulkan, through the system's loader.
    Vulkan,
    /// OpenGL: WGL on Windows, EGL on Linux, OpenGL ES through EGL on Android, WebGL2 on the web.
    OpenGL,
    /// Metal and a `CAMetalLayer` (macOS, iOS).
    Metal,
}

/// The GPU paths this system has, best first. (Apple's systems have one, Metal; a page one,
/// WebGL2.)
#[cfg(all(windows, feature = "gpu"))]
const BEST: [Renderer; 4] = [Renderer::Direct3D11, Renderer::Direct3D12, Renderer::Vulkan, Renderer::OpenGL];
#[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android")), feature = "gpu"))]
const BEST: [Renderer; 2] = [Renderer::OpenGL, Renderer::Vulkan];
#[cfg(all(target_os = "android", feature = "gpu"))]
const BEST: [Renderer; 2] = [Renderer::Vulkan, Renderer::OpenGL];

impl Renderer {
    /// The renderer the user names in `TAUT_RENDERER` (`asked`, any case), over the app's
    /// choice.
    #[cfg(feature = "gpu")]
    pub(crate) fn chosen(self, asked: Option<&str>) -> Renderer {
        match asked.map(str::to_ascii_lowercase).as_deref() {
            Some("cpu") => Renderer::Cpu,
            Some("gpu") => Renderer::Gpu,
            Some("d3d11") => Renderer::Direct3D11,
            Some("d3d12") => Renderer::Direct3D12,
            Some("vulkan") => Renderer::Vulkan,
            Some("opengl") => Renderer::OpenGL,
            Some("metal") => Renderer::Metal,
            _ => self,
        }
    }

    /// The GPU paths a window asking for this tries, in turn: the one named, then the system's,
    /// best first. None for the CPU.
    #[cfg(all(feature = "gpu", not(any(target_vendor = "apple", target_family = "wasm"))))]
    pub(crate) fn tried(self) -> impl Iterator<Item = Renderer> {
        let named = BEST.into_iter().filter(move |path| *path == self);
        named.chain(BEST.into_iter().filter(move |path| *path != self && self != Renderer::Cpu))
    }
}

/// What the user set a setting to: its environment variable `name` (as `TAUT_RENDERER`); on
/// Android, where an app is given none, the system property of that name in lower case, `TAUT_`
/// made `debug.taut.` (`debug.taut.renderer`, set with `adb shell setprop`).
#[cfg(all(unix, feature = "gpu"))]
pub(crate) fn setting(name: &str) -> Option<String> {
    let set = std::env::var(name).ok();
    #[cfg(target_os = "android")]
    let set = set.or_else(|| crate::android::property(&format!("debug.taut.{}", name.trim_start_matches("TAUT_").to_ascii_lowercase())));
    set
}

/// Whether windows asking for `asked` ask the GPU, as `TAUT_RENDERER` says if set: nothing
/// for the CPU, else whether any device will do (`Gpu`, or a path named) or only one that shows
/// frames directly (`Auto`).
#[cfg(all(unix, feature = "gpu"))]
pub(crate) fn wants_gpu(asked: Renderer) -> Option<bool> {
    match asked.chosen(setting("TAUT_RENDERER").as_deref()) {
        Renderer::Cpu => None,
        Renderer::Auto => Some(false),
        _ => Some(true),
    }
}

/// How a frame of a phone's window was shown (feature `gpu`).
#[cfg(all(feature = "gpu", any(target_os = "ios", target_os = "android")))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShownBy {
    /// By the GPU (or nothing to show, while the GPU shows the window).
    Gpu,
    /// By the CPU, as before.
    Cpu,
    /// By the CPU from now on: all of the window is to be drawn by it again.
    CpuAfresh,
}

impl Window<'_> {
    /// The same window, opened where [`Ui::window_placement`](crate::Ui::window_placement) said
    /// it was (if anything): what an app keeps on closing and opens with next time.
    pub fn with_placement(self, place: Option<WindowPlacement>) -> Self {
        let Some(WindowPlacement { position: at, width, height, maximized }) = place else { return self };
        let sane_size = width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0;
        // Ignore stale Win32 minimized sentinel placements (`-32000, -32000`, `160x28`).
        let minimized_sentinel = at.0 <= -31_000 && at.1 <= -31_000;
        let width = if sane_size && !minimized_sentinel { width.max(self.min_width) } else { self.width };
        let height = if sane_size && !minimized_sentinel { height.max(self.min_height) } else { self.height };
        let position = if minimized_sentinel { self.position } else { Some(at) };
        Window { position, width, height, maximized, ..self }
    }
}

/// Where a window is on the screen, as the person left it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WindowPlacement {
    /// The top left of its frame in screen pixels, and its client size in units, as when not
    /// maximized.
    pub position: (i32, i32),
    /// Client width.
    pub width: f32,
    /// Client height.
    pub height: f32,
    /// It is maximized.
    pub maximized: bool,
}

/// The clipboard, as far as an interface needs it: text, a picture or files, both ways. What is
/// put on it replaces what was there, of every kind. (A text-only clipboard implements just
/// that: it then has no pictures and no files.)
pub trait Clipboard {
    /// The text on the clipboard, if any.
    fn get(&mut self) -> Option<String>;
    /// Puts text on the clipboard, replacing whatever was there.
    fn set(&mut self, text: &str);
    /// The picture on the clipboard, if any: its width in pixels and its pixels in rows from
    /// the top, `0xAARRGGBB` not premultiplied, as [`Ui::add_picture`](crate::Ui::add_picture)
    /// takes.
    fn picture(&mut self) -> Option<(usize, Vec<u32>)> {
        None
    }
    /// Puts a picture on the clipboard: `width` pixels a row, rows from the top, each as
    /// `picture` gives them.
    fn set_picture(&mut self, _width: usize, _pixels: &[u32]) {}
    /// The files on the clipboard: what was copied in a file manager.
    fn files(&mut self) -> Vec<PathBuf> {
        Vec::new()
    }
    /// Puts files on the clipboard, for a file manager to paste.
    fn set_files(&mut self, _files: &[PathBuf]) {}
}

/// How pictures and files go on and off the system clipboard `C`: the clipboard's own code for
/// that (including a PNG reader and writer). Set by the first call that copies or asks for one
/// ([`Ui::copy_picture`](crate::Ui::copy_picture),
/// [`Ui::clipboard_picture`](crate::Ui::clipboard_picture),
/// [`Ui::copy_files`](crate::Ui::copy_files),
/// [`Ui::clipboard_files`](crate::Ui::clipboard_files), through `hand_pictures_and_files`), and
/// reached no other way: a program that never does is built without it, and its clipboard holds
/// text alone.
pub(crate) struct PicturesAndFiles<C> {
    pub picture: TakesPicture<C>,
    pub set_picture: fn(&mut C, usize, &[u32]),
    pub files: fn(&mut C) -> Vec<PathBuf>,
    pub set_files: fn(&mut C, &[PathBuf]),
}

/// Takes a picture off the clipboard: its width and pixels.
type TakesPicture<C> = fn(&mut C) -> Option<(usize, Vec<u32>)>;

impl<C> Clone for PicturesAndFiles<C> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<C> Copy for PicturesAndFiles<C> {}

/// Hands the system clipboard its picture and file code (see `PicturesAndFiles`), on this
/// thread, where the interface's clipboard is used.
pub(crate) fn hand_pictures_and_files() {
    #[cfg(windows)]
    crate::windows::hand_pictures_and_files();
    #[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
    crate::x11::hand_pictures_and_files();
    #[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
    crate::wayland::hand_pictures_and_files();
    #[cfg(target_os = "macos")]
    crate::macos::hand_pictures_and_files();
    #[cfg(target_os = "ios")]
    crate::ios::hand_pictures_and_files();
    #[cfg(target_os = "android")]
    crate::android::hand_pictures_and_files();
    #[cfg(target_family = "wasm")]
    crate::web_host::hand_pictures_and_files();
}

/// Hands the windows their drop handling (files and text dragged in from other programs), on
/// this thread: the first time an app asks about drops
/// ([`Ui::files_hovered`](crate::Ui::files_hovered),
/// [`Ui::files_dropped`](crate::Ui::files_dropped),
/// [`Ui::text_hovered`](crate::Ui::text_hovered),
/// [`Ui::text_dropped`](crate::Ui::text_dropped)). Reached no other way, so a program that
/// never asks is built without it, and its windows accept no drops.
pub(crate) fn hand_drops() {
    #[cfg(windows)]
    crate::windows::hand_drops();
    #[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
    crate::x11::hand_drops();
    #[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
    crate::wayland::hand_drops();
    #[cfg(target_os = "macos")]
    crate::macos_files::hand_drops();
    #[cfg(target_os = "ios")]
    crate::ios_files::hand_drops();
    #[cfg(target_os = "android")]
    crate::android_drag_drop::hand_drops();
    #[cfg(target_family = "wasm")]
    crate::web_drag_drop::hand_drops();
}

/// Hands the windows their drag-out code, on this thread: the first time an app hands something
/// out ([`Ui::drag_out`](crate::Ui::drag_out)). Reached no other way, so a program that never
/// does is built without it. (On Windows OLE hands it to the system, see `ole_drag::Outward`;
/// on X11 the windows speak XDND themselves; on macOS see `macos_drag_out`, on iOS
/// `ios_drag_out`, on Android `android_drag_drop`, on the web `web_drag_drop`.)
pub(crate) fn enable_drag_out() {
    #[cfg(windows)]
    crate::windows::enable_drag_out();
    #[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
    crate::x11::enable_drag_out();
    #[cfg(target_os = "macos")]
    crate::macos_drag_out::enable();
    #[cfg(target_os = "ios")]
    crate::ios_drag_out::enable();
    #[cfg(target_os = "android")]
    crate::android_drag_drop::hand_drops();
    #[cfg(target_family = "wasm")]
    crate::web_drag_drop::enable_drag_out();
}

/// Hands the windows their way to ask for the system's file dialog, on this thread: the first
/// time an app asks for it ([`FileDialog::native`](crate::FileDialog::native)). Reached no
/// other way, so a program that never asks is built without it. (On Linux the desktop portal is
/// asked, on Windows the system itself, on Android the document picker.)
pub(crate) fn hand_file_dialog() {
    #[cfg(windows)]
    crate::windows::hand_file_dialog();
    #[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
    crate::portal::hand_file_dialog();
    #[cfg(target_os = "macos")]
    crate::macos_files::hand_file_dialog();
    #[cfg(target_os = "ios")]
    crate::ios_files::hand_file_dialog();
    #[cfg(target_os = "android")]
    crate::android_file_dialog::hand_file_dialog();
}

/// Hands the windows their desktop integration, on this thread: the first time an app asks for
/// a tray icon ([`Ui::tray`](crate::Ui::tray)), a system notification
/// ([`Ui::system_notification`](crate::Ui::system_notification)), a global hotkey
/// ([`Ui::hotkey`](crate::Ui::hotkey)), to hide its window
/// ([`Ui::hide_window`](crate::Ui::hide_window)), or to be the single running instance
/// (`single_instance`). Reached no other way, so a program that never asks is built without it.
/// (On Windows through the shell, in `shell`; on Linux through D-Bus, in `freedesktop`, and X
/// for hotkeys; on Android notifications alone, in `android_notifications`; on the web
/// notifications and one copy, in `web_desktop`.)
pub(crate) fn hand_desktop() {
    #[cfg(windows)]
    crate::windows::hand_desktop();
    #[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
    crate::x11::hand_desktop();
    #[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
    crate::wayland::hand_desktop();
    #[cfg(target_os = "macos")]
    crate::macos_shell::hand_desktop();
    #[cfg(target_os = "ios")]
    crate::ios::hand_desktop();
    #[cfg(target_os = "android")]
    crate::android_notifications::hand_desktop();
    #[cfg(target_family = "wasm")]
    crate::web_desktop::hand_desktop();
}

/// Seconds since 1970, UTC, by the system's clock: what `SystemTime::now()` gives, and in a
/// browser too, where the standard library has no clock (and `SystemTime::now()` panics).
pub fn unix_time() -> f64 {
    #[cfg(target_family = "wasm")]
    return crate::web_host::unix_ms() / 1000.0;
    #[allow(unreachable_code)]
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |since| since.as_secs_f64())
}

/// An in-process clipboard, for where there is no system to ask: what is copied stays inside
/// the program.
#[derive(Default)]
pub struct LocalClipboard {
    /// The text copied last.
    pub text: String,
    /// The picture copied last: its width and pixels.
    pub picture: Option<(usize, Vec<u32>)>,
    /// The files copied last.
    pub files: Vec<PathBuf>,
}

impl std::fmt::Debug for LocalClipboard {
    /// What is on it: the text, the picture's size (width, height), and the files.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let picture = self.picture.as_ref().map(|(width, pixels)| (*width, pixels.len() / (*width).max(1)));
        f.debug_struct("LocalClipboard").field("text", &self.text).field("picture", &picture).field("files", &self.files).finish()
    }
}

impl Clipboard for LocalClipboard {
    fn get(&mut self) -> Option<String> {
        (!self.text.is_empty()).then(|| self.text.clone())
    }
    fn set(&mut self, text: &str) {
        *self = LocalClipboard { text: text.into(), ..Default::default() };
    }
    fn picture(&mut self) -> Option<(usize, Vec<u32>)> {
        self.picture.clone()
    }
    fn set_picture(&mut self, width: usize, pixels: &[u32]) {
        *self = LocalClipboard { picture: Some((width, pixels.to_vec())), ..Default::default() };
    }
    fn files(&mut self) -> Vec<PathBuf> {
        self.files.clone()
    }
    fn set_files(&mut self, files: &[PathBuf]) {
        *self = LocalClipboard { files: files.to_vec(), ..Default::default() };
    }
}

/// The system's text renderer, ready for [`Ui::new`](crate::Ui::new): [`SystemText`] where the
/// system has what it needs (on Linux, FreeType and Fontconfig), else the library's plain
/// built-in letters, [`BuiltInFont`](crate::text::BuiltInFont). What a program drawing into its
/// own pixels, or a test wanting the pictures it will ship, hands its interface:
///
/// ```no_run
/// let mut ui = taut::Ui::new(taut::platform::system_text(), Box::new(taut::LocalClipboard::default()));
/// ```
pub fn system_text() -> Box<dyn crate::text::TextSystem> {
    // A page's fonts, where it gave the loader some.
    #[cfg(target_family = "wasm")]
    return crate::web_host::system_text();
    #[allow(unreachable_code)]
    match SystemText::new() {
        Some(text) => Box::new(text),
        None => Box::new(crate::text::BuiltInFont),
    }
}

#[cfg(windows)]
pub use crate::windows::{Messages, SystemClipboard, Win32MessageHook, Win32Presenter, set_win32_custom_drop_target, set_win32_message_hook};
// Every system has these, each its own: the docs mark them as no single system's.
#[cfg(target_os = "android")]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
pub use crate::android::{Waker, run};
#[cfg(target_os = "android")]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
pub use crate::android_text::SystemText;
#[cfg(target_vendor = "apple")]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
pub use crate::core_text::SystemText;
#[cfg(target_os = "ios")]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
pub use crate::ios::{Waker, run};
#[cfg(target_os = "macos")]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
pub use crate::macos::{Waker, run};
#[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
pub use crate::wayland::run;
#[cfg(target_family = "wasm")]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
pub use crate::web_host::{Waker, run};
#[cfg(target_family = "wasm")]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
pub use crate::web_text::SystemText;
#[cfg(windows)]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
pub use crate::windows::{SystemText, Waker, run};
#[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
#[cfg_attr(docsrs, doc(auto_cfg = false))]
pub use crate::x11::{SystemText, Waker};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_placement_guards_minimized_sentinel_and_clamps_to_min_size() {
        let base = || Window { title: "App", width: 1360.0, height: 860.0, min_width: 720.0, min_height: 480.0, ..Default::default() };

        // Corrupted Win32 minimized sentinel (`-32000, -32000`, `160x28`) falls back to defaults.
        let from_min = base().with_placement(Some(WindowPlacement { position: (-32_000, -32_000), width: 160.0, height: 28.0, maximized: false }));
        assert_eq!((from_min.position, from_min.width, from_min.height, from_min.maximized), (None, 1360.0, 860.0, false));

        // Too-small saved dimensions clamp cleanly to `min_width` / `min_height`.
        let tiny = base().with_placement(Some(WindowPlacement { position: (200, 120), width: 160.0, height: 28.0, maximized: false }));
        assert_eq!((tiny.position, tiny.width, tiny.height, tiny.maximized), (Some((200, 120)), 720.0, 480.0, false));

        // Non-finite or non-positive sizes fall back to defaults.
        let invalid = base().with_placement(Some(WindowPlacement { position: (100, 80), width: f32::NAN, height: -10.0, maximized: true }));
        assert_eq!((invalid.position, invalid.width, invalid.height, invalid.maximized), (Some((100, 80)), 1360.0, 860.0, true));

        // Normal valid placement passes through untouched.
        let valid = base().with_placement(Some(WindowPlacement { position: (240, 160), width: 1200.0, height: 800.0, maximized: true }));
        assert_eq!((valid.position, valid.width, valid.height, valid.maximized), (Some((240, 160)), 1200.0, 800.0, true));
    }
}
