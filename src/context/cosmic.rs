//! The focused window on COSMIC.
//!
//! A background thread keeps one Wayland connection open and follows the window
//! list, so asking for the focused window never waits for the compositor.

use std::collections::HashMap;
use std::ffi::OsString;
use std::hash::Hash;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use wayland_client::backend::ObjectId;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, event_created_child};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1::{self as ext_handle, ExtForeignToplevelHandleV1},
    ext_foreign_toplevel_list_v1::{self as ext_list, ExtForeignToplevelListV1},
};

use super::AppContext;
use protocol::toplevel_info::{
    zcosmic_toplevel_handle_v1::{self as cosmic_handle, State, ZcosmicToplevelHandleV1},
    zcosmic_toplevel_info_v1::{self as cosmic_info, ZcosmicToplevelInfoV1},
};

/// Client code generated from the files in `protocols/`.
#[allow(
    clippy::all,
    clippy::pedantic,
    dead_code,
    non_camel_case_types,
    non_upper_case_globals,
    unused_imports,
    unused_unsafe,
    unused_variables
)]
mod protocol {
    pub mod workspace {
        use wayland_client;
        use wayland_client::protocol::*;

        pub mod __interfaces {
            use wayland_client::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("./protocols/cosmic-workspace-stub.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_client_code!("./protocols/cosmic-workspace-stub.xml");
    }

    pub mod toplevel_info {
        use super::workspace::*;
        use wayland_client;
        use wayland_client::protocol::*;
        use wayland_protocols::ext::foreign_toplevel_list::v1::client::*;
        use wayland_protocols::ext::workspace::v1::client::*;

        pub mod __interfaces {
            use super::super::workspace::__interfaces::*;
            use wayland_client::protocol::__interfaces::*;
            use wayland_protocols::ext::foreign_toplevel_list::v1::client::__interfaces::*;
            use wayland_protocols::ext::workspace::v1::client::__interfaces::*;
            wayland_scanner::generate_interfaces!(
                "./protocols/cosmic-toplevel-info-unstable-v1.xml"
            );
        }
        use self::__interfaces::*;

        wayland_scanner::generate_client_code!("./protocols/cosmic-toplevel-info-unstable-v1.xml");
    }
}

/// Pause before connecting again.
const RECONNECT_PAUSE: Duration = Duration::from_secs(3);

// ─── Bookkeeping ─────────────────────────────────────────────────────

#[derive(Debug, Clone, Default)]
struct Window {
    app_id: String,
    title: String,
    is_focused: bool,
}

#[derive(Debug, Default)]
struct Tracked {
    current: Window,
    /// Includes changes the compositor has not marked as complete yet.
    pending: Window,
}

/// The open windows. Changes count only once the compositor says that a set is
/// complete, so there is no moment with two focused windows, or none, while the
/// focus moves between open windows.
#[derive(Debug)]
struct Windows<K>(HashMap<K, Tracked>);

impl<K: Eq + Hash> Windows<K> {
    fn open(&mut self, key: K) {
        self.0.insert(key, Tracked::default());
    }

    /// Note a change that is not complete yet.
    fn change(&mut self, key: &K, change: impl FnOnce(&mut Window)) {
        if let Some(window) = self.0.get_mut(key) {
            change(&mut window.pending);
        }
    }

    /// The app id and title of one window are complete.
    fn apply_names(&mut self, key: &K) {
        if let Some(window) = self.0.get_mut(key) {
            window.current = Window {
                is_focused: window.current.is_focused,
                ..window.pending.clone()
            };
        }
    }

    /// Until the next window is announced as focused, the app is unknown.
    fn close(&mut self, key: &K) {
        self.0.remove(key);
    }

    /// The changes to all windows are complete.
    fn apply_all(&mut self) {
        for window in self.0.values_mut() {
            window.current = window.pending.clone();
        }
    }

