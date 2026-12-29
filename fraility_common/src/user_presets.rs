//! The user's own presets: one JSON file each, in a folder that both plugins
//! and all instances share.
//!
//! ```json
//! { "format": 1, "plugin": "synth", "name": "Night Pad",
//!   "snapshot": { "version": 4, "params": { "rv_mix": 0.4 }, "steps": [...] } }
//! ```
//!
//! Everything here reads or writes the disk or allocates: call it from the
//! GUI thread only, never from the audio thread.
//!
//! Files are untrusted. Ones that are damaged, too big or from a newer
//! version are left out of the list and are never written over, and what does
//! load is clamped to what the plugins accept.

use crate::ab::{Snapshot, SNAPSHOT_VERSION};
use crate::migrate;
use fraility_dsp::Step;
use nih_plug::prelude::Params;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

const FORMAT: u64 = 1;
const SUFFIX: &str = ".fraility.json";
const MAX_FILE_BYTES: u64 = 256 * 1024;
const MAX_FILES: usize = 1000;
pub(crate) const MAX_NAME_CHARS: usize = 48;

/// The plugin a preset was saved from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginKind {
    Synth,
    Fx,
}

/// A loaded preset. The snapshot is current and safe to apply.
#[derive(Debug, Clone, PartialEq)]
pub struct UserPreset {
    pub name: String,
    pub kind: PluginKind,
    pub snapshot: Snapshot,
}

/// One preset in the library's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub kind: PluginKind,
    path: PathBuf,
}

#[derive(Debug)]
pub enum PresetError {
    /// The name is empty, too long or has control characters.
    Name,
    /// A preset has this name and overwriting was not asked for.
    Exists,
    /// Saved by a newer version of the plugins.
    Newer,
    /// Too big, or not a preset.
    Damaged,
    /// The entry is not a preset file in this library's folder.
    NotInLibrary,
    Io(io::Error),
}

impl std::fmt::Display for PresetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Name => write!(f, "A preset name needs 1 to {MAX_NAME_CHARS} characters."),
            Self::Exists => f.write_str("A preset with this name already exists."),
            Self::Newer => f.write_str("This preset was made with a newer version of Fraility."),
            Self::Damaged => f.write_str("This preset file is damaged or too big."),
            Self::NotInLibrary => f.write_str("This is no longer a preset file in your library."),
            Self::Io(e) => write!(f, "Could not read or write the preset file: {e}."),
        }
    }
}

impl std::error::Error for PresetError {}

impl From<io::Error> for PresetError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// What a preset file holds.
#[derive(Serialize)]
struct PresetFile<'a> {
    format: u64,
    plugin: PluginKind,
    name: &'a str,
    snapshot: &'a Snapshot,
}

/// A preset file that passed every check, its snapshot not yet migrated.
struct Parsed {
    name: String,
    kind: PluginKind,
    snapshot: Value,
}

/// The presets in one folder, as of the last [`Library::refresh`].
#[derive(Debug)]
pub struct Library {
    pub dir: PathBuf,
    entries: Vec<Entry>,
    list_error: Option<PresetError>,
}

impl Library {
    /// `$XDG_DATA_HOME/fraility/presets` (or under `~/.local/share`), and
    /// `%APPDATA%\Fraility\Presets` on Windows.
    pub fn default_dir() -> Option<PathBuf> {
        default_dir_from(cfg!(windows), |key| std::env::var_os(key))
    }

    /// Reads `dir`. A missing folder is an empty library.
    pub fn open(dir: PathBuf) -> Self {
        let mut library = Self {
            dir,
            entries: Vec::new(),
            list_error: None,
        };
        library.refresh();
        library
    }

    /// Sorted by name, ignoring case. Does not touch the disk.
    pub fn list(&self) -> &[Entry] {
        &self.entries
    }

