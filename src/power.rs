//! Knowing when a monitor is switched off (DPMS), through the compositor's
//! wlr-output-power-management protocol. A powered-off screen can't be seen,
//! so the wallpaper and the lockscreen stop drawing and decoding for it.
//!
//! Compositors without the protocol just never report anything, and the
//! "no frame callbacks for a while" check in the callers covers them.

use wayland_client::{globals::GlobalList, protocol::wl_output::WlOutput, QueueHandle};
use wayland_protocols_wlr::output_power_management::v1::client::{
    zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1,
    zwlr_output_power_v1::{Event, Mode, ZwlrOutputPowerV1},
};

pub struct Power {
    manager: Option<ZwlrOutputPowerManagerV1>,
    outputs: Vec<Watched>,
}

struct Watched {
    output: WlOutput,
    power: ZwlrOutputPowerV1,
    off: bool,
}

impl Power {
    pub fn new<D>(globals: &GlobalList, qh: &QueueHandle<D>) -> Self
    where
        D: wayland_client::Dispatch<ZwlrOutputPowerManagerV1, ()> + 'static,
    {
        Power { manager: globals.bind(qh, 1..=1, ()).ok(), outputs: Vec::new() }
    }

    /// Start following `output`'s power state.
    pub fn watch<D>(&mut self, qh: &QueueHandle<D>, output: &WlOutput)
    where
        D: wayland_client::Dispatch<ZwlrOutputPowerV1, WlOutput> + 'static,
    {
        let Some(manager) = &self.manager else { return };
        if self.outputs.iter().any(|w| &w.output == output) {
            return;
        }
        let power = manager.get_output_power(output, qh, output.clone());
        self.outputs.push(Watched { output: output.clone(), power, off: false });
    }

    pub fn forget(&mut self, output: &WlOutput) {
        self.outputs.retain(|w| {
            let gone = &w.output == output;
            if gone {
                w.power.destroy();
            }
            !gone
        });
    }

    pub fn is_off(&self, output: &WlOutput) -> bool {
        self.outputs.iter().any(|w| &w.output == output && w.off)
    }

    /// Apply an event for `output`; returns whether its on/off state changed.
    pub fn event(&mut self, output: &WlOutput, event: Event) -> bool {
        let Some(i) = self.outputs.iter().position(|w| &w.output == output) else { return false };
        match event {
            Event::Mode { mode } => {
                let off = !matches!(mode.into_result(), Ok(Mode::On));
                let changed = self.outputs[i].off != off;
                self.outputs[i].off = off;
                changed
            }
            // the output can't be controlled (any more): treat it as on
            Event::Failed => {
                let was_off = self.outputs[i].off;
                self.outputs.remove(i).power.destroy();
                was_off
            }
            _ => false,
        }
    }
}

/// What an app must offer for `delegate_power!`.
pub trait PowerHandler: Sized {
    fn power(&mut self) -> &mut Power;
    /// `output` was switched on or off.
    fn power_changed(&mut self, qh: &QueueHandle<Self>, output: &WlOutput);
}

#[macro_export]
macro_rules! delegate_power {
    ($app:ty) => {
        impl wayland_client::Dispatch<
                wayland_protocols_wlr::output_power_management::v1::client::zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1,
                (),
            > for $app
        {
            fn event(
                _: &mut Self,
                _: &wayland_protocols_wlr::output_power_management::v1::client::zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1,
                _: <wayland_protocols_wlr::output_power_management::v1::client::zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1 as wayland_client::Proxy>::Event,
                _: &(),
                _: &wayland_client::Connection,
                _: &wayland_client::QueueHandle<Self>,
            ) {
            }
        }
        impl wayland_client::Dispatch<
                wayland_protocols_wlr::output_power_management::v1::client::zwlr_output_power_v1::ZwlrOutputPowerV1,
                wayland_client::protocol::wl_output::WlOutput,
            > for $app
        {
            fn event(
                app: &mut Self,
                _: &wayland_protocols_wlr::output_power_management::v1::client::zwlr_output_power_v1::ZwlrOutputPowerV1,
                event: wayland_protocols_wlr::output_power_management::v1::client::zwlr_output_power_v1::Event,
                output: &wayland_client::protocol::wl_output::WlOutput,
                _: &wayland_client::Connection,
                qh: &wayland_client::QueueHandle<Self>,
            ) {
                if $crate::power::PowerHandler::power(app).event(output, event) {
                    $crate::power::PowerHandler::power_changed(app, qh, output);
                }
            }
        }
    };
}
