//! The instrument playing, independent of any window. A thread of its own
//! opens the instrument library and prepares players (a fraction of a second
//! each) and hands each to an [`Output`] (the standalone app's audio
//! device, or a plugin host): notes sounding ring on with the old one. A window watches
//! and asks through a [`Session`]; the sound doesn't need it to be open.
use crate::library::{self, Library};
use crate::{Activity, Controls, Error, Instrument, Keyboards, Microphones, MidiMessage, Panel, Patch, Player};
use crossbeam_queue::ArrayQueue;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// How often the preparation thread frees what the output is done with.
const COLLECT_EVERY: Duration = Duration::from_millis(250);

/// Which of an instrument's presets is playing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Chosen {
    /// The first factory preset, until it has loaded and has a name.
    First,
    Factory(String),
    /// One the user saved, by its file's name.
    Saved(String),
}

/// What the status line says about the engine.
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Starting,
    Preparing(String),
    Playing {
        rate: u32,
    },
    /// No library, no audio device, or the instrument failed to prepare:
    /// the window still works, silently.
    Silent(String),
}

/// Where prepared players play, and how notes reach them.
pub trait Output: Send + Sync + 'static {
    /// The sample rate to prepare for, once it is known.
    ///
    /// # Errors
    ///
    /// The output's own failure (no device, a refused format), as [`Error::Output`].
    fn rate(&self) -> Result<Option<u32>, Error>;
    /// Plays `player` from now on: notes sounding ring on with the old one.
    ///
    /// # Errors
    ///
    /// The output cannot take the player: it runs at another rate, or it has stopped.
    fn play(&self, player: &Player) -> Result<(), Error>;
    /// A note or pedal from the window.
    fn apply(&self, message: MidiMessage);
    /// How MIDI devices play what is on it: the session sets an
    /// instrument's own mapping as it comes in, a window may choose
    /// another, and whatever thread the devices' messages arrive on routes
    /// them by it before they are applied.
    fn keyboards(&self) -> &Keyboards;
    /// What the audio thread reports.
    fn activity(&self) -> &Activity;
    /// Frees streams that have finished ringing.
    fn collect(&self) {}
}

/// Where a MIDI device sends: the controls of the stream playing, once
/// there is one, by the mapping in force. Clones share it.
#[derive(Debug, Clone, Default)]
pub struct Target {
    controls: Arc<Mutex<Option<Arc<Mutex<Controls>>>>>,
    keyboards: Keyboards,
}

impl Target {
    /// Plays a device's `message` on the stream playing (nothing while
    /// there is none) and returns it as the instrument takes it.
    pub fn apply(&self, message: MidiMessage) -> MidiMessage {
        let message = self.keyboards.route(message);
        if let Some(controls) = locked(&self.controls).as_ref() {
            locked(controls).apply(message, 0);
        }
        message
    }

    /// The mapping its devices play by ([`Output::keyboards`]).
    pub fn keyboards(&self) -> &Keyboards {
        &self.keyboards
    }

    /// Whether a stream is playing to send to.
    pub fn is_set(&self) -> bool {
        locked(&self.controls).is_some()
    }

    /// Sends to `controls` from now on (an output's, as a stream starts
    /// or stops playing on it).
    pub fn point_at(&self, controls: Option<Arc<Mutex<Controls>>>) {
        *locked(&self.controls) = controls;
    }
}

/// The lock, also after a holder panicked. Poisoning is not passed on: the
/// window and the audio output share this state, and one thread's panic
/// should not become a panic in each of the others. Every holder makes a
/// few assignments or one call, so the state is used as it was left.
fn locked<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Played notes on their way to the window: whichever thread hears them never waits.
pub type Heard = Arc<ArrayQueue<MidiMessage>>;

/// A new [`Heard`], with room for what arrives between two frames (the oldest give way).
pub fn heard() -> Heard {
    Arc::new(ArrayQueue::new(1024))
}

/// What is playing, as of the last request the thread took up.
#[derive(Debug, Clone)]
pub struct Now {
    /// The last request taken up: behind [`Session::latest`], more are on their way.
    pub generation: u64,
    /// The instrument and preset prepared last; always a pair.
    pub id: String,
    pub chosen: Chosen,
    pub preset: Option<Patch>,
    pub factory: Vec<String>,
    pub factory_mics: Option<Microphones>,
    /// The controls the instrument declares.
    pub panel: Panel,
    pub status: Status,
    /// The newest change of instrument or preset, until the thread takes it up.
    pub switching: Option<Switch>,
}

