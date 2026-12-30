mod app;
mod handler;
mod input;
mod instance;
mod launch;
mod monitor;
mod paths;
mod profiles;
mod util;

use std::error::Error;
use std::path::PathBuf;

use crate::app::*;
use crate::handler::Handler;
use crate::input::{DeviceInfo, input_device_from_path, scan_input_devices};
use crate::instance::{Instance, set_instance_names, set_instance_resolutions};
use crate::launch::{fuse_overlayfs_mount_gamedirs, launch_game, setup_profiles};
use crate::monitor::{get_monitors_errorless, get_x11_dpi_scale};
use crate::app::config::*;
use crate::paths::PATH_PARTY;
use crate::profiles::remove_guest_profiles;
use crate::util::*;

use clap::Parser;

#[derive(Parser)]
struct Cli {
    /// Automatically build a simple handler for an executable. If this isn't specified, PartyDeck will launch in the regular GUI mode.
    #[arg(long, value_name = "executable")]
    exec: Option<String>,

    /// Specify arguments for the executable to be launched with. Must be quoted if containing spaces.
    #[arg(long, value_name = "args", default_value = "", allow_hyphen_values = true)]
    args: String,

    /// Open to a specific handler. Takes either an installed handler's name or a handler.json path
    #[arg(long, value_name = "handler", conflicts_with = "exec")]
    handler: Option<String>,

    /// Start the GUI in fullscreen mode
    #[arg(long)]
    fullscreen: bool,

    /// Launch PartyDeck inside of a KWin session
    #[arg(long)]
    kwin: bool,

    /// Launch PartyDeck without gui
    #[arg(long)]
    headless: bool,

    /// Choose the player 1 controller device for headless mode 
    #[arg(long, value_name = "headless_p1_device")]
    headless_p1_device: Option<String>,

    /// Choose the player 2 controller device for headless mode 
    #[arg(long, value_name = "headless_p2_device")]
    headless_p2_device: Option<String>,

    #[arg(long, value_name = "headless_p1_profile")]
    headless_p1_profile: Option<String>,

    #[arg(long, value_name = "headless_p2_profile")]
    headless_p2_profile: Option<String>,
}

/// Resolve a handler from CLI input: either a handler.json path, a handler directory, 
/// or an installed handler's directory name or display name.
fn resolve_handler(spec: &str) -> Result<Handler, Box<dyn Error>> {
    let path = PathBuf::from(spec);
    // From json file
    if path.is_file() {
        return Handler::from_json(&path);
    }
    // From handler dir
    if path.join("handler.json").is_file() {
        return Handler::from_json(&path.join("handler.json"));
    }
    // From installed handler dir name
    let mut handlers = handler::scan_handlers();
    if let Some(h) = handlers.iter().find(|h| h.handler_dir_name() == spec) {
        return Ok(h.clone());
    }
    // From installed handler label
    handlers.retain(|h| h.name.eq_ignore_ascii_case(spec));
    match handlers.len() {
        0 => Err(format!("No handler file or installed handler named \"{spec}\"").into()),
        1 => Ok(handlers.remove(0)),
        _ => {
            let dirs: Vec<&str> = handlers.iter().map(|h| h.handler_dir_name()).collect();
            Err(format!(
                "Multiple handlers named '{spec}'; pass one of these instead: {}",
                dirs.join(", ")
            ).into())
        }
    }
}

