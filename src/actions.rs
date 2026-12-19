//! Background-to-UI channels and focus-scoped keybinding dispatch.
//!
//! [`channel`] pairs a cloneable [`Sender`] with a [`Channel`] so worker threads, file watchers,
//! or async tasks push updates and wake the idle window loop in one call. [`Keymap`] resolves
//! [`Keystroke`]s through a stack of active focus contexts, from innermost to outermost and then
//! global.
use crate::event::{Key, Mods, parse_keys};
use crate::platform::Waker;
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, PoisonError};

/// Creates a multi-producer, single-consumer channel that wakes the UI whenever items arrive.
#[must_use = "use the returned sender and channel"]
pub fn channel<T>(waker: Waker) -> (Sender<T>, Channel<T>) {
    let queue = Arc::new(Mutex::new(VecDeque::new()));
    let receiver = Channel {
        queue: Arc::clone(&queue),
        waker,
        #[cfg(test)]
        wakes: None,
    };
    (receiver.sender(), receiver)
}

/// Sending half of a [`Channel`]: cheap to clone, `Send + Sync` whenever `T: Send`.
#[must_use]
pub struct Sender<T> {
    queue: Arc<Mutex<VecDeque<T>>>,
    waker: Waker,
    #[cfg(test)]
    wakes: Option<Arc<std::sync::atomic::AtomicUsize>>,
}

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        Self {
            queue: Arc::clone(&self.queue),
            waker: self.waker,
            #[cfg(test)]
            wakes: self.wakes.clone(),
        }
    }
}

impl<T> fmt::Debug for Sender<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sender").field("waker", &self.waker).finish_non_exhaustive()
    }
}

impl<T> Sender<T> {
    /// Pushes `value` onto the queue and wakes the UI loop.
    pub fn send(&self, value: T) {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner).push_back(value);
        self.wake();
    }
    /// Pushes every item in `values` under a single lock and wakes the UI loop once.
    /// Does nothing and does not wake if `values` is empty.
    pub fn send_many<I: IntoIterator<Item = T>>(&self, values: I) {
        let mut iter = values.into_iter();
        let Some(first) = iter.next() else { return };
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        queue.push_back(first);
        queue.extend(iter);
        drop(queue);
        self.wake();
    }
    fn wake(&self) {
        #[cfg(test)]
        if let Some(wakes) = &self.wakes {
            wakes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        self.waker.wake();
    }
}

/// Receiving half of a [`channel`], polled by the UI closure when the window wakes.
#[must_use]
pub struct Channel<T> {
    queue: Arc<Mutex<VecDeque<T>>>,
    waker: Waker,
    #[cfg(test)]
    wakes: Option<Arc<std::sync::atomic::AtomicUsize>>,
}

impl<T> fmt::Debug for Channel<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pending = self.queue.try_lock().map(|queue| queue.len()).ok();
        f.debug_struct("Channel").field("pending", &pending).field("waker", &self.waker).finish()
    }
}

impl<T> Channel<T> {
    /// Pops the oldest pending message, if any.
    pub fn try_recv(&self) -> Option<T> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner).pop_front()
    }
    /// Takes every pending message in one lock, oldest first.
    pub fn drain(&self) -> Vec<T> {
        std::mem::take(&mut *self.queue.lock().unwrap_or_else(PoisonError::into_inner)).into()
    }
    /// Calls `f` for each pending message in FIFO order without allocating a `Vec`.
    /// Releases the internal lock before invoking `f`, so `f` may send back onto the channel.
    pub fn for_each(&self, mut f: impl FnMut(T)) {
        let mut drained = std::mem::take(&mut *self.queue.lock().unwrap_or_else(PoisonError::into_inner));
        while let Some(item) = drained.pop_front() {
            f(item);
        }
    }
    /// Number of messages currently queued.
    pub fn len(&self) -> usize {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner).len()
    }
    /// Whether no messages are queued.
    pub fn is_empty(&self) -> bool {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner).is_empty()
    }
    /// Clones a [`Sender`] handle for this channel.
    pub fn sender(&self) -> Sender<T> {
        Sender {
            queue: Arc::clone(&self.queue),
            waker: self.waker,
            #[cfg(test)]
            wakes: self.wakes.clone(),
        }
    }
}

