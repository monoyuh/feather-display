use feather::client_protocol::{Request, SolidLayer};
use feather::{
    client_request, client_upload, default_socket_path, probe_framebuffer, serve, serve_headless,
    serve_input, serve_kms, serve_kms_input, ClientSession, Color, Compositor, Config, FloatingWm,
    FramePacer, Rect, MAX_FRAME_PIXELS,
};
use std::error::Error;
use std::fs::File;
use std::io::{BufRead, Read};
use std::path::PathBuf;
use std::str::FromStr;

/// Resolved output backend for automatic selection.
/// Only KMS and FBDEV provide real display output; Headless is testing-only.
#[derive(Debug, Clone)]
enum OutputBackend {
    /// KMS DRM master — best available, takes over a live CRTC.
    Kms { device: PathBuf, socket: PathBuf },
    /// FBDEV (fbdev) — legacy framebuffer device.
    Fbdev { device: PathBuf, socket: PathBuf },
    /// Headless — bounded compositor that discards every presented frame.
    Headless {
        width: u32,
        height: u32,
        socket: PathBuf,
    },
}

impl OutputBackend {
    /// Select the best available backend.
    ///
    /// Priority: KMS (`/dev/dri/card0`) > FBDEV (`/dev/fb0`) > error
    /// suggesting `--serve-headless`.  Headless is NOT attempted here;
    /// it is only available via the explicit `--serve-headless` flag.
    fn auto_select() -> Result<Self, Box<dyn Error>> {
        let kms = PathBuf::from("/dev/dri/card0");
        if kms.exists() {
            return Ok(Self::Kms {
                device: kms,
                socket: default_socket_path()?,
            });
        }

        let fb = PathBuf::from("/dev/fb0");
        if fb.exists() {
            return Ok(Self::Fbdev {
                device: fb,
                socket: default_socket_path()?,
            });
        }

        Err(Box::from(format!(
            "no usable backend: KMS {} and FBDEV {} unavailable (use --serve-headless for testing)",
            kms.display(),
            fb.display()
        )))
    }

    /// Execute the selected backend.
    fn execute(self) -> Result<(), Box<dyn Error>> {
        match self {
            Self::Kms { device, socket } => {
                eprintln!(
                    "WARNING: KMS takes over a live CRTC and display mode. Feather attempts \
                     restoration on normal shutdown/Ctrl-C, but does not manage VTs or recover \
                     from hotplug/forced termination."
                );
                serve_kms(&device, &socket)?;
                Ok(())
            }
            Self::Fbdev { device, socket } => {
                serve(&device, &socket)?;
                Ok(())
            }
            Self::Headless {
                width,
                height,
                socket,
            } => {
                eprintln!("WARNING: headless output discards frames and does not drive a display.");
                serve_headless(width, height, &socket)?;
                Ok(())
            }
        }
    }
}