/// A change of instrument or preset that was asked for.
#[derive(Debug, Clone)]
pub struct Switch {
    pub(crate) generation: u64,
    pub id: String,
    pub chosen: Chosen,
    /// What a project saved; a plain load finds its preset in the library.
    pub preset: Option<Patch>,
}

impl Now {
    /// The instrument asked for last: the one switching to, else the one prepared.
    pub fn wanted_id(&self) -> &str {
        self.switching.as_ref().map_or(&self.id, |s| &s.id)
    }
}

/// News from the preparation thread, for the window that is listening.
#[derive(Debug)]
pub enum Done {
    /// Another preset came in: all of [`Now`] but the status.
    Loaded {
        generation: u64,
        now: Box<Now>,
    },
    /// Something other than the window changed these settings of the preset.
    Edited(Vec<(String, f32)>),
    /// The request has been heard from the output since.
    Playing {
        generation: u64,
        rate: u32,
    },
    Failed {
        generation: Option<u64>,
        error: String,
    },
}

enum Job {
    /// One of the instrument's presets as it was stored.
    Load(String, Chosen),
    /// The instrument with an edited preset, edited since the switch
    /// numbered here; a newer switch makes it moot.
    Prepare(String, Patch, u64),
    /// Everything as it was saved with a project.
    Restore(String, Chosen, Patch),
    /// A setting of the preset playing.
    Edit(String, f32),
    /// The same again: the output's rate changed, or it has started over.
    Again,
}

struct Shared {
    output: Arc<dyn Output>,
    /// The number of the newest request, and of the newest to change the instrument or preset.
    latest: AtomicU64,
    switched: AtomicU64,
    now: Mutex<Now>,
    listener: Mutex<Option<Sender<Done>>>,
}

impl Shared {
    fn tell(&self, done: Done) {
        if let Some(listener) = locked(&self.listener).as_ref() {
            let _ = listener.send(done);
        }
    }

    /// Request `generation` failed (`None`: everything did). The status
    /// says so only if no newer request has come since, as the window's does.
    fn fail(&self, generation: Option<u64>, error: &Error) {
        let error = error.to_string();
        if generation.is_none_or(|g| g == self.latest.load(Ordering::SeqCst)) {
            locked(&self.now).status = Status::Silent(error.clone());
        }
        self.tell(Done::Failed { generation, error });
    }
}

/// The preparation thread's handle: requests go in numbered, and only the newest counts.
#[derive(Clone)]
pub struct Session {
    jobs: Sender<(u64, Job)>,
    shared: Arc<Shared>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session").finish_non_exhaustive()
    }
}

impl Session {
    /// Starts the thread, loading `first`'s first preset. It ends with the last handle.
    ///
    /// # Panics
    ///
    /// When the system refuses to start the preparation thread.
    pub fn start(first: &str, output: Arc<dyn Output>) -> Self {
        let (jobs, requests) = channel();
        let now = Now {
            generation: 0,
            id: first.into(),
            chosen: Chosen::First,
            preset: None,
            factory: Vec::new(),
            factory_mics: None,
            panel: Panel::default(),
            status: Status::Starting,
            switching: None,
        };
        let shared = Arc::new(Shared {
            output,
            latest: AtomicU64::new(0),
            switched: AtomicU64::new(0),
            now: Mutex::new(now),
            listener: Mutex::new(None),
        });
        let session = Session { jobs, shared: shared.clone() };
        std::thread::Builder::new()
            .name("instrument-prep".into())
            .spawn(move || work(requests, shared))
            .expect("spawn the preparation thread");
        session.load(first, Chosen::First);
        session
    }

    /// Numbers `job` and sends it. The lock is the one [`Self::switch`]
    /// numbers under, so requests from several threads reach the thread in
    /// the order of their numbers.
    fn ask(&self, job: Job) -> u64 {
        let _numbering = locked(&self.shared.now);
        let generation = self.shared.latest.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.jobs.send((generation, job));
        generation
    }

    /// Asks for a change of instrument or preset. It is numbered, and
    /// known as the newest switch, before the thread can see it.
    fn switch(&self, id: &str, chosen: Chosen, preset: Option<Patch>) {
        let mut now = locked(&self.shared.now);
        let generation = self.shared.latest.fetch_add(1, Ordering::SeqCst) + 1;
        self.shared.switched.fetch_max(generation, Ordering::SeqCst);
        now.switching = Some(Switch { generation, id: id.into(), chosen: chosen.clone(), preset: preset.clone() });
        let job = match preset {
            Some(preset) => Job::Restore(id.into(), chosen, preset),
            None => Job::Load(id.into(), chosen),
        };
        let _ = self.jobs.send((generation, job));
    }