/// A key paired with the modifier keys held during the press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub struct Keystroke {
    /// The key pressed.
    pub key: Key,
    /// Modifier keys held when `key` was pressed.
    pub mods: Mods,
}

impl Keystroke {
    /// A keystroke with explicit `key` and `mods`.
    pub const fn new(key: Key, mods: Mods) -> Self {
        Self { key, mods }
    }
    /// A bare key press with no modifiers.
    pub const fn key(key: Key) -> Self {
        Self { key, mods: Mods::NONE }
    }
    /// A `Ctrl`-modified keystroke.
    pub const fn cmd(key: Key) -> Self {
        Self { key, mods: Mods::CTRL }
    }
    /// A `Ctrl+Shift`-modified keystroke.
    pub const fn cmd_shift(key: Key) -> Self {
        Self { key, mods: Mods { ctrl: true, shift: true, alt: false } }
    }
    /// A `Shift`-modified keystroke.
    pub const fn shift(key: Key) -> Self {
        Self { key, mods: Mods::SHIFT }
    }
    /// An `Alt`-modified keystroke.
    pub const fn alt(key: Key) -> Self {
        Self { key, mods: Mods { ctrl: false, shift: false, alt: true } }
    }
    /// Parses a human-readable shortcut such as `"Ctrl+S"` or `"Ctrl+Shift+Z"`.
    pub fn parse(written: &str) -> Option<Self> {
        parse_keys(written).map(|(key, mods)| Self { key, mods })
    }
}

impl Hash for Keystroke {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::mem::discriminant(&self.key).hash(state);
        match self.key {
            Key::F(number) => number.hash(state),
            Key::Char(letter) => letter.hash(state),
            _ => {}
        }
        (self.mods.ctrl, self.mods.shift, self.mods.alt).hash(state);
    }
}

impl fmt::Display for Keystroke {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.mods.ctrl {
            f.write_str("Ctrl+")?;
        }
        if self.mods.shift {
            f.write_str("Shift+")?;
        }
        if self.mods.alt {
            f.write_str("Alt+")?;
        }
        write_key(self.key, f)
    }
}

/// Formats `key` in the menu notation understood by [`Keystroke::parse`].
fn write_key(key: Key, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let name = match key {
        Key::Enter => "Enter",
        Key::Escape => "Esc",
        Key::Tab => "Tab",
        Key::Backspace => "Backspace",
        Key::Delete => "Delete",
        Key::Left => "Left",
        Key::Right => "Right",
        Key::Up => "Up",
        Key::Down => "Down",
        Key::Home => "Home",
        Key::End => "End",
        Key::PageUp => "PageUp",
        Key::PageDown => "PageDown",
        Key::Space => "Space",
        Key::Menu => "Menu",
        Key::F(number) => return write!(f, "F{number}"),
        Key::Char(letter) => return write!(f, "{}", letter.to_ascii_uppercase()),
        #[allow(unreachable_patterns)]
        _ => return write!(f, "{key:?}"),
    };
    f.write_str(name)
}

/// Focus-scoped keybinding table mapping `(context, key, mods)` to an action `A`.
///
/// Active contexts are passed from outermost to innermost (for example `&["Workspace", "Editor"]`),
/// and [`Keymap::resolve`] walks them in reverse so inner focus scopes override outer ones and
/// global bindings (`""`) act as a fallback.
#[derive(Clone, Debug)]
#[must_use]
pub struct Keymap<A> {
    contexts: HashMap<&'static str, Vec<(Keystroke, A)>>,
}

impl<A> Default for Keymap<A> {
    fn default() -> Self {
        Self::new()
    }
}

