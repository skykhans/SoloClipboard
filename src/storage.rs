use crate::clipboard::ClipboardEntry;
use crate::desktop::Settings;
use serde::{de::DeserializeOwned, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

pub struct Storage {
    directory: PathBuf,
    _lock: File,
}

impl Storage {
    pub fn open() -> Result<(Self, Vec<ClipboardEntry>), String> {
        let local_data = std::env::var_os("LOCALAPPDATA").ok_or("找不到 LOCALAPPDATA")?;
        let directory = PathBuf::from(local_data).join("SoloClipboard");
        fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join("history.lock"))
            .map_err(|error| error.to_string())?;
        lock.try_lock().map_err(|error| match error {
            fs::TryLockError::WouldBlock => "历史记录正由另一个窗口使用".to_string(),
            fs::TryLockError::Error(error) => error.to_string(),
        })?;
        let history = match Self::read(&directory.join("history.json")) {
            Ok(history) => history,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error.to_string()),
        };
        Ok((
            Self {
                directory,
                _lock: lock,
            },
            history,
        ))
    }

    pub fn read(path: &Path) -> io::Result<Vec<ClipboardEntry>> {
        Self::read_json(path)
    }

    pub fn write(path: &Path, history: &[ClipboardEntry]) -> io::Result<()> {
        Self::write_json(path, history)
    }

    pub fn save_history(&self, history: &[ClipboardEntry]) -> Result<(), String> {
        Self::replace_json(&self.directory.join("history.json"), history)
    }

    pub fn images_dir(&self) -> PathBuf {
        self.directory.join("images")
    }

    pub fn save_image(&self, filename: &str, bytes: &[u8]) -> io::Result<()> {
        let dir = self.images_dir();
        fs::create_dir_all(&dir)?;
        let path = dir.join(filename);
        if path.exists() {
            return Ok(());
        }
        let tmp = dir.join(format!("{filename}.tmp"));
        let result = fs::write(&tmp, bytes).and_then(|()| fs::rename(&tmp, &path));
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }

    pub fn load_image(&self, filename: &str) -> io::Result<Vec<u8>> {
        fs::read(self.images_dir().join(filename))
    }

    pub fn prune_images(&self, history: &[ClipboardEntry]) {
        let dir = self.images_dir();
        let Ok(entries) = fs::read_dir(&dir) else {
            return;
        };
        let mut referenced = std::collections::HashSet::new();
        for entry in history {
            if let Some(image) = &entry.image {
                for name in image.referenced_files() {
                    referenced.insert(name);
                }
            }
        }
        for item in entries.flatten() {
            let path = item.path();
            if path.is_file() {
                if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                    if !referenced.contains(name) {
                        let _ = fs::remove_file(path);
                    }
                }
            }
        }
    }

    pub fn load_settings(&self) -> io::Result<Settings> {
        match Self::read_json(&self.directory.join("settings.json")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
            result => result,
        }
    }

    pub fn save_settings(&self, settings: Settings) -> Result<(), String> {
        Self::replace_json(&self.directory.join("settings.json"), &settings)
    }

    fn read_json<T: DeserializeOwned>(path: &Path) -> io::Result<T> {
        serde_json::from_reader(BufReader::new(File::open(path)?)).map_err(io::Error::other)
    }

    fn write_json(path: &Path, value: &(impl Serialize + ?Sized)) -> io::Result<()> {
        let mut writer = BufWriter::new(File::create(path)?);
        serde_json::to_writer(&mut writer, value).map_err(io::Error::other)?;
        writer.flush()?;
        writer.get_ref().sync_all()
    }

    fn replace_json(path: &Path, value: &(impl Serialize + ?Sized)) -> Result<(), String> {
        let temporary_path = path.with_extension("tmp");
        let result = Self::write_json(&temporary_path, value)
            .and_then(|()| fs::rename(&temporary_path, path));
        if result.is_err() {
            let _ = fs::remove_file(&temporary_path);
        }
        result.map_err(|error| error.to_string())
    }
}
