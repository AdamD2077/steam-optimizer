//! Switches a game's Steam launch options can carry: a wrapper program in
//! front of the game, or a variable Proton reads.
//!
//! Each switch adds or removes exactly its own word and leaves the rest
//! of the options as the user wrote them.

/// One switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tweak {
    /// Feral GameMode: `gamemoderun` in front of the game.
    GameMode,
    /// Proton swaps the game's FSR 3.1 for FSR 4.
    Fsr4,
    /// Proton swaps the game's DLSS files for the newest ones.
    Dlss,
    /// Proton swaps the game's XeSS files for the newest ones.
    Xess,
    /// Proton's Wayland driver instead of XWayland.
    Wayland,
    /// HDR output; needs the Wayland driver.
    Hdr,
}

impl Tweak {
    pub const ALL: [Tweak; 6] =
        [Tweak::GameMode, Tweak::Fsr4, Tweak::Dlss, Tweak::Xess, Tweak::Wayland, Tweak::Hdr];

    /// Does the switch do anything on this PC? `vendors` are the graphics
    /// cards' makers as the system scan names them, `wayland` whether the
    /// desktop session is a Wayland one.
    pub fn fits(self, vendors: &[&str], wayland: bool) -> bool {
        let has = |vendor: &str| vendors.contains(&vendor);
        match self {
            Tweak::GameMode => true,
            Tweak::Fsr4 => has("AMD"),
            Tweak::Dlss => has("Nvidia"),
            Tweak::Xess => has("Intel"),
            Tweak::Wayland | Tweak::Hdr => wayland,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Tweak::GameMode => "GameMode",
            Tweak::Fsr4 => "FSR 4 upgrade",
            Tweak::Dlss => "DLSS upgrade",
            Tweak::Xess => "XeSS upgrade",
            Tweak::Wayland => "Wayland",
            Tweak::Hdr => "HDR",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Tweak::GameMode => "Keeps the processor at full speed while the game runs",
            Tweak::Fsr4 => "Games with FSR 3.1 use FSR 4 instead. Needs GE-Proton or Proton-CachyOS",
            Tweak::Dlss => "Games with DLSS use its newest version. Needs GE-Proton or Proton-CachyOS",
            Tweak::Xess => "Games with XeSS use its newest version. Needs GE-Proton or Proton-CachyOS",
            Tweak::Wayland => "Proton's Wayland driver. Needs a recent Proton; some games misbehave",
            Tweak::Hdr => "HDR output. Turns on Wayland too",
        }
    }

    /// True for switches only Proton understands.
    pub fn needs_proton(self) -> bool {
        self != Tweak::GameMode
    }

    fn variable(self) -> Option<&'static str> {
        match self {
            Tweak::GameMode => None,
            Tweak::Fsr4 => Some("PROTON_FSR4_UPGRADE="),
            Tweak::Dlss => Some("PROTON_DLSS_UPGRADE="),
            Tweak::Xess => Some("PROTON_XESS_UPGRADE="),
            Tweak::Wayland => Some("PROTON_ENABLE_WAYLAND="),
            Tweak::Hdr => Some("PROTON_ENABLE_HDR="),
        }
    }

    fn matches(self, word: &str) -> bool {
        match self.variable() {
            Some(variable) => word.starts_with(variable),
            None => word == WRAPPER,
        }
    }
}

const WRAPPER: &str = "gamemoderun";
const COMMAND: &str = "%command%";

/// Whether `options` have the switch on. A variable set to 0 or to
/// nothing counts as off.
pub fn is_on(options: &str, tweak: Tweak) -> bool {
    options.split_whitespace().any(|word| match tweak.variable() {
        Some(variable) => word.strip_prefix(variable).is_some_and(|value| !matches!(value, "" | "0")),
        None => word == WRAPPER,
    })
}