    /// The focused window, or unknown if there is not exactly one.
    fn focused(&self) -> AppContext {
        let mut focused = self.0.values().filter(|window| window.current.is_focused);
        let (Some(window), None) = (focused.next(), focused.next()) else {
            return AppContext::unknown();
        };
        let Window { app_id, title, .. } = window.current.clone();
        if app_id.is_empty() {
            return AppContext {
                window_title: title,
                ..AppContext::unknown()
            };
        }
        AppContext {
            executable: app_id.to_lowercase(),
            app_name: app_id,
            window_title: title,
        }
    }
}

/// Whether a window with this `state` array is the focused one.
fn is_activated(state: &[u8]) -> bool {
    state
        .as_chunks::<4>()
        .0
        .contains(&(State::Activated as u32).to_ne_bytes())
}

// ─── Watcher ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Status {
    /// Not connected, or the first window list is not complete.
    Connecting,
    /// The compositor does not offer the two protocols.
    Unsupported,
    Listening,
}

struct Shared {
    status: Status,
    windows: Windows<ObjectId>,
}

struct Monitor {
    shared: Mutex<Shared>,
    status_changed: Condvar,
}

impl Monitor {
    fn new() -> Self {
        Self {
            shared: Mutex::new(Shared {
                status: Status::Connecting,
                windows: Windows(HashMap::new()),
            }),
            status_changed: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_status(&self, status: Status) {
        self.lock().status = status;
        self.status_changed.notify_all();
    }

    /// Forget everything the lost connection said.
    fn reset(&self) {
        let mut shared = self.lock();
        shared.status = Status::Connecting;
        shared.windows.0.clear();
    }
}

/// Follows the focused window from a background thread.
pub struct FocusWatcher(Arc<Monitor>);

impl FocusWatcher {
    pub fn start() -> Self {
        let monitor = Arc::new(Monitor::new());
        let watched = Arc::clone(&monitor);
        let thread = std::thread::Builder::new()
            .name("focus-watcher".to_string())
            .spawn(move || {
                watch(&watched, std::iter::repeat_with(open_socket), || {
                    std::thread::sleep(RECONNECT_PAUSE);
                });
            });
        if let Err(e) = thread {
            tracing::warn!("The focused app cannot be followed: {e}");
        }
        Self(monitor)
    }

    /// The focused window as last announced; unknown without a connection.
    /// `None` if this compositor cannot tell.
    pub fn focused(&self) -> Option<AppContext> {
        let shared = self.0.lock();
        match shared.status {
            Status::Unsupported => None,
            Status::Connecting => Some(AppContext::unknown()),
            Status::Listening => Some(shared.windows.focused()),
        }
    }

    /// Wait until the window list is known, for a command that asks right after
    /// the start.
    pub fn wait_until_ready(&self, timeout: Duration) {
        drop(
            self.0
                .status_changed
                .wait_timeout_while(self.0.lock(), timeout, |shared| {
                    shared.status == Status::Connecting
                }),
        );
    }
}

#[cfg(test)]
impl FocusWatcher {
    /// A watcher without a thread, for the tests of its users.
    pub(super) fn in_status(status: Status) -> Self {
        let monitor = Monitor::new();
        monitor.set_status(status);
        Self(Arc::new(monitor))
    }
}

/// Follow one connection after the other, with a pause after each. `connections`
/// has no end outside tests.
fn watch(
    monitor: &Arc<Monitor>,
    connections: impl Iterator<Item = std::io::Result<UnixStream>>,
    pause: impl Fn(),
) {
    for socket in connections {
        let ended = socket
            .map_err(Into::into)
            .and_then(|socket| listen(socket, monitor));
        if let Err(e) = ended {
            tracing::debug!("No connection to the compositor's window list: {e}");
        }
        monitor.reset();
        pause();
    }
}

/// Connect to the compositor of this session.
fn open_socket() -> std::io::Result<UnixStream> {
    connect_to(
        Path::new(&std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default()),
        std::env::var_os("WAYLAND_DISPLAY"),
    )
}

/// Connect to `display`, by default `wayland-0`. `wtype` and `wl-copy` choose
/// the compositor in the same way.
fn connect_to(runtime_dir: &Path, display: Option<OsString>) -> std::io::Result<UnixStream> {
    UnixStream::connect(runtime_dir.join(display.unwrap_or_else(|| "wayland-0".into())))
}

/// Follow the window list until the connection or the list ends.
fn listen(
    socket: UnixStream,
    monitor: &Arc<Monitor>,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let connection = Connection::from_socket(socket)?;
    let mut queue = connection.new_event_queue();
    connection.display().get_registry(&queue.handle(), ());
    let mut listener = Listener {
        monitor: Arc::clone(monitor),
        list_name: None,
        info_name: None,
        info: None,
        handles: HashMap::new(),
        is_finished: false,
    };
    queue.roundtrip(&mut listener)?;
    if listener.info.is_none() {
        tracing::info!("This compositor does not announce the focused window");
        monitor.set_status(Status::Unsupported);
    }
    while !listener.is_finished {
        queue.blocking_dispatch(&mut listener)?;
    }
    Ok(())
}

/// Receives the events of one connection.
struct Listener {
    monitor: Arc<Monitor>,
    /// The registry's number for each of the two protocols.
    list_name: Option<u32>,
    info_name: Option<u32>,
    info: Option<ZcosmicToplevelInfoV1>,
    /// The COSMIC half of each open window.
    handles: HashMap<ObjectId, ZcosmicToplevelHandleV1>,
    is_finished: bool,
}

impl Dispatch<WlRegistry, ()> for Listener {
    fn event(
        listener: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };
        if interface == ExtForeignToplevelListV1::interface().name {
            listener.list_name = Some(name);
        } else if interface == ZcosmicToplevelInfoV1::interface().name && version >= 2 {
            listener.info_name = Some(name);
        }
        if let (Some(list), Some(info), None) =
            (listener.list_name, listener.info_name, &listener.info)
        {
            listener.info = Some(registry.bind(info, 2, queue, ()));
            registry.bind::<ExtForeignToplevelListV1, _, _>(list, 1, queue, ());
        }
    }
}

impl Dispatch<ExtForeignToplevelListV1, ()> for Listener {
    fn event(
        listener: &mut Self,
        _: &ExtForeignToplevelListV1,
        event: ext_list::Event,
        (): &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        match event {
            ext_list::Event::Toplevel { toplevel } => {
                listener.monitor.lock().windows.open(toplevel.id());
                if let Some(info) = &listener.info {
                    let handle = info.get_cosmic_toplevel(&toplevel, queue, toplevel.id());
                    listener.handles.insert(toplevel.id(), handle);
                }
            }
            ext_list::Event::Finished => listener.is_finished = true,
            _ => {}
        }
    }