    /// Why the last read of the folder failed, if it did: the list is then
    /// empty although there may be presets. A missing folder is no failure.
    pub fn list_error(&self) -> Option<&PresetError> {
        self.list_error.as_ref()
    }

    /// Reads the folder again.
    pub fn refresh(&mut self) {
        self.list_error = None;
        let files = match fs::read_dir(&self.dir) {
            Ok(files) => Some(files),
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    self.list_error = Some(e.into());
                }
                None
            }
        };
        self.entries = files
            .into_iter()
            .flatten()
            .flatten()
            // `file_type` does not follow symlinks.
            .filter(|f| is_preset_name(&f.path()) && f.file_type().is_ok_and(|t| t.is_file()))
            .take(MAX_FILES)
            .filter_map(|f| {
                let path = f.path();
                let Parsed { name, kind, .. } = read(&path).ok()?;
                Some(Entry { name, kind, path })
            })
            .collect();
        self.entries
            .sort_by_cached_key(|e| (e.name.to_lowercase(), e.name.clone(), e.path.clone()));
    }

    /// Writes a preset, creating the folder if needed. Names that differ only
    /// in case are the same preset.
    pub fn save(
        &mut self,
        name: &str,
        kind: PluginKind,
        snapshot: &Snapshot,
        overwrite: bool,
    ) -> Result<(), PresetError> {
        let name = valid_name(name).ok_or(PresetError::Name)?;
        let bytes = serde_json::to_vec(&PresetFile {
            format: FORMAT,
            plugin: kind,
            name,
            snapshot,
        })
        .map_err(io::Error::from)?;
        fs::create_dir_all(&self.dir)?;
        // Another instance may have saved since the last read.
        self.refresh();
        match self.entries.iter().find(|e| same_name(&e.name, name)) {
            Some(_) if !overwrite => return Err(PresetError::Exists),
            Some(entry) => replace(&entry.path, &bytes)?,
            None => self.add(name, &bytes)?,
        }
        self.refresh();
        Ok(())
    }

    /// Writes a new file. Whatever is already there, listed or not, is left
    /// alone and the file gets a numbered name instead.
    fn add(&self, name: &str, bytes: &[u8]) -> Result<(), PresetError> {
        let stem = file_stem(name);
        for n in 1..=MAX_FILES {
            let number = if n > 1 {
                format!("-{n}")
            } else {
                String::new()
            };
            let path = self.dir.join(format!("{stem}{number}{SUFFIX}"));
            // Claims the name, so no other instance can take it meanwhile.
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(claim) => {
                    drop(claim);
                    return replace(&path, bytes).map_err(|e| {
                        let _ = fs::remove_file(&path);
                        e.into()
                    });
                }
                Err(_) if path.symlink_metadata().is_ok() => {}
                Err(e) => return Err(e.into()),
            }
        }
        Err(PresetError::Exists)
    }

    /// Reads a listed preset, converting an older snapshot. `scratch` is a
    /// default instance of the plugin's params, as for
    /// [`migrate::migrate_state`]; it may be modified.
    pub fn load(&self, entry: &Entry, scratch: &dyn Params) -> Result<UserPreset, PresetError> {
        let parsed = self.read_listed(entry)?;
        let migrated = migrate::migrate_snapshot(parsed.snapshot, scratch);
        let mut snapshot = Snapshot::deserialize(migrated).map_err(|_| PresetError::Damaged)?;
        for step in snapshot.steps.iter_mut().flatten() {
            *step = Step::unpack(*step).pack();
        }
        Ok(UserPreset {
            name: parsed.name,
            kind: parsed.kind,
            snapshot,
        })
    }

    /// Removes a listed preset. One that is already gone is not an error; a
    /// file that no longer holds that preset is left alone.
    pub fn delete(&mut self, entry: &Entry) -> Result<(), PresetError> {
        let removed = self
            .read_listed(entry)
            .and_then(|_| Ok(fs::remove_file(&entry.path)?));
        self.refresh();
        match removed {
            Err(PresetError::Io(e)) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    /// Reads the file behind `entry`, which another instance may since have
    /// given to a different preset. Only regular preset files in this folder
    /// are read or removed.
    fn read_listed(&self, entry: &Entry) -> Result<Parsed, PresetError> {
        if entry.path.parent() != Some(&self.dir) || !is_preset_name(&entry.path) {
            return Err(PresetError::NotInLibrary);
        }
        if !entry.path.symlink_metadata()?.is_file() {
            return Err(PresetError::NotInLibrary);
        }
        let parsed = read(&entry.path)?;
        if !same_name(&parsed.name, &entry.name) || parsed.kind != entry.kind {
            return Err(PresetError::NotInLibrary);
        }
        Ok(parsed)
    }
}

/// Names that differ only in case are the same preset.
fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn is_preset_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with(SUFFIX))
}

