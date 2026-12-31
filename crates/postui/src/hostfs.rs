//! The only place in the TUI crate that touches files outside a project
//! or the config dir: an export to a user-chosen path, the file picker's
//! directory listing, the external editor's temp file, the `--debug-ai`
//! log, and `postui skill install`'s files. Everything else goes through
//! `postui_core::disk::Disk` (see CLAUDE.md).

use std::path::{Path, PathBuf};

/// One raw entry of a listed directory, before the picker's filtering
/// and sorting.
pub struct HostEntry {
    pub name: String,
    pub is_dir: bool,
    pub path: PathBuf,
    pub attributes: u32,
}

/// Writes `bytes` to `path`, creating parent directories. Overwrites —
/// atomically, through a sibling temp file, so an export that fails
/// part-way (disk full) leaves the file that was there rather than a
/// truncated one. A new file takes the umask, like a plain create.
pub fn write_user_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    let mut tmp = builder.tempfile_in(parent)?;
    std::io::Write::write_all(&mut tmp, bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Writes `bytes` to `path` in place, as `curl -o` does: created if missing,
/// truncated if there, a symlink followed, the parent directory not made.
/// Not atomic on purpose: a temp file and rename (as [`write_user_file`]
/// does) would replace a symlink with a file, reset the file's mode, and
/// fail for `/dev/null`, `/dev/stdout` and pipes, which the command line's
/// `-o` has to accept.
pub fn write_output_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, bytes)
}

/// Writes `bytes` over the regular file at `path`, in place as
/// [`write_output_file`] does; one that is gone is made again. When it can't
/// be written whole (the disk is full), what it held is put back: nothing is
/// cut off before the new bytes are all there, so the room for that is still
/// the file's. One that may be written but not read is written all the same,
/// and nothing can be put back.
pub fn rewrite_output_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::{ErrorKind, Read, Seek, Write};
    let open = |read: bool| {
        let mut options = std::fs::OpenOptions::new();
        options.read(read).write(true).create(true).truncate(false).open(path)
    };
    let mut old = Vec::new();
    let mut file = match open(true) {
        Ok(mut file) => {
            file.read_to_end(&mut old)?;
            file
        }
        Err(e) if e.kind() == ErrorKind::PermissionDenied => open(false)?,
        Err(e) => return Err(e),
    };
    let mut put = |bytes: &[u8]| {
        file.rewind()?;
        file.write_all(bytes)?;
        file.set_len(bytes.len() as u64)
    };
    put(bytes).inspect_err(|_| {
        let _ = put(&old);
    })
}

/// Whether there is something at `path` that isn't a file or a folder: a
/// pipe, a terminal, `/dev/null`. Opening a pipe that nobody reads waits.
pub fn is_pipe_or_device(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| !meta.is_file() && !meta.is_dir())
}