fn main() {
    if let Err(error) = run() {
        eprintln!("feather: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--headless-demo") => {
            let frames = args
                .next()
                .map(|value| value.parse::<u32>())
                .transpose()?
                .unwrap_or(120);
            if args.next().is_some() || frames == 0 {
                return Err("usage: feather --headless-demo [positive-frame-count]".into());
            }
            run_headless_demo(frames)
        }
        Some("--probe-output") => {
            let path = args
                .next()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/dev/fb0"));
            if args.next().is_some() {
                return Err("usage: feather --probe-output [framebuffer-device]".into());
            }
            let info = probe_framebuffer(&path)?;
            println!(
                "{}: {}x{} {} bpp, stride={} bytes, mapped={} bytes, vsync={}",
                path.display(),
                info.width,
                info.height,
                info.bits_per_pixel,
                info.line_length,
                info.memory_bytes,
                info.vsync_available
            );
            Ok(())
        }
        Some("--serve") => {
            let framebuffer = args
                .next()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/dev/fb0"));
            let socket = match args.next() {
                Some(path) => PathBuf::from(path),
                None => default_socket_path()?,
            };
            if args.next().is_some() {
                return Err("usage: feather --serve [framebuffer-device] [socket-path]".into());
            }
            OutputBackend::Fbdev {
                device: framebuffer,
                socket,
            }
            .execute()
        }
        Some("--serve-headless") => {
            let width = args
                .next()
                .ok_or("usage: feather --serve-headless WIDTH HEIGHT [socket-path]")?
                .parse::<u32>()?;
            let height = args
                .next()
                .ok_or("usage: feather --serve-headless WIDTH HEIGHT [socket-path]")?
                .parse::<u32>()?;
            let socket = match args.next() {
                Some(path) => PathBuf::from(path),
                None => default_socket_path()?,
            };
            if args.next().is_some() {
                return Err("usage: feather --serve-headless WIDTH HEIGHT [socket-path]".into());
            }
            OutputBackend::Headless {
                width,
                height,
                socket,
            }
            .execute()
        }
        Some("--serve-input") => {
            let input = PathBuf::from(args.next().ok_or(
                "usage: feather --serve-input /dev/input/eventN [framebuffer-device] [socket-path]",
            )?);
            let framebuffer = args
                .next()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/dev/fb0"));
            let socket = match args.next() {
                Some(path) => PathBuf::from(path),
                None => default_socket_path()?,
            };
            if args.next().is_some() {
                return Err("usage: feather --serve-input /dev/input/eventN [framebuffer-device] [socket-path]".into());
            }
            eprintln!(
                "WARNING: evdev input is read without an exclusive grab; another session may receive the same events."
            );
            serve_input(&framebuffer, &socket, &input)?;
            Ok(())
        }
        Some("--serve-kms") => {
            let device = PathBuf::from(
                args.next()
                    .ok_or("usage: feather --serve-kms /dev/dri/cardN [socket-path]")?,
            );
            let socket = match args.next() {
                Some(path) => PathBuf::from(path),
                None => default_socket_path()?,
            };
            if args.next().is_some() {
                return Err("usage: feather --serve-kms /dev/dri/cardN [socket-path]".into());
            }
            eprintln!(
                "WARNING: KMS takes over a live CRTC and display mode. Feather attempts \
                 restoration on normal shutdown/Ctrl-C, but does not manage VTs or recover \
                 from hotplug/forced termination."
            );
            serve_kms(&device, &socket)?;
            Ok(())
        }
        Some("--serve-kms-input") => {
            let input = PathBuf::from(args.next().ok_or(
                "usage: feather --serve-kms-input /dev/input/eventN /dev/dri/cardN [socket-path]",
            )?);
            let device = PathBuf::from(args.next().ok_or(
                "usage: feather --serve-kms-input /dev/input/eventN /dev/dri/cardN [socket-path]",
            )?);
            let socket = match args.next() {
                Some(path) => PathBuf::from(path),
                None => default_socket_path()?,
            };
            if args.next().is_some() {
                return Err(
                    "usage: feather --serve-kms-input /dev/input/eventN /dev/dri/cardN [socket-path]"
                        .into(),
                );
            }
            eprintln!(
                "WARNING: KMS takes over a live CRTC; evdev input is read without an exclusive grab."
            );
            serve_kms_input(&device, &socket, &input)?;
            Ok(())
        }
        Some("--client") => {
            let socket = PathBuf::from(
                args.next()
                    .ok_or("usage: feather --client SOCKET set|remove|frame|flush [arguments]")?,
            );
            let request = parse_client_request(&args.collect::<Vec<_>>())?;
            client_request(&socket, request)?;
            println!("request accepted");
            Ok(())
        }
        Some("--client-session") => {
            let socket = PathBuf::from(
                args.next()
                    .ok_or("usage: feather --client-session SOCKET")?,
            );
            if args.next().is_some() {
                return Err("usage: feather --client-session SOCKET".into());
            }
            let mut session = ClientSession::connect(&socket)?;
            eprintln!(
                "connected to Feather; enter set/remove/surface/frame/flush commands, or quit"
            );
            run_client_session(&mut session)
        }
        Some("--client-surface") => {
            let socket = PathBuf::from(
                args.next()
                    .ok_or("usage: feather --client-surface SOCKET ID X Y W H RGBA_FILE")?,
            );
            let id = args.next().ok_or("missing surface id")?.parse::<u64>()?;
            let x = args.next().ok_or("missing x")?.parse::<u32>()?;
            let y = args.next().ok_or("missing y")?.parse::<u32>()?;
            let width = args.next().ok_or("missing width")?.parse::<u32>()?;
            let height = args.next().ok_or("missing height")?.parse::<u32>()?;
            let path = PathBuf::from(args.next().ok_or("missing RGBA file")?);
            if args.next().is_some() {
                return Err("usage: feather --client-surface SOCKET ID X Y W H RGBA_FILE".into());
            }
            let rgba = load_rgba_file(&path, width, height)?;
            client_upload(&socket, id, x, y, width, height, &rgba)?;
            println!("surface accepted");
            Ok(())
        }
        None => OutputBackend::auto_select()?.execute(),
        Some("--help") => {
            println!(
                "Feather display-server prototype\n\
                 Usage:\n\
                   feather [options]\n\
                   feather --probe-output [framebuffer-device]\n\
                   feather --serve [framebuffer-device] [socket-path]\n\
                   feather --serve-headless WIDTH HEIGHT [socket-path]\n\
                   feather --serve-input /dev/input/eventN [framebuffer-device] [socket-path]\n\
                   feather --serve-kms /dev/dri/cardN [socket-path]\n\
                   feather --serve-kms-input /dev/input/eventN /dev/dri/cardN [socket-path]\n\
                   feather --client SOCKET set ID X Y W H R G B A\n\
                   feather --client-session SOCKET\n\
                   feather --client-surface SOCKET ID X Y W H RGBA_FILE\n\
                   feather --client SOCKET remove ID\n\
                   feather --client SOCKET frame|flush\n\
                   feather --headless-demo [positive-frame-count]\n\
                 --help shows this message and exits.\n\
                 Bare invocation (no flags) auto-selects KMS > FBDEV; use\n\
                 --serve-headless for testing when neither is available.\n\
                 --serve writes to fbdev; --serve-kms takes DRM master and changes a live CRTC.\n\
                 --serve-headless runs the bounded compositor but discards every presented frame.\n\
                 --client-session keeps its connection open until quit or EOF; its windows live until disconnect.\n\
                 Input variants enable relative pointer motion, left-click focus and title-bar dragging."
            );
            Ok(())
        }
        Some(option) => Err(format!("unknown option: {option}").into()),
    }
}