    /// Switches to one of an instrument's presets.
    pub fn load(&self, id: &str, chosen: Chosen) {
        self.switch(id, chosen, None);
    }

    /// Prepares the instrument with a preset edited since switch `base`
    /// (the generation of the [`Done::Loaded`] it came from).
    pub fn prepare(&self, id: &str, preset: Patch, base: u64) {
        self.ask(Job::Prepare(id.into(), preset, base));
    }

    /// Puts back what a project saved.
    pub fn restore(&self, id: &str, chosen: Chosen, preset: Patch) {
        self.switch(id, chosen, Some(preset));
    }

    /// Changes a setting of the preset playing, from outside the window.
    pub fn edit(&self, identifier: &str, value: f32) {
        self.ask(Job::Edit(identifier.into(), value));
    }

    /// Prepares what is playing again, for an output that started over.
    pub fn again(&self) {
        self.ask(Job::Again);
    }

    pub fn latest(&self) -> u64 {
        self.shared.latest.load(Ordering::SeqCst)
    }

    /// The number of the newest change of instrument or preset: a
    /// [`Done::Loaded`] older than it is stale.
    pub fn switched(&self) -> u64 {
        self.shared.switched.load(Ordering::SeqCst)
    }

    /// What is playing.
    pub fn now(&self) -> Now {
        locked(&self.shared.now).clone()
    }

    /// Looks at what is playing without copying it.
    pub fn read<R>(&self, look: impl FnOnce(&Now) -> R) -> R {
        look(&locked(&self.shared.now))
    }

    /// News from here on, for one listener at a time.
    pub fn listen(&self) -> Receiver<Done> {
        let (tell, news) = channel();
        *locked(&self.shared.listener) = Some(tell);
        news
    }

    pub fn output(&self) -> &dyn Output {
        &*self.shared.output
    }
}

/// The file names of the presets saved for an instrument, sorted.
pub fn saved_presets(id: &str) -> Vec<String> {
    let Ok(files) = std::fs::read_dir(library::user_presets_dir().join(id)) else { return Vec::new() };
    let mut names: Vec<String> = files
        .flatten()
        .map(|f| f.path())
        .filter(|p| p.extension().is_some_and(|e| e == "ron"))
        .filter_map(|p| Some(p.file_stem()?.to_string_lossy().into_owned()))
        .collect();
    names.sort();
    names
}

fn read_saved(inst: &Instrument, name: &str) -> Result<Patch, Error> {
    let path = library::user_presets_dir().join(inst.name()).join(format!("{name}.ron"));
    let saved = |source: Error| Error::Saved { path: path.clone(), source: Box::new(source) };
    let text = std::fs::read_to_string(&path)
        .map_err(|source| saved(Error::ReadFile { path: path.display().to_string(), source }))?;
    inst.saved(&text).map_err(saved)
}

/// The next request, with the settings to change on top of it: only the
/// newest request counts, but an edit must not be lost to one that came after
/// it, and an edited preset from before the newest switch is dropped.
fn next_job(
    requests: &Receiver<(u64, Job)>,
    output: &dyn Output,
    switched: &AtomicU64,
) -> Option<(u64, Job, Vec<(String, f32)>)> {
    let first = loop {
        match requests.recv_timeout(COLLECT_EVERY) {
            Ok(request) => break request,
            Err(RecvTimeoutError::Timeout) => output.collect(),
            Err(RecvTimeoutError::Disconnected) => return None,
        }
    };
    output.collect();
    let switched = switched.load(Ordering::SeqCst);
    let (mut generation, mut job) = (first.0, Job::Again);
    let mut edits = Vec::new();
    for (number, next) in std::iter::once(first).chain(requests.try_iter()) {
        generation = number;
        match next {
            Job::Edit(identifier, value) => edits.push((identifier, value)),
            Job::Again => {}
            Job::Prepare(.., base) if base < switched => {}
            other => {
                // A new preset starts from its own settings.
                if matches!(other, Job::Load(..) | Job::Restore(..)) {
                    edits.clear();
                }
                job = other;
            }
        }
    }
    Some((generation, job, edits))
}

/// The library, and the instrument loaded last, kept for the next preparation.
struct Shelf {
    library: Library,
    loaded: Option<Instrument>,
}

impl Shelf {
    fn instrument(&mut self, id: &str) -> Result<&Instrument, Error> {
        // Another instrument is let go before the new one loads.
        let instrument = match self.loaded.take().filter(|i| i.name() == id) {
            Some(i) => i,
            None => self.library.instrument(id)?,
        };
        Ok(self.loaded.insert(instrument))
    }
}

