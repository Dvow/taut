//! taut: a zero-dependency Rust GUI library for Windows, Linux, macOS, iOS, Android, and the web.
//! Runs on the CPU with no crates or web view, with optional native GPU rendering (Direct3D 11/12,
//! Vulkan, OpenGL, Metal, WebGL2) and HDR.
//!
//! An app describes its window in one function, from its own state. The function reruns when
//! something happens; the library lays out the result, diffs it against the screen, and redraws
//! only what changed. Nothing runs while nothing happens.
//!
//! ```no_run
//! use taut::Window;
//!
//! fn main() {
//!     let mut presses = 0;
//!     let window = Window { title: "Hello", width: 320.0, height: 160.0, ..Default::default() };
//!     taut::run(window, move |ui| {
//!         ui.column().pad(16.0).gap(10.0).open();
//!         ui.label(&format!("Pressed {presses} times"));
//!         presses += ui.button("Press").clicked as u32;
//!         ui.close();
//!     });
//! }
//! ```
//!
//! # Where to go next
//!
//! - [`guide`]: every call on one page, in the order an app needs them.
//! - [`Ui`]: describes a window, with a full [method index](Ui#method-index) grouped by category.
//! - [`Surface`]: the UI drawn into a pixel buffer, for the app's own renderer (as a texture)
//!   or a DLL; [`testing::Trial`]: single- and multi-window testing with no screen.
//! - The book, a ten-chapter tutorial from a first window to taut inside other programs, is the
//!   package's `docs` folder (`docs/README.md`); `examples/` holds whole apps.
//!
//! | Area | Core types |
//! |---|---|
//! | Window & app loop | [`run`], [`Window`], [`SecondWindow`], [`TitleBar`], [`WindowControls`], [`Ui`], [`El`], [`Response`], [`Theme`] |
//! | Data & trees | [`Table`], [`Column`], [`TreeView`], [`TreeItem`], [`TreeTable`], [`Selection`] |
//! | Text, code & docs | [`CodeEditor`], [`Syntax`], [`RichDoc`], [`Markdown`], [`Font`], [`Face`] |
//! | Workspaces & graphs | [`Dock`], [`Panel`], [`Graph`], [`PanZoom`], [`Chart`], [`FileDialog`], [`Inspector`] |
//! | Input, numbers & async | [`Keystroke`], [`Keymap`], [`Number`], [`HexNumber`], [`HexFormat`], [`channel`] |
//! | Testing & embedding | [`testing::Trial`], [`testing::WindowTrial`], [`Surface`], [`AccessNode`], [`CheckState`] |
//!
//! # Features
//!
//! A program carries only the code it calls. What can't be told from the calls is a feature,
//! all off by default: `right-to-left` (Hebrew, Arabic and other RTL scripts), `brahmic` (South
//! and Southeast Asian scripts), `word-lists` (ICU word-break lists for Thai, Lao, Khmer and
//! Burmese on Linux, Android and the web), `shaping` (OpenType ligatures, contextual forms,
//! marks and kerning), `emoji` (colour emoji), `fallback-fonts` (characters a font lacks, in the
//! system's fallback font), `touch` (touch, pen and touchpad pinch gestures), `cff` (`.otf` fonts
//! with PostScript outlines), `hinting` (TrueType hinting instructions), `woff2` (WOFF2 web
//! fonts), `color-profiles` (image colour profiles), `rare-jpeg` (hierarchical and arithmetic
//! JPEG), `gpu` (windows shown by the GPU, see [`Renderer`]), `gpu-draw` (windows drawn by the
//! GPU too, see [`Renderer`]), `hdr` (brightness past SDR white on HDR screens, see
//! [`El::brightness`]), `ruby` (readings over rich text, and runs set across one em in vertical
//! text: `Span::ruby`, `Span::upright`), `translations` (built-in words in 20 additional
//! languages) and `video` (video and sound by the system's player, see `Video`).
//!
//! # Systems
//!
//! Windows, Linux under X11 or Wayland, macOS, iOS, Android (through `NativeActivity`, see
//! `platform::run`), and browsers built for `wasm32-unknown-unknown` (see [`web`]); tested on
//! Windows 11, Ubuntu 26.04, Arch Linux, macOS 26, the iOS 26 simulator and an Android 15
//! emulator.
//! Rust 1.88 or newer.
//!
//! # Terms
//!
//! A *part* is a widget, a *box* a container, a *unit* a logical pixel (a DIP), and the *scale*
//! the display scaling factor. What a part *tells* is its accessibility information; a *note*
//! is secondary text. The guide's first section lists the rest.
#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]
#![warn(missing_debug_implementations)]
// Desktop-only code a page never reaches (hotkeys, system locales, file dialogs' own parts).
#![cfg_attr(target_family = "wasm", allow(dead_code))]
#[cfg(all(target_vendor = "apple", not(any(target_os = "macos", target_os = "ios"))))]
compile_error!("taut runs on Windows, Linux, macOS, iOS and the web so far: its windows for tvOS, watchOS and visionOS are not written yet");
// Tests running the examples on a compositor refer to the crate as `taut`, as they do.
#[cfg(test)]
extern crate self as taut;
mod accessibility;
mod actions;
#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
mod android_access;
#[cfg(target_os = "android")]
mod android_clipboard;
#[cfg(any(target_os = "android", test))]
mod android_dex;
#[cfg(target_os = "android")]
mod android_drag_drop;
#[cfg(all(test, not(target_os = "android")))]
mod android_emulator;
#[cfg(target_os = "android")]
mod android_file_dialog;
#[cfg(target_os = "android")]
mod android_files;
#[cfg(any(target_os = "android", test))]
mod android_input_method;
#[cfg(target_os = "android")]
mod android_jni;
#[cfg(target_os = "android")]
mod android_notifications;
#[cfg(target_os = "android")]
mod android_print;
#[cfg(target_os = "android")]
mod android_spell_checker;
#[cfg(target_os = "android")]
mod android_sys;
#[cfg(any(target_os = "android", test))]
mod android_text;
mod animation;
#[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
mod atspi;
mod bidi;
pub mod bmp;
mod brahmic;
mod brotli;
#[cfg(all(test, windows))]
mod browser_check;
pub mod canvas;
mod cells;
mod cff;
mod chart;
mod clock;
mod code_editor;
pub mod color;
mod color_picker;
mod color_profiles;
mod colr;
mod combo;
#[cfg(all(test, unix, not(any(target_vendor = "apple", target_os = "android"))))]
mod compositors;
#[cfg(target_vendor = "apple")]
mod core_text;
mod creative;
mod date;
#[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
mod decorations;
mod devtools;
mod dock;
mod drag_drop;
#[cfg(all(unix, not(target_vendor = "apple")))]
mod dynamic_library;
mod el;
pub mod emoji;
pub mod event;
mod exif_orientation;
mod fallback_marks;
mod file_dialog;
mod folder_listing;
pub mod font_file;
mod frameless;
#[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
mod freedesktop;
mod functions;
mod gamepad;
pub mod geom;
pub mod gif;
#[cfg(all(target_os = "android", feature = "gpu"))]
mod gpu_android;
#[cfg(all(windows, feature = "gpu"))]
mod gpu_d3d11;
#[cfg(all(windows, feature = "gpu"))]
mod gpu_d3d12;
#[cfg(feature = "gpu-draw")]
mod gpu_draw;
#[cfg(all(windows, feature = "gpu-draw"))]
mod gpu_draw_d3d12;
#[cfg(all(target_vendor = "apple", feature = "gpu-draw"))]
mod gpu_draw_metal;
#[cfg(all(feature = "gpu-draw", not(target_vendor = "apple")))]
mod gpu_draw_opengl;
#[cfg(all(feature = "gpu-draw", not(target_vendor = "apple")))]
mod gpu_draw_vulkan;
#[cfg(all(windows, feature = "gpu-draw"))]
mod gpu_draw_windows;
#[cfg(all(unix, not(target_vendor = "apple"), feature = "gpu"))]
mod gpu_egl;
#[cfg(all(feature = "video", feature = "gpu-draw", any(windows, all(unix, not(target_vendor = "apple")))))]
mod gpu_frames;
#[cfg(all(windows, feature = "gpu-draw", feature = "video"))]
mod gpu_frames_windows;
#[cfg(all(target_os = "ios", feature = "gpu"))]
mod gpu_ios;
#[cfg(all(target_vendor = "apple", feature = "gpu"))]
mod gpu_metal;
#[cfg(all(target_os = "android", feature = "gpu"))]
mod gpu_opengl_android;
#[cfg(all(windows, feature = "gpu"))]
mod gpu_opengl_windows;
#[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android")), feature = "gpu"))]
mod gpu_opengl_x11;
#[cfg(all(unix, not(target_vendor = "apple"), feature = "gpu"))]
mod gpu_vulkan;
#[cfg(all(target_os = "android", feature = "gpu"))]
mod gpu_vulkan_android;
#[cfg(all(windows, feature = "gpu"))]
mod gpu_vulkan_windows;
#[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android")), feature = "gpu"))]
mod gpu_vulkan_x11;
#[cfg(all(windows, feature = "gpu"))]
mod gpu_windows;
#[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android")), feature = "gpu"))]
mod gpu_x11;
#[cfg(test)]
mod hardening;
#[cfg_attr(all(feature = "hdr", any(target_os = "ios", target_os = "android")), allow(dead_code, reason = "iOS and Android show SDR so far"))]
mod hdr;
#[cfg(all(target_os = "macos", feature = "hdr"))]
mod hdr_metal;
#[cfg(all(windows, feature = "hdr"))]
mod hdr_opengl;
// (On Linux, its shaders are checked where glslc is, and run on lavapipe.)
#[cfg(all(feature = "hdr", any(windows, all(test, feature = "gpu-draw", target_os = "linux"))))]
mod hdr_vulkan;
#[cfg(all(windows, feature = "hdr"))]
mod hdr_windows;
mod hinting;
#[cfg_attr(target_os = "android", allow(dead_code))] // (Desktop back ends only.)
mod hotkeys;
mod id;
mod inspect;
#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "ios")]
mod ios_drag_out;
#[cfg(target_os = "ios")]
mod ios_files;
#[cfg(target_os = "ios")]
mod ios_text_input;
pub mod jpeg;
#[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
mod keymap;
#[cfg(windows)]
pub mod layer_d3d11;
#[cfg(windows)]
pub mod layer_d3d12;
#[cfg(windows)]
pub mod layer_d3d9;
#[cfg(target_vendor = "apple")]
pub mod layer_metal;
pub mod layer_opengl;
pub mod layer_vulkan;
pub mod layout;
mod line_breaks;
mod locale;
mod locales;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod macos_composing;
#[cfg(target_os = "macos")]
mod macos_drag_out;
#[cfg(target_os = "macos")]
mod macos_files;
#[cfg(target_vendor = "apple")]
mod macos_notifications;
#[cfg(target_os = "macos")]
mod macos_shell;
#[cfg(target_vendor = "apple")]
mod macos_sys;
mod markdown;
mod markdown_pages;
mod markdown_view;
mod marquee;
mod memo;
mod node_graph;
mod normalization;
#[cfg_attr(target_os = "android", allow(dead_code))] // (Desktop back ends only.)
mod notifications;
#[cfg(target_os = "macos")]
mod ns_accessibility;
#[cfg(target_os = "macos")]
mod ns_spell_checker;
mod number;
#[cfg(windows)]
mod ole_drag;
mod open_with;
mod paint;
mod pan_zoom;
mod panel;
mod paper;
pub mod path;
mod pdf;
mod pdf_archive;
mod pdf_forms;
mod pdf_lock;
mod pdf_structure;
pub mod pen;
mod places;
pub mod platform;
pub mod png;
mod pointer;
mod popups;
#[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
mod portal;
mod preferences;
mod print;
#[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
mod print_linux;
#[cfg(windows)]
mod print_windows;
mod reorder;
mod rich_editor;
#[cfg(feature = "ruby")]
mod rich_ruby;
mod rich_text;
mod rope;
mod ruby;
mod saved_layout;
mod scene;
mod scene_raster;
#[cfg_attr(target_os = "android", allow(dead_code))] // (Desktop back ends only.)
mod screens;
mod scripts;
mod scroll;
mod seams;
mod second_window;
mod selection;
mod shaping;
#[cfg_attr(target_os = "android", allow(dead_code))] // (Desktop back ends only.)
mod single_instance;
mod sliders;
mod slots;
mod spell;
pub mod storage;
pub mod surface;
pub mod svg;
mod svg_animation;
mod svg_filters;
pub mod system_fonts;
#[cfg(all(feature = "shaping", not(any(target_os = "android", target_family = "wasm"))))]
mod system_forms;
mod table;
mod table_paste;
pub mod testing;
pub mod text;
mod text_edit;
pub mod theme;
mod tile_grid;
mod toolbar;
mod touch;
#[cfg(windows)]
mod touch_windows;
#[cfg(feature = "translations")]
mod translations;
#[cfg_attr(target_os = "android", allow(dead_code))] // (Desktop back ends only.)
mod tray;
mod tree_table;
mod tree_view;
#[cfg(feature = "hinting")]
mod truetype_hinting;
pub mod ui;
#[cfg(target_os = "ios")]
mod ui_accessibility;
#[cfg(target_os = "ios")]
mod ui_accessibility_text;
#[cfg(windows)]
mod uia;
#[cfg(feature = "hdr")]
mod ultra_hdr;
mod union_fill;
mod variable_fonts;
mod vertical_layout;
mod vertical_paragraph;
mod vertical_text;
mod vertical_text_box;
#[cfg(feature = "video")]
mod video;
#[cfg(all(feature = "video", target_os = "android"))]
mod video_android;
#[cfg(all(feature = "video", target_vendor = "apple"))]
mod video_apple;
#[cfg(all(feature = "video", target_vendor = "apple"))]
mod video_apple_legible;
#[cfg(feature = "video")]
mod video_captions;
// (Captions in a video stream: read by taut on every system but the web.)
#[cfg(all(feature = "video", not(target_family = "wasm")))]
mod video_cea608;
#[cfg(all(feature = "video", not(target_family = "wasm")))]
mod video_cea708;
#[cfg(all(feature = "video", unix, not(any(target_vendor = "apple", target_os = "android"))))]
mod video_gstreamer;
#[cfg(all(feature = "video", not(target_family = "wasm"), any(test, windows, target_vendor = "apple")))]
mod video_mp4;
#[cfg(all(feature = "video", feature = "gpu-draw", unix, not(target_vendor = "apple")))]
mod video_opengl;
#[cfg(all(feature = "video", not(target_family = "wasm"), any(test, windows, target_vendor = "apple")))]
mod video_read_ahead;
#[cfg(all(feature = "video", not(target_family = "wasm"), any(test, windows, target_vendor = "apple", target_os = "android")))]
mod video_sei;
#[cfg(feature = "video")]
mod video_ssa;
#[cfg(all(feature = "video", not(target_family = "wasm")))]
mod video_stream_captions;
#[cfg(all(feature = "video", feature = "gpu-draw", any(windows, all(unix, not(target_vendor = "apple")))))]
mod video_vulkan;
#[cfg(all(feature = "video", target_family = "wasm"))]
mod video_web;
#[cfg(all(feature = "video", windows))]
mod video_windows;
#[cfg(all(feature = "video", windows))]
mod video_windows_download;
#[cfg(all(feature = "video", any(target_os = "android", all(feature = "gpu-draw", unix, not(target_vendor = "apple")))))]
mod video_yuv;
mod visible_boxes;
mod vk;
#[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
mod wayland;
#[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
mod wayland_wire;
pub mod web;
#[cfg(target_family = "wasm")]
mod web_clipboard;
#[cfg(target_family = "wasm")]
mod web_desktop;
#[cfg(target_family = "wasm")]
mod web_drag_drop;
#[cfg(target_family = "wasm")]
mod web_files;
#[cfg(target_family = "wasm")]
mod web_fonts;
#[cfg(all(target_family = "wasm", feature = "gpu"))]
mod web_gpu;
#[cfg(target_family = "wasm")]
mod web_host;
#[cfg(any(test, target_family = "wasm"))]
mod web_input;
#[cfg(any(test, target_family = "wasm"))]
mod web_mirror;
#[cfg(target_family = "wasm")]
mod web_print;
#[cfg(target_family = "wasm")]
mod web_text;
mod web_widgets;
pub mod webp;
mod widgets;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod windows_shell;
mod woff2;
#[cfg(all(feature = "word-lists", not(any(windows, target_vendor = "apple"))))]
mod word_breaks;
#[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
mod x11;
#[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
mod xcursor;
#[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android")), feature = "touch"))]
mod xinput;