impl<A> Keymap<A> {
    /// An empty keymap with no bindings.
    pub fn new() -> Self {
        Self { contexts: HashMap::new() }
    }
    /// Binds `(key, mods)` in `context` to `action`, returning `self` for chaining.
    /// Pass `""` for a global binding; rebinding the same `(context, key, mods)` replaces it.
    pub fn bind(&mut self, context: &'static str, key: Key, mods: Mods, action: A) -> &mut Self {
        let stroke = Keystroke::new(key, mods);
        let list = self.contexts.entry(context).or_default();
        if let Some((_, existing)) = list.iter_mut().find(|(bound, _)| *bound == stroke) {
            *existing = action;
        } else {
            list.push((stroke, action));
        }
        self
    }
    /// Binds `(key, mods)` globally (`""` context), returning `self` for chaining.
    pub fn bind_global(&mut self, key: Key, mods: Mods, action: A) -> &mut Self {
        self.bind("", key, mods, action)
    }
    /// Removes the binding for `(context, key, mods)`, returning its previous action if present.
    pub fn unbind(&mut self, context: &'static str, key: Key, mods: Mods) -> Option<A> {
        let stroke = Keystroke::new(key, mods);
        let list = self.contexts.get_mut(context)?;
        let index = list.iter().position(|(bound, _)| *bound == stroke)?;
        let (_, removed) = list.remove(index);
        if list.is_empty() {
            self.contexts.remove(context);
        }
        Some(removed)
    }
    /// Resolves `(key, mods)` against active `contexts` from innermost (last) to outermost (first),
    /// falling back to the global (`""`) context.
    pub fn resolve(&self, contexts: &[&str], key: Key, mods: Mods) -> Option<&A> {
        let stroke = Keystroke::new(key, mods);
        let scoped = contexts.iter().rev().copied().filter(|ctx| !ctx.is_empty());
        for context in scoped.chain(std::iter::once("")) {
            if let Some(action) = self.lookup(context, stroke) {
                return Some(action);
            }
        }
        None
    }
    /// Returns the active shortcut for `action` under `contexts`, for display in menus or a
    /// command palette. Skips bindings shadowed by an inner context.
    pub fn shortcut_for(&self, contexts: &[&str], action: &A) -> Option<Keystroke>
    where
        A: PartialEq,
    {
        let scoped = contexts.iter().rev().copied().filter(|ctx| !ctx.is_empty());
        for context in scoped.chain(std::iter::once("")) {
            let Some(list) = self.contexts.get(context) else { continue };
            if let Some((stroke, _)) = list.iter().find(|(stroke, bound)| bound == action && self.resolve(contexts, stroke.key, stroke.mods) == Some(action)) {
                return Some(*stroke);
            }
        }
        None
    }
    /// Total number of bindings across all contexts.
    pub fn len(&self) -> usize {
        self.contexts.values().map(Vec::len).sum()
    }
    /// Whether no bindings are registered.
    pub fn is_empty(&self) -> bool {
        self.contexts.is_empty()
    }
    fn lookup(&self, context: &str, stroke: Keystroke) -> Option<&A> {
        self.contexts.get(context)?.iter().find(|(bound, _)| *bound == stroke).map(|(_, action)| action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;

    fn counted_channel<T>() -> (Sender<T>, Channel<T>, Arc<AtomicUsize>) {
        let wakes = Arc::new(AtomicUsize::new(0));
        let (mut tx, mut rx) = channel(Waker);
        tx.wakes = Some(Arc::clone(&wakes));
        rx.wakes = Some(Arc::clone(&wakes));
        (tx, rx, wakes)
    }

    #[test]
    fn sender_is_send_sync_and_clone_without_clone_payload() {
        struct NonClone(usize);
        fn assert_send_sync_clone<T: Send + Sync + Clone>() {}
        assert_send_sync_clone::<Sender<NonClone>>();

        let (tx, rx) = channel::<NonClone>(Waker);
        let tx2 = rx.sender();
        tx.send(NonClone(1));
        tx2.send(NonClone(2));
        assert_eq!(rx.len(), 2);
        assert_eq!(rx.try_recv().map(|v| v.0), Some(1));
        assert_eq!(rx.try_recv().map(|v| v.0), Some(2));
        assert!(rx.is_empty());
        assert!(!format!("{tx:?}").is_empty() && !format!("{rx:?}").is_empty());
    }

    #[test]
    fn channel_batching_wakes_once_and_drains_cleanly() {
        let (tx, rx, wakes) = counted_channel::<i32>();
        assert!(rx.is_empty());
        assert_eq!(rx.try_recv(), None);

        // Empty batch must not wake.
        tx.send_many(std::iter::empty());
        assert_eq!(wakes.load(Ordering::SeqCst), 0);
        assert!(rx.is_empty());

        // Non-empty batch pushes all items and wakes exactly once.
        tx.send_many([10, 20, 30, 40]);
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        assert_eq!(rx.len(), 4);
        assert_eq!(rx.drain(), vec![10, 20, 30, 40]);
        assert!(rx.is_empty());

        // Single sends wake once each, and for_each drains without deadlocking on re-entrant send.
        tx.send(1);
        tx.send(2);
        assert_eq!(wakes.load(Ordering::SeqCst), 3);
        let mut seen = Vec::new();
        rx.for_each(|v| {
            seen.push(v);
            if v == 1 {
                tx.send(99);
            }
        });
        assert_eq!(seen, vec![1, 2]);
        assert_eq!(rx.drain(), vec![99]);
        assert_eq!(wakes.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn multithreaded_senders_deliver_all_messages_and_wakes() {
        let (tx, rx, wakes) = counted_channel::<(usize, usize)>();
        let threads = 4;
        let per_thread = 100;

        let mut handles = Vec::with_capacity(threads);
        for worker in 0..threads {
            let sender = if worker == 0 { tx.clone() } else { rx.sender() };
            handles.push(thread::spawn(move || {
                // First half as individual sends, second half as one batch.
                for i in 0..(per_thread / 2) {
                    sender.send((worker, i));
                }
                sender.send_many(((per_thread / 2)..per_thread).map(|i| (worker, i)));
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }

        let mut received = Vec::new();
        rx.for_each(|item| received.push(item));
        assert_eq!(received.len(), threads * per_thread);
        assert!(rx.is_empty());
        // Each worker performed 50 individual sends + 1 batch send = 51 wakes.
        assert_eq!(wakes.load(Ordering::SeqCst), threads * (per_thread / 2 + 1));

        let unique: HashSet<_> = received.into_iter().collect();
        assert_eq!(unique.len(), threads * per_thread);
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Action {
        Save,
        SaveDialog,
        Format,
        Quit,
        CloseTab,
        CloseModal,
        Find,
        FindInFiles,
    }

    #[test]
    fn keymap_context_bubbling_and_global_fallback() {
        let mut map = Keymap::new();
        assert!(map.is_empty());

        map.bind_global(Key::Char('s'), Mods::CTRL, Action::Save)
            .bind_global(Key::Char('q'), Mods::CTRL, Action::Quit)
            .bind_global(Key::Escape, Mods::NONE, Action::CloseTab)
            .bind("Workspace", Key::Char('f'), Mods::CTRL, Action::FindInFiles)
            .bind("Editor", Key::Char('f'), Mods::CTRL, Action::Find)
            .bind("Editor", Key::Char('f'), Mods { ctrl: true, shift: true, alt: false }, Action::Format)
            .bind("Modal", Key::Escape, Mods::NONE, Action::CloseModal)
            .bind("Modal", Key::Char('s'), Mods::CTRL, Action::SaveDialog);

        assert_eq!(map.len(), 8);
        assert!(!map.is_empty());

        // Inner ("Editor") overrides outer ("Workspace").
        assert_eq!(map.resolve(&["Workspace", "Editor"], Key::Char('f'), Mods::CTRL), Some(&Action::Find));
        // Outer ("Workspace") applies when inner has no override.
        assert_eq!(map.resolve(&["Workspace", "Sidebar"], Key::Char('f'), Mods::CTRL), Some(&Action::FindInFiles));
        // Global fallback when no active context matches.
        assert_eq!(map.resolve(&["Workspace", "Editor"], Key::Char('q'), Mods::CTRL), Some(&Action::Quit));
        assert_eq!(map.resolve(&[], Key::Char('s'), Mods::CTRL), Some(&Action::Save));
        // Innermost "Modal" overrides global Esc and Ctrl+S.
        assert_eq!(map.resolve(&["Workspace", "Editor", "Modal"], Key::Escape, Mods::NONE), Some(&Action::CloseModal));
        assert_eq!(map.resolve(&["Workspace", "Editor", "Modal"], Key::Char('s'), Mods::CTRL), Some(&Action::SaveDialog));
        // Unbound keystroke returns None.
        assert_eq!(map.resolve(&["Workspace", "Editor"], Key::Char('z'), Mods::CTRL), None);
    }

    #[test]
    fn keymap_rebinding_and_unbind() {
        let mut map = Keymap::default();
        map.bind_global(Key::Char('s'), Mods::CTRL, Action::Save);
        assert_eq!(map.len(), 1);
        assert_eq!(map.resolve(&[], Key::Char('s'), Mods::CTRL), Some(&Action::Save));

        // Rebinding same (context, key, mods) replaces in place without growing len.
        map.bind("", Key::Char('s'), Mods::CTRL, Action::Format);
        assert_eq!(map.len(), 1);
        assert_eq!(map.resolve(&[], Key::Char('s'), Mods::CTRL), Some(&Action::Format));

        assert_eq!(map.unbind("", Key::Char('s'), Mods::CTRL), Some(Action::Format));
        assert_eq!(map.unbind("", Key::Char('s'), Mods::CTRL), None);
        assert!(map.is_empty());
        assert_eq!(map.len(), 0);
    }

    #[test]
    fn keymap_shortcut_for_respects_context_and_shadowing() {
        let mut map = Keymap::new();
        map.bind_global(Key::Char('s'), Mods::CTRL, Action::Save);
        map.bind_global(Key::Char('f'), Mods::CTRL, Action::FindInFiles);
        map.bind("Editor", Key::Char('f'), Mods::CTRL, Action::Find);
        map.bind("Modal", Key::Char('s'), Mods::CTRL, Action::SaveDialog);

        // Unshadowed global shortcut.
        assert_eq!(map.shortcut_for(&["Editor"], &Action::Save), Some(Keystroke::cmd(Key::Char('s'))));
        // Inner context shortcut.
        assert_eq!(map.shortcut_for(&["Editor"], &Action::Find), Some(Keystroke::cmd(Key::Char('f'))));
        // Global FindInFiles is shadowed by Editor's Ctrl+F -> Find.
        assert_eq!(map.shortcut_for(&["Editor"], &Action::FindInFiles), None);
        assert_eq!(map.shortcut_for(&[], &Action::FindInFiles), Some(Keystroke::cmd(Key::Char('f'))));
        // Modal shadows Ctrl+S -> Save.
        assert_eq!(map.shortcut_for(&["Editor", "Modal"], &Action::Save), None);
        assert_eq!(map.shortcut_for(&["Editor", "Modal"], &Action::SaveDialog), Some(Keystroke::cmd(Key::Char('s'))));
    }

    #[test]
    fn keystroke_constructors_hash_parse_and_display() {
        let strokes = [
            (Keystroke::key(Key::Escape), "Esc"),
            (Keystroke::cmd(Key::Char('s')), "Ctrl+S"),
            (Keystroke::cmd_shift(Key::Char('z')), "Ctrl+Shift+Z"),
            (Keystroke::shift(Key::Tab), "Shift+Tab"),
            (Keystroke::alt(Key::F(4)), "Alt+F4"),
        ];
        let mut set = HashSet::new();
        for (stroke, text) in strokes {
            assert_eq!(stroke.to_string(), text);
            assert_eq!(Keystroke::parse(text), Some(stroke));
            assert!(set.insert(stroke));
        }
        assert_eq!(set.len(), strokes.len());
        assert_eq!(Keystroke::parse("not-a-key"), None);
    }
}