fn read(path: &Path) -> Result<Parsed, PresetError> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(PresetError::Damaged);
    }
    parse(&bytes)
}

fn parse(bytes: &[u8]) -> Result<Parsed, PresetError> {
    use PresetError::{Damaged, Newer};
    let mut file: Value = serde_json::from_slice(bytes).map_err(|_| Damaged)?;
    match file.get("format").and_then(Value::as_u64) {
        Some(FORMAT) => {}
        Some(f) if f > FORMAT => return Err(Newer),
        _ => return Err(Damaged),
    }
    let name = file.get("name").and_then(Value::as_str);
    let name = name.and_then(valid_name).ok_or(Damaged)?.to_owned();
    let kind = file.get("plugin").ok_or(Damaged)?;
    let kind = PluginKind::deserialize(kind).map_err(|_| Damaged)?;
    let mut snapshot = file.get_mut("snapshot").ok_or(Damaged)?.take();
    let version = snapshot.get("version").and_then(Value::as_u64);
    if version.is_some_and(|v| v > u64::from(SNAPSHOT_VERSION)) {
        return Err(Newer);
    }
    let params = snapshot.get_mut("params").and_then(Value::as_object_mut);
    params.ok_or(Damaged)?.retain(|_, value| {
        // JSON has no NaN or infinity: they arrive as null and are dropped.
        let number = value.as_f64();
        if let Some(n) = number {
            *value = Value::from(n.clamp(0.0, 1.0));
        }
        number.is_some()
    });
    Snapshot::deserialize(&snapshot).map_err(|_| Damaged)?;
    Ok(Parsed {
        name,
        kind,
        snapshot,
    })
}

fn valid_name(name: &str) -> Option<&str> {
    let name = name.trim();
    let fits = (1..=MAX_NAME_CHARS).contains(&name.chars().count());
    (fits && !name.chars().any(char::is_control)).then_some(name)
}

/// A file name for `name` that every system accepts. The real name is kept
/// inside the file, so this may lose detail.
fn file_stem(name: &str) -> String {
    let safe = |c: char| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_');
    let stem: String = name
        .chars()
        .map(|c| if safe(c) { c } else { '_' })
        .collect();
    // Windows device names.
    let upper = stem.to_uppercase();
    let numbered = upper
        .strip_prefix("COM")
        .or_else(|| upper.strip_prefix("LPT"));
    let reserved = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || numbered.is_some_and(|n| n.chars().count() == 1 && n.chars().all(char::is_numeric));
    if reserved {
        format!("_{stem}")
    } else {
        stem
    }
}

