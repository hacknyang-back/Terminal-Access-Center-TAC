//! Files on this PC, where the ordinary functions do something else than they seem to.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The path for exactly this name. Windows drops dots and spaces at the end of a name and takes "CON" for a device:
/// asked for "report.", it opens (or deletes) "report", which may be another file. Written like this it does not.
#[cfg(windows)]
pub fn exact(path: impl AsRef<Path>) -> PathBuf {
    use std::ffi::OsString;
    use std::path::{Component, Prefix};
    let path = path.as_ref();
    let mut parts = path.components();
    let (Some(Component::Prefix(drive)), Some(Component::RootDir)) = (parts.next(), parts.next()) else { return path.into() };
    let mut out = OsString::from(r"\\?\");
    match drive.kind() {
        Prefix::Disk(d) => out.push(format!("{}:", d as char)),
        Prefix::UNC(server, share) => {
            out.push(r"UNC\");
            out.push(server);
            out.push(r"\");
            out.push(share);
        }
        _ => return path.into(),
    }
    let mut empty = true;
    for p in parts {
        let Component::Normal(name) = p else { return path.into() }; // ".." has to be worked out by Windows
        out.push(r"\");
        out.push(name);
        empty = false;
    }
    if empty {
        out.push(r"\");
    }
    out.into()
}
#[cfg(not(windows))]
pub fn exact(path: impl AsRef<Path>) -> PathBuf {
    path.as_ref().into()
}

/// Virus scanners and the search index open new files for a moment, and then Windows refuses to rename or delete them.
fn patiently<T>(path: &Path, mut step: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut wait = 10;
    loop {
        match step() {
            Err(e) if wait < 1000 && busy(&e) && !std::fs::metadata(path).is_ok_and(|m| m.permissions().readonly()) => {
                std::thread::sleep(Duration::from_millis(wait));
                wait *= 2;
            }
            r => return r,
        }
    }
}
fn busy(e: &io::Error) -> bool {
    // access denied (also: is being deleted), sharing violation, lock violation
    cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33))
}

/// Gives the finished file `tmp` its name. With `replace` it takes the place of what is there in one step; without, it
/// fails if there is something, even if that came a moment ago.
pub fn put(tmp: &Path, dest: &Path, replace: bool) -> io::Result<()> {
    patiently(dest, || if replace { std::fs::rename(tmp, dest) } else { rename_new(tmp, dest) })
}

pub fn remove(path: &Path) -> io::Result<()> {
    match patiently(path, || std::fs::remove_file(path)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

/// Renames a file or folder, but never puts it in the place of another one.
#[cfg(windows)]
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (wide(from), wide(to));
    // SAFETY: both are strings with a zero at the end
    match unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}
#[cfg(not(windows))]
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    if from.is_file() && std::fs::hard_link(from, to).is_ok() {
        return std::fs::remove_file(from);
    }
    if to.symlink_metadata().is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    std::fs::rename(from, to)
}

#[cfg(windows)]
fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain([0]).collect()
}

/// The path for a name that the user typed. The name is read as Windows reads it ("a." is "a"), but the folder is the one
/// on the screen: "x." is not "x".
pub fn typed(path: &str) -> io::Result<PathBuf> {
    // only dots and spaces: Windows would take the folder itself or the one above, and that has another name
    if path.rsplit(std::path::is_separator).next().unwrap_or("").chars().all(|c| matches!(c, '.' | ' ')) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "쓸 수 없는 이름입니다"));
    }
    let path = Path::new(path);
    Ok(match (path.parent(), std::path::absolute(path)?.file_name()) {
        (Some(folder), Some(name)) => exact(exact(folder).join(name)),
        _ => exact(path),
    })
}

/// Waits until the file is on the disk. Some drives (shared folders of a VM, WebDAV) do not know the question; that is no
/// reason to call the file broken.
pub fn on_disk(f: &std::fs::File) -> io::Result<()> {
    match f.sync_all() {
        // invalid function, not supported, invalid parameter
        Err(e) if cfg!(windows) && matches!(e.raw_os_error(), Some(1 | 50 | 87)) => Ok(()),
        Err(e) if matches!(e.kind(), io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput) => Ok(()),
        r => r,
    }
}

/// Is this place on another computer (a network drive)?
#[cfg(windows)]
pub fn far(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    match path.components().next() {
        Some(Component::Prefix(p)) => match p.kind() {
            Prefix::UNC(..) | Prefix::VerbatimUNC(..) => true,
            Prefix::Disk(d) | Prefix::VerbatimDisk(d) => {
                let root = wide(Path::new(&format!("{}:\\", d as char)));
                // SAFETY: a string with a zero at the end. 4: DRIVE_REMOTE
                unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) == 4 }
            }
            _ => false,
        },
        _ => false,
    }
}
#[cfg(not(windows))]
pub fn far(_: &Path) -> bool {
    false
}

