use crate::client_protocol::{
    self, Request, SolidLayer, SurfaceRequest, FORMAT_RGBA8888, MAX_CHUNK_LENGTH,
};
use crate::evdev::{EvdevInput, QUEUE_CAPACITY};
use crate::input_queue::InputQueue;
use crate::native_epoll::{Epoll, EpollError, Event, Interest, WaitTimeout};
use crate::native_fd::{self, FrameReceiver, ReceivedFrame};
use crate::surface_buffers::{BufferHandle, SurfaceBufferStore};
use crate::{
    Color, Compositor, Config, Error, FloatingWm, FramePacer, FrameReport, FramebufferInfo,
    FramebufferOutput, KmsOutput, Rect, WindowId, MAX_FRAMEBUFFER_PLANES, MAX_FRAME_PIXELS,
    MAX_LAYERS, MAX_OUTPUT_MEMORY_BYTES, MAX_TOTAL_PIXEL_MEMORY_BYTES, MAX_WINDOWS,
};
use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_CLIENTS: usize = 16;
const MAX_REQUESTS_PER_CLIENT_PER_FRAME: usize = 8;
const MAX_EPOLL_EVENTS: usize = MAX_CLIENTS + 1;
const LISTENER_TOKEN: u64 = 1;
const FIRST_CLIENT_TOKEN: u64 = 2;
const STATUS_REJECTED: u8 = 1;
const MAX_NATIVE_SURFACE_DATA: usize =
    native_fd::MAX_PAYLOAD_LEN - client_protocol::HEADER_LENGTH - 12;
const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;

static SHUTDOWN: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    fn signal(signal: i32, handler: usize) -> usize;
}

extern "C" fn request_shutdown(_: i32) {
    SHUTDOWN.store(true, Ordering::Relaxed);
}

pub fn probe_framebuffer(path: &Path) -> io::Result<FramebufferInfo> {
    FramebufferOutput::probe(path)
}

pub fn default_socket_path() -> io::Result<PathBuf> {
    if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        return Ok(PathBuf::from(runtime_dir).join("feather.sock"));
    }
    let uid = fs::metadata("/proc/self")?.uid();
    Ok(PathBuf::from(format!("/tmp/feather-{uid}.sock")))
}

/// A persistent connection that owns the windows and surfaces it creates.
///
/// The server removes those resources when this session is dropped.
pub struct ClientSession {
    stream: UnixStream,
}

impl ClientSession {
    pub fn connect(socket_path: &Path) -> io::Result<Self> {
        Ok(Self {
            stream: UnixStream::connect(socket_path)?,
        })
    }

    pub fn request(&mut self, request: Request) -> io::Result<()> {
        if matches!(
            &request,
            Request::Surface(_) | Request::DirectScanout { .. }
        ) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "use the dedicated upload or DMA-BUF method for this request",
            ));
        }
        self.send_request(request)
    }

    pub fn set(&mut self, layer: SolidLayer) -> io::Result<()> {
        self.request(Request::SetSolidLayer(layer))
    }

    pub fn remove(&mut self, id: u64) -> io::Result<()> {
        self.request(Request::RemoveLayer { id })
    }

    pub fn request_frame(&mut self) -> io::Result<()> {
        self.request(Request::RequestFrame)
    }

    pub fn flush(&mut self) -> io::Result<()> {
        self.request(Request::Flush)
    }

    pub fn upload(
        &mut self,
        id: u64,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> io::Result<()> {
        let expected = surface_byte_count(width, height)?;
        if rgba.len() != expected {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid RGBA surface size",
            ));
        }
        self.send_request(Request::Surface(SurfaceRequest::Begin {
            id,
            format: FORMAT_RGBA8888,
            x,
            y,
            width,
            height,
        }))?;
        for (index, chunk) in rgba.chunks(MAX_NATIVE_SURFACE_DATA).enumerate() {
            let offset = index
                .checked_mul(MAX_NATIVE_SURFACE_DATA)
                .and_then(|value| u32::try_from(value).ok())
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "surface offset overflow")
                })?;
            self.send_request(Request::Surface(SurfaceRequest::Chunk {
                id,
                offset,
                bytes: chunk.to_vec(),
            }))?;
        }
        self.send_request(Request::Surface(SurfaceRequest::Commit { id }))
    }

    fn send_request(&mut self, request: Request) -> io::Result<()> {
        let encoded = client_protocol::encode(request).map_err(io::Error::other)?;
        native_fd::send_with_fds(&self.stream, encoded.as_bytes(), &[])?;
        let mut status = [1u8];
        self.stream.read_exact(&mut status)?;
        if status[0] == 0 {
            Ok(())
        } else {
            Err(io::Error::other("Feather server rejected the request"))
        }
    }
}

pub fn client_request(socket_path: &Path, request: Request) -> io::Result<()> {
    ClientSession::connect(socket_path)?.request(request)
}

pub fn serve(framebuffer_path: &Path, socket_path: &Path) -> io::Result<()> {
    serve_framebuffer(framebuffer_path, socket_path, None)
}

