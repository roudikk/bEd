//! The Android devices a run can go to, as Android Studio's device menu
//! lists them: the devices `adb` has online (phones, and emulators already
//! running), then the virtual devices that aren't running yet. Choosing one
//! that isn't running boots it when the run starts, and the run waits until
//! it has finished booting.
use crate::{discovery, toolchain};
use std::{
    path::Path,
    time::{Duration, Instant},
};
use toolchain::Platform;

/// How long a virtual device gets to appear and finish booting.
const BOOT_TIMEOUT: Duration = Duration::from_secs(300);

/// A device to run on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    /// Stable, to remember it by: the serial of one online, `avd:` and the
    /// name of a virtual device.
    pub id: String,
    /// "Pixel 8", "Pixel 8 API 35".
    pub label: String,
    pub kind: DeviceKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    /// Online now: a phone, or an emulator (with its virtual device's name).
    Online {
        serial: String,
        avd: Option<String>,
    },
    /// A virtual device that isn't running: started when it's run on.
    Virtual { avd: String },
}

impl Device {
    pub fn is_online(&self) -> bool {
        matches!(self.kind, DeviceKind::Online { .. })
    }

    pub fn is_emulator(&self) -> bool {
        match &self.kind {
            DeviceKind::Online { serial, avd } => avd.is_some() || serial.starts_with("emulator-"),
            DeviceKind::Virtual { .. } => true,
        }
    }
}

/// A virtual device's name as people say it: `Pixel_8_API_35` is
/// "Pixel 8 API 35".
pub fn avd_label(avd: &str) -> String {
    avd.replace('_', " ")
}

/// The devices `adb devices -l` lists as ready, with their models:
/// `(serial, model)`.
pub fn parse_devices(output: &str) -> Vec<(String, Option<String>)> {
    output
        .lines()
        .skip_while(|line| !line.starts_with("List of devices"))
        .skip(1)
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let serial = fields.next()?;
            if fields.next() != Some("device") {
                return None;
            }
            let model = fields
                .find_map(|field| field.strip_prefix("model:"))
                .map(|model| model.replace('_', " "));
            Some((serial.to_owned(), model))
        })
        .collect()
}

/// The devices to choose from: online ones first, then the virtual devices
/// not running. Blocking (it asks `adb` and `emulator`): call it from a
/// worker.
pub fn list(sdk: &Path, platform: Platform) -> Vec<Device> {
    let adb = toolchain::adb(sdk, platform);
    let online = discovery::quiet_command(&adb)
        .args(["devices", "-l"])
        .output()
        .map(|output| parse_devices(&String::from_utf8_lossy(&output.stdout)))
        .unwrap_or_default();
    let mut devices = Vec::new();
    let mut running = Vec::new();
    for (serial, model) in online {
        let avd = serial
            .starts_with("emulator-")
            .then(|| avd_name(&adb, &serial))
            .flatten();
        if let Some(avd) = &avd {
            running.push(avd.clone());
        }
        let label = match (&avd, model) {
            (Some(avd), _) => avd_label(avd),
            (None, Some(model)) => model,
            (None, None) => serial.clone(),
        };
        devices.push(Device {
            id: serial.clone(),
            label,
            kind: DeviceKind::Online { serial, avd },
        });
    }
    for avd in avds(sdk, platform) {
        if running.contains(&avd) {
            continue;
        }
        devices.push(Device {
            id: format!("avd:{avd}"),
            label: avd_label(&avd),
            kind: DeviceKind::Virtual { avd },
        });
    }
    devices
}

/// The SDK's virtual devices.
pub fn avds(sdk: &Path, platform: Platform) -> Vec<String> {
    discovery::quiet_command(toolchain::emulator(sdk, platform))
        .arg("-list-avds")
        .output()
        .map(|output| toolchain::avds(&String::from_utf8_lossy(&output.stdout)))
        .unwrap_or_default()
}

/// The virtual device a running emulator is.
fn avd_name(adb: &Path, serial: &str) -> Option<String> {
    let output = discovery::quiet_command(adb)
        .args(["-s", serial, "emu", "avd", "name"])
        .output()
        .ok()?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && *line != "OK")
        .map(str::to_owned)
}

/// The serial of the device to run on: `chosen` (a device's id), booted
/// first if it's a virtual device that isn't running; without a choice,
/// the first online, else the first virtual device, booted. Blocking (a
/// boot takes a while): call it from a worker.
pub fn prepare(sdk: &Path, platform: Platform, chosen: Option<&str>) -> Result<String, String> {
    let devices = list(sdk, platform);
    let device = match chosen {
        Some(id) => devices
            .iter()
            .find(|device| device.id == id)
            // A virtual device remembered as running (its serial): boot it
            // again by name, if it's still there.
            .or_else(|| devices.iter().find(|device| device.is_online()))
            .or_else(|| devices.first()),
        None => devices
            .iter()
            .find(|device| device.is_online())
            .or_else(|| devices.first()),
    };
    match device.map(|device| &device.kind) {
        Some(DeviceKind::Online { serial, .. }) => Ok(serial.clone()),
        Some(DeviceKind::Virtual { avd }) => boot(sdk, platform, avd),
        None => Err("No Android device is connected, and there's no virtual device to start. \
                     Connect a device, or create a virtual device in Android Studio's Device \
                     Manager."
            .to_owned()),
    }
}

/// Start virtual device `avd` and wait until it has booted: its serial.
fn boot(sdk: &Path, platform: Platform, avd: &str) -> Result<String, String> {
    let adb = toolchain::adb(sdk, platform);
    discovery::quiet_command(toolchain::emulator(sdk, platform))
        .args(["-avd", avd])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| format!("The {avd} emulator couldn't start: {error}"))?;
    let started = Instant::now();
    let serial = loop {
        if started.elapsed() > BOOT_TIMEOUT {
            return Err(format!("The {avd} emulator didn't come online"));
        }
        std::thread::sleep(Duration::from_secs(1));
        let online = discovery::quiet_command(&adb)
            .args(["devices", "-l"])
            .output()
            .map(|output| parse_devices(&String::from_utf8_lossy(&output.stdout)))
            .unwrap_or_default();
        if let Some(serial) = online
            .into_iter()
            .map(|(serial, _)| serial)
            .filter(|serial| serial.starts_with("emulator-"))
            .find(|serial| avd_name(&adb, serial).as_deref() == Some(avd))
        {
            break serial;
        }
    };
    loop {
        if started.elapsed() > BOOT_TIMEOUT {
            return Err(format!("The {avd} emulator didn't finish booting"));
        }
        let booted = discovery::quiet_command(&adb)
            .args(["-s", &serial, "shell", "getprop", "sys.boot_completed"])
            .output()
            .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).trim() == "1");
        if booted {
            return Ok(serial);
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_are_read_with_their_models() {
        let output = "List of devices attached\n\
            emulator-5554          device product:sdk_gphone64 model:sdk_gphone64_x86_64 device:emu64xa transport_id:1\n\
            R58M123                device usb:1-1 product:a model:SM_G991B device:o1s transport_id:2\n\
            0123                   offline transport_id:3\n\n";
        assert_eq!(
            parse_devices(output),
            [
                ("emulator-5554".to_owned(), Some("sdk gphone64 x86 64".to_owned())),
                ("R58M123".to_owned(), Some("SM G991B".to_owned())),
            ]
        );
        assert_eq!(avd_label("Pixel_8_API_35"), "Pixel 8 API 35");
    }
}
