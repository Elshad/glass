//! File transfer over WebTransport unidirectional streams, in both directions.
//! Each stream: `STREAM_FILE` tag, u32 LE header length, JSON [`FileHeader`], file bytes.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tracing::info;
use wtransport::{Connection, RecvStream};

use crate::control::{FileHeader, STREAM_FILE, unique_path};

const MAX_HEADER: usize = 64 << 10;
const CHUNK: usize = 256 << 10;

static DOWNLOADS: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub fn set_downloads_dir(dir: PathBuf) {
    let _ = std::fs::create_dir_all(&dir);
    let _ = DOWNLOADS.set(dir);
}

pub fn downloads_dir() -> PathBuf {
    DOWNLOADS
        .get()
        .cloned()
        .unwrap_or_else(|| crate::home().join("Downloads"))
}

/// Lets the remote user pick files on the host to send to their device.
pub async fn pick() -> Result<Vec<PathBuf>> {
    if crate::testmode::enabled() {
        return Ok(crate::testmode::picked_files());
    }
    pick_native().await
}

/// Receives one uploaded file (tag already consumed) into ~/Downloads.
/// Writes to a temporary name first so a cancelled upload never looks complete.
pub async fn receive(stream: &mut RecvStream, owner: bool) -> Result<(String, PathBuf)> {
    let mut len = [0u8; 4];
    stream.read_exact(&mut len).await?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_HEADER {
        bail!("file header too large");
    }
    let mut header = vec![0u8; len];
    stream.read_exact(&mut header).await?;
    let header: FileHeader = serde_json::from_slice(&header)?;

    // A file from a dropped folder keeps its place in it ("Photos/2024/a.jpg").
    // The file browser uploads into the folder it shows (owners only, inside home).
    // Pasted files wait in a folder of their own until the whole batch is here.
    let base = match (header.clip.as_deref(), header.dir.as_deref()) {
        (Some(batch), _) => clip_files::folder(batch)?,
        (None, Some(dir)) if owner => crate::browse::resolve(&crate::browse::root(), dir)?,
        (None, Some(_)) => anyhow::bail!("uploading into a folder is for the computer's owner"),
        (None, None) => downloads_dir(),
    };
    let (dir, name) = place(&base, &header.name);
    tokio::fs::create_dir_all(&dir).await?;
    let key = header.resume.as_deref().filter(|k| resume_key(k));
    let partial = partial_path(&dir, &name, key);
    let mut file = if header.offset > 0 {
        let mut f = tokio::fs::OpenOptions::new().write(true).open(&partial).await.context("that upload's beginning is gone; send it again")?;
        anyhow::ensure!(f.metadata().await?.len() >= header.offset, "that upload's beginning is gone; send it again");
        f.set_len(header.offset).await?;
        tokio::io::AsyncSeekExt::seek(&mut f, std::io::SeekFrom::End(0)).await?;
        info!("resuming {} at {} bytes", dir.join(&name).display(), header.offset);
        f
    } else {
        let dir = dir.clone();
        tokio::task::spawn_blocking(move || clear_old_partials(&dir));
        tokio::fs::File::create(&partial).await?
    };
    let mut buf = vec![0u8; CHUNK];
    let mut received = 0u64;
    let result: Result<()> = async {
        while received < header.size {
            let want = CHUNK.min((header.size - received) as usize);
            let n = stream
                .read(&mut buf[..want])
                .await?
                .context("upload cut short")?;
            file.write_all(&buf[..n]).await?;
            received += n as u64;
            crate::testmode::file_delay().await;
        }
        file.flush().await?;
        // Wait for the sender's end of stream: dropping the stream before it comes stops the
        // sender (STOP_SENDING), whose close then fails although every byte arrived.
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut buf[..1])).await;
        Ok(())
    }
    .await;
    if let Err(e) = result {
        // One that can carry on keeps what came, for when its viewer is back.
        if key.is_none() {
            let _ = tokio::fs::remove_file(&partial).await;
        }
        return Err(e);
    }
    let dest = unique_path(&dir, &name);
    tokio::fs::rename(&partial, &dest).await?;
    let received = header.offset + received;
    if let Some(batch) = &header.clip {
        clip_files::arrived(batch, &dest);
    }
    let name = dest.file_name().unwrap().to_string_lossy().into_owned();
    info!("received file {} ({received} bytes)", dest.display());
    Ok((name, dest))
}