fn run_client_session(session: &mut ClientSession) -> Result<(), Box<dyn Error>> {
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let args: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
        if args.is_empty() {
            continue;
        }
        match args[0].as_str() {
            "quit" => {
                if args.len() != 1 {
                    return Err("quit does not take arguments".into());
                }
                break;
            }
            "surface" => {
                let mut values = args.iter().skip(1);
                let id = parse_value(values.next(), "surface id")?;
                let x = parse_value(values.next(), "x")?;
                let y = parse_value(values.next(), "y")?;
                let width = parse_value(values.next(), "width")?;
                let height = parse_value(values.next(), "height")?;
                let path = PathBuf::from(values.next().ok_or("missing RGBA file")?);
                if values.next().is_some() {
                    return Err("too many arguments for surface operation".into());
                }
                let rgba = load_rgba_file(&path, width, height)?;
                session.upload(id, x, y, width, height, &rgba)?;
            }
            _ => session.request(parse_client_request(&args)?)?,
        }
        println!("request accepted");
    }
    Ok(())
}

fn load_rgba_file(path: &PathBuf, width: u32, height: u32) -> Result<Vec<u8>, Box<dyn Error>> {
    let byte_count = u64::from(width)
        .checked_mul(u64::from(height))
        .filter(|pixels| *pixels != 0 && *pixels <= MAX_FRAME_PIXELS)
        .and_then(|pixels| pixels.checked_mul(4))
        .and_then(|bytes| usize::try_from(bytes).ok())
        .ok_or("invalid surface dimensions")?;
    let mut file = File::open(path)?;
    let mut rgba = Vec::new();
    rgba.try_reserve_exact(byte_count)?;
    rgba.resize(byte_count, 0);
    file.read_exact(&mut rgba)?;
    let mut trailing = [0u8; 1];
    if file.read(&mut trailing)? != 0 {
        return Err("RGBA file contains trailing bytes".into());
    }
    Ok(rgba)
}

fn parse_client_request(args: &[String]) -> Result<Request, Box<dyn Error>> {
    let mut values = args.iter();
    let command = values.next().ok_or("missing client operation")?.as_str();
    let request = match command {
        "set" => Request::SetSolidLayer(SolidLayer {
            id: parse_value(values.next(), "layer id")?,
            x: parse_value(values.next(), "x")?,
            y: parse_value(values.next(), "y")?,
            width: parse_value(values.next(), "width")?,
            height: parse_value(values.next(), "height")?,
            color: [
                parse_value(values.next(), "red")?,
                parse_value(values.next(), "green")?,
                parse_value(values.next(), "blue")?,
                parse_value(values.next(), "alpha")?,
            ],
        }),
        "remove" => Request::RemoveLayer {
            id: parse_value(values.next(), "layer id")?,
        },
        "frame" => Request::RequestFrame,
        "flush" => Request::Flush,
        _ => return Err(format!("unknown client operation: {command}").into()),
    };
    if values.next().is_some() {
        return Err("too many arguments for client operation".into());
    }
    Ok(request)
}

fn parse_value<T>(value: Option<&String>, name: &str) -> Result<T, Box<dyn Error>>
where
    T: FromStr,
    T::Err: Error + 'static,
{
    Ok(value.ok_or_else(|| format!("missing {name}"))?.parse()?)
}

