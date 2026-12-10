//! Grab what each monitor shows right before the lock takes over. A session
//! lock hides everything beneath it, so this is the only way to start from the
//! screen: the reveal opens on the capture (or --from fades in over it) rather
//! than cutting to black. Uses `grim` (the usual wlroots/Hyprland screenshot
//! tool); without it the lock opens on black.
//!
//! It runs at launch, alongside GPU startup, on a Wayland connection of its own
//! (just to learn the output names), so it adds nothing to the time to lock.

use image::RgbaImage;
use smithay_client_toolkit::{
    delegate_output, delegate_registry,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
};
use std::collections::HashMap;
use std::process::{Command, Stdio};
use wayland_client::{globals::registry_queue_init, protocol::wl_output, Connection, QueueHandle};

/// Capture every monitor, keyed by output name. Empty if that isn't possible.
pub fn capture_all() -> HashMap<String, RgbaImage> {
    match output_names() {
        Ok(names) => capture(&names),
        Err(e) => {
            eprintln!("deadpixel: couldn't list the screens to capture ({e}); fading in from black");
            HashMap::new()
        }
    }
}

struct Names {
    registry: RegistryState,
    outputs: OutputState,
}

fn output_names() -> anyhow::Result<Vec<String>> {
    let conn = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init(&conn)?;
    let qh = queue.handle();
    let mut st = Names { registry: RegistryState::new(&globals), outputs: OutputState::new(&globals, &qh) };
    queue.roundtrip(&mut st)?; // binds the outputs
    queue.roundtrip(&mut st)?; // their names (and xdg-output's) arrive
    Ok(st.outputs.outputs().filter_map(|o| st.outputs.info(&o)?.name).collect())
}

impl OutputHandler for Names {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl ProvidesRegistryState for Names {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState];
}

delegate_output!(Names);
delegate_registry!(Names);

/// Capture every named output in parallel. Outputs that fail are left out.
fn capture(outputs: &[String]) -> HashMap<String, RgbaImage> {
    let jobs: Vec<_> = outputs
        .iter()
        .map(|name| {
            let name = name.clone();
            std::thread::spawn(move || {
                let out = Command::new("grim").args(["-o", &name, "-t", "ppm", "-"]).stderr(Stdio::null()).output().ok()?;
                if !out.status.success() {
                    return None;
                }
                Some((name, parse_ppm(&out.stdout)?))
            })
        })
        .collect();
    let shots: HashMap<_, _> = jobs.into_iter().filter_map(|j| j.join().ok().flatten()).collect();
    if shots.len() < outputs.len() {
        eprintln!("deadpixel: couldn't capture every screen with grim; those fade in from black");
    }
    shots
}

/// Binary PPM (P6, 8-bit), which is what grim writes with `-t ppm`.
fn parse_ppm(b: &[u8]) -> Option<RgbaImage> {
    let mut fields = Vec::new();
    let mut i = 0;
    while fields.len() < 4 {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if b.get(i) == Some(&b'#') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        let start = i;
        while i < b.len() && !b[i].is_ascii_whitespace() {
            i += 1;
        }
        if start == i {
            return None;
        }
        fields.push(std::str::from_utf8(&b[start..i]).ok()?);
    }
    i += 1; // the single whitespace before the pixels
    let (w, h): (u32, u32) = (fields[1].parse().ok()?, fields[2].parse().ok()?);
    if fields[0] != "P6" || fields[3] != "255" {
        return None;
    }
    let px = b.get(i..i + (w * h * 3) as usize)?;
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for p in px.chunks_exact(3) {
        rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
    }
    RgbaImage::from_raw(w, h, rgba)
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_ppm() {
        let mut b = b"P6\n# grim\n2 1\n255\n".to_vec();
        b.extend_from_slice(&[255, 0, 0, 0, 0, 255]);
        let img = super::parse_ppm(&b).unwrap();
        assert_eq!(img.dimensions(), (2, 1));
        assert_eq!(img.get_pixel(1, 0).0, [0, 0, 255, 255]);
    }
}