/// An upload's key is the viewer's: letters and digits only, or it isn't one.
fn resume_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 32 && key.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Where an upload's bytes go until they're all here: beside where it'll be, under a name
/// that can't look finished (and, for one that can carry on, that its key finds again).
fn partial_path(dir: &Path, name: &str, key: Option<&str>) -> PathBuf {
    dir.join(match key {
        Some(k) => format!("{name}.{k}.glass-partial"),
        None => {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            format!("{name}.{}-{}.glass-partial", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
        }
    })
}

/// Uploads cut off a day ago aren't coming back.
fn clear_old_partials(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age.as_secs() > 24 * 3600));
        if old && e.file_name().to_string_lossy().ends_with(".glass-partial") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// How much of upload `key` (`name`, into `dir` or Downloads) is here.
pub fn upload_status(owner: bool, key: &str, name: &str, dir: Option<&str>) -> u64 {
    if !resume_key(key) {
        return 0;
    }
    let base = match dir {
        Some(d) if owner => match crate::browse::resolve(&crate::browse::root(), d) {
            Ok(p) => p,
            Err(_) => return 0,
        },
        Some(_) => return 0,
        None => downloads_dir(),
    };
    let (dir, name) = place(&base, name);
    std::fs::metadata(partial_path(&dir, &name, Some(key))).map_or(0, |m| m.len())
}

/// Files pasted on the viewer, on their way to this computer's clipboard. Each batch gets
/// a folder in the temp folder (they must outlive the paste: the clipboard only names them);
/// batches over a day old are removed when a new one starts.
pub mod clip_files {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    static ARRIVED: Mutex<Option<HashMap<String, Vec<PathBuf>>>> = Mutex::new(None);
    const KEEP: Duration = Duration::from_secs(24 * 3600);

    fn root() -> PathBuf {
        std::env::temp_dir().join("Glass clipboard")
    }

    /// A batch name is the viewer's: letters and digits only, or it isn't one.
    fn valid(batch: &str) -> bool {
        !batch.is_empty() && batch.len() <= 32 && batch.bytes().all(|b| b.is_ascii_alphanumeric())
    }

