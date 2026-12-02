//! eDP Laptop Panel Power Sequencing (`RMEdpPowerOnToMLTimeMs`, `RMEdpPowerOffToOnTimeMs`).
//!
//! Enforces eDP T1–T12 rail-to-Main-Link and power-off-to-on recovery delays so
//! laptop internal panels power up/down safely across S3 wake and Optimus mux switches.

use nv_rs_abi::NvStatus;

/// eDP panel power state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdpPanelState {
    Off,
    PowerRailOn,
    MainLinkTrained,
    BacklightOn,
}

/// Per-panel eDP power sequencer (`RMEdpPowerOnToMLTimeMs` / `RMEdpPowerOffToOnTimeMs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EdpPowerSequencer {
    pub state: EdpPanelState,
    pub power_on_to_ml_ms: u32,
    pub power_off_to_on_ms: u32,
    pub last_transition_ms: u64,
}

impl Default for EdpPowerSequencer {
    fn default() -> Self {
        Self::new()
    }
}

impl EdpPowerSequencer {
    pub const fn new() -> Self {
        Self {
            state: EdpPanelState::Off,
            power_on_to_ml_ms: 200,  // T1+T3 default (200 ms)
            power_off_to_on_ms: 500, // T12 minimum off-to-on recovery (500 ms)
            last_transition_ms: 0,
        }
    }

    /// Powers on panel VDD rail if `power_off_to_on_ms` has elapsed since power-off.
    pub fn power_on_rail(&mut self, now_ms: u64) -> NvStatus {
        if self.state != EdpPanelState::Off {
            return NvStatus::OK;
        }
        if self.last_transition_ms != 0
            && now_ms.saturating_sub(self.last_transition_ms) < u64::from(self.power_off_to_on_ms)
        {
            return NvStatus(0x63); // NV_ERR_STATE_IN_USE (T12 cooldown active)
        }
        self.state = EdpPanelState::PowerRailOn;
        self.last_transition_ms = now_ms;
        NvStatus::OK
    }

    /// Transitions to `MainLinkTrained` once `power_on_to_ml_ms` has elapsed.
    pub fn enable_main_link(&mut self, now_ms: u64) -> NvStatus {
        if self.state != EdpPanelState::PowerRailOn {
            return NvStatus(0x40);
        }
        if now_ms.saturating_sub(self.last_transition_ms) < u64::from(self.power_on_to_ml_ms) {
            return NvStatus(0x63); // NV_ERR_STATE_IN_USE (T1/T3 delay not yet satisfied)
        }
        self.state = EdpPanelState::MainLinkTrained;
        self.last_transition_ms = now_ms;
        NvStatus::OK
    }

    /// Enables eDP panel backlight after Main Link training succeeds.
    pub fn enable_backlight(&mut self, now_ms: u64) -> NvStatus {
        if self.state != EdpPanelState::MainLinkTrained {
            return NvStatus(0x40);
        }
        self.state = EdpPanelState::BacklightOn;
        self.last_transition_ms = now_ms;
        NvStatus::OK
    }

    /// Powers down the panel cleanly and starts the `power_off_to_on_ms` (T12) timer.
    pub fn power_off(&mut self, now_ms: u64) {
        self.state = EdpPanelState::Off;
        self.last_transition_ms = now_ms;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edp_enforces_power_on_to_ml_and_t12_cooldown() {
        let mut edp = EdpPowerSequencer::new();
        assert_eq!(edp.power_on_rail(1000), NvStatus::OK);
        assert_eq!(edp.enable_main_link(1100), NvStatus(0x63)); // < 200ms
        assert_eq!(edp.enable_main_link(1250), NvStatus::OK);
        assert_eq!(edp.enable_backlight(1300), NvStatus::OK);

        edp.power_off(2000);
        assert_eq!(edp.power_on_rail(2200), NvStatus(0x63)); // T12 < 500ms
        assert_eq!(edp.power_on_rail(2600), NvStatus::OK);
    }
}