/// The bytes of the file at `path`; `None` when there is none.
pub fn read_user_file(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// The entries of `dir`, unsorted, with the platform hidden-attribute bits.
pub fn list_dir(dir: &Path) -> std::io::Result<Vec<HostEntry>> {
    let mut entries = Vec::new();
    for item in std::fs::read_dir(dir)? {
        // One unreadable entry (a dangling symlink, a race with a delete)
        // is skipped rather than failing the whole listing.
        let Ok(item) = item else { continue };
        let name = item.file_name().to_string_lossy().into_owned();
        // `metadata` follows symlinks, so a link to a folder lists as one.
        let Ok(meta) = std::fs::metadata(item.path()) else {
            continue;
        };
        let is_dir = meta.is_dir();
        entries.push(HostEntry {
            name,
            is_dir,
            path: item.path(),
            attributes: platform_attributes(&meta),
        });
    }
    Ok(entries)
}

#[cfg(windows)]
fn platform_attributes(meta: &std::fs::Metadata) -> u32 {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes()
}

#[cfg(not(windows))]
fn platform_attributes(_meta: &std::fs::Metadata) -> u32 {
    0
}

/// A kept temp file holding `text`, for `$EDITOR`.
pub fn editor_tempfile(prefix: &str, suffix: &str, text: &str) -> anyhow::Result<PathBuf> {
    use std::io::Write;
    let file = tempfile::Builder::new().prefix(prefix).suffix(suffix).tempfile()?;
    let (mut handle, path) = file.keep()?;
    handle.write_all(text.as_bytes())?;
    handle.flush()?;
    Ok(path)
}

/// The edited text, read back after the editor exits.
pub fn read_tempfile(path: &Path) -> std::io::Result<String> {
    std::fs::read_to_string(path)
}

/// Best-effort removal of the temp file.
pub fn remove_tempfile(path: &Path) {
    let _ = std::fs::remove_file(path);
}

/// Appends `text` to the log at `path`, creating it and its parents.
pub fn append_log(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_log_creates_parents_and_appends() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("state/postui/ai.log");
        append_log(&p, "one\n").unwrap();
        append_log(&p, "two\n").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "one\ntwo\n");
    }

    #[test]
    fn write_output_file_writes_in_place_and_makes_no_parents() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("out.txt");
        write_output_file(&p, b"long text").unwrap();
        write_output_file(&p, b"short").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "short");
        assert!(write_output_file(&dir.path().join("no/such/out.txt"), b"x").is_err());
    }

    #[test]
    fn rewrite_output_file_replaces_all_of_it() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("out.txt");
        for text in ["made again", "short", "longer than that"] {
            rewrite_output_file(&p, text.as_bytes()).unwrap();
            assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
        }
        assert!(rewrite_output_file(dir.path(), b"x").is_err());
    }

    /// As [`write_output_file`] does, which wrote it first.
    #[cfg(unix)]
    #[test]
    fn rewrite_output_file_writes_what_it_may_not_read() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("out.txt");
        std::fs::write(&p, "a long report").unwrap();
        let mode = |mode| std::fs::set_permissions(&p, PermissionsExt::from_mode(mode)).unwrap();
        mode(0o200);
        rewrite_output_file(&p, b"short").unwrap();
        mode(0o600);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "short");
    }

    /// Not a test of its own: [`a_full_disk_leaves_the_earlier_report`] runs
    /// it in a process that can't make a file longer than a few kilobytes.
    #[test]
    fn rewrites_too_much() {
        let Some(path) = std::env::var_os("POSTUI_TEST_REWRITE") else { return };
        assert!(rewrite_output_file(Path::new(&path), &[b'x'; 100_000]).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_full_disk_leaves_the_earlier_report() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("out.txt");
        let report = "a line of the report\n".repeat(50);
        std::fs::write(&p, &report).unwrap();
        // With the signal ignored, a write past the limit fails as one to a
        // full disk does.
        let limited = "trap '' XFSZ; ulimit -f 8; exec \"$0\" --exact \"$1\"";
        let ran = std::process::Command::new("sh")
            .args(["-c", limited])
            .arg(std::env::current_exe().unwrap())
            .arg("hostfs::tests::rewrites_too_much")
            .env("POSTUI_TEST_REWRITE", &p)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&ran.stdout);
        assert!(ran.status.success() && said.contains("1 passed"), "{said}");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), report);
    }

    #[cfg(unix)]
    #[test]
    fn a_device_is_neither_a_file_nor_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("out.txt");
        assert!(!is_pipe_or_device(&p));
        std::fs::write(&p, "x").unwrap();
        assert!(!is_pipe_or_device(&p) && !is_pipe_or_device(dir.path()));
        assert!(is_pipe_or_device(Path::new("/dev/null")));
    }

    #[test]
    fn write_user_file_creates_parents_and_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a/b/out.txt");
        write_user_file(&p, b"one").unwrap();
        write_user_file(&p, b"two").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "two");
        let names: Vec<String> = std::fs::read_dir(p.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["out.txt"], "no temp file left behind");
    }
}