    /// The folder for `batch` (made on first use, clearing out old batches).
    pub fn folder(batch: &str) -> anyhow::Result<PathBuf> {
        anyhow::ensure!(valid(batch), "bad clipboard batch");
        let dir = root().join(batch);
        if !dir.exists() {
            clear_old(&root());
        }
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    fn clear_old(root: &Path) {
        let Ok(entries) = std::fs::read_dir(root) else { return };
        for e in entries.flatten() {
            let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age > KEEP));
            if old {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }

    /// The files last copied on this computer, for a viewer to download, and the clipboard
    /// change that holds the files a viewer pasted (not to offer them back).
    static COPIED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    static OURS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    pub fn ours(change: u64) {
        OURS.store(change, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn copied() -> Vec<PathBuf> {
        COPIED.lock().unwrap().clone()
    }

    /// Tells viewers when files are copied on this computer (Finder, Explorer).
    pub fn watch(clipboard: std::sync::Arc<dyn crate::media::Clipboard>, events: tokio::sync::broadcast::Sender<crate::control::ServerMsg>) {
        if clipboard.change_count() == 0 {
            return;
        }
        std::thread::spawn(move || {
            let mut last = clipboard.change_count();
            loop {
                std::thread::sleep(Duration::from_millis(500));
                let now = clipboard.change_count();
                if now == last {
                    continue;
                }
                last = now;
                let files = clipboard.files();
                *COPIED.lock().unwrap() = files.clone();
                if files.is_empty() || now == OURS.load(std::sync::atomic::Ordering::Relaxed) {
                    continue;
                }
                let names = files.iter().map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).collect();
                let _ = events.send(crate::control::ServerMsg::ClipboardFiles { names });
            }
        });
    }

    /// Whether `path` is a pasted file (not one saved to Downloads, to say so).
    pub fn holds(path: &Path) -> bool {
        path.starts_with(root())
    }

    pub fn arrived(batch: &str, path: &Path) {
        ARRIVED.lock().unwrap().get_or_insert_with(HashMap::new).entry(batch.to_owned()).or_default().push(path.to_owned());
    }

    /// The batch's files once `count` have arrived (taking them), or None after `wait`.
    pub async fn complete(batch: &str, count: usize, wait: Duration) -> Option<Vec<PathBuf>> {
        let until = Instant::now() + wait;
        loop {
            {
                let mut all = ARRIVED.lock().unwrap();
                let map = all.get_or_insert_with(HashMap::new);
                if map.get(batch).is_some_and(|v| v.len() >= count) {
                    let mut files = map.remove(batch).unwrap();
                    files.sort();
                    return Some(files);
                }
            }
            if Instant::now() >= until {
                ARRIVED.lock().unwrap().as_mut().and_then(|m| m.remove(batch));
                return None;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn batch_names_are_letters_and_digits() {
            assert!(valid("a1B2"));
            assert!(!valid(""));
            assert!(!valid("../x"));
            assert!(!valid("a b"));
            assert!(!valid(&"a".repeat(33)));
        }

        #[tokio::test]
        async fn a_batch_completes_once_all_its_files_are_here() {
            arrived("t1", Path::new("/x/b"));
            assert_eq!(complete("t1", 2, Duration::from_millis(150)).await, None);
            arrived("t2", Path::new("/x/b"));
            arrived("t2", Path::new("/x/a"));
            assert_eq!(complete("t2", 2, Duration::from_secs(1)).await, Some(vec![PathBuf::from("/x/a"), PathBuf::from("/x/b")]));
            assert_eq!(complete("t2", 1, Duration::from_millis(50)).await, None); // taken
        }
    }
}

/// Where an uploaded `name` goes under `base`: its folders (safe ones only: no `..`, no
/// hidden names, at most 16 deep) and its file name.
fn place(base: &Path, name: &str) -> (PathBuf, String) {
    place_on(base, name, cfg!(windows))
}

/// On Windows a ':' makes a name a drive ("D:", which `push` would put in place of `base`)
/// or a hidden stream ("a.txt:x"), so there it becomes '_'.
fn place_on(base: &Path, name: &str, windows: bool) -> (PathBuf, String) {
    let mut parts: Vec<String> = name
        .split(['/', '\\'])
        .filter(|p| !p.is_empty() && *p != "." && *p != ".." && !p.starts_with('.'))
        .map(|p| if windows { p.replace(':', "_") } else { p.to_string() })
        .collect();
    let file = parts.pop().unwrap_or_else(|| "file".into());
    let mut dir = base.to_path_buf();
    for p in parts.into_iter().take(16) {
        dir.push(p);
    }
    (dir, file)
}

/// Shows a native file chooser on the host's screen (visible to the remote user).
#[cfg(target_os = "macos")]
async fn pick_native() -> Result<Vec<PathBuf>> {
    let script = r#"set picked to choose file with prompt "Send to Glass client" with multiple selections allowed
set out to ""
repeat with f in picked
    set out to out & POSIX path of f & linefeed
end repeat
return out"#;
    let output = tokio::process::Command::new("osascript")
        .arg("-e")
        .arg(script)
        .output()
        .await?;
    if !output.status.success() {
        // -128 is "User canceled".
        return Ok(Vec::new());
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|l| !l.is_empty())
        .map(PathBuf::from)
        .collect())
}

/// Shows the desktop's file chooser through the portal.
#[cfg(target_os = "linux")]
async fn pick_native() -> Result<Vec<PathBuf>> {
    use ashpd::desktop::file_chooser::SelectedFiles;
    let response = SelectedFiles::open_file()
        .title("Send to Glass client")
        .multiple(true)
        .send()
        .await?
        .response();
    // Cancelled dialogs come back as an error response.
    let Ok(files) = response else {
        return Ok(Vec::new());
    };
    Ok(files
        .uris()
        .iter()
        .filter_map(|u| file_uri_to_path(u.as_str()))
        .collect())
}

/// Shows the standard Open dialog on the host's screen.
#[cfg(windows)]
async fn pick_native() -> Result<Vec<PathBuf>> {
    // Owned by an invisible topmost window: a dialog from a background process otherwise
    // opens behind whatever is in front, where the viewer can't see it.
    let script = "[Console]::OutputEncoding = [Text.Encoding]::UTF8; Add-Type -AssemblyName System.Windows.Forms; \
        $o = New-Object System.Windows.Forms.Form -Property @{ TopMost = $true; ShowInTaskbar = $false; Opacity = 0; StartPosition = 'CenterScreen' }; $o.Show(); $o.Activate(); \
        $d = New-Object System.Windows.Forms.OpenFileDialog; $d.Title = 'Send to the viewer (Glass)'; $d.Multiselect = $true; \
        if ($d.ShowDialog($o) -eq [System.Windows.Forms.DialogResult]::OK) { $d.FileNames }; $o.Close()";
    let cmd = crate::platform::powershell(script);
    let output = tokio::process::Command::from(cmd).output().await?;
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(PathBuf::from)
        .collect())
}

/// `file:///home/me/My%20File.txt` → `/home/me/My File.txt`.
#[cfg(any(target_os = "linux", all(unix, test)))]
fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let encoded = uri.strip_prefix("file://")?;
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    use std::os::unix::ffi::OsStringExt;
    Some(PathBuf::from(std::ffi::OsString::from_vec(out)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_stay_inside_downloads() {
        let base = Path::new("/d");
        assert_eq!(place(base, "a.txt"), (PathBuf::from("/d"), "a.txt".into()));
        assert_eq!(place(base, "Photos/2024/a.jpg"), (PathBuf::from("/d/Photos/2024"), "a.jpg".into()));
        assert_eq!(place(base, "../../etc/passwd"), (PathBuf::from("/d/etc"), "passwd".into()));
        assert_eq!(place(base, "/abs/.ssh/x"), (PathBuf::from("/d/abs"), "x".into()));
        assert_eq!(place(base, "dir/"), (PathBuf::from("/d"), "dir".into()));
    }

    #[test]
    fn no_drive_or_stream_names_on_windows() {
        let base = Path::new("/d");
        assert_eq!(place_on(base, "D:/x/evil.exe", true), (PathBuf::from("/d/D_/x"), "evil.exe".into()));
        assert_eq!(place_on(base, "C:\\Users\\me\\a.txt:s", true), (PathBuf::from("/d/C_/Users/me"), "a.txt_s".into()));
        assert_eq!(place_on(base, "12:30.txt", false), (PathBuf::from("/d"), "12:30.txt".into()));
    }

    #[test]
    #[cfg(unix)]
    fn decodes_file_uris() {
        assert_eq!(
            file_uri_to_path("file:///home/me/My%20File.txt"),
            Some(PathBuf::from("/home/me/My File.txt"))
        );
        assert_eq!(
            file_uri_to_path("file:///tmp/a"),
            Some(PathBuf::from("/tmp/a"))
        );
        assert_eq!(file_uri_to_path("https://x"), None);
    }
}

pub async fn send(conn: &Connection, path: &Path) -> Result<()> {
    send_from(conn, path, 0, None).await
}

/// Sends `path` from `offset` on; `fetch` names it for the viewer to ask for the rest by.
pub async fn send_from(conn: &Connection, path: &Path, offset: u64, fetch: Option<String>) -> Result<()> {
    let mut file = tokio::fs::File::open(path).await?;
    let size = file.metadata().await?.len();
    anyhow::ensure!(offset <= size, "{} changed since it was sent", path.display());
    tokio::io::AsyncSeekExt::seek(&mut file, std::io::SeekFrom::Start(offset)).await?;
    let name = path
        .file_name()
        .context("no file name")?
        .to_string_lossy()
        .into_owned();
    let mut stream = open_file_stream(conn, FileHeader { name, size: size - offset, offset, fetch, ..Default::default() }).await?;

    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        stream.write_all(&buf[..n]).await?;
        crate::testmode::file_delay().await;
    }
    stream.finish().await?;
    info!("sent file {} ({size} bytes)", path.display());
    Ok(())
}

/// Opens a uni stream and writes the `STREAM_FILE` tag and `header`.
async fn open_file_stream(conn: &Connection, header: FileHeader) -> Result<wtransport::SendStream> {
    let header = serde_json::to_vec(&header)?;
    let mut stream = conn.open_uni().await?.await?;
    let mut prefix = vec![STREAM_FILE];
    prefix.extend_from_slice(&(header.len() as u32).to_le_bytes());
    prefix.extend_from_slice(&header);
    stream.write_all(&prefix).await?;
    Ok(stream)
}

/// Sends folder `dir` (resolved inside the file browser's root) as a zip made on the fly.
/// A failure part way resets the stream, so the viewer doesn't keep half a zip.
pub async fn send_folder(conn: &Connection, dir: &Path) -> Result<()> {
    let name = crate::zipdir::name(dir);
    let mut stream = open_file_stream(conn, FileHeader { name, streamed: true, ..Default::default() }).await?;
    let mut chunks = crate::zipdir::stream(crate::browse::root(), dir.to_path_buf());
    let mut sent = 0u64;
    let result: Result<()> = async {
        while let Some(chunk) = chunks.recv().await {
            let chunk = chunk?;
            stream.write_all(&chunk).await?;
            sent += chunk.len() as u64;
        }
        stream.finish().await?;
        Ok(())
    }
    .await;
    if result.is_err() {
        let _ = stream.reset(1u32.into());
    }
    result?;
    info!("sent folder {} as a zip ({sent} bytes)", dir.display());
    Ok(())
}
