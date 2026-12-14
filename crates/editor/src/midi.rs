//! MIDI keyboards. Every device found is connected, and devices plugged in
//! later join within a second. A message goes straight from the device's
//! thread to the engine, so a frame being drawn cannot delay a note; the
//! window hears of it afterwards to draw the key going down.
use midir::{Ignore, MidiInput, MidiInputConnection};
use omnicoustic::MidiMessage;
use omnicoustic::session::Heard;
pub(crate) use omnicoustic::session::Target;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

const CLIENT: &str = "Omnicoustic";
const SCAN_EVERY: Duration = Duration::from_secs(1);

struct Device {
    name: String,
    _connection: MidiInputConnection<()>,
}

pub(crate) struct Midi {
    devices: Devices,
    target: Target,
    heard: Heard,
}

/// Where the notes the window hears come from.
enum Devices {
    /// Inside a plugin: the host owns the devices and says what they play.
    Host,
    /// The system's MIDI could not be opened.
    Missing,
    Own(Scanner),
}

/// The devices plugged in, each connected unless switched off.
struct Scanner {
    /// Lists the ports. CoreMIDI reports new devices to the thread with the
    /// run loop, so scanning stays on the window's thread.
    input: MidiInput,
    /// Connected devices by port id.
    connected: HashMap<String, Device>,
    /// Devices found but switched off, by name.
    off: HashSet<String>,
    /// Every device's name, connected or not, as of the last scan.
    names: Vec<String>,
    /// When it last looked, if it has.
    scanned: Option<Instant>,
}

impl Midi {
    pub(crate) fn new() -> Self {
        let devices = match input() {
            Some(input) => Devices::Own(Scanner {
                input,
                connected: HashMap::new(),
                off: HashSet::new(),
                names: Vec::new(),
                scanned: None,
            }),
            None => Devices::Missing,
        };
        Midi { devices, target: Target::default(), heard: omnicoustic::session::heard() }
    }

    /// Inside a plugin: the host owns the devices and says what they play.
    pub(crate) fn from_host(heard: Heard) -> Self {
        Midi { devices: Devices::Host, target: Target::default(), heard }
    }

    /// Whether a host owns the devices.
    pub(crate) fn hosted(&self) -> bool {
        matches!(self.devices, Devices::Host)
    }

    pub(crate) fn target(&self) -> Target {
        self.target.clone()
    }

    /// Device names and whether each is on, sorted.
    pub(crate) fn devices(&self) -> impl Iterator<Item = (&str, bool)> {
        let scanner = match &self.devices {
            Devices::Own(scanner) => Some(scanner),
            Devices::Host | Devices::Missing => None,
        };
        scanner.into_iter().flat_map(|s| s.names.iter().map(|n| (n.as_str(), !s.off.contains(n))))
    }

    /// The connected devices' names.
    #[cfg(feature = "check")]
    pub(crate) fn connected(&self) -> impl Iterator<Item = &str> {
        self.devices().filter(|d| d.1).map(|d| d.0)
    }

    /// Switches a device off, or back on, at once.
    pub(crate) fn toggle(&mut self, name: &str) {
        let Devices::Own(scanner) = &mut self.devices else { return };
        if !scanner.off.remove(name) {
            scanner.off.insert(name.to_string());
        }
        scanner.scan(&self.target, &self.heard);
    }

    /// The messages that arrived since the last call.
    pub(crate) fn messages(&self) -> impl Iterator<Item = MidiMessage> + '_ {
        std::iter::from_fn(|| self.heard.pop())
    }

    /// Connects new devices and forgets gone ones, at most once a second;
    /// true when the list changed.
    pub(crate) fn scan(&mut self) -> bool {
        let Devices::Own(scanner) = &mut self.devices else { return false };
        if scanner.scanned.is_some_and(|at| at.elapsed() < SCAN_EVERY) {
            return false;
        }
        scanner.scan(&self.target, &self.heard)
    }
}

impl Scanner {
    /// Connects new devices and forgets gone ones; true when the list changed.
    fn scan(&mut self, target: &Target, heard: &Heard) -> bool {
        self.scanned = Some(Instant::now());
        let input = &self.input;
        let mut found: Vec<(String, String)> =
            input.ports().iter().filter_map(|p| Some((p.id(), input.port_name(p).ok()?))).collect();
        found.sort_by(|a, b| a.1.cmp(&b.1));
        let off = &self.off;
        self.connected.retain(|id, d| !off.contains(&d.name) && found.iter().any(|f| f.0 == *id));
        for (id, name) in &found {
            if self.off.contains(name) || self.connected.contains_key(id) {
                continue;
            }
            if let Some(connection) = connect(id, target.clone(), heard.clone()) {
                self.connected.insert(id.clone(), Device { name: name.clone(), _connection: connection });
            }
        }
        let names: Vec<String> = found.into_iter().map(|f| f.1).collect();
        let changed = names != self.names;
        self.names = names;
        changed
    }
}

fn input() -> Option<MidiInput> {
    let mut input = MidiInput::new(CLIENT).ok()?;
    // Sysex, clock and active sensing: no instrument takes them.
    input.ignore(Ignore::All);
    Some(input)
}

fn connect(id: &str, target: Target, heard: Heard) -> Option<MidiInputConnection<()>> {
    let input = input()?;
    let port = input.find_port_by_id(id)?;
    input
        .connect(
            &port,
            CLIENT,
            move |_, bytes, _| {
                let Some(message) = MidiMessage::parse(bytes) else { return };
                // The window draws it as the instrument took it.
                heard.force_push(target.apply(message));
            },
            (),
        )
        .ok()
}
