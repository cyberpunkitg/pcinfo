//! AMD Software's settings, for the whole GPU and per game.
//!
//! ADLX knows only settings for the whole GPU, so a game's own settings are switched on when
//! its program starts and taken back when it ends. AMD Software's own profile files are never
//! written. One thread does all driver calls; the UI reads [`status`] and sends commands.
//!
//! Files in `%LOCALAPPDATA%\pcinfo`: `games.json` (the games and their settings) and
//! `game_profile_active.json` (exists while a game's settings are in force: what to put back,
//! also after a crash).

pub mod engine;
pub mod history;
pub mod meta;

use crate::adlx::{self, Setting};
use crate::tuning::store::{read_json, write_json};
use engine::{Active, Driver, Values};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

const GAMES: &str = "games.json";
const ACTIVE: &str = "game_profile_active.json";
const TICK: Duration = Duration::from_secs(1);
/// A game may restart itself: its settings stay this many ticks after its program ended.
const GRACE: u8 = 4;
/// A signal the monitor may not show goes back unless confirmed within this time.
pub const CONFIRM: Duration = Duration::from_secs(15);
const RISKY: [&str; 2] = ["color_depth", "pixel_format"];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Game {
    /// Program file name in lower case ("dota2.exe"): how the game is recognised.
    pub exe: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub hidden: bool,
    /// Use `set` while the game runs.
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub set: Values,
}

impl Game {
    fn has_profile(&self) -> bool {
        self.enabled && !self.set.is_empty()
    }
}

#[derive(Clone, Debug)]
pub struct Confirm {
    pub dev: String,
    pub id: String,
    pub old: i32,
    pub until: Instant,
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub gpu: String,
    /// Why there is nothing to set.
    pub unavailable: Option<String>,
    /// None until asked for with [`refresh`].
    pub settings: Option<Vec<Setting>>,
    pub active: Option<Active>,
    pub confirm: Option<Confirm>,
    /// What could not be set last time.
    pub problems: Vec<String>,
    pub busy: bool,
}

enum Cmd {
    Refresh,
    Set { dev: String, id: String, value: i32 },
    Keep,
    GamesChanged,
}

static STATUS: Mutex<Option<Status>> = Mutex::new(None);
static LIST: Mutex<Option<Vec<Game>>> = Mutex::new(None);
static SEND: OnceLock<Sender<Cmd>> = OnceLock::new();
static STOPPED: AtomicBool = AtomicBool::new(false);
/// Held while the driver is being changed, so the exit waits for a change to finish.
static WORK: Mutex<()> = Mutex::new(());

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn with<R>(f: impl FnOnce(&mut Status) -> R) -> R {
    f(lock(&STATUS).get_or_insert_default())
}

pub fn status() -> Status {
    with(|s| s.clone())
}

/// What the UI sees, for its tests; the thread does not run there.
#[cfg(test)]
pub fn pretend(st: Status) {
    with(|s| *s = st);
}

fn send(c: Cmd) {
    if let Some(s) = SEND.get() {
        with(|s| s.busy = true);
        let _ = s.send(c);
    }
}

pub fn refresh() {
    send(Cmd::Refresh);
}

/// Changes a setting for the whole GPU. **Writes to the driver.**
pub fn set(dev: &str, id: &str, value: i32) {
    send(Cmd::Set { dev: dev.into(), id: id.into(), value });
}

pub fn keep() {
    send(Cmd::Keep);
}

pub fn games() -> Vec<Game> {
    lock(&LIST).get_or_insert_with(|| read_json(GAMES).unwrap_or_default()).clone()
}

/// Saves a game; one without anything to remember is dropped.
pub fn save_game(g: Game) -> Result<(), String> {
    let mut l = lock(&LIST);
    let list = l.get_or_insert_with(|| read_json(GAMES).unwrap_or_default());
    list.retain(|x| x.exe != g.exe);
    if g.hidden || g.enabled || !g.set.is_empty() || !g.title.is_empty() {
        list.push(g);
        list.sort_by(|a, b| a.exe.cmp(&b.exe));
    }
    // Tests click around in the Games tab and must not touch the real file.
    let r = if cfg!(test) { Ok(()) } else { write_json(GAMES, &*list) };
    drop(l);
    send(Cmd::GamesChanged);
    r
}

/// The settings in force for this program, in a few words ("AMD Fluid Motion Frames, ...").
pub fn summary(exe: &str) -> Option<String> {
    with(|s| s.active.as_ref().filter(|a| a.exe.eq_ignore_ascii_case(exe)).map(|a| describe(&a.profile)))
}

/// "Radeon Chill, VSync: Always on".
pub fn describe(v: &Values) -> String {
    let part = |(k, v): (&String, &i32)| {
        let id = k.rsplit('/').next()?;
        let m = meta::meta(id)?;
        // The details of a feature go without saying.
        if meta::parent(id).is_some() {
            return None;
        }
        Some(match (meta::option_name(id, *v), m.options.is_empty() && m.unit.is_empty() && *v <= 1) {
            (Some(o), _) => format!("{}: {o}", m.label),
            (None, true) => if *v == 1 { m.label.to_string() } else { format!("{} off", m.label) },
            _ => format!("{} {v}", m.label),
        })
    };
    v.iter().filter_map(part).collect::<Vec<_>>().join(", ")
}