pub use accessibility::{AccessNode, CheckState, Role};
pub use actions::{Channel, Keymap, Keystroke, Sender, channel};
pub use animation::Animation;
pub use bidi::BidiText;
pub use canvas::Canvas;
pub use cells::{CellEditor, CellValue, EditedCell};
pub use chart::{Chart, ChartView, Series};
pub use clock::Time;
pub use code_editor::{CodeEdit, CodeEditor, Diagnostic, GutterMark, InlayHint, SemanticToken, StringSyntax, Syntax, TokenKind};
pub use color::Color;
pub use color_picker::RecentColors;
pub use creative::TimelineTrack;
pub use date::{CalendarWords, Date};
pub use dock::{Dock, DockNode};
pub use drag_drop::{DragData, DropEffect};
pub use el::El;
pub use emoji::Emoji;
pub use event::{Button, Cursor, Event, Key, Mods};
pub use file_dialog::{FileDialog, FileDialogRequest, FileWords};
pub use font_file::{AppFonts, FontFile};
pub use frameless::{HitTest, TitleBar, TitleBarResponse, WindowControls, WindowControlsResponse};
pub use gamepad::GamepadButton;
pub use geom::{Corners, Insets, Point, Rect, Size, Transform};
pub use id::Id;
pub use inspect::{Field, Fields, Inspect, Inspector, InspectorRow};
pub use layout::{Align, Flow, Length, Shadow};
pub use locale::{AmPmPlace, DateOrder, Locale};
pub use markdown::Markdown;
pub use marquee::{Marquee, MarqueeDrag};
pub use node_graph::{Frame, Graph, GraphAction, GraphWords, Node, Port, Reroute, Wire};
pub use notifications::Notification;
pub use number::{HexFormat, HexNumber, Number};
pub use open_with::open_with_system;
pub use pan_zoom::PanZoom;
pub use panel::Panel;
pub use paper::Paper;
pub use path::Path;
pub use pen::{Cap, Join, Paint, Pen};
pub use platform::{Backdrop, Clipboard, LocalClipboard, Renderer, Waker, Window, WindowPlacement, run};
pub use popups::FrameWords;
pub use preferences::Preferences;
pub use print::{PrintJob, PrintOutcome, print, print_laid};
pub use rich_editor::{RichBlock, RichBlockKind, RichDoc, RichSpan, RichStyle};
pub use rich_text::Span;
pub use scene::{Camera, Mesh, MeshInstance};
pub use screens::Screen;
pub use scripts::Language;
pub use scroll::ScrollState;
pub use second_window::{SecondWindow, WindowKind, WindowOpening};
pub use selection::Selection;
pub use single_instance::{Relaunch, single_instance};
pub use surface::{Surface, Upload};
pub use svg::Drawing;
pub use table::{Column, Table};
pub use table_paste::RefusedCell;
pub use text::{Face, Font, Paragraph, TextSystem};
pub use text_edit::{TextCommand, TextEditState};
pub use theme::{ContrastColors, Theme};
pub use tile_grid::TileGridInfo;
pub use touch::{Stylus, Touch, TouchPhase, Zoom};
pub use tree_table::TreeTable;
pub use tree_view::{TreeItem, TreeView};
pub use ui::{Icon, Picture, Response, Spring, Ui};
pub use variable_fonts::FontAxis;
#[cfg(feature = "video")]
pub use video::{CaptionsError, Track, Video, VideoError, VideoSource};
pub use web_widgets::{Severity, WidgetWords};

/// The README and book examples are compiled as doc tests, so they stay correct. (The guide's
/// are too, through the page below.)
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
#[doc = include_str!("../docs/01-a-first-window.md")]
#[doc = include_str!("../docs/02-boxes-and-layout.md")]
#[doc = include_str!("../docs/03-parts-and-state.md")]
#[doc = include_str!("../docs/04-a-real-small-app.md")]
#[doc = include_str!("../docs/05-larger-parts.md")]
#[doc = include_str!("../docs/06-text-and-pictures.md")]
#[doc = include_str!("../docs/07-everyone-can-use-it.md")]
#[doc = include_str!("../docs/08-testing.md")]
#[doc = include_str!("../docs/09-inside-another-program.md")]
#[doc = include_str!("../docs/10-coming-from-egui-or-dear-imgui.md")]
struct Written;

// `GUIDE.md` as a page of the crate docs, on docs.rs too: every call on one page. Its examples
// are doc tests from here.
#[cfg(any(doc, doctest))]
pub mod guide {
    #![doc = include_str!("../GUIDE.md")]
}
