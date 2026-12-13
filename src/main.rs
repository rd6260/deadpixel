//! deadpixel: a video or image wallpaper that resolves out of ASCII glyphs.
//! It starts as big characters, then each glitch pass swaps in finer and finer
//! glyphs until the real picture is left.
//!
//!     deadpixel katana.mp4 --wallpaper                    # wallpaper on every monitor
//!     deadpixel katana.mp4 --wallpaper --from clouds.png  # clouds break apart into the video
//!     deadpixel katana.mp4 --window                       # regular window (f: fullscreen, r: replay)
//!     deadpixel katana.mp4 --lock                         # lock the screen
//!     deadpixel katana.mp4 --lock-dry-run                 # try the lockscreen without locking anything
//!     deadpixel --unlock                                  # unlock it from a script, ssh or a TTY
//!     deadpixel katana.mp4 --wallpaper --detach           # in the background, then:
//!     deadpixel ctl set media other.mp4                   # change it while it runs

mod atlas;
mod desk;
mod detach;
mod ipc;
mod lock;
mod lockui;
mod media;
mod power;
mod renderer;
mod sigil;
mod timeline;
mod wallpaper;
mod window;

use anyhow::{anyhow, Context, Result};
use clap::{CommandFactory, Parser};
use std::path::PathBuf;
use timeline::{End, Motion, Style};

#[derive(Parser)]
#[command(version, about = "A video/image wallpaper that resolves out of ASCII glyphs, coarse to fine.")]
#[command(group(clap::ArgGroup::new("source").args(["media", "media_flag"]).multiple(false)))]
#[command(group(clap::ArgGroup::new("mode").args(["wallpaper", "window", "lock", "lock_dry_run"]).multiple(false)))]
#[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
struct Args {
    #[command(subcommand)]
    cmd: Option<Cmd>,

    /// Video or image to reveal (videos loop forever; needs ffmpeg). Or pass
    /// it with --media
    #[arg(required_unless_present_any = ["media_flag", "unlock"])]
    media: Option<PathBuf>,

    /// The video or image to reveal, as a flag instead of the first argument
    #[arg(long = "media", visible_alias = "video", value_name = "PATH")]
    media_flag: Option<PathBuf>,

    /// Image that breaks apart into glyphs first (default: what's on screen with
    /// --wallpaper and --lock, black with --window)
    #[arg(long)]
    from: Option<PathBuf>,

    /// Run as the wallpaper, behind everything on every monitor
    #[arg(long, help_heading = "Mode (pick one)")]
    wallpaper: bool,

    /// Run in a regular window
    #[arg(long, help_heading = "Mode (pick one)")]
    window: bool,

    /// With --window: start fullscreen
    #[arg(long)]
    fullscreen: bool,

    /// With --wallpaper: only on this output (e.g. eDP-1); default: every output
    #[arg(long)]
    output: Option<String>,

    /// With --wallpaper: run in the background, detached from the terminal.
    /// Returns once it's up; output goes to a log next to the control socket
    #[arg(long)]
    detach: bool,

    /// With --wallpaper: control socket to listen on [default:
    /// $XDG_RUNTIME_DIR/deadpixel/wallpaper-$WAYLAND_DISPLAY.sock]
    #[arg(long, value_name = "PATH")]
    socket: Option<PathBuf>,

    /// Lock the screen: the reveal plays, any key brings up the password
    /// prompt, and Enter checks it through PAM
    #[arg(long, help_heading = "Mode (pick one)")]
    lock: bool,

    /// Try the lockscreen on every monitor without locking anything; the right
    /// password or Ctrl+Q quits
    #[arg(long, help_heading = "Mode (pick one)")]
    lock_dry_run: bool,

    /// Unlock a running --lock (or end a --lock-dry-run) without the password,
    /// then exit. Without $WAYLAND_DISPLAY (ssh, a TTY) it unlocks every one
    #[arg(long, exclusive = true)]
    unlock: bool,

    /// Look of the password prompt
    #[arg(long, value_enum, default_value_t = lockui::Prompt::Auto)]
    prompt: lockui::Prompt,