fn main() -> eframe::Result {
    let cli = Cli::parse();

    let monitors = get_monitors_errorless();

    println!("[partydeck] Monitors detected:");
    for monitor in &monitors {
        println!(
            "[partydeck] {} ({}x{})",
            monitor.name(),
            monitor.width(),
            monitor.height()
        );
    }

    if cli.headless {
        println!("Launching In Headless Mode");
        println!("");

        remove_guest_profiles().unwrap();
        clear_tmp().unwrap();

        let some_headless_handler = if let Some(spec) = &cli.handler {
            let handler = resolve_handler(spec).unwrap_or_else(|err| {
                eprintln!("[partydeck] {err}");
                std::process::exit(1);
            });
            Some(handler)
        } else {
            None
        };
        
        let headless_handler: Handler;
        if let Some(handler) = &some_headless_handler {
            println!("{}", handler.name);
            headless_handler = handler.clone();
        } else {
            println!("No handler specified");
            std::process::exit(1);
        }

        let mut total_devices: usize = 0;

        let dev1_path = if let Some(path) = &cli.headless_p1_device {
            println!("{}", path);
            total_devices += 1;
            Some(path)
        } else {
            println!("No headless device 1 specified");
            std::process::exit(1);
        };

        let dev2_path = if let Some(path) = &cli.headless_p2_device {
            println!("{}", path);
            total_devices += 1;
            Some(path)
        } else {
            println!("No headless device 2 specified");
            None
        };

        let profile1 = if let Some(profile) = cli.headless_p1_profile {
            Some(profile)
        } else {
            println!("No p1 profile specified");
            None
        };

        let profile2 = if let Some(profile) = cli.headless_p2_profile {
            Some(profile)
        } else {
            println!("No p2 profile specified");
            None
        };


        let input_devices = scan_input_devices(&PadFilterType::All);
        let dev_infos: Vec<DeviceInfo> = input_devices.iter().map(|p| p.info()).collect();

        let mut device_nums: Vec<usize> = vec![];
        for (i, device) in dev_infos.iter().enumerate() {
            if device.path == *dev1_path.unwrap() {
                device_nums.push(i);
            }
            if let Some(p2) = dev2_path {
                if device.path == *p2 {
                    device_nums.push(i);
                }
            }
        }

        // this is an artifact from my stupidity
        // let device1 = input_device_from_path(dev1_path.cloned().unwrap_or_default());

        let mut instances : Vec<Instance> = Vec::new();

        for i in 0..total_devices{
            let dev_profile: Option<String>;
            if i == 0 {
                dev_profile = profile1.clone();
            } else if i == 1 {
                dev_profile = profile2.clone();
            } else {
                dev_profile = None;
            }

            instances.push(Instance {
                devices: vec![device_nums[i]],
                profname: String::new(),
                profile: dev_profile,
                monitor: 0,
                width: 0,
                height: 0,
            });
        }

        let options = load_cfg();
        let cfg = options.with_overrides(&headless_handler.overrides);

        let monitors = get_monitors_errorless();

        set_instance_resolutions(&mut instances, &monitors[0], &cfg);
        set_instance_names(&mut instances);

        if let Err(err) = setup_profiles(&headless_handler, &instances) {
            println!("[partydeck] Error mounting game directories: {}", err);
            msg("Failed mounting game directories", &format!("{err}"));
        }

        if headless_handler.is_saved_handler()
            && !cfg.disable_mount_gamedirs
            && cfg.profile_unique_dirs
            && let Err(err) = fuse_overlayfs_mount_gamedirs(&headless_handler, &instances)
        {
            println!("[partydeck] Error mounting game directories: {}", err);
            msg("Failed mounting game directories", &format!("{err}"));
        }

        if let Err(err) = launch_game(&headless_handler, &dev_infos, &instances, &cfg) {
            println!("[partydeck] Error launching instances: {}", err);
            msg("Launch Error", &format!("{err}"));
        }

        // I believe this part runs after the game finishes. Clean up and stuff

        if cfg.enable_kwin_script {
            if let Err(err) = kwin_dbus_unload_script() {
                println!("[partydeck] Error unloading KWin script: {}", err);
                msg("Failed unloading KWin script", &format!("{err}"));
            }
        }
        if let Err(err) = remove_guest_profiles() {
            println!("[partydeck] Error removing guest profiles: {}", err);
            msg("Failed removing guest profiles", &format!("{err}"));
        }
        if let Err(err) = clear_tmp() {
            println!("[partydeck] Error removing tmp directory: {}", err);
            msg("Failed removing tmp directory", &format!("{err}"));
        }

        println!("Headless launch finished, closing.");
        std::process::exit(0);

    }

    if cli.kwin {
        let args: Vec<String> = std::env::args().filter(|arg| arg != "--kwin").collect();

        let (w, h) = (monitors[0].width(), monitors[0].height());
        let mut cmd = std::process::Command::new("kwin_wayland");

        cmd.arg("--xwayland");
        cmd.arg("--width");
        cmd.arg(w.to_string());
        cmd.arg("--height");
        cmd.arg(h.to_string());
        cmd.arg("--exit-with-session");
        cmd.env("PARTYDECK_SCREEN_WIDTH", w.to_string());
        cmd.env("PARTYDECK_SCREEN_HEIGHT", h.to_string());
        let args_string = args
            .iter()
            .map(|arg| format!("\"{}\"", arg))
            .collect::<Vec<String>>()
            .join(" ");
        cmd.arg(args_string);

        println!("[partydeck] Launching kwin session: {:?}", cmd);

        match cmd.spawn() {
            Ok(_) => std::process::exit(0),
            Err(e) => {
                eprintln!("[partydeck] Failed to start kwin_wayland: {}", e);
                std::process::exit(1);
            }
        }
    }

    let handler_exclusive = if let Some(exec) = &cli.exec {
        Some(Handler::from_cli(exec, &cli.args))
    } else if let Some(spec) = &cli.handler {
        let handler = resolve_handler(spec).unwrap_or_else(|err| {
            eprintln!("[partydeck] {err}");
            std::process::exit(1);
        });
        Some(handler)
    } else {
        None
    };

    let fullscreen = cli.fullscreen;

    std::fs::create_dir_all(PATH_PARTY.join("handlers"))
        .expect("Failed to create handlers directory");
    std::fs::create_dir_all(PATH_PARTY.join("profiles"))
        .expect("Failed to create profiles directory");
    if !PATH_PARTY.join("goldberg_data").exists() {
        std::fs::create_dir_all(PATH_PARTY.join("goldberg_data/steam_settings"))
            .expect("Failed to create goldberg data!");
        std::fs::write(PATH_PARTY.join("goldberg_data/steam_settings/auto_accept_invite.txt"), "").expect("failed to create auto_accept_invite.txt");
        std::fs::write(PATH_PARTY.join("goldberg_data/steam_settings/auto_send_invite.txt"), "").expect("failed to create auto_send_invite.txt");
    }

    remove_guest_profiles().unwrap();
    clear_tmp().unwrap();

    let scrheight = monitors[0].height();

    let scale = match fullscreen {
        true => scrheight as f32 / 560.0 / get_x11_dpi_scale(),
        false => 1.3,
    };

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1080.0, 580.0])
            .with_min_inner_size([640.0, 360.0])
            .with_fullscreen(fullscreen)
            .with_icon(
                eframe::icon_data::from_png_bytes(&include_bytes!("../res/icon.png")[..])
                    .expect("Failed to load icon"),
            ),
        ..Default::default()
    };

    println!("[partydeck] Starting eframe app...");

    eframe::run_native(
        "PartyDeck",
        options,
        Box::new(|cc| {
            // This gives us image support:
            egui_extras::install_image_loaders(&cc.egui_ctx);
            cc.egui_ctx.set_zoom_factor(scale);
            Ok(Box::<PartyApp>::new(PartyApp::new(
                monitors.clone(),
                handler_exclusive,
            )))
        }),
    )
}
