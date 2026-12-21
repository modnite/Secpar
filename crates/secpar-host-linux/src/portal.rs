//! One consented RemoteDesktop session supplies both screen capture and input.
use crate::pointer::{pick_cursor_mode, CursorMode};
use ashpd::desktop::{
    remote_desktop::{DeviceType, RemoteDesktop, SelectDevicesOptions},
    screencast::{self, Screencast, SelectSourcesOptions, SourceType},
    PersistMode, Session,
};
use std::{
    os::fd::{AsRawFd, OwnedFd},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

/// Host › Picture › Advanced › Draw cursor into the video, read when a screen-sharing session opens.
/// Off (the default) sends the pointer apart where the compositor can (`CursorMode::Metadata`).
pub static POINTER_IN_PICTURE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub struct Portal {
    pub node_id: u32,
    /// Compositor logical dimensions, also used for absolute input coordinates.
    pub width: u32,
    pub height: u32,
    pub restore_token: Option<String>,
    /// Whether the compositor paints the real pointer into the frames.
    pub cursor: CursorMode,
    /// Where the pointer is and what it looks like, from the frames' metadata (`CursorMode::Metadata`).
    pub pointer: Arc<crate::pwscreen::Hub>,
    pub(crate) remote: RemoteDesktop,
    pub(crate) session: Arc<Session<RemoteDesktop>>,
    remote_fd: OwnedFd,
    closed: AtomicBool,
    runtime: tokio::runtime::Handle,
}
impl Portal {
    pub async fn open(restore_token: Option<&str>) -> Result<Arc<Self>, String> {
        let remote = RemoteDesktop::new().await.map_err(|_| {
            "KDE's remote desktop portal is unavailable. Check xdg-desktop-portal-kde."
        })?;
        let cast = Screencast::new()
            .await
            .map_err(|_| "The screen sharing portal is unavailable.")?;
        let session = remote
            .create_session(Default::default())
            .await
            .map_err(|_| "Could not create the desktop sharing session.")?;
        let result = async {
            let mut options = SelectDevicesOptions::default()
                .set_devices(DeviceType::Keyboard | DeviceType::Pointer);
            // Persistence belongs to SelectDevices for a combined remote-desktop session.
            if remote.version() >= 2 {
                options = options
                    .set_persist_mode(PersistMode::ExplicitlyRevoked)
                    .set_restore_token(restore_token);
            }
            remote
                .select_devices(&session, options)
                .await
                .map_err(|_| "Could not request keyboard and pointer access.")?
                .response()
                .map_err(|_| "Keyboard and pointer access was cancelled.")?;
            // The pointer goes apart from the frames when the compositor can say where it is and what it
            // looks like: clients then draw it themselves, the host's shape or their own arrow. Otherwise
            // the frames carry the real pointer, and last the client draws one at the position we track.
            let offered = cast.available_cursor_modes().await.unwrap_or_default();
            let mode = pick_cursor_mode(
                offered.contains(screencast::CursorMode::Embedded),
                // a portal that does not say anything honours Hidden
                offered.is_empty() || offered.contains(screencast::CursorMode::Hidden),
                offered.contains(screencast::CursorMode::Metadata),
                std::env::var("SECPAR_CURSOR").ok().as_deref().or(
                    POINTER_IN_PICTURE.load(std::sync::atomic::Ordering::Relaxed).then_some("embedded"),
                ),
            );
            eprintln!("secpar: portal: pointer {mode:?} (offered {offered:?})");
            // Where the desktop offers it (KDE Plasma 6), the owner may also pick a virtual screen:
            // one that exists only for this stream, for a laptop with its lid shut or an extra screen.
            let mut sources = ashpd::enumflags2::BitFlags::from(SourceType::Monitor);
            if cast.available_source_types().await.is_ok_and(|t| t.contains(SourceType::Virtual)) {
                sources |= SourceType::Virtual;
            }
            cast.select_sources(
                &session,
                SelectSourcesOptions::default()
                    .set_sources(sources)
                    .set_multiple(false)
                    .set_cursor_mode(match mode {
                        CursorMode::Embedded => screencast::CursorMode::Embedded,
                        CursorMode::Hidden => screencast::CursorMode::Hidden,
                        CursorMode::Metadata => screencast::CursorMode::Metadata,
                    }),
            )
            .await
            .map_err(|_| "Could not request a monitor.")?
            .response()
            .map_err(|_| "Monitor selection was cancelled.")?;
            let selected = remote
                .start(&session, None, Default::default())
                .await
                .map_err(|_| "Could not start desktop sharing.")?
                .response()
                .map_err(|_| "Desktop sharing was cancelled or denied.")?;
            if !selected.devices().contains(DeviceType::Keyboard)
                || !selected.devices().contains(DeviceType::Pointer)
            {
                return Err(
                    "Allow both keyboard and pointer control in the desktop sharing dialog.",
                );
            }
            let stream = selected
                .streams()
                .first()
                .ok_or("No monitor was selected.")?;
            let (w, h) = stream
                .size()
                .filter(|(w, h)| *w > 0 && *h > 0)
                .ok_or("The portal did not report the selected monitor's logical size.")?;
            let node = stream.pipe_wire_node_id();
            let token = selected.restore_token().map(str::to_owned);
            let fd = cast
                .open_pipe_wire_remote(&session, Default::default())
                .await
                .map_err(|_| "Could not open the selected PipeWire stream.")?;
            Ok((node, w as u32, h as u32, token, fd, mode))
        }
        .await;
        match result {
            Ok((node_id, width, height, restore_token, remote_fd, cursor)) => Ok(Arc::new(Self {
                node_id,
                width,
                height,
                restore_token,
                cursor,
                pointer: Arc::default(),
                remote,
                session: Arc::new(session),
                remote_fd,
                closed: AtomicBool::new(false),
                runtime: tokio::runtime::Handle::current(),
            })),
            Err(error) => {
                let _ = session.close().await;
                Err(error.into())
            }
        }
    }
    /// A PipeWire connection of its own to this session's screen, for a stream we run ourselves
    /// (`pwscreen`). The portal's first connection belongs to `pipewiresrc`, which shares it among its
    /// elements; a second client on the same socket breaks both. Blocks; call it off the async threads.
    pub fn open_remote(&self) -> Result<OwnedFd, String> {
        let session = self.session.clone();
        let runtime = self.runtime.clone();
        // A thread of its own: `block_on` must not run inside the runtime's context.
        std::thread::scope(|s| {
            s.spawn(move || {
                runtime.block_on(async move {
                    let cast = Screencast::new().await.map_err(|e| format!("screen sharing portal: {e}"))?;
                    cast.open_pipe_wire_remote(&session, Default::default()).await.map_err(|e| format!("PipeWire connection: {e}"))
                })
            })
            .join()
            .unwrap_or_else(|_| Err("PipeWire connection: the portal call stopped".into()))
        })
    }
    pub fn fd(&self) -> i32 {
        self.remote_fd.as_raw_fd()
    }
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
    pub async fn close(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            let _ = self.session.close().await;
        }
    }
}
impl Drop for Portal {
    fn drop(&mut self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            let session = self.session.clone();
            self.runtime.spawn(async move {
                let _ = session.close().await;
            });
        }
    }
}