    /// PAM service used to check the password (a file in /etc/pam.d)
    #[arg(long, default_value = "login")]
    pam_service: String,

    /// Glyph widths in px (at 1080p) for each pass, coarse to fine
    #[arg(long, value_delimiter = ',', default_value = "32,18,10,5")]
    cells: Vec<f32>,

    /// How each pass moves across the screen
    #[arg(long, value_enum, default_value_t = Style::Breach)]
    transition: Style,

    /// What stays on screen once the reveal is done
    #[arg(long, value_enum, default_value_t = End::Ascii)]
    end: End,

    /// Whether the video plays during the passes or holds a still frame
    #[arg(long, value_enum, default_value_t = Motion::Still)]
    motion: Motion,

    /// Seconds the --from picture takes to fade in: over the workspace with
    /// --lock, out of black with --window. Without --from there's nothing to
    /// fade: the reveal starts from what's on screen (or black) [default: 0.8]
    #[arg(long, value_name = "SECS")]
    fade_in: Option<f32>,

    /// Seconds the starting picture (--from, the screen, or black) stays
    /// before the first pass, once faded in [default: 1.2 with --from, 0.3
    /// without]
    #[arg(long)]
    lead: Option<f32>,

    /// Seconds each glitch pass takes
    #[arg(long, default_value_t = 0.9)]
    step: f32,

    /// Seconds to rest at each size between passes
    #[arg(long, default_value_t = 0.6)]
    hold: f32,

    /// Replay the reveal every N seconds once it has finished
    #[arg(long)]
    cycle: Option<f32>,

    /// Font for the glyphs (default: JetBrains Mono Bold via fontconfig)
    #[arg(long)]
    font: Option<PathBuf>,

    /// Characters to draw with; they get sorted by how much ink they have
    #[arg(long, default_value = atlas::DEFAULT_RAMP)]
    ramp: String,

    /// Don't trace outlines with | - / \
    #[arg(long)]
    no_edges: bool,

    /// Frame-rate cap
    #[arg(long, default_value_t = 60.0)]
    fps: f32,

    /// Decode video at most this wide
    #[arg(long, default_value_t = 1920)]
    video_width: u32,

    /// Use the discrete GPU instead of the integrated one
    #[arg(long)]
    dgpu: bool,

    /// Render PNGs at --at times into this directory instead of showing anything
    #[arg(long, hide = true)]
    snapshot: Option<PathBuf>,

    #[arg(long, hide = true, value_delimiter = ',')]
    at: Vec<f32>,

    /// with --snapshot: fade in over this image as if it were the captured screen
    #[arg(long, hide = true)]
    preview_desk: Option<PathBuf>,

    /// with --snapshot and --lock: show the prompt's failed state
    #[arg(long, hide = true)]
    preview_fail: bool,
}

#[derive(clap::Subcommand)]
enum Cmd {
    /// Control a running --wallpaper through its socket
    Ctl(CtlArgs),
}

#[derive(clap::Args)]
struct CtlArgs {
    /// Socket of the wallpaper to control [default: the one for this Wayland display]
    #[arg(long, value_name = "PATH", global = true)]
    socket: Option<PathBuf>,

    /// The wallpaper started with --output NAME
    #[arg(long, value_name = "NAME", global = true)]
    output: Option<String>,

    #[command(subcommand)]
    action: CtlAction,
}

#[derive(clap::Subcommand)]
enum CtlAction {
    /// Print every property, or one
    #[command(after_help = ipc::props_help())]
    Get {
        #[arg(value_parser = clap::builder::PossibleValuesParser::new(ipc::prop_names()))]
        prop: Option<String>,
    },
    /// Change a property while it runs
    #[command(after_help = ipc::props_help())]
    Set {
        #[arg(value_parser = clap::builder::PossibleValuesParser::new(ipc::prop_names()), hide_possible_values = true)]
        prop: String,
        /// new value (quote it if it has spaces)
        #[arg(allow_hyphen_values = true)]
        value: String,
    },
    /// Play the whole reveal again from the opening picture
    Replay,
    /// Stop the wallpaper
    Quit,
}