fn run_headless_demo(frames: u32) -> Result<(), Box<dyn Error>> {
    let config = Config::headless_default();
    let mut compositor = Compositor::new(config, Color::rgb(16, 20, 28))?;
    let mut wm = FloatingWm::new(config.width, config.height, 32)?;
    let mut pacer = FramePacer::new(config.refresh_hz)?;
    let moving = wm.create_window(Rect::new(80, 80, 360, 240), Color::rgb(68, 170, 255))?;
    wm.create_window(Rect::new(500, 140, 320, 220), Color::rgb(218, 112, 90))?;
    wm.compose(&mut compositor)?;

    let initial = compositor
        .render()
        .ok_or("initial compositor frame unexpectedly had no damage")?;
    print_frame(&initial);

    for frame in 0..frames {
        let x = 80 + (frame % 480);
        wm.move_window(moving, Rect::new(x, 80, 360, 240))?;
        wm.compose(&mut compositor)?;
        if let Some(report) = compositor.render() {
            print_frame(&report);
        }
        let _timing = pacer.wait_for_next_frame();
    }
    Ok(())
}

fn print_frame(frame: &feather::FrameReport<'_>) {
    println!(
        "headless frame={} damage={} pixels={} full_redraw={}",
        frame.frame_number,
        frame.damage.len(),
        frame.pixels_touched,
        frame.full_redraw
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// When neither /dev/dri/card0 nor /dev/fb0 exists, auto_select
    /// returns an error suggesting --serve-headless.
    /// Skips on systems where hardware is already available.
    #[test]
    fn test_auto_select_missing_devices() {
        if PathBuf::from("/dev/dri/card0").exists() || PathBuf::from("/dev/fb0").exists() {
            return;
        }
        let err = OutputBackend::auto_select().unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("--serve-headless"));
    }

    /// Verify all OutputBackend variants compile with correct fields.
    #[test]
    fn test_output_backend_variants() {
        let _kms = OutputBackend::Kms {
            device: PathBuf::from("/dev/dri/card0"),
            socket: PathBuf::from("/tmp/feather.sock"),
        };
        let _fbdev = OutputBackend::Fbdev {
            device: PathBuf::from("/dev/fb0"),
            socket: PathBuf::from("/tmp/feather.sock"),
        };
        let _headless = OutputBackend::Headless {
            width: 1024,
            height: 768,
            socket: PathBuf::from("/tmp/feather.sock"),
        };
    }

    /// Verify the error message mentions both device paths.
    /// Skips on systems where hardware is already available.
    #[test]
    fn test_auto_select_error_message() {
        if PathBuf::from("/dev/dri/card0").exists() || PathBuf::from("/dev/fb0").exists() {
            return;
        }
        let err = OutputBackend::auto_select().unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("/dev/dri/card0"));
        assert!(msg.contains("/dev/fb0"));
        assert!(msg.contains("--serve-headless"));
    }

    /// Verify that default_socket_path produces an expected path format.
    /// Accepts either /tmp/feather- (no XDG_RUNTIME_DIR) or XDG_RUNTIME_DIR/feather.sock.
    #[test]
    fn test_default_socket_path_format() {
        let path = default_socket_path().unwrap();
        let path_str = path.to_string_lossy();
        assert!(
            path_str.contains("/tmp/feather-") || path_str.contains("feather.sock"),
            "unexpected socket path: {path_str}"
        );
    }

    /// Verify OutputBackend variants construct with expected fields.
    #[test]
    fn test_output_backend_all_variants_construct() {
        let _kms = OutputBackend::Kms {
            device: PathBuf::from("/dev/dri/card0"),
            socket: PathBuf::from("/tmp/feather.sock"),
        };
        let _fbdev = OutputBackend::Fbdev {
            device: PathBuf::from("/dev/fb0"),
            socket: PathBuf::from("/tmp/feather.sock"),
        };
        let _headless = OutputBackend::Headless {
            width: 1920,
            height: 1080,
            socket: PathBuf::from("/tmp/feather.sock"),
        };
    }

    /// Verify the error message for missing devices is informative.
    /// Skips on systems where hardware is already available.
    #[test]
    fn test_auto_select_missing_device_message_includes_both_paths() {
        if PathBuf::from("/dev/dri/card0").exists() || PathBuf::from("/dev/fb0").exists() {
            return;
        }
        let err = OutputBackend::auto_select().unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("--serve-headless"));
        assert!(msg.contains("/dev/dri/card0"));
        assert!(msg.contains("/dev/fb0"));
    }
}