    event_created_child!(Listener, ExtForeignToplevelListV1, [
        ext_list::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for Listener {
    fn event(
        listener: &mut Self,
        toplevel: &ExtForeignToplevelHandleV1,
        event: ext_handle::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let key = toplevel.id();
        let windows = &mut listener.monitor.lock().windows;
        match event {
            ext_handle::Event::AppId { app_id } => {
                windows.change(&key, |window| window.app_id = app_id);
            }
            ext_handle::Event::Title { title } => {
                windows.change(&key, |window| window.title = title);
            }
            ext_handle::Event::Done => windows.apply_names(&key),
            ext_handle::Event::Closed => {
                windows.close(&key);
                if let Some(handle) = listener.handles.remove(&key) {
                    handle.destroy();
                }
                toplevel.destroy();
            }
            _ => {}
        }
    }
}

impl Dispatch<ZcosmicToplevelInfoV1, ()> for Listener {
    fn event(
        listener: &mut Self,
        _: &ZcosmicToplevelInfoV1,
        event: cosmic_info::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let cosmic_info::Event::Done = event {
            listener.monitor.lock().windows.apply_all();
            listener.monitor.set_status(Status::Listening);
        }
    }

    // Sent only to clients of version 1.
    event_created_child!(Listener, ZcosmicToplevelInfoV1, [
        cosmic_info::EVT_TOPLEVEL_OPCODE => (ZcosmicToplevelHandleV1, ObjectId::null()),
    ]);
}

/// The data is the id of the same window in the `ext` list.
impl Dispatch<ZcosmicToplevelHandleV1, ObjectId> for Listener {
    fn event(
        listener: &mut Self,
        _: &ZcosmicToplevelHandleV1,
        event: cosmic_handle::Event,
        key: &ObjectId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let cosmic_handle::Event::State { state } = event {
            let is_focused = is_activated(&state);
            let windows = &mut listener.monitor.lock().windows;
            windows.change(key, |window| window.is_focused = is_focused);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    const GHOSTTY: &str = "com.mitchellh.ghostty";
    const EDITOR: &str = "com.system76.CosmicEdit";

    /// Ghostty (1) focused, the editor (2) not.
    fn two_windows() -> Windows<u32> {
        let mut windows = Windows(HashMap::new());
        for (key, app_id) in [(1, GHOSTTY), (2, EDITOR)] {
            windows.open(key);
            windows.change(&key, |window| {
                window.app_id = app_id.to_string();
                window.title = format!("title {key}");
            });
            windows.apply_names(&key);
        }
        focus(&mut windows, 1, true);
        windows.apply_all();
        windows
    }

    fn focus(windows: &mut Windows<u32>, key: u32, is_focused: bool) {
        windows.change(&key, |window| window.is_focused = is_focused);
    }

    fn app(windows: &Windows<u32>) -> String {
        windows.focused().app_name
    }

    #[test]
    fn the_focused_window_has_its_app_and_title() {
        let context = two_windows().focused();
        assert_eq!(context.app_name, GHOSTTY);
        assert_eq!(context.executable, GHOSTTY);
        assert_eq!(context.window_title, "title 1");
    }

    #[test]
    fn a_focus_move_shows_only_when_it_is_complete() {
        for order in [[(1, false), (2, true)], [(2, true), (1, false)]] {
            let mut windows = two_windows();
            for (key, is_focused) in order {
                focus(&mut windows, key, is_focused);
                assert_eq!(app(&windows), GHOSTTY);
                // Names of a window say nothing about the focus.
                windows.apply_names(&key);
                assert_eq!(app(&windows), GHOSTTY);
            }
            windows.apply_all();
            assert_eq!(app(&windows), EDITOR);
        }
    }

    #[test]
    fn a_closed_window_is_replaced_by_the_next_focused_one() {
        let mut windows = two_windows();
        windows.close(&1);
        assert_eq!(app(&windows), "unknown");
        focus(&mut windows, 2, true);
        windows.apply_all();
        assert_eq!(app(&windows), EDITOR);
        assert_eq!(windows.0.len(), 1);
    }

    #[test]
    fn a_closed_window_without_a_successor_is_unknown_at_once() {
        let mut windows = two_windows();
        windows.close(&1);
        for _ in 0..2 {
            let context = windows.focused();
            assert_eq!(context.app_name, "unknown");
            assert_eq!(context.window_title, "");
            windows.apply_all();
        }
    }

    #[test]
    fn a_new_title_and_app_id_show_when_they_are_complete() {
        let mut windows = two_windows();
        windows.change(&1, |window| {
            window.title = "new".to_string();
            window.app_id = "foot".to_string();
        });
        let context = windows.focused();
        assert_eq!(context.app_name, GHOSTTY);
        assert_eq!(context.window_title, "title 1");
        windows.apply_names(&1);
        let context = windows.focused();
        assert_eq!(context.app_name, "foot");
        assert_eq!(context.window_title, "new");
    }

    #[test]
    fn a_window_opened_later_can_take_the_focus() {
        let mut windows = two_windows();
        windows.open(3);
        windows.change(&3, |window| window.app_id = "google-chrome".to_string());
        windows.apply_names(&3);
        focus(&mut windows, 1, false);
        focus(&mut windows, 3, true);
        assert_eq!(app(&windows), GHOSTTY);
        windows.apply_all();
        assert_eq!(app(&windows), "google-chrome");
    }

    #[test]
    fn no_or_several_focused_windows_and_no_app_id_are_unknown() {
        let mut windows = two_windows();
        focus(&mut windows, 2, true);
        windows.apply_all();
        assert_eq!(app(&windows), "unknown");
        focus(&mut windows, 1, false);
        focus(&mut windows, 2, false);
        windows.apply_all();
        assert_eq!(app(&windows), "unknown");

        focus(&mut windows, 1, true);
        windows.change(&1, |window| window.app_id = String::new());
        windows.apply_all();
        let context = windows.focused();
        assert_eq!(context.app_name, "unknown");
        assert_eq!(context.executable, "");
        assert_eq!(context.window_title, "title 1");
    }

    #[test]
    fn an_event_for_an_unknown_window_is_ignored() {
        let mut windows = two_windows();
        focus(&mut windows, 9, true);
        windows.close(&9);
        windows.apply_all();
        assert_eq!(app(&windows), GHOSTTY);
    }

    #[test]
    fn only_the_activated_state_means_focused() {
        let state = |values: &[u32]| -> Vec<u8> {
            values
                .iter()
                .flat_map(|value| value.to_ne_bytes())
                .collect()
        };
        assert!(is_activated(&state(&[2])));
        assert!(is_activated(&state(&[0, 2])));
        assert!(!is_activated(&state(&[0, 1, 3, 4])));
        assert!(!is_activated(&[]));
    }

    #[test]
    fn only_the_named_socket_or_wayland_0_is_used() {
        use std::os::unix::net::UnixListener;

        let dir = tempfile::tempdir().expect("tempdir");
        assert!(connect_to(dir.path(), None).is_err());
        assert!(connect_to(dir.path(), Some("wayland-1".into())).is_err());
        let path = dir.path().join("wayland-1");
        let _named = UnixListener::bind(&path).expect("socket");
        assert!(connect_to(dir.path(), Some("wayland-1".into())).is_ok());
        assert!(connect_to(Path::new("/nonexistent"), Some(path.into())).is_ok());
        // This one can belong to a nested or second compositor.
        assert!(connect_to(dir.path(), None).is_err());

        let _default = UnixListener::bind(dir.path().join("wayland-0")).expect("socket");
        assert!(connect_to(dir.path(), None).is_ok());
        assert!(connect_to(dir.path(), Some("wayland-2".into())).is_err());
    }

    // The tests below speak the wire format to `listen`. They check the event
    // handling here, not what a real compositor sends.

    const LIST: u32 = 0xff00_0000;

    /// The compositor's end of a connection.
    struct Peer(UnixStream);

    impl Peer {
        fn send(&mut self, object: u32, opcode: u32, body: &[u8]) {
            let size = u32::try_from(body.len() + 8).expect("small");
            let mut message = [object, size << 16 | opcode].map(u32::to_ne_bytes).concat();
            message.extend(body);
            self.0.write_all(&message).expect("send");
        }

        /// The next request with this opcode for this object, as its body.
        fn request(&mut self, object: u32, opcode: u32) -> Vec<u8> {
            loop {
                let mut header = [0; 8];
                self.0.read_exact(&mut header).expect("request");
                let size = word(&header, 1) >> 16;
                let mut body = vec![0; size as usize - 8];
                self.0.read_exact(&mut body).expect("body");
                if (word(&header, 0), word(&header, 1) & 0xffff) == (object, opcode) {
                    return body;
                }
            }
        }

        fn global(&mut self, registry: u32, name: u32, interface: &str, version: u32) {
            let mut body = name.to_ne_bytes().to_vec();
            body.extend(string(interface));
            body.extend(version.to_ne_bytes());
            self.send(registry, 0, &body);
        }
    }

    fn word(bytes: &[u8], index: usize) -> u32 {
        let bytes = &bytes[index * 4..index * 4 + 4];
        u32::from_ne_bytes(bytes.try_into().expect("four bytes"))
    }

    fn last_word(bytes: &[u8]) -> u32 {
        word(bytes, bytes.len() / 4 - 1)
    }

    fn string(text: &str) -> Vec<u8> {
        let mut bytes = u32::try_from(text.len() + 1)
            .expect("small")
            .to_ne_bytes()
            .to_vec();
        bytes.extend(text.as_bytes());
        bytes.push(0);
        bytes.resize(bytes.len().next_multiple_of(4), 0);
        bytes
    }

    /// A running `listen` whose registry has `globals`; the peer is at the end
    /// of the first round trip.
    fn connect(
        globals: &[(&str, u32)],
    ) -> (Peer, u32, FocusWatcher, std::thread::JoinHandle<bool>) {
        let (client, server) = UnixStream::pair().expect("sockets");
        let watcher = FocusWatcher(Arc::new(Monitor::new()));
        let monitor = Arc::clone(&watcher.0);
        let thread = std::thread::spawn(move || listen(client, &monitor).is_ok());
        let (peer, registry) = handshake(server, globals);
        (peer, registry, watcher, thread)
    }

    /// Answer the first round trip of a client. Returns its registry too.
    fn handshake(server: UnixStream, globals: &[(&str, u32)]) -> (Peer, u32) {
        server
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("timeout");
        let mut peer = Peer(server);
        let registry = last_word(&peer.request(1, 1));
        let callback = last_word(&peer.request(1, 0));
        for (name, (interface, version)) in (1..).zip(globals) {
            peer.global(registry, name, interface, *version);
        }
        peer.send(callback, 0, &0_u32.to_ne_bytes());
        (peer, registry)
    }

    /// Announce one window of `app`, which has the focus.
    fn announce(peer: &mut Peer, registry: u32, app: &str) {
        let info = last_word(&peer.request(registry, 0));
        let list = last_word(&peer.request(registry, 0));
        peer.send(list, 0, &LIST.to_ne_bytes());
        peer.send(LIST, 3, &string(app));
        peer.send(LIST, 1, &[]);
        let handle = word(&peer.request(info, 1), 0);
        // An array: its length in bytes, then the state "activated".
        peer.send(handle, 8, &[4_u32, 2].map(u32::to_ne_bytes).concat());
        peer.send(info, 2, &[]);
    }

    const BOTH: [(&str, u32); 2] = [
        ("ext_foreign_toplevel_list_v1", 1),
        ("zcosmic_toplevel_info_v1", 3),
    ];

    #[test]
    fn a_compositor_without_both_protocols_is_unsupported_until_it_has_them() {
        for globals in [
            &BOTH[..1],
            &BOTH[1..],
            &[BOTH[0], ("zcosmic_toplevel_info_v1", 1)],
        ] {
            let (peer, _, watcher, thread) = connect(globals);
            watcher.wait_until_ready(Duration::from_secs(10));
            assert!(watcher.focused().is_none());
            drop(peer);
            assert!(!thread.join().expect("no panic"));
        }

        let (mut peer, registry, watcher, _) = connect(&BOTH[..1]);
        watcher.wait_until_ready(Duration::from_secs(10));
        peer.global(registry, 7, BOTH[1].0, 2);
        let info = peer.request(registry, 0);
        assert_eq!(word(&info, 0), 7);
        let list = peer.request(registry, 0);
        assert_eq!(word(&list, 0), 1);
    }

    #[test]
    fn the_events_of_a_window_become_the_focused_app() {
        let (mut peer, registry, watcher, thread) = connect(&BOTH);
        let info = peer.request(registry, 0);
        // The last two words are the version and the new object.
        assert_eq!(word(&info, info.len() / 4 - 2), 2);
        let info = last_word(&info);
        let list = last_word(&peer.request(registry, 0));

        peer.send(list, 0, &LIST.to_ne_bytes());
        peer.send(LIST, 2, &string("a title"));
        peer.send(LIST, 3, &string(GHOSTTY));
        peer.send(LIST, 1, &[]);
        let request = peer.request(info, 1);
        assert_eq!(word(&request, 1), LIST);
        let handle = word(&request, 0);
        assert_eq!(watcher.focused().expect("supported").app_name, "unknown");
        let state = [4_u32, 2].map(u32::to_ne_bytes).concat();
        peer.send(handle, 8, &state);
        peer.send(info, 2, &[]);
        watcher.wait_until_ready(Duration::from_secs(10));
        let context = watcher.focused().expect("supported");
        assert_eq!(context.app_name, GHOSTTY);
        assert_eq!(context.window_title, "a title");

        // Both handles of a closed window are destroyed, the extension first.
        peer.send(LIST, 0, &[]);
        peer.request(handle, 0);
        peer.request(LIST, 0);

        // The compositor goes away.
        drop(peer);
        assert!(!thread.join().expect("no panic"));
    }

    #[test]
    fn a_lost_connection_leaves_the_app_unknown() {
        let watcher = FocusWatcher(Arc::new(Monitor::new()));
        let (client, server) = UnixStream::pair().expect("sockets");
        drop(server);
        assert!(listen(client, &watcher.0).is_err());
        assert_eq!(watcher.focused().expect("supported").app_name, "unknown");

        watcher.0.set_status(Status::Listening);
        watcher.0.reset();
        assert_eq!(watcher.focused().expect("supported").app_name, "unknown");
        assert_eq!(watcher.0.lock().status, Status::Connecting);
    }

    #[test]
    fn the_watcher_forgets_pauses_and_connects_again() {
        let (first, first_server) = UnixStream::pair().expect("sockets");
        let (second, second_server) = UnixStream::pair().expect("sockets");
        let refused = Err(std::io::ErrorKind::ConnectionRefused.into());
        let watcher = FocusWatcher(Arc::new(Monitor::new()));
        let monitor = Arc::clone(&watcher.0);
        let steps = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&steps);
        let thread = std::thread::spawn(move || {
            let note = |step| log.lock().expect("not poisoned").push(step);
            let connections = [Ok(first), refused, Ok(second)]
                .into_iter()
                .inspect(|_| note("connect"));
            let paused = FocusWatcher(Arc::clone(&monitor));
            watch(&monitor, connections, || {
                note("pause");
                assert_eq!(paused.focused().expect("supported").app_name, "unknown");
                assert!(paused.0.lock().windows.0.is_empty());
            });
        });

        for (server, app) in [(first_server, GHOSTTY), (second_server, EDITOR)] {
            let (mut peer, registry) = handshake(server, &BOTH);
            announce(&mut peer, registry, app);
            watcher.wait_until_ready(Duration::from_secs(10));
            assert_eq!(watcher.focused().expect("supported").app_name, app);
        }
        thread.join().expect("no panic");
        assert_eq!(
            *steps.lock().expect("not poisoned"),
            ["connect", "pause"].repeat(3)
        );
    }
}