fn ctl(c: CtlArgs) -> Result<()> {
    let socket = match c.socket {
        Some(p) => p,
        None => ipc::socket_path(c.output.as_deref())?,
    };
    let args = match c.action {
        CtlAction::Get { prop } => ["get".to_owned()].into_iter().chain(prop).collect(),
        CtlAction::Set { prop, value } => vec!["set".into(), prop, value],
        CtlAction::Replay => vec!["replay".into()],
        CtlAction::Quit => vec!["quit".into()],
    };
    ipc::ctl(&socket, args)
}

/// Wait for a startup job.
fn join<T>(job: std::thread::JoinHandle<Result<T>>) -> Result<T> {
    job.join().map_err(|_| anyhow!("a startup thread panicked"))?
}

fn main() -> Result<()> {
    let mut a = Args::parse();
    if let Some(Cmd::Ctl(c)) = a.cmd.take() {
        return ctl(c);
    }
    if a.unlock {
        return ipc::unlock();
    }
    if !(a.wallpaper || a.window || a.lock || a.lock_dry_run) && a.snapshot.is_none() {
        Args::command()
            .error(clap::error::ErrorKind::MissingRequiredArgument, "say how to run it: one of --wallpaper, --window, --lock or --lock-dry-run")
            .exit();
    }
    // (clap's `requires` lets these through when another mode is given)
    if a.fullscreen && !a.window {
        Args::command().error(clap::error::ErrorKind::ArgumentConflict, "--fullscreen only works with --window").exit();
    }
    if a.fade_in.is_some() && a.wallpaper {
        Args::command().error(clap::error::ErrorKind::ArgumentConflict, "--fade-in doesn't apply to --wallpaper: it starts from the wallpaper already on screen").exit();
    }
    for (given, flag) in [(a.output.is_some(), "--output"), (a.detach, "--detach"), (a.socket.is_some(), "--socket")] {
        if given && !a.wallpaper {
            Args::command().error(clap::error::ErrorKind::ArgumentConflict, format!("{flag} only works with --wallpaper")).exit();
        }
    }

    let socket = match (&a.socket, a.wallpaper && a.snapshot.is_none()) {
        (Some(p), true) => Some(p.clone()),
        (None, true) => Some(ipc::socket_path(a.output.as_deref())?),
        _ => None,
    };
    // claim the control socket first: a second wallpaper fails right away, in
    // the terminal, before it touches the running one's log
    let busy = "another deadpixel wallpaper is already running; stop it with `deadpixel ctl quit`";
    let server = socket.map(|p| ipc::Server::bind(p, busy)).transpose()?;
    if a.detach {
        // before any thread exists (fork copies only the calling one); the
        // child inherits the socket
        let log = server.as_ref().context("--detach needs a socket")?.path().with_extension("log");
        detach::start(&log)?;
    }
    let result = run(a, server);
    if let Err(e) = &result {
        detach::fail(&format!("{e:#}"));
    }
    result
}