/// The AMD GPU whose settings are shown: a graphics card before graphics in the processor.
struct Gpu(usize);

impl Gpu {
    fn find() -> Result<(Gpu, String), String> {
        adlx::init()?;
        let all: Vec<adlx::Kv> = (0..adlx::gpu_count()).map(adlx::gpu_info).collect();
        let i = all.iter().position(|k| adlx::get(k, "", "type") == Some("Discrete")).or((!all.is_empty()).then_some(0)).ok_or("no AMD graphics card")?;
        Ok((Gpu(i), adlx::get(&all[i], "", "name").unwrap_or("AMD GPU").to_string()))
    }
}

impl Driver for Gpu {
    fn read(&self) -> Vec<Setting> {
        adlx::settings(self.0)
    }
    fn write(&self, dev: &str, id: &str, value: i32) -> Result<(), String> {
        adlx::setting_set(self.0, dev, id, value)
    }
    fn settle(&self) {
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Running programs by process id, kept up to date cheaply: only new ids are looked up.
#[derive(Default)]
struct Running(HashMap<u32, String>);

impl Running {
    fn update(&mut self) {
        let mut ids = vec![0u32; 4096];
        let mut bytes = 0u32;
        let ok = unsafe { windows::Win32::System::ProcessStatus::EnumProcesses(ids.as_mut_ptr(), (ids.len() * 4) as u32, &mut bytes) };
        if ok.is_err() {
            return;
        }
        ids.truncate(bytes as usize / 4);
        let set: std::collections::HashSet<u32> = ids.into_iter().collect();
        self.0.retain(|p, _| set.contains(p));
        for p in set {
            self.0.entry(p).or_insert_with(|| {
                let path = crate::procs::image_path(p).unwrap_or_default();
                path.rsplit('\\').next().unwrap_or_default().to_lowercase()
            });
        }
    }

    fn has(&self, exe: &str) -> bool {
        self.0.values().any(|e| e == exe)
    }
}

struct Worker {
    gpu: Option<Gpu>,
    running: Running,
    gone: u8,
    repaint: Box<dyn Fn() + Send>,
}

/// Starts the thread; `repaint` is called when [`status`] changed.
pub fn start(repaint: impl Fn() + Send + 'static) {
    let (tx, rx) = channel();
    if SEND.set(tx).is_err() {
        return;
    }
    with(|s| s.active = read_json(ACTIVE));
    let w = Worker { gpu: None, running: Running::default(), gone: 0, repaint: Box::new(repaint) };
    let _ = std::thread::Builder::new().name("radeon".into()).spawn(move || w.run(rx));
}

/// Takes a game's settings back before PC Info exits.
pub fn stop() {
    STOPPED.store(true, Ordering::SeqCst);
    let _work = lock(&WORK);
    if let Some(a) = with(|s| s.active.take())
        && let Ok((gpu, _)) = Gpu::find()
    {
        a.restore(&gpu);
        forget();
    }
    if let Some(c) = with(|s| s.confirm.take())
        && let Ok((gpu, _)) = Gpu::find()
    {
        let _ = gpu.write(&c.dev, &c.id, c.old);
    }
}

fn forget() {
    if let Some(d) = std::env::var_os("LOCALAPPDATA") {
        let _ = std::fs::remove_file(std::path::Path::new(&d).join("pcinfo").join(ACTIVE));
    }
}

impl Worker {
    fn run(mut self, rx: Receiver<Cmd>) {
        loop {
            // Nothing to watch: sleep until the UI asks for something.
            let watching = with(|s| s.active.is_some() || s.confirm.is_some()) || games().iter().any(Game::has_profile);
            let cmd = if watching {
                match rx.recv_timeout(TICK) {
                    Ok(c) => Some(c),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            } else {
                match rx.recv() {
                    Ok(c) => Some(c),
                    Err(_) => return,
                }
            };
            let _work = lock(&WORK);
            if STOPPED.load(Ordering::SeqCst) {
                return;
            }
            let asked = cmd.is_some();
            match cmd {
                Some(Cmd::Refresh) => self.read(),
                Some(Cmd::Set { dev, id, value }) => self.set(&dev, &id, value),
                Some(Cmd::Keep) => with(|s| s.confirm = None),
                Some(Cmd::GamesChanged) => self.games_changed(),
                None => {}
            }
            let changed = self.tick();
            if asked || changed {
                with(|s| s.busy = false);
                (self.repaint)();
            }
        }
    }

    fn gpu(&mut self) -> Option<&Gpu> {
        if self.gpu.is_none() {
            match Gpu::find() {
                Ok((g, name)) => {
                    self.gpu = Some(g);
                    with(|s| (s.gpu, s.unavailable) = (name, None));
                }
                Err(e) => with(|s| s.unavailable = Some(e)),
            }
        }
        self.gpu.as_ref()
    }

    fn read(&mut self) {
        let before = with(|s| s.settings.clone()).unwrap_or_default();
        let list = self.gpu().map(|g| engine::read_all(g, &before));
        with(|s| s.settings = list.or(s.settings.take()));
    }

    fn set(&mut self, dev: &str, id: &str, value: i32) {
        let key = format!("{dev}/{id}");
        // While a game's own value is in force, the change waits for the end of the game.
        let held = with(|s| {
            let Some(a) = s.active.as_mut() else { return false };
            let held = a.profile.contains_key(&key);
            a.before.insert(key.clone(), value);
            if !held {
                a.after.insert(key.clone(), value);
            }
            let _ = write_json(ACTIVE, &*a);
            held
        });
        if held {
            return;
        }
        let Some(gpu) = self.gpu() else { return };
        let old = gpu.read().into_iter().find(|s| s.dev == dev && s.id == id).map(|s| s.value);
        let problems = engine::apply(gpu, &Values::from([(key, value)]));
        if RISKY.contains(&id)
            && problems.is_empty()
            && let Some(old) = old.filter(|o| *o != value)
        {
            with(|s| s.confirm = Some(Confirm { dev: dev.into(), id: id.into(), old, until: Instant::now() + CONFIRM }));
        }
        with(|s| s.problems = problems);
        self.read();
    }

    /// The settings of the running game were edited: only the difference goes to the driver.
    /// Without a profile any more, the old settings come back.
    fn games_changed(&mut self) {
        let Some(a) = with(|s| s.active.clone()) else { return };
        let Some(g) = games().into_iter().find(|g| g.exe == a.exe && g.has_profile()) else { return self.end() };
        if g.set == a.profile {
            return;
        }
        let Some(gpu) = self.gpu() else { return };
        let (mut next, write) = a.plan_change(&engine::values(&gpu.read()), &g.set);
        // As in `begin`: nothing is written that could not be put back after a crash.
        if let Err(e) = write_json(ACTIVE, &next) {
            with(|s| s.problems = vec![format!("The game's settings were not changed: {e}")]);
            return;
        }
        let problems = next.change(gpu, &write, a.profile.keys().any(|k| !g.set.contains_key(k)));
        let _ = write_json(ACTIVE, &next);
        with(|s| (s.active, s.problems) = (Some(next), problems));
        self.read();
    }

    /// Takes the active game's settings back.
    fn end(&mut self) {
        let Some(a) = with(|s| s.active.clone()) else { return };
        let Some(gpu) = self.gpu() else { return };
        let problems = a.restore(gpu);
        forget();
        with(|s| (s.active, s.problems) = (None, problems));
        self.gone = 0;
        self.read();
    }

    fn begin(&mut self, g: &Game) {
        let Some(gpu) = self.gpu() else { return };
        let mut a = Active::plan(&g.exe, if g.title.is_empty() { &g.exe } else { &g.title }, engine::values(&gpu.read()), &g.set);
        // Without the file nothing could be put back after a crash: better not to start.
        if let Err(e) = write_json(ACTIVE, &a) {
            with(|s| s.problems = vec![format!("The game's settings were not switched on: {e}")]);
            return;
        }
        let problems = engine::apply(gpu, &g.set);
        a.after = engine::values(&gpu.read());
        let _ = write_json(ACTIVE, &a);
        with(|s| (s.active, s.problems) = (Some(a), problems));
        self.read();
    }

    /// Returns whether anything changed.
    fn tick(&mut self) -> bool {
        let mut changed = false;
        if let Some(c) = with(|s| s.confirm.take_if(|c| Instant::now() >= c.until)) {
            if let Some(gpu) = self.gpu() {
                let _ = gpu.write(&c.dev, &c.id, c.old);
            }
            self.read();
            changed = true;
        }
        let active = with(|s| s.active.as_ref().map(|a| a.exe.clone()));
        let wanted: Vec<Game> = games().into_iter().filter(Game::has_profile).collect();
        if active.is_none() && wanted.is_empty() {
            return changed;
        }
        self.running.update();
        if let Some(exe) = active {
            if self.running.has(&exe) {
                self.gone = 0;
                return changed;
            }
            self.gone += 1;
            if self.gone < GRACE {
                return changed;
            }
            self.end();
            changed = true;
            // The driver is not ready (right after logon): try again on a later tick.
            if with(|s| s.active.is_some()) {
                self.gone = 0;
                return changed;
            }
        }
        if let Some(g) = wanted.iter().find(|g| self.running.has(&g.exe)) {
            self.begin(g);
            changed = true;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions() {
        let v: Values = [("/chill", 1), ("/chill.min", 60), ("/vsync", 3), ("/boost", 0), ("ab12/saturation", 120)].into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        let d = describe(&v);
        for part in ["Radeon Chill", "Radeon Boost off", "Always on", "Saturation 120"] {
            assert!(d.contains(part), "{d}");
        }
        assert!(!d.contains("minimum"), "{d}");
    }

    #[test]
    fn running_programs() {
        let mut r = Running::default();
        r.update();
        let me = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_lowercase();
        assert!(r.has(&me) && !r.has("no-such-game.exe"));
    }
}
