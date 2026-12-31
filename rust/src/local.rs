use astra_plugin_sdk::prelude::ToolError;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

fn supported(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "wav" | "mp3" | "m4a" | "ogg" | "flac" | "aac"
            )
        })
}

pub(crate) fn scan(root: PathBuf) -> Result<Vec<PathBuf>, ToolError> {
    #[cfg(windows)]
    use std::os::windows::fs::MetadataExt;
    let entries = fs::read_dir(root)
        .map_err(|_| ToolError::Unavailable("Не удалось прочитать папку".into()))?;
    let mut folders = vec![entries];
    let mut files = Vec::new();
    while let Some(entries) = folders.pop() {
        for entry in entries.flatten() {
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            // Avoid following links back to a parent or outside the selected tree.
            if metadata.file_type().is_symlink() {
                continue;
            }
            #[cfg(windows)]
            if metadata.file_attributes() & 0x400 != 0 {
                continue;
            }
            if metadata.is_dir() {
                if let Ok(folder) = fs::read_dir(entry.path()) {
                    folders.push(folder);
                }
            } else if metadata.is_file() && supported(&entry.path()) {
                files.push(entry.path());
            }
        }
    }
    if files.is_empty() {
        return Err(ToolError::NotFound(
            "В папке и её подпапках нет поддерживаемых аудиофайлов".into(),
        ));
    }
    files.sort();
    Ok(files)
}

fn path() -> Result<PathBuf, String> {
    Ok(crate::yandex::data_dir()?.join("local-library-v3.json"))
}

pub(crate) fn restore() -> Vec<PathBuf> {
    path().map_or_else(|_| Vec::new(), |path| read(&path))
}

fn read(path: &Path) -> Vec<PathBuf> {
    let Some(files) = fs::read(path)
        .ok()
        .and_then(|data| serde_json::from_slice::<Vec<PathBuf>>(&data).ok())
    else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    files
        .into_iter()
        .filter(|file| {
            file.is_absolute() && supported(file) && file.is_file() && seen.insert(file.clone())
        })
        .collect()
}

pub(crate) fn save(files: &[PathBuf]) -> Result<(), String> {
    let path = path()?;
    let parent = path
        .parent()
        .ok_or("Не найдена папка настроек Astra Music")?;
    fs::create_dir_all(parent).map_err(|_| "Не удалось создать папку настроек")?;
    write(&path, files).map_err(|_| "Не удалось сохранить список локальных треков".into())
}

fn write(path: &Path, files: &[PathBuf]) -> std::io::Result<()> {
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&temporary, serde_json::to_vec(files)?)?;
    fs::rename(temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_tracks_survive_reload_and_clear() {
        let root = std::env::temp_dir().join(format!("astra-local-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let artist = root.join("Исполнитель");
        let album = artist.join("Альбом");
        fs::create_dir_all(&album).unwrap();
        let first = root.join("01.mp3");
        let second = album.join("02.FLAC");
        let ignored = album.join("notes.txt");
        let library = root.join("library.json");
        for path in [&first, &second, &ignored] {
            fs::write(path, []).unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&root, album.join("loop")).unwrap();
        let tracks = scan(root.clone()).unwrap();
        #[cfg(unix)]
        fs::remove_file(album.join("loop")).unwrap();
        assert_eq!(tracks, [first.clone(), second.clone()]);
        write(&library, &tracks).unwrap();
        assert_eq!(read(&library), tracks);
        write(
            &library,
            &[
                second.clone(),
                first.clone(),
                second.clone(),
                ignored.clone(),
            ],
        )
        .unwrap();
        assert_eq!(read(&library), [second.clone(), first.clone()]);
        fs::remove_file(&first).unwrap();
        assert_eq!(read(&library), [second.clone()]);
        write(&library, &[]).unwrap();
        assert!(read(&library).is_empty());
        assert!(second.is_file());
        for path in [&library, &second, &ignored] {
            fs::remove_file(path).unwrap();
        }
        for path in [&album, &artist, &root] {
            fs::remove_dir(path).unwrap();
        }
    }
}