/// Writes `target` through a temp file beside it, so a reader never sees half
/// a preset. Replaces an existing file, on Windows too.
fn replace(target: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let temp = target.with_file_name(format!(
        ".{}-{}-{nanos}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| fs::rename(&temp, target));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn default_dir_from(windows: bool, var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let dir = |key| var(key).filter(|v| !v.is_empty()).map(PathBuf::from);
    if windows {
        return Some(dir("APPDATA")?.join("Fraility").join("Presets"));
    }
    // The XDG spec says to ignore a relative path.
    let absolute = |key| dir(key).filter(|d| d.has_root());
    let data = absolute("XDG_DATA_HOME")
        .or_else(|| Some(absolute("HOME")?.join(".local").join("share")))?;
    Some(data.join("fraility").join("presets"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wall::{ids, AnalogChoice, WallParams};
    use fraility_dsp::{Step, StepMode};
    use nih_plug::prelude::Param;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A folder of this test's own, removed afterwards.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "fraility-presets-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn library(&self) -> Library {
            Library::open(self.0.clone())
        }

        fn files(&self) -> Vec<String> {
            let mut files: Vec<String> = fs::read_dir(&self.0)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            files.sort();
            files
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn snapshot(mix: f32) -> Snapshot {
        let mut s = Snapshot {
            version: SNAPSHOT_VERSION,
            ..Snapshot::default()
        };
        s.params.insert("rv_mix".into(), mix);
        s.steps[1][2] = Step::at(StepMode::Stutter, 40).pack();
        s
    }

    fn names(lib: &Library) -> Vec<&str> {
        lib.list().iter().map(|e| e.name.as_str()).collect()
    }

    fn load(lib: &Library, name: &str) -> Result<UserPreset, PresetError> {
        let entry = lib.list().iter().find(|e| e.name == name).unwrap();
        lib.load(entry, &WallParams::default())
    }

    /// A snapshot from a version of the plugins newer than this one.
    fn newer() -> String {
        format!(r#"{{"version":{},"params":{{}}}}"#, SNAPSHOT_VERSION + 1)
    }

    fn file(format: u32, name: &str, snapshot: &str) -> String {
        format!(r#"{{"format":{format},"plugin":"fx","name":"{name}","snapshot":{snapshot}}}"#)
    }

    #[test]
    fn a_saved_preset_loads_back_unchanged() {
        let tmp = TempDir::new();
        let mut lib = tmp.library();
        lib.save("  Night Pad ", PluginKind::Synth, &snapshot(0.4), false)
            .unwrap();
        for lib in [&lib, &tmp.library()] {
            assert_eq!(names(lib), ["Night Pad"]);
            assert_eq!(lib.list()[0].kind, PluginKind::Synth);
            let want = UserPreset {
                name: "Night Pad".into(),
                kind: PluginKind::Synth,
                snapshot: snapshot(0.4),
            };
            assert_eq!(load(lib, "Night Pad").unwrap(), want);
        }
        assert_eq!(tmp.files(), ["Night Pad.fraility.json"]);
    }

    #[test]
    fn hostile_and_unusual_names_stay_inside_the_folder() {
        let tmp = TempDir::new();
        let dir = tmp.0.join("library");
        let mut lib = Library::open(dir.clone());
        let all = [
            "../x",
            "..",
            ".",
            "CON",
            "lpt1",
            "nul.txt",
            "a/b",
            "a\\b",
            "a_b",
            "c:d*e?",
            "\u{1F3B9} keys",
            "\u{1F3B9}",
            "\u{11F}\u{FC}\u{15F}i\u{F6}\u{E7}",
            &"\u{10348}".repeat(48),
        ];
        for (i, name) in all.iter().enumerate() {
            lib.save(name, PluginKind::Fx, &snapshot(i as f32 / 20.0), false)
                .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        }
        assert_eq!(lib.list().len(), all.len());
        for (i, name) in all.iter().enumerate() {
            let got = load(&lib, name).unwrap();
            assert_eq!(got.snapshot, snapshot(i as f32 / 20.0), "{name}");
        }
        assert_eq!(tmp.files(), ["library"]);
        for entry in fs::read_dir(&dir).unwrap() {
            let file = entry.unwrap().file_name().into_string().unwrap();
            let stem = file.strip_suffix(SUFFIX).unwrap();
            assert!(!stem.is_empty() && !stem.contains(['.', '/', '\\', ':', '*', '?']));
            assert!(!["con", "lpt1", "nul"].contains(&stem.to_lowercase().as_str()));
        }
    }

    #[test]
    fn names_must_be_1_to_48_characters() {
        let tmp = TempDir::new();
        let mut lib = tmp.library();
        for name in ["", "   ", "a\nb", &"x".repeat(49)] {
            let got = lib.save(name, PluginKind::Fx, &snapshot(0.0), false);
            assert!(matches!(got, Err(PresetError::Name)), "{name:?}");
        }
        assert!(tmp.files().is_empty());
        lib.save(&"\u{11F}".repeat(48), PluginKind::Fx, &snapshot(0.0), false)
            .unwrap();
    }

    #[test]
    fn a_name_is_only_overwritten_when_asked() {
        let tmp = TempDir::new();
        let mut lib = tmp.library();
        // Saved by another instance after this one read the folder.
        tmp.library()
            .save("Pad", PluginKind::Fx, &snapshot(0.1), false)
            .unwrap();
        for name in ["Pad", "pAD "] {
            let got = lib.save(name, PluginKind::Fx, &snapshot(0.2), false);
            assert!(matches!(got, Err(PresetError::Exists)), "{name}");
        }
        assert_eq!(load(&lib, "Pad").unwrap().snapshot, snapshot(0.1));
        lib.save("PAD", PluginKind::Synth, &snapshot(0.3), true)
            .unwrap();
        assert_eq!(names(&lib), ["PAD"]);
        assert_eq!(load(&lib, "PAD").unwrap().snapshot, snapshot(0.3));
        assert_eq!(tmp.files(), ["Pad.fraility.json"]);
    }

    #[test]
    fn the_list_is_sorted_ignoring_case() {
        let tmp = TempDir::new();
        let mut lib = tmp.library();
        for name in ["beta", "Gamma", "Alpha"] {
            lib.save(name, PluginKind::Fx, &snapshot(0.0), false)
                .unwrap();
        }
        assert_eq!(names(&lib), ["Alpha", "beta", "Gamma"]);
    }

    #[test]
    fn bad_files_are_skipped_and_never_written_over() {
        let tmp = TempDir::new();
        let good = r#"{"version":3,"params":{}}"#;
        let bad = [
            ("cut", file(1, "cut", good)[..30].to_owned()),
            ("big", file(1, "big", good) + &" ".repeat(1 << 20)),
            ("format", file(2, "format", good)),
            ("newer", file(1, "newer", &newer())),
            (
                "shape",
                file(1, "shape", r#"{"version":3,"params":{},"steps":[1]}"#),
            ),
            ("noname", file(1, " ", good)),
        ];
        for (stem, text) in &bad {
            fs::write(tmp.0.join(format!("{stem}{SUFFIX}")), text).unwrap();
        }
        fs::write(tmp.0.join("other.json"), file(1, "other", good)).unwrap();
        fs::create_dir(tmp.0.join(format!("folder{SUFFIX}"))).unwrap();
        fs::write(tmp.0.join(format!("ok{SUFFIX}")), file(1, "ok", good)).unwrap();
        let mut lib = tmp.library();
        assert_eq!(names(&lib), ["ok"]);
        for (stem, text) in &bad {
            lib.save(stem, PluginKind::Fx, &snapshot(0.5), true)
                .unwrap();
            let kept = fs::read_to_string(tmp.0.join(format!("{stem}{SUFFIX}"))).unwrap();
            assert_eq!(&kept, text, "{stem}");
        }
        assert_eq!(lib.list().len(), bad.len() + 1);
    }

    #[test]
    fn the_number_of_files_read_is_capped() {
        let tmp = TempDir::new();
        let text = file(1, "many", r#"{"version":3,"params":{}}"#);
        for i in 0..=MAX_FILES {
            fs::write(tmp.0.join(format!("{i}{SUFFIX}")), &text).unwrap();
        }
        assert_eq!(tmp.library().list().len(), MAX_FILES);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_not_followed() {
        let tmp = TempDir::new();
        let outside = TempDir::new();
        let target = outside.0.join(format!("linked{SUFFIX}"));
        let text = file(1, "linked", r#"{"version":3,"params":{}}"#);
        fs::write(&target, &text).unwrap();
        let link = tmp.0.join(format!("linked{SUFFIX}"));
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let mut lib = tmp.library();
        assert!(lib.list().is_empty());
        lib.save("linked", PluginKind::Fx, &snapshot(0.5), true)
            .unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), text);
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());

        // A listed file swapped for a link is neither read nor removed.
        let entry = lib.list()[0].clone();
        fs::remove_file(&entry.path).unwrap();
        std::os::unix::fs::symlink(&target, &entry.path).unwrap();
        assert!(lib.load(&entry, &WallParams::default()).is_err());
        assert!(lib.delete(&entry).is_err());
        assert!(fs::symlink_metadata(&entry.path).is_ok() && target.exists());
    }

    #[test]
    fn a_file_replaced_by_a_newer_version_says_so() {
        let tmp = TempDir::new();
        let mut lib = tmp.library();
        lib.save("Pad", PluginKind::Fx, &snapshot(0.1), false)
            .unwrap();
        let path = tmp.0.join(format!("Pad{SUFFIX}"));
        for text in [
            file(1, "Pad", &newer()),
            file(1, "Pad", r#"{"version":4294967296,"params":{}}"#),
            file(2, "Pad", r#"{}"#),
        ] {
            fs::write(&path, text).unwrap();
            let err = load(&lib, "Pad").unwrap_err();
            assert!(err.to_string().contains("newer version"), "{err}");
        }
    }

    #[test]
    fn values_from_a_file_are_dropped_or_clamped() {
        let tmp = TempDir::new();
        // `save` writes NaN and infinity as null.
        let mut s = snapshot(f32::NAN);
        s.params.insert("high".into(), 7.0);
        s.params.insert("low".into(), -1.0);
        s.params.insert("huge".into(), f32::MAX);
        s.params.insert("inf".into(), f32::INFINITY);
        s.steps[0][0] = u32::MAX;
        let mut lib = tmp.library();
        lib.save("wild", PluginKind::Fx, &s, false).unwrap();
        let got = load(&lib, "wild").unwrap().snapshot;
        let want = [("high", 1.0), ("huge", 1.0), ("low", 0.0)];
        assert_eq!(got.params, want.map(|(k, v)| (k.to_owned(), v)).into());
        assert_eq!(got.steps[0][0], Step::unpack(u32::MAX).pack());
        assert_eq!(got.steps[1][2], s.steps[1][2]);
    }

    #[test]
    fn an_older_snapshot_is_migrated_on_load() {
        let tmp = TempDir::new();
        let old = r#"{"version":2,"params":{"d1_analog":1.0,"rv_mix":0.25}}"#;
        fs::write(tmp.0.join(format!("old{SUFFIX}")), file(1, "old", old)).unwrap();
        let got = load(&tmp.library(), "old").unwrap().snapshot;
        let w = WallParams::default();
        assert_eq!(got.version, SNAPSHOT_VERSION);
        assert_eq!(got.params["rv_mix"], 0.25);
        assert_eq!(
            got.params[ids::D1_ANALOG],
            w.dirt1.analog.preview_normalized(AnalogChoice::AmpSag)
        );
        assert_eq!(got.params[ids::RV_SHIMMER], 0.0);
        assert_eq!(
            got.steps,
            fraility_dsp::LEGACY_PATTERNS.map(|p| fraility_dsp::pack_pattern(&p))
        );
    }

    #[test]
    fn a_snapshot_from_before_follow_loads_with_it_off() {
        let tmp = TempDir::new();
        let old = r#"{"version":3,"params":{}}"#;
        fs::write(tmp.0.join(format!("old{SUFFIX}")), file(1, "old", old)).unwrap();
        let got = load(&tmp.library(), "old").unwrap().snapshot;
        assert_eq!(got.params[ids::RV_FOLLOW], 0.0);
        assert_eq!(got.params[ids::RV_MELT], 0.6);
    }

    #[test]
    fn delete_removes_only_library_presets() {
        let tmp = TempDir::new();
        let other = TempDir::new();
        let mut lib = tmp.library();
        lib.save("mine", PluginKind::Fx, &snapshot(0.1), false)
            .unwrap();
        let mut elsewhere = other.library();
        elsewhere
            .save("theirs", PluginKind::Fx, &snapshot(0.1), false)
            .unwrap();
        let theirs = elsewhere.list()[0].clone();
        assert!(lib.delete(&theirs).is_err());
        assert!(lib.load(&theirs, &WallParams::default()).is_err());
        assert_eq!(other.files().len(), 1);
        let mine = lib.list()[0].clone();
        lib.delete(&mine).unwrap();
        assert!(lib.list().is_empty() && tmp.files().is_empty());
        // Already gone, as when another instance deleted it.
        lib.delete(&mine).unwrap();
    }

    /// A library holding "a/b", whose file another instance then gave to "a_b".
    fn stale(tmp: &TempDir) -> (Library, Entry) {
        let mut lib = tmp.library();
        lib.save("a/b", PluginKind::Fx, &snapshot(0.1), false)
            .unwrap();
        let entry = lib.list()[0].clone();
        let mut other = tmp.library();
        other.delete(&entry).unwrap();
        other
            .save("a_b", PluginKind::Fx, &snapshot(0.2), false)
            .unwrap();
        assert_eq!(other.list()[0].path, entry.path);
        (lib, entry)
    }

    #[test]
    fn a_stale_entry_neither_loads_nor_deletes_the_preset_that_took_its_file() {
        let tmp = TempDir::new();
        let (mut lib, entry) = stale(&tmp);
        let got = lib.load(&entry, &WallParams::default());
        assert!(matches!(got, Err(PresetError::NotInLibrary)), "{got:?}");
        let got = lib.delete(&entry);
        assert!(matches!(got, Err(PresetError::NotInLibrary)), "{got:?}");
        assert_eq!(names(&lib), ["a_b"]);
        assert_eq!(load(&lib, "a_b").unwrap().snapshot, snapshot(0.2));
    }

    #[test]
    fn a_stale_list_does_not_overwrite_the_preset_that_took_the_file() {
        let tmp = TempDir::new();
        let (mut lib, _) = stale(&tmp);
        lib.save("a/b", PluginKind::Fx, &snapshot(0.3), true)
            .unwrap();
        assert_eq!(names(&lib), ["a/b", "a_b"]);
        assert_eq!(load(&lib, "a_b").unwrap().snapshot, snapshot(0.2));
        assert_eq!(load(&lib, "a/b").unwrap().snapshot, snapshot(0.3));
    }

    #[test]
    fn an_entry_whose_file_changed_is_not_deleted() {
        let tmp = TempDir::new();
        let mut lib = tmp.library();
        let good = r#"{"version":3,"params":{}}"#;
        type Case = (String, fn(&PresetError) -> bool);
        let changed: [Case; 3] = [
            // The same name, saved by the other plugin.
            (file(1, "Pad", good).replace("\"fx\"", "\"synth\""), |e| {
                matches!(e, PresetError::NotInLibrary)
            }),
            (file(2, "Pad", good), |e| matches!(e, PresetError::Newer)),
            ("{".into(), |e| matches!(e, PresetError::Damaged)),
        ];
        let path = tmp.0.join(format!("Pad{SUFFIX}"));
        for (text, expected) in changed {
            fs::write(&path, file(1, "Pad", good)).unwrap();
            lib.refresh();
            let entry = lib.list()[0].clone();
            fs::write(&path, &text).unwrap();
            let err = lib.delete(&entry).unwrap_err();
            assert!(expected(&err), "{text}: {err:?}");
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
        // A change of case is still the same preset.
        fs::write(&path, file(1, "Pad", good)).unwrap();
        lib.refresh();
        let entry = lib.list()[0].clone();
        fs::write(&path, file(1, "PAD", good)).unwrap();
        lib.delete(&entry).unwrap();
        assert!(tmp.files().is_empty());
    }

    #[test]
    fn an_unreadable_folder_is_not_mistaken_for_an_empty_one() {
        let tmp = TempDir::new();
        let dir = tmp.0.join("library");
        let mut lib = Library::open(dir.clone());
        assert!(lib.list_error().is_none(), "a missing folder is fine");
        fs::write(&dir, "").unwrap();
        lib.refresh();
        assert!(matches!(lib.list_error(), Some(PresetError::Io(_))));
        fs::remove_file(&dir).unwrap();
        fs::create_dir(&dir).unwrap();
        lib.refresh();
        assert!(lib.list_error().is_none());
    }

    #[test]
    fn a_missing_folder_lists_empty_and_save_creates_it() {
        let tmp = TempDir::new();
        let mut lib = Library::open(tmp.0.join("a/b"));
        assert!(lib.list().is_empty());
        lib.save("one", PluginKind::Fx, &snapshot(0.0), false)
            .unwrap();
        assert_eq!(names(&lib), ["one"]);
    }

    /// A file where the folder should be fails for every user on every
    /// system, unlike a read-only folder.
    #[test]
    fn an_unusable_folder_gives_an_error() {
        let tmp = TempDir::new();
        fs::write(tmp.0.join("taken"), "").unwrap();
        let mut lib = Library::open(tmp.0.join("taken"));
        let err = lib
            .save("one", PluginKind::Fx, &snapshot(0.0), false)
            .unwrap_err();
        assert!(matches!(err, PresetError::Io(_)), "{err:?}");
        assert!(err.to_string().starts_with("Could not"), "{err}");
    }

    #[test]
    fn a_failed_write_leaves_no_temp_file() {
        let tmp = TempDir::new();
        let target = tmp.0.join("folder");
        fs::create_dir(&target).unwrap();
        assert!(replace(&target, b"x").is_err());
        assert_eq!(tmp.files(), ["folder"]);
    }

    #[test]
    fn the_default_folder_follows_the_system() {
        let env = |vars: &'static [(&'static str, &'static str)]| {
            move |key: &str| {
                let found = vars.iter().find(|(k, _)| *k == key);
                found.map(|(_, v)| std::ffi::OsString::from(v))
            }
        };
        let got = default_dir_from(false, env(&[("XDG_DATA_HOME", "/data"), ("HOME", "/h")]));
        assert_eq!(got, Some(PathBuf::from("/data/fraility/presets")));
        for vars in [
            &[("HOME", "/h")][..],
            &[("XDG_DATA_HOME", ""), ("HOME", "/h")],
            &[("XDG_DATA_HOME", "relative"), ("HOME", "/h")],
        ] {
            let got = default_dir_from(false, env(vars));
            assert_eq!(got, Some(PathBuf::from("/h/.local/share/fraility/presets")));
        }
        let got = default_dir_from(true, env(&[("APPDATA", "roaming"), ("HOME", "/h")]));
        assert_eq!(
            got,
            Some(Path::new("roaming").join("Fraility").join("Presets"))
        );
        assert_eq!(default_dir_from(false, env(&[])), None);
        assert_eq!(default_dir_from(true, env(&[("APPDATA", "")])), None);
    }
}