/// `new` will take the place of `old`: whoever could not open the old one must not be able to open the new one.
#[cfg(windows)]
pub fn same_rights(old: &Path, new: &Path) -> io::Result<()> {
    use windows_sys::Win32::Security::{GetFileSecurityW, SetFileSecurityW, DACL_SECURITY_INFORMATION};
    let read = |p: &Path| -> io::Result<Vec<u64>> {
        let (p, mut len) = (wide(p), 0u32);
        // SAFETY: the buffer is as long as we say (and aligned for a security descriptor)
        unsafe { GetFileSecurityW(p.as_ptr(), DACL_SECURITY_INFORMATION, std::ptr::null_mut(), 0, &mut len) };
        let mut sd = vec![0u64; (len as usize).div_ceil(8)];
        match unsafe { GetFileSecurityW(p.as_ptr(), DACL_SECURITY_INFORMATION, sd.as_mut_ptr().cast(), len, &mut len) } {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(sd),
        }
    };
    let mut sd = read(old)?;
    if sd.is_empty() || read(new)? == sd {
        return Ok(());
    }
    let new = wide(new);
    // SAFETY: a descriptor that Windows has just written
    match unsafe { SetFileSecurityW(new.as_ptr(), DACL_SECURITY_INFORMATION, sd.as_mut_ptr().cast()) } {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}
#[cfg(not(windows))]
pub fn same_rights(old: &Path, new: &Path) -> io::Result<()> {
    std::fs::set_permissions(new, std::fs::metadata(old)?.permissions())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> PathBuf {
        let d = std::env::temp_dir().join(format!("tac-local-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_new_file_never_takes_the_place_of_another_one() {
        let d = dir();
        let (a, b) = (d.join("a"), d.join("b"));
        std::fs::write(&a, "new").unwrap();
        std::fs::write(&b, "of somebody").unwrap();
        assert_eq!(put(&a, &b, false).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!((std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap()), (b"new".to_vec(), b"of somebody".to_vec()));
        put(&a, &b, true).unwrap();
        assert_eq!(std::fs::read(&b).unwrap(), b"new");
        assert!(!a.exists());
        put(&b, &a, false).unwrap();
        assert!(a.exists() && !b.exists());
        std::fs::create_dir(d.join("folder")).unwrap();
        rename_new(&d.join("folder"), &d.join("other")).unwrap();
        assert!(rename_new(&d.join("other"), &a).is_err());
        assert_eq!(std::fs::read(&a).unwrap(), b"new");
    }

    #[cfg(windows)]
    #[test]
    fn exactly_this_name() {
        let show = |p: &str| exact(p).to_string_lossy().into_owned();
        assert_eq!(show(r"C:\a\b."), r"\\?\C:\a\b.");
        assert_eq!(show("c:/a/CON"), r"\\?\C:\a\CON"); // the same drive: Rust writes its letter like this
        assert_eq!(show(r"C:\"), r"\\?\C:\");
        assert_eq!(show(r"\\srv\share\x "), r"\\?\UNC\srv\share\x ");
        assert_eq!(show(r"\\?\C:\a."), r"\\?\C:\a.");
        for other in [r"C:\a\..\b", r"a\b", r"C:a"] {
            assert_eq!(show(other), other);
        }
        let d = dir();
        std::fs::write(exact(d.join("report")), "one").unwrap();
        std::fs::write(exact(d.join("report.")), "two").unwrap();
        remove(&exact(d.join("report."))).unwrap();
        assert_eq!(std::fs::read(d.join("report")).unwrap(), b"one");
        // a new name in a folder whose own name ends with a dot, next to one without
        assert_eq!(typed(r"C:\a\x.\new. ").unwrap().to_string_lossy(), r"\\?\C:\a\x.\new");
        assert_eq!(typed(r"C:\new").unwrap().to_string_lossy(), r"\\?\C:\new");
        for name in ["..", "...", ".", ". .", ""] {
            assert!(typed(&format!(r"C:\a\b\{name}")).is_err(), "{name:?}");
        }
    }

    /// Another program has the file open for a moment, as virus scanners do.
    #[cfg(windows)]
    #[test]
    fn a_file_that_is_busy_for_a_moment() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = dir();
        for replace in [true, false] {
            let (a, b) = (d.join("a"), d.join("b"));
            std::fs::write(&a, "new").unwrap();
            let f = std::fs::OpenOptions::new().read(true).share_mode(1).open(&a).unwrap();
            let t = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                drop(f);
            });
            put(&a, &b, replace).unwrap();
            t.join().unwrap();
            assert_eq!(std::fs::read(&b).unwrap(), b"new");
            std::fs::remove_file(&b).unwrap();
        }
    }
}