/// Serves the compositor without opening or driving display hardware.
///
/// This no-op output is intended for headless and virtual-machine testing.
pub fn serve_headless(width: u32, height: u32, socket_path: &Path) -> io::Result<()> {
    install_shutdown_handlers()?;
    let line_length = width
        .checked_mul(4)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "row size overflow"))?;
    let output_info = FramebufferInfo {
        width,
        height,
        refresh_hz: 60,
        bits_per_pixel: 32,
        line_length,
        memory_bytes: 0,
        vsync_available: false,
    };
    eprintln!("WARNING: headless output discards frames and does not drive a display.");
    serve_with_output(
        HeadlessOutput,
        output_info,
        socket_path,
        "headless no-op",
        None,
    )
}

pub fn serve_input(
    framebuffer_path: &Path,
    socket_path: &Path,
    input_path: &Path,
) -> io::Result<()> {
    serve_framebuffer(framebuffer_path, socket_path, Some(input_path))
}

fn serve_framebuffer(
    framebuffer_path: &Path,
    socket_path: &Path,
    input_path: Option<&Path>,
) -> io::Result<()> {
    install_shutdown_handlers()?;
    let input = input_path.map(EvdevInput::open).transpose()?;
    let output = FramebufferOutput::open(framebuffer_path)?;
    let output_info = output.info();
    let input = prepare_input(input, output_info.width, output_info.height)?;
    serve_with_output(
        output,
        output_info,
        socket_path,
        &format!("fbdev {}", framebuffer_path.display()),
        input,
    )
}

pub fn serve_kms(device_path: &Path, socket_path: &Path) -> io::Result<()> {
    serve_kms_backend(device_path, socket_path, None)
}

pub fn serve_kms_input(
    device_path: &Path,
    socket_path: &Path,
    input_path: &Path,
) -> io::Result<()> {
    serve_kms_backend(device_path, socket_path, Some(input_path))
}

fn serve_kms_backend(
    device_path: &Path,
    socket_path: &Path,
    input_path: Option<&Path>,
) -> io::Result<()> {
    install_shutdown_handlers()?;
    let input = input_path.map(EvdevInput::open).transpose()?;
    let output = KmsOutput::open_with_budget(device_path, MAX_OUTPUT_MEMORY_BYTES)
        .map_err(io::Error::other)?;
    let (width, height) = output.dimensions();
    let output_info = FramebufferInfo {
        width,
        height,
        refresh_hz: output.refresh_hz(),
        bits_per_pixel: 32,
        line_length: width.saturating_mul(4),
        memory_bytes: output.memory_bytes() as u32,
        vsync_available: true,
    };
    let input = prepare_input(input, width, height)?;
    serve_with_output(
        output,
        output_info,
        socket_path,
        &format!("DRM/KMS {}", device_path.display()),
        input,
    )
}

fn prepare_input(
    input: Option<EvdevInput>,
    width: u32,
    height: u32,
) -> io::Result<Option<EvdevInput>> {
    input
        .map(|mut input| {
            input.set_bounds(width, height)?;
            Ok(input)
        })
        .transpose()
}