fn run(a: Args, server: Option<ipc::Server>) -> Result<()> {
    let cells: Vec<f32> = a.cells.iter().copied().filter(|c| *c >= 1.0).collect();
    let end = if cells.is_empty() { End::Video } else { a.end };
    let locking = a.lock || a.lock_dry_run;
    let prompt = a.prompt.resolve(end == End::Ascii);

    // Startup jobs don't depend on each other, so they all run at once; the
    // GPU (~90 ms) is the longest, the rest finish in its shadow.
    let desks = (locking && a.snapshot.is_none()).then(|| std::thread::spawn(desk::capture_all));
    let dgpu = a.dgpu;
    let gpu = std::thread::spawn(move || renderer::Gpu::new(dgpu));
    let (font, ramp) = (a.font.clone(), a.ramp.clone());
    let atlas = std::thread::spawn(move || atlas::build(&atlas::find_font(font.as_deref())?, &ramp));
    let path = a.media.clone().or(a.media_flag.clone()).context("no video or image given")?;
    let probe = std::thread::spawn(move || media::Media::probe(&path));
    let from = a.from.clone().map(|p| std::thread::spawn(move || media::load_image(&p, media::MAX_DIM)));
    let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(7);
    let sigil = std::thread::spawn(move || match prompt {
        lockui::Prompt::Sigil if locking => Some(sigil::generate(seed)),
        lockui::Prompt::Gothic if locking => Some(sigil::generate_gothic(seed)),
        _ => None,
    });

    let mut gpu = join(gpu).context("no usable GPU")?;
    let max = gpu.max_texture().min(media::MAX_DIM);
    // ffmpeg starts from this (the main) thread, see Probe::start
    let media = join(probe)?.start(a.video_width.min(max), max)?;
    let atlas = join(atlas)?;
    let from = from.map(join).transpose()?.map(|img| media::fit(img, max));
    let sigil = sigil.join().map_err(|_| anyhow!("generating the sigil panicked"))?;
    // a wallpaper opens on the one already there: our surface starts out
    // see-through, then the passes break it into glyphs (no fade, no capture)
    let over_beneath = a.wallpaper && from.is_none();
    gpu.transparent = a.wallpaper; // `ctl replay` may open over the beneath later
    let from_img = if a.wallpaper { from.clone() } else { None };
    let fade_in = if a.wallpaper { 0.0 } else { a.fade_in.unwrap_or(0.8) };
    let tcfg = timeline::Config { cells: cells.clone(), end, style: a.transition, step: a.step.max(0.1), hold: a.hold.max(0.0), lead: a.lead, cycle: a.cycle, fade: fade_in };
    let mut timeline = timeline::Timeline::new(tcfg, from.is_some());
    if over_beneath {
        timeline.open_over_beneath();
    }
    let opts = renderer::Options { motion: a.motion, edges: !a.no_edges, fps: a.fps, sigil };
    let mut renderer = renderer::Renderer::new(gpu, media, from, &atlas, timeline, opts);

    if let Some(dir) = a.snapshot {
        std::fs::create_dir_all(&dir)?;
        renderer.wait_for_media();
        let desk = match &a.preview_desk {
            Some(p) => {
                let i = renderer.add_desk(&media::load_image(p, max)?);
                renderer.timeline.open_over_screen();
                Some(i)
            }
            None => None,
        };
        if locking {
            // preview the prompt with something typed (nothing is checked)
            let mut ui = lockui::LockUi::new(prompt, a.pam_service.clone());
            "hunter2".chars().for_each(|c| ui.key(lockui::Key::Char(c)));
            if a.preview_fail {
                ui.preview_failure();
                std::thread::sleep(std::time::Duration::from_millis(460)); // after the shake
            } else {
                std::thread::sleep(std::time::Duration::from_millis(1500)); // fully grown in
            }
            renderer.set_overlay(&ui.overlay());
        }
        for t in a.at {
            let px = renderer.snapshot(1920, 1080, t, desk)?;
            let path = dir.join(format!("t{t:05.2}.png"));
            image::save_buffer(&path, &px, 1920, 1080, image::ExtendedColorType::Rgba8)?;
            println!("{}", path.display());
        }
        return Ok(());
    }

    if a.lock || a.lock_dry_run {
        if a.lock_dry_run {
            eprintln!("deadpixel: dry run, nothing is locked. Type your password and Enter, or Ctrl+Q, to quit.");
        }
        // for `--unlock`; locking goes ahead without it, just without that way out
        let server = ipc::lock_socket_path()
            .and_then(|p| ipc::Server::bind(p, "another deadpixel lock is already running"))
            .map_err(|e| eprintln!("deadpixel: `deadpixel --unlock` won't work: {e:#}"))
            .ok();
        let ui = lockui::LockUi::new(prompt, a.pam_service);
        let desks = desks.map(|j| j.join().unwrap_or_default()).unwrap_or_default();
        lock::run(renderer, ui, a.lock_dry_run, desks, server)
    } else if a.window {
        window::run(renderer, a.fullscreen)
    } else {
        let settings = wallpaper::Settings {
            media: a.media.or(a.media_flag).unwrap_or_default(),
            from: a.from,
            from_img,
            motion: a.motion,
            edges: !a.no_edges,
            font: a.font,
            ramp: a.ramp,
            video_width: a.video_width,
        };
        wallpaper::run(renderer, a.output, settings, server.context("no control socket")?)
    }
}
