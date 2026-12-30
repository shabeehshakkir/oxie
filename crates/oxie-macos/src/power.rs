//! Whether the Mac should save its energy, so that work nobody waits for can be put off.

use objc2_core_foundation::{CFRetained, CFString, CFType};
use objc2_foundation::NSProcessInfo;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Power {
    pub on_battery: bool,
    pub low_power: bool,
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C-unwind" {
    fn IOPSCopyPowerSourcesInfo() -> Option<std::ptr::NonNull<CFType>>;
    fn IOPSGetProvidingPowerSourceType(snapshot: *const CFType) -> Option<std::ptr::NonNull<CFString>>;
}

pub fn now() -> Power {
    // SAFETY: The snapshot is ours to release, and the name lives as long as the snapshot.
    let on_battery = unsafe {
        IOPSCopyPowerSourcesInfo().is_some_and(|info| {
            let info = CFRetained::from_raw(info);
            IOPSGetProvidingPowerSourceType(&*info).is_some_and(|name| name.as_ref().to_string() != "AC Power")
        })
    };
    Power { on_battery, low_power: NSProcessInfo::processInfo().isLowPowerModeEnabled() }
}

impl Power {
    /// Whether reading `files` PDFs of the library should wait. Recognising the words in scanned
    /// pages takes by far the most energy; a few new PDFs are read on battery too.
    pub fn puts_off(self, files: usize, scans: bool) -> bool {
        const FEW: usize = 20;
        match (self.on_battery, self.low_power) {
            (true, true) => true,
            (true, false) => scans || files > FEW,
            (false, low) => low && scans,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heavy_work_waits_for_power() {
        let on = |on_battery, low_power| Power { on_battery, low_power };
        assert!(!on(false, false).puts_off(5000, true));
        assert!(!on(false, true).puts_off(5000, false));
        assert!(on(false, true).puts_off(1, true));
        assert!(!on(true, false).puts_off(3, false));
        assert!(on(true, false).puts_off(300, false));
        assert!(on(true, false).puts_off(1, true));
        assert!(on(true, true).puts_off(1, false));
    }
}