/// `options` with the switch on or off.
pub fn set(options: &str, tweak: Tweak, on: bool) -> String {
    // Take the switch's own word out first, wherever it is.
    let mut rest: String = options
        .split_whitespace()
        .filter(|word| !tweak.matches(word))
        .collect::<Vec<_>>()
        .join(" ");
    if !on {
        if rest == COMMAND {
            rest.clear();
        }
        // Nothing was removed: hand back the text untouched.
        return if is_listed(options, tweak) { rest } else { options.to_owned() };
    }
    // Both kinds need the game's place marked.
    if !rest.split_whitespace().any(|word| word == COMMAND) {
        rest = if rest.is_empty() { COMMAND.to_owned() } else { format!("{COMMAND} {rest}") };
    }
    match tweak.variable() {
        Some(variable) => format!("{variable}1 {rest}"),
        None => rest.replacen(COMMAND, &format!("{WRAPPER} {COMMAND}"), 1),
    }
}

fn is_listed(options: &str, tweak: Tweak) -> bool {
    options.split_whitespace().any(|word| tweak.matches(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_are_offered_for_the_hardware_that_can_use_them() {
        let offered = |vendors: &[&str], wayland| -> Vec<&str> {
            Tweak::ALL.into_iter().filter(|t| t.fits(vendors, wayland)).map(Tweak::label).collect()
        };
        assert_eq!(offered(&["AMD"], true), ["GameMode", "FSR 4 upgrade", "Wayland", "HDR"]);
        assert_eq!(offered(&["Nvidia"], false), ["GameMode", "DLSS upgrade"]);
        // A laptop with an Intel chip and an Nvidia card gets both.
        assert_eq!(offered(&["Intel", "Nvidia"], true), ["GameMode", "DLSS upgrade", "XeSS upgrade", "Wayland", "HDR"]);
        assert_eq!(set("", Tweak::Dlss, true), "PROTON_DLSS_UPGRADE=1 %command%");
        assert_eq!(set("", Tweak::Xess, true), "PROTON_XESS_UPGRADE=1 %command%");
    }

    #[test]
    fn variables_go_in_front_and_come_out_again() {
        let on = set("", Tweak::Fsr4, true);
        assert_eq!(on, "PROTON_FSR4_UPGRADE=1 %command%");
        assert!(is_on(&on, Tweak::Fsr4));
        assert_eq!(set(&on, Tweak::Fsr4, false), "");

        let on = set("-novid -high", Tweak::Wayland, true);
        assert_eq!(on, "PROTON_ENABLE_WAYLAND=1 %command% -novid -high");
        assert_eq!(set(&on, Tweak::Wayland, false), "%command% -novid -high");

        let both = set(&set("mangohud %command%", Tweak::Hdr, true), Tweak::Wayland, true);
        assert_eq!(both, "PROTON_ENABLE_WAYLAND=1 PROTON_ENABLE_HDR=1 mangohud %command%");
        assert_eq!(set(&both, Tweak::Hdr, false), "PROTON_ENABLE_WAYLAND=1 mangohud %command%");
    }

    #[test]
    fn a_variable_set_to_zero_is_off_and_is_replaced() {
        assert!(!is_on("PROTON_ENABLE_HDR=0 %command%", Tweak::Hdr));
        assert_eq!(set("PROTON_ENABLE_HDR=0 %command%", Tweak::Hdr, true), "PROTON_ENABLE_HDR=1 %command%");
    }

    #[test]
    fn gamemode_wraps_the_game() {
        let on = set("DXVK_HUD=fps mangohud %command% -dx12", Tweak::GameMode, true);
        assert_eq!(on, "DXVK_HUD=fps mangohud gamemoderun %command% -dx12");
        assert!(is_on(&on, Tweak::GameMode));
        assert_eq!(set(&on, Tweak::GameMode, false), "DXVK_HUD=fps mangohud %command% -dx12");
        assert_eq!(set("", Tweak::GameMode, true), "gamemoderun %command%");
        assert_eq!(set("gamemoderun %command%", Tweak::GameMode, false), "");
    }

    #[test]
    fn switching_off_what_is_not_there_changes_nothing() {
        let text = "FOO=\"a  b\"   %command%";
        assert_eq!(set(text, Tweak::Fsr4, false), text);
        assert_eq!(set("", Tweak::GameMode, false), "");
    }
}