trait DisplayOutput {
    fn present(&mut self, frame: &FrameReport<'_>) -> io::Result<()>;
    /// Try direct scanout; `Ok(false)` means compositor fallback is needed.
    fn try_direct_scanout(
        &mut self,
        width: u32,
        height: u32,
        format: u32,
        planes: &[(std::os::fd::BorrowedFd<'_>, u32, u32, u64)],
    ) -> io::Result<bool>;
    /// Restore composited scanout after direct scanout ends.
    fn restore_composited(&mut self) -> io::Result<()>;
}

impl DisplayOutput for FramebufferOutput {
    fn present(&mut self, frame: &FrameReport<'_>) -> io::Result<()> {
        FramebufferOutput::present(self, frame)
    }
    fn try_direct_scanout(
        &mut self,
        _width: u32,
        _height: u32,
        _format: u32,
        _planes: &[(BorrowedFd<'_>, u32, u32, u64)],
    ) -> io::Result<bool> {
        Ok(false)
    }
    fn restore_composited(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl DisplayOutput for KmsOutput {
    fn present(&mut self, frame: &FrameReport<'_>) -> io::Result<()> {
        self.present_rgba8888(frame.pixels)
            .map_err(io::Error::other)
    }
    fn try_direct_scanout(
        &mut self,
        width: u32,
        height: u32,
        format: u32,
        planes: &[(BorrowedFd<'_>, u32, u32, u64)],
    ) -> io::Result<bool> {
        self.commit_fullscreen_direct_scanout(width, height, format, planes)
            .map_err(io::Error::other)
    }
    fn restore_composited(&mut self) -> io::Result<()> {
        self.restore_composited_scanout().map_err(io::Error::other)
    }
}

struct HeadlessOutput;

impl DisplayOutput for HeadlessOutput {
    fn present(&mut self, _frame: &FrameReport<'_>) -> io::Result<()> {
        Ok(())
    }
    fn try_direct_scanout(
        &mut self,
        _width: u32,
        _height: u32,
        _format: u32,
        _planes: &[(BorrowedFd<'_>, u32, u32, u64)],
    ) -> io::Result<bool> {
        Ok(false)
    }
    fn restore_composited(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn serve_with_output(
    mut output: impl DisplayOutput,
    output_info: FramebufferInfo,
    socket_path: &Path,
    output_name: &str,
    mut input: Option<EvdevInput>,
) -> io::Result<()> {
    let frame_bytes = u64::from(output_info.width)
        .checked_mul(u64::from(output_info.height))
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "frame size overflow"))?;
    if frame_bytes + u64::from(output_info.memory_bytes) > MAX_TOTAL_PIXEL_MEMORY_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "frame and scanout buffers exceed Feather's combined pixel-memory budget",
        ));
    }
    let config = Config {
        width: output_info.width,
        height: output_info.height,
        refresh_hz: output_info.refresh_hz,
        max_damage_rects: 64,
        max_layers: MAX_LAYERS.min(MAX_WINDOWS * 2),
    };
    let mut compositor = Compositor::new(config, Color::rgb(14, 17, 22))
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let mut wm = FloatingWm::new(config.width, config.height, MAX_WINDOWS)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let surface_budget = usize::try_from(
        MAX_TOTAL_PIXEL_MEMORY_BYTES - frame_bytes - u64::from(output_info.memory_bytes),
    )
    .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "surface budget overflow"))?;
    let mut surface_buffers = SurfaceBufferStore::new(surface_budget, MAX_WINDOWS);
    let mut clients = ClientServer::bind(socket_path)?;
    let mut pacer = FramePacer::new(config.refresh_hz)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;

    if let Some(frame) = compositor.render() {
        output.present(&frame)?;
    }

    eprintln!(
        "Feather serving {}x{} at {} bpp via {} (socket {})",
        output_info.width,
        output_info.height,
        output_info.bits_per_pixel,
        output_name,
        socket_path.display()
    );

    while !SHUTDOWN.load(Ordering::Relaxed) {
        if let Some(input) = &mut input {
            let mut queue = InputQueue::<QUEUE_CAPACITY>::new();
            input.poll_events(&mut queue)?;
            let mut scene_changed = false;
            while let Some(event) = queue.pop() {
                scene_changed |= wm.handle_input(event).map_err(io::Error::other)?;
            }
            if scene_changed {
                wm.compose(&mut compositor).map_err(io::Error::other)?;
            }
        }
        clients.poll_with_timeout(
            WaitTimeout::After(pacer.period()),
            &mut output,
            &mut wm,
            &mut compositor,
            &mut surface_buffers,
        )?;
        if clients.is_direct_scanout_active {
            // Direct scanout is active; skip composited present this frame.
            clients.restore_needed = true;
        } else if clients.restore_needed {
            // Restore composited scanout before next composited present.
            if let Err(e) = output.restore_composited() {
                eprintln!("WARN: restore failed: {}", e);
            }
            clients.restore_needed = false;
            if let Some(frame) = compositor.render_with_surfaces(&surface_buffers) {
                output.present(&frame)?;
            }
        } else if let Some(frame) = compositor.render_with_surfaces(&surface_buffers) {
            output.present(&frame)?;
        }
        let _timing = pacer.wait_for_next_frame();
    }
    Ok(())
}

pub fn client_upload(
    socket_path: &Path,
    id: u64,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> io::Result<()> {
    ClientSession::connect(socket_path)?.upload(id, x, y, width, height, rgba)
}

fn surface_byte_count(width: u32, height: u32) -> io::Result<usize> {
    let pixels = u64::from(width)
        .checked_mul(u64::from(height))
        .filter(|pixels| *pixels != 0 && *pixels <= MAX_FRAME_PIXELS)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid surface dimensions"))?;
    usize::try_from(pixels * 4)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "surface size overflow"))
}

fn install_shutdown_handlers() -> io::Result<()> {
    SHUTDOWN.store(false, Ordering::Relaxed);
    for signal_number in [SIGINT, SIGTERM] {
        let previous = unsafe { signal(signal_number, request_shutdown as *const () as usize) };
        if previous == usize::MAX {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

struct ClientServer {
    listener: UnixListener,
    path: PathBuf,
    epoll: Epoll,
    events: [Event; MAX_EPOLL_EVENTS],
    next_client_token: u64,
    connections: Vec<ClientConnection>,
    /// Whether a direct scanout was successfully committed last frame.
    is_direct_scanout_active: bool,
    /// True if we need to restore composited scanout before next present.
    restore_needed: bool,
}

impl ClientServer {
    fn bind(path: &Path) -> io::Result<Self> {
        let listener = UnixListener::bind(path)?;
        if let Err(error) = fs::set_permissions(path, fs::Permissions::from_mode(0o600)) {
            drop(listener);
            let _ = fs::remove_file(path);
            return Err(error);
        }
        listener.set_nonblocking(true)?;
        let epoll = Epoll::new().map_err(epoll_error)?;
        epoll
            .register(listener.as_fd(), Interest::READABLE, LISTENER_TOKEN)
            .map_err(epoll_error)?;
        Ok(Self {
            listener,
            path: path.to_owned(),
            epoll,
            events: [Event::default(); MAX_EPOLL_EVENTS],
            next_client_token: FIRST_CLIENT_TOKEN,
            connections: Vec::with_capacity(MAX_CLIENTS),
            is_direct_scanout_active: false,
            restore_needed: false,
        })
    }

    #[cfg(test)]
    fn poll(
        &mut self,
        output: &mut impl DisplayOutput,
        wm: &mut FloatingWm,
        compositor: &mut Compositor,
        surface_buffers: &mut SurfaceBufferStore,
    ) -> io::Result<()> {
        self.poll_with_timeout(
            WaitTimeout::NonBlocking,
            output,
            wm,
            compositor,
            surface_buffers,
        )
    }

    fn poll_with_timeout(
        &mut self,
        mut timeout: WaitTimeout,
        output: &mut impl DisplayOutput,
        wm: &mut FloatingWm,
        compositor: &mut Compositor,
        surface_buffers: &mut SurfaceBufferStore,
    ) -> io::Result<()> {
        loop {
            let ready = self
                .epoll
                .wait(&mut self.events, timeout)
                .map_err(epoll_error)?;
            if ready == 0 {
                break;
            }
            let mut accepted_connections = false;
            for event_index in 0..ready {
                let token = self.events[event_index].user_data();
                if token == LISTENER_TOKEN {
                    self.accept_connections()?;
                    accepted_connections = true;
                    continue;
                }
                let Some(connection_index) = self
                    .connections
                    .iter()
                    .position(|connection| connection.token == token)
                else {
                    continue;
                };
                let mut closed = false;
                for _ in 0..MAX_REQUESTS_PER_CLIENT_PER_FRAME {
                    match self.connections[connection_index].receive_frame() {
                        Ok(Some(frame)) => {
                            let request = match client_protocol::decode(&frame.payload) {
                                Ok(request) => request,
                                Err(_) => {
                                    closed = true;
                                    break;
                                }
                            };
                            let status = if frame.fds.is_empty() {
                                apply_request(
                                    request,
                                    &mut self.connections[connection_index].layers,
                                    wm,
                                    compositor,
                                    surface_buffers,
                                )
                            } else {
                                // FD transport: route DirectScanout to direct scanout path
                                match &request {
                                    Request::DirectScanout {
                                        width,
                                        height,
                                        format,
                                        planes,
                                    } => {
                                        if frame.fds.is_empty() || planes.len() != frame.fds.len() {
                                            STATUS_REJECTED
                                        } else {
                                            // Stack-allocated buffer, zero heap allocation.
                                            let mut plane_fds: [std::mem::MaybeUninit<(
                                                BorrowedFd<'_>,
                                                u32,
                                                u32,
                                                u64,
                                            )>;
                                                MAX_FRAMEBUFFER_PLANES] = const {
                                                [const { std::mem::MaybeUninit::uninit() }; _]
                                            };
                                            for (i, (p, fd)) in
                                                planes.iter().zip(frame.fds.iter()).enumerate()
                                            {
                                                plane_fds[i].write((
                                                    fd.as_fd(),
                                                    p.stride,
                                                    p.offset,
                                                    p.modifier,
                                                ));
                                            }
                                            // SAFETY: planes.len() == frame.fds.len() <= MAX_FRAMEBUFFER_PLANES
                                            // and we wrote exactly planes.len() entries above.
                                            let plane_fds_view: &[(
                                                BorrowedFd<'_>,
                                                u32,
                                                u32,
                                                u64,
                                            )] = unsafe {
                                                core::slice::from_raw_parts(
                                                    plane_fds.as_ptr().cast(),
                                                    planes.len(),
                                                )
                                            };
                                            match output.try_direct_scanout(
                                                *width,
                                                *height,
                                                *format,
                                                plane_fds_view,
                                            ) {
                                                Ok(true) => {
                                                    self.is_direct_scanout_active = true;
                                                    self.restore_needed = false;
                                                    0
                                                }
                                                Ok(false) => {
                                                    if self.is_direct_scanout_active
                                                        && self.restore_needed
                                                    {
                                                        if let Err(e) = output.restore_composited()
                                                        {
                                                            eprintln!(
                                                                "WARN: restore failed: {}",
                                                                e
                                                            );
                                                        }
                                                    }
                                                    self.is_direct_scanout_active = false;
                                                    self.restore_needed = false;
                                                    STATUS_REJECTED
                                                }
                                                Err(_) => {
                                                    if self.is_direct_scanout_active
                                                        && self.restore_needed
                                                    {
                                                        let _ = output.restore_composited();
                                                    }
                                                    self.is_direct_scanout_active = false;
                                                    self.restore_needed = false;
                                                    STATUS_REJECTED
                                                }
                                            }
                                        }
                                    }
                                    _ => STATUS_REJECTED,
                                }
                            };
                            if let Err(error) = self.connections[connection_index].reply(status) {
                                if error.kind() != io::ErrorKind::WouldBlock
                                    && error.kind() != io::ErrorKind::BrokenPipe
                                {
                                    return Err(error);
                                }
                                closed = true;
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(_) => {
                            closed = true;
                            break;
                        }
                    }
                }
                if closed {
                    let connection = self.connections.swap_remove(connection_index);
                    self.epoll
                        .remove(connection.stream.as_fd())
                        .map_err(epoll_error)?;
                    cleanup_connection(connection, wm, compositor, surface_buffers);
                }
            }
            if !accepted_connections {
                break;
            }
            timeout = WaitTimeout::NonBlocking;
        }
        Ok(())
    }

    fn accept_connections(&mut self) -> io::Result<()> {
        loop {
            match self.listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(true)?;
                    if self.connections.len() == MAX_CLIENTS {
                        let _ = stream.write_all(&[STATUS_REJECTED]);
                    } else {
                        let token = self.next_client_token;
                        self.next_client_token = self
                            .next_client_token
                            .checked_add(1)
                            .ok_or_else(|| io::Error::other("client token space exhausted"))?;
                        self.epoll
                            .register(
                                stream.as_fd(),
                                Interest::READABLE | Interest::READ_CLOSED,
                                token,
                            )
                            .map_err(epoll_error)?;
                        self.connections.push(ClientConnection::new(stream, token));
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for ClientServer {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

struct ClientConnection {
    token: u64,
    stream: UnixStream,
    receiver: FrameReceiver,
    layers: Vec<ClientLayer>,
}

impl ClientConnection {
    fn new(stream: UnixStream, token: u64) -> Self {
        Self {
            token,
            stream,
            receiver: FrameReceiver::new(),
            layers: Vec::with_capacity(MAX_WINDOWS),
        }
    }

    fn receive_frame(&mut self) -> io::Result<Option<ReceivedFrame>> {
        self.receiver.try_receive(&self.stream)
    }

    fn reply(&mut self, status: u8) -> io::Result<()> {
        self.stream.write_all(&[status])
    }
}

fn epoll_error(error: EpollError) -> io::Error {
    io::Error::other(error)
}

fn apply_request(
    request: Request,
    client_layers: &mut Vec<ClientLayer>,
    wm: &mut FloatingWm,
    compositor: &mut Compositor,
    surface_buffers: &mut SurfaceBufferStore,
) -> u8 {
    let changes_scene = matches!(
        &request,
        Request::SetSolidLayer(_) | Request::RemoveLayer { .. } | Request::Surface(_)
    );
    let result = match request {
        Request::SetSolidLayer(layer) => {
            apply_solid_layer(layer, wm, client_layers, surface_buffers)
        }
        Request::RemoveLayer { id } => {
            if let Some(index) = client_layers.iter().position(|layer| layer.id == id) {
                let layer = client_layers.swap_remove(index);
                if let Some(window_id) = layer.window_id {
                    wm.close_window(window_id);
                }
                if let Some(handle) = layer.committed {
                    surface_buffers.remove(handle);
                }
                if let Some(pending) = layer.pending {
                    surface_buffers.remove(pending.handle);
                }
            }
            Ok(())
        }
        Request::RequestFrame => {
            compositor.request_full_redraw();
            Ok(())
        }
        Request::Flush => {
            compositor.request_full_redraw();
            Ok(())
        }
        Request::Surface(surface) => {
            apply_surface_request(surface, client_layers, wm, surface_buffers)
        }
        Request::DirectScanout { .. } => Err(Error::InvalidConfig(
            "DMA-BUF direct scanout requires descriptor transport",
        )),
    };

    if result.is_err() {
        return 1;
    }
    if changes_scene && wm.compose(compositor).is_err() {
        return 1;
    }
    0
}

fn apply_solid_layer(
    layer: SolidLayer,
    wm: &mut FloatingWm,
    client_layers: &mut Vec<ClientLayer>,
    surface_buffers: &mut SurfaceBufferStore,
) -> Result<(), Error> {
    let rect = Rect::new(layer.x, layer.y, layer.width, layer.height);
    let color = Color {
        r: layer.color[0],
        g: layer.color[1],
        b: layer.color[2],
        a: layer.color[3],
    };
    if let Some(existing) = client_layers.iter_mut().find(|entry| entry.id == layer.id) {
        let Some(window_id) = existing.window_id else {
            return Err(Error::InvalidConfig("surface upload is pending"));
        };
        wm.focus_window(window_id)?;
        wm.update_window(window_id, rect, color)?;
        if let Some(handle) = existing.committed.take() {
            surface_buffers.remove(handle);
        }
        if let Some(pending) = existing.pending.take() {
            surface_buffers.remove(pending.handle);
        }
        Ok(())
    } else {
        if client_layers.len() == MAX_WINDOWS {
            return Err(Error::WindowLimitReached);
        }
        let window_id = wm.create_window(rect, color)?;
        client_layers.push(ClientLayer {
            id: layer.id,
            window_id: Some(window_id),
            committed: None,
            pending: None,
        });
        Ok(())
    }
}

#[derive(Debug)]
struct PendingSurface {
    handle: BufferHandle,
    total_bytes: usize,
    received_bytes: usize,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

#[derive(Debug)]
struct ClientLayer {
    id: u64,
    window_id: Option<WindowId>,
    committed: Option<BufferHandle>,
    pending: Option<PendingSurface>,
}

fn apply_surface_request(
    request: SurfaceRequest,
    layers: &mut Vec<ClientLayer>,
    wm: &mut FloatingWm,
    buffers: &mut SurfaceBufferStore,
) -> Result<(), Error> {
    match request {
        SurfaceRequest::Begin {
            id,
            format,
            x,
            y,
            width,
            height,
        } => {
            if format != FORMAT_RGBA8888 {
                return Err(Error::InvalidConfig("unsupported surface pixel format"));
            }
            let pixel_count = u64::from(width)
                .checked_mul(u64::from(height))
                .ok_or(Error::InvalidConfig("surface dimensions overflow"))?;
            if width == 0 || height == 0 || pixel_count > MAX_FRAME_PIXELS {
                return Err(Error::InvalidConfig("surface dimensions are out of range"));
            }
            let total_bytes = usize::try_from(
                pixel_count
                    .checked_mul(4)
                    .ok_or(Error::InvalidConfig("surface byte size overflow"))?,
            )
            .map_err(|_| Error::InvalidConfig("surface byte size overflow"))?;
            let index = layers.iter().position(|layer| layer.id == id);
            if index.is_none() && layers.len() == MAX_WINDOWS {
                return Err(Error::WindowLimitReached);
            }
            if index.is_some_and(|index| layers[index].pending.is_some()) {
                return Err(Error::InvalidConfig("surface upload already pending"));
            }
            let handle = buffers
                .add(width, height, 4)
                .map_err(|_| Error::InvalidConfig("surface buffer budget exceeded"))?;
            let pending = PendingSurface {
                handle,
                total_bytes,
                received_bytes: 0,
                x,
                y,
                width,
                height,
            };
            if let Some(index) = index {
                layers[index].pending = Some(pending);
            } else {
                layers.push(ClientLayer {
                    id,
                    window_id: None,
                    committed: None,
                    pending: Some(pending),
                });
            }
            Ok(())
        }
        SurfaceRequest::Chunk { id, offset, bytes } => {
            if bytes.is_empty() || bytes.len() > MAX_CHUNK_LENGTH {
                return Err(Error::InvalidConfig("surface chunk size is invalid"));
            }
            let layer = layers
                .iter_mut()
                .find(|layer| layer.id == id)
                .ok_or(Error::InvalidConfig("surface upload not found"))?;
            let pending = layer
                .pending
                .as_mut()
                .ok_or(Error::InvalidConfig("surface upload not pending"))?;
            let start = usize::try_from(offset)
                .map_err(|_| Error::InvalidConfig("surface offset overflow"))?;
            let end = start
                .checked_add(bytes.len())
                .ok_or(Error::InvalidConfig("surface chunk offset overflow"))?;
            if start != pending.received_bytes || end > pending.total_bytes {
                return Err(Error::InvalidConfig(
                    "surface chunk is out of sequence or bounds",
                ));
            }
            let destination = buffers
                .get_mut(pending.handle)
                .ok_or(Error::InvalidConfig("surface buffer unavailable"))?
                .pixels_mut();
            destination[start..end].copy_from_slice(&bytes);
            pending.received_bytes = end;
            Ok(())
        }
        SurfaceRequest::Commit { id } => {
            let index = layers
                .iter()
                .position(|layer| layer.id == id)
                .ok_or(Error::InvalidConfig("surface upload not found"))?;
            let pending = layers[index]
                .pending
                .as_ref()
                .ok_or(Error::InvalidConfig("surface upload not pending"))?;
            if pending.received_bytes != pending.total_bytes {
                return Err(Error::InvalidConfig("surface upload is incomplete"));
            }
            let window_id = if let Some(window_id) = layers[index].window_id {
                wm.focus_window(window_id)?;
                wm.set_window_surface(window_id, Some(pending.handle))?;
                window_id
            } else {
                let window_id = wm.create_window(
                    Rect::new(pending.x, pending.y, pending.width, pending.height),
                    Color::BLACK,
                )?;
                wm.set_window_surface(window_id, Some(pending.handle))?;
                window_id
            };
            let pending = layers[index].pending.take().expect("checked above");
            layers[index].window_id = Some(window_id);
            if let Some(old) = layers[index].committed.replace(pending.handle) {
                buffers.remove(old);
            }
            Ok(())
        }
    }
}

fn cleanup_connection(
    connection: ClientConnection,
    wm: &mut FloatingWm,
    compositor: &mut Compositor,
    buffers: &mut SurfaceBufferStore,
) {
    let mut changed = false;
    for layer in connection.layers {
        if let Some(window_id) = layer.window_id {
            changed |= wm.close_window(window_id);
        }
        if let Some(handle) = layer.committed {
            buffers.remove(handle);
        }
        if let Some(pending) = layer.pending {
            buffers.remove(pending.handle);
        }
    }
    if changed {
        let _ = wm.compose(compositor);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn client_layer_requests_create_focus_and_remove_floating_windows() {
        let mut wm = FloatingWm::new(64, 48, 4).unwrap();
        let mut compositor = Compositor::new(
            Config {
                width: 64,
                height: 48,
                refresh_hz: 60,
                max_damage_rects: 8,
                max_layers: 8,
            },
            Color::BLACK,
        )
        .unwrap();
        let mut layers = Vec::with_capacity(MAX_WINDOWS);
        let mut buffers = SurfaceBufferStore::new(1024, MAX_WINDOWS);

        assert_eq!(
            apply_request(
                Request::SetSolidLayer(SolidLayer {
                    id: 8,
                    x: 2,
                    y: 3,
                    width: 20,
                    height: 20,
                    color: [10, 20, 30, 255],
                }),
                &mut layers,
                &mut wm,
                &mut compositor,
                &mut buffers,
            ),
            0
        );
        assert_eq!(wm.windows().len(), 1);
        assert!(compositor.render().is_some());

        assert_eq!(
            apply_request(
                Request::RemoveLayer { id: 8 },
                &mut layers,
                &mut wm,
                &mut compositor,
                &mut buffers,
            ),
            0
        );
        assert!(wm.windows().is_empty());
        assert!(compositor.render().is_some());
    }

    #[test]
    fn unix_socket_client_frame_reaches_window_manager_and_compositor() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = PathBuf::from(format!(".feather-test-{}-{nonce}.sock", std::process::id()));
        let mut server = ClientServer::bind(&path).unwrap();
        let mut client = UnixStream::connect(&path).unwrap();
        let request = Request::SetSolidLayer(SolidLayer {
            id: 21,
            x: 4,
            y: 5,
            width: 18,
            height: 20,
            color: [30, 60, 90, 255],
        });
        let encoded = client_protocol::encode(request).unwrap();
        native_fd::send_with_fds(&client, encoded.as_bytes(), &[]).unwrap();

        let mut wm = FloatingWm::new(64, 48, 4).unwrap();
        let config = Config {
            width: 64,
            height: 48,
            refresh_hz: 60,
            max_damage_rects: 8,
            max_layers: 8,
        };
        let mut compositor = Compositor::new(config, Color::BLACK).unwrap();
        server
            .poll(
                &mut HeadlessOutput,
                &mut wm,
                &mut compositor,
                &mut SurfaceBufferStore::new(1024, MAX_WINDOWS),
            )
            .unwrap();

        let mut status = [1u8];
        client.read_exact(&mut status).unwrap();
        assert_eq!(status, [0]);
        assert_eq!(wm.windows().len(), 1);
        assert!(compositor.render().unwrap().full_redraw);

        drop(server);
        assert!(!path.exists());
    }

    #[test]
    fn flush_requests_a_presentable_frame() {
        let mut wm = FloatingWm::new(8, 6, 2).unwrap();
        let mut compositor = Compositor::new(
            Config {
                width: 8,
                height: 6,
                refresh_hz: 60,
                max_damage_rects: 4,
                max_layers: 4,
            },
            Color::BLACK,
        )
        .unwrap();
        compositor.render().unwrap();
        let mut layers = Vec::with_capacity(MAX_WINDOWS);
        let mut buffers = SurfaceBufferStore::new(0, MAX_WINDOWS);

        assert_eq!(
            apply_request(
                Request::Flush,
                &mut layers,
                &mut wm,
                &mut compositor,
                &mut buffers,
            ),
            0
        );
        let report = compositor.render().unwrap();
        assert!(report.full_redraw);
    }

    #[test]
    fn chunked_surface_upload_commits_pixels_and_disconnect_releases_budget() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = PathBuf::from(format!(
            ".feather-surface-{}-{nonce}.sock",
            std::process::id()
        ));
        let mut server = ClientServer::bind(&path).unwrap();
        let mut client = UnixStream::connect(&path).unwrap();
        let mut wm = FloatingWm::new(128, 128, 4).unwrap();
        let config = Config {
            width: 128,
            height: 128,
            refresh_hz: 60,
            max_damage_rects: 8,
            max_layers: 8,
        };
        let mut compositor = Compositor::new(config, Color::BLACK).unwrap();
        let mut buffers = SurfaceBufferStore::new(64 * 80 * 4, MAX_WINDOWS);
        let rgba = [210u8, 40, 70, 255].repeat(64 * 80);

        let mut submit = |request| {
            let encoded = client_protocol::encode(request).unwrap();
            native_fd::send_with_fds(&client, encoded.as_bytes(), &[]).unwrap();
            server
                .poll(&mut HeadlessOutput, &mut wm, &mut compositor, &mut buffers)
                .unwrap();
            let mut status = [1u8];
            client.read_exact(&mut status).unwrap();
            status[0]
        };
        assert_eq!(
            submit(Request::Surface(SurfaceRequest::Begin {
                id: 33,
                format: FORMAT_RGBA8888,
                x: 2,
                y: 2,
                width: 64,
                height: 80,
            })),
            0
        );
        assert_eq!(
            submit(Request::Surface(SurfaceRequest::Chunk {
                id: 33,
                offset: 1,
                bytes: vec![99],
            })),
            1
        );
        assert_eq!(
            submit(Request::Surface(SurfaceRequest::Commit { id: 33 })),
            1
        );
        for (index, chunk) in rgba.chunks(MAX_NATIVE_SURFACE_DATA).enumerate() {
            assert_eq!(
                submit(Request::Surface(SurfaceRequest::Chunk {
                    id: 33,
                    offset: (index * MAX_NATIVE_SURFACE_DATA) as u32,
                    bytes: chunk.to_vec(),
                })),
                0
            );
        }
        assert_eq!(
            submit(Request::Surface(SurfaceRequest::Commit { id: 33 })),
            0
        );
        drop(submit);
        assert_eq!(wm.windows().len(), 1);
        let rendered_pixel = {
            let report = compositor.render_with_surfaces(&buffers).unwrap();
            report.pixels[28 * 128 + 5]
        };
        assert_eq!(rendered_pixel, Color::rgb(210, 40, 70));

        drop(client);
        server
            .poll(&mut HeadlessOutput, &mut wm, &mut compositor, &mut buffers)
            .unwrap();
        assert!(wm.windows().is_empty());
        assert_eq!(buffers.used_bytes(), 0);
        drop(server);
        assert!(!path.exists());
    }

    #[test]
    fn client_session_keeps_pixel_window_until_disconnect() {
        enum Command {
            Inspect(mpsc::Sender<(usize, usize, Color)>),
            Stop,
        }

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = PathBuf::from(format!(
            ".feather-session-{}-{nonce}.sock",
            std::process::id()
        ));
        let server_path = path.clone();
        let (command_tx, command_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut server = ClientServer::bind(&server_path).unwrap();
            let mut wm = FloatingWm::new(64, 64, 4).unwrap();
            let config = Config {
                width: 64,
                height: 64,
                refresh_hz: 60,
                max_damage_rects: 8,
                max_layers: 8,
            };
            let mut compositor = Compositor::new(config, Color::BLACK).unwrap();
            let mut buffers = SurfaceBufferStore::new(64 * 64 * 4, MAX_WINDOWS);
            let mut latest_frame = vec![Color::BLACK; 64 * 64];
            if let Some(frame) = compositor.render_with_surfaces(&buffers) {
                latest_frame.copy_from_slice(frame.pixels);
            }
            ready_tx.send(()).unwrap();

            loop {
                server
                    .poll(&mut HeadlessOutput, &mut wm, &mut compositor, &mut buffers)
                    .unwrap();
                if let Some(frame) = compositor.render_with_surfaces(&buffers) {
                    latest_frame.copy_from_slice(frame.pixels);
                }
                match command_rx.recv_timeout(Duration::from_millis(1)) {
                    Ok(Command::Inspect(reply)) => {
                        server
                            .poll(&mut HeadlessOutput, &mut wm, &mut compositor, &mut buffers)
                            .unwrap();
                        if let Some(frame) = compositor.render_with_surfaces(&buffers) {
                            latest_frame.copy_from_slice(frame.pixels);
                        }
                        reply
                            .send((
                                wm.windows().len(),
                                buffers.used_bytes(),
                                latest_frame[28 * 64 + 5],
                            ))
                            .unwrap();
                    }
                    Ok(Command::Stop) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });
        ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let mut session = ClientSession::connect(&path).unwrap();
        session
            .set(SolidLayer {
                id: 21,
                x: 4,
                y: 5,
                width: 18,
                height: 20,
                color: [30, 60, 90, 255],
            })
            .unwrap();
        session.request_frame().unwrap();
        session.flush().unwrap();
        session.remove(21).unwrap();

        let pixel = [210u8, 40, 70, 255];
        session
            .upload(33, 2, 2, 32, 32, &pixel.repeat(32 * 32))
            .unwrap();

        let inspect = || {
            let (reply_tx, reply_rx) = mpsc::channel();
            command_tx.send(Command::Inspect(reply_tx)).unwrap();
            reply_rx.recv_timeout(Duration::from_secs(2)).unwrap()
        };
        let (window_count, used_bytes, rendered_pixel) = inspect();
        assert_eq!(window_count, 1);
        assert_eq!(used_bytes, 32 * 32 * 4);
        assert_eq!(rendered_pixel, Color::rgb(210, 40, 70));

        drop(session);
        let (window_count, used_bytes, rendered_pixel) = inspect();
        assert_eq!(window_count, 0);
        assert_eq!(used_bytes, 0);
        assert_eq!(rendered_pixel, Color::BLACK);

        command_tx.send(Command::Stop).unwrap();
        worker.join().unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn surfaces_enforce_dimensions_and_global_buffer_budget() {
        let mut wm = FloatingWm::new(16, 16, 2).unwrap();
        let mut compositor = Compositor::new(
            Config {
                width: 16,
                height: 16,
                refresh_hz: 60,
                max_damage_rects: 4,
                max_layers: 4,
            },
            Color::BLACK,
        )
        .unwrap();
        let mut layers = Vec::new();
        let mut buffers = SurfaceBufferStore::new(4, 1);
        for (id, width, height) in [(1, 0, 1), (2, 2, 2)] {
            assert_eq!(
                apply_request(
                    Request::Surface(SurfaceRequest::Begin {
                        id,
                        format: FORMAT_RGBA8888,
                        x: 0,
                        y: 0,
                        width,
                        height,
                    }),
                    &mut layers,
                    &mut wm,
                    &mut compositor,
                    &mut buffers,
                ),
                1
            );
        }
        assert_eq!(buffers.buffer_count(), 0);
        assert!(wm.windows().is_empty());
    }
}