#[expect(clippy::needless_pass_by_value, reason = "the thread owns its end of the channel and its share")]
fn work(requests: Receiver<(u64, Job)>, shared: Arc<Shared>) {
    let mut shelf = match Library::open_default() {
        Ok(library) => Shelf { library, loaded: None },
        Err(e) => return shared.fail(None, &e),
    };
    while let Some((generation, job, edits)) = next_job(&requests, &*shared.output, &shared.switched) {
        // Another instrument or preset comes in; the rest prepare it again.
        let switches = matches!(job, Job::Load(..) | Job::Restore(..));
        let (id, chosen, preset) = {
            let mut now = locked(&shared.now);
            // The newest switch is taken up now, whether or not it prepares.
            if switches && now.switching.as_ref().is_some_and(|s| s.generation <= generation) {
                now.switching = None;
            }
            match job {
                Job::Load(id, chosen) => {
                    drop(now);
                    let inst = match shelf.instrument(&id) {
                        Ok(inst) => inst,
                        Err(e) => {
                            shared.fail(Some(generation), &e);
                            continue;
                        }
                    };
                    let preset = match &chosen {
                        Chosen::First => inst
                            .preset_names()
                            .first()
                            .ok_or_else(|| Error::NoPresets(id.clone()))
                            .and_then(|first| inst.patch(first)),
                        Chosen::Factory(name) => inst.patch(name),
                        Chosen::Saved(name) => read_saved(inst, name),
                    };
                    match preset {
                        Ok(preset) => {
                            let chosen = if chosen == Chosen::First {
                                Chosen::Factory(preset.name().to_owned())
                            } else {
                                chosen
                            };
                            (id, chosen, preset)
                        }
                        Err(e) => {
                            shared.fail(Some(generation), &e);
                            continue;
                        }
                    }
                }
                Job::Restore(id, chosen, preset) => (id, chosen, preset),
                Job::Prepare(id, preset, _) => (id, now.chosen.clone(), preset),
                Job::Edit(..) | Job::Again => match &now.preset {
                    Some(preset) => (now.id.clone(), now.chosen.clone(), preset.clone()),
                    None => continue,
                },
            }
        };
        let mut preset = preset;
        for (identifier, value) in &edits {
            let _ = preset.set(identifier, *value);
        }
        // Read before the lock: a project restored loads its instrument here.
        let incoming = if switches { shelf.instrument(&id).ok().map(|i| (i.panel(), i.played())) } else { None };
        let (panel, played) = incoming.unzip();
        {
            let mut now = locked(&shared.now);
            now.generation = generation;
            // Another instrument is played its own way; another preset of
            // the same keeps the mapping chosen for it.
            if let Some(played) = played.filter(|_| now.id.as_str() != id.as_str() || now.preset.is_none()) {
                shared.output.keyboards().set(played);
            }
            now.id.clone_from(&id);
            now.chosen = chosen;
            now.preset = Some(preset.clone());
            now.status = Status::Preparing(id.clone());
            if switches {
                now.factory = shelf.library.presets(&id).into_iter().map(str::to_owned).collect();
                now.factory_mics = preset.keyed().map(|p| p.microphones.clone());
                now.panel = panel.unwrap_or_default();
                shared.tell(Done::Loaded { generation, now: Box::new(now.clone()) });
            }
        }
        if !edits.is_empty() {
            shared.tell(Done::Edited(edits));
        }
        let inst = match shelf.instrument(&id) {
            Ok(inst) => inst,
            Err(e) => {
                shared.fail(Some(generation), &e);
                continue;
            }
        };
        let rate = match shared.output.rate() {
            Ok(Some(rate)) => rate,
            // Not yet: Session::again comes once there is a rate.
            Ok(None) => continue,
            Err(e) => {
                shared.fail(Some(generation), &e);
                continue;
            }
        };
        // A preparation that panics fails this request, not the thread: the
        // thread serves every later request, and the player it was building
        // is dropped whole, so nothing it touched is seen again.
        let prepared = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| inst.play(&preset, rate)))
            .unwrap_or_else(|panic| Err(Error::panicked(panic.as_ref())));
        match prepared {
            // Overtaken by another instrument or preset while it was prepared: it isn't heard.
            Ok(_) if generation < shared.switched.load(Ordering::SeqCst) => {}
            Ok(player) => match shared.output.play(&player) {
                Ok(()) => {
                    locked(&shared.now).status = Status::Playing { rate };
                    shared.tell(Done::Playing { generation, rate });
                }
                Err(e) => shared.fail(Some(generation), &e),
            },
            Err(e) => shared.fail(Some(generation), &e),
        }
    }
}
