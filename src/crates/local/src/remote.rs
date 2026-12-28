//! Whether a music folder lives on network storage, where every stat is a round trip to the
//! server and a scan that stats each file can take minutes.

use std::path::{Component, Path, PathBuf};

/// `DRIVE_REMOTE` from `GetDriveTypeW`, which windows-sys does not name.
#[cfg(windows)]
const DRIVE_REMOTE: u32 = 4;
/// Room for a volume path of up to `MAX_PATH` characters and its terminating NUL.
#[cfg(windows)]
const VOLUME_PATH: usize = 261;

/// Filesystem types that reach their files over the network, as Linux names them in
/// `/proc/self/mountinfo`. FUSE filesystems carry their program's name after `fuse.`.
#[cfg(target_os = "linux")]
const NETWORK: &[&str] = &[
    "nfs",
    "nfs4",
    "cifs",
    "smb3",
    "smbfs",
    "ncpfs",
    "afs",
    "ceph",
    "glusterfs",
    "lustre",
    "gpfs",
    "9p",
    "davfs",
    "fuse.sshfs",
    "fuse.rclone",
    "fuse.gvfsd-fuse",
    "fuse.kio-fuse",
    "fuse.smbnetfs",
    "fuse.s3fs",
    "fuse.curlftpfs",
    "fuse.glusterfs",
];

/// One mounted filesystem: where it is mounted and whether it is on network storage.
#[cfg(any(target_os = "linux", target_os = "macos"))]
struct Mount {
    point: PathBuf,
    remote: bool,
}

/// Whether any of `roots`, or a filesystem mounted somewhere below one of them, is on network
/// storage. Anything that cannot be found out counts as local.
pub fn any(roots: &[PathBuf]) -> bool {
    let roots: Vec<PathBuf> = roots
        .iter()
        .map(|root| std::fs::canonicalize(root).unwrap_or_else(|_| root.clone()))
        .collect();
    let remote = platform(&roots);
    if remote {
        log::debug!("local: a music folder is on network storage, so the scan stays quick");
    }
    remote
}

/// Keeps the files a playlist found in `folder` names that may be opened without reaching an
/// unknown network share. A playlist may live on network storage the listener chose, and
/// entries on that same share are kept; an entry on any other share is left out before
/// anything touches it, since even asking whether the file exists would send the computer's
/// credentials to a host the listener never named.
pub fn on_known_share(folder: &Path, paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let folder = anchored(folder);
    #[cfg(windows)]
    {
        let own = windows_share(&folder);
        paths
            .into_iter()
            .filter(|path| {
                let Some(share) = windows_share(&anchored(path)) else {
                    return true;
                };
                own.as_ref().is_some_and(|own| own.eq_ignore_ascii_case(&share))
            })
            .collect()
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let mounts = table().unwrap_or_default();
        filter_mounts(&mounts, &folder, paths)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = folder;
        paths
    }
}

/// `path` made absolute against the current folder where it is relative, so a relative
/// playlist entry cannot step into a network mount the lexical check never sees.
fn anchored(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    cleaned(&absolute)
}

/// A path with `.` and `..` resolved lexically, so a relative path cannot step from a local
/// folder into a network mount, or from one share to another, before the share is judged. No
/// disk is touched, since answering that is the whole point.
fn cleaned(path: &Path) -> PathBuf {
    let absolute = path.is_absolute();
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                match out.components().next_back() {
                    Some(Component::Normal(_)) => {
                        out.pop();
                    }
                    Some(Component::Prefix(_) | Component::RootDir) => {}
                    Some(Component::ParentDir) | None => {
                        if !absolute {
                            out.push(component.as_os_str());
                        }
                    }
                    Some(Component::CurDir) => {}
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn platform(roots: &[PathBuf]) -> bool {
    let mounts = match table() {
        Some(mounts) => mounts,
        None => return false,
    };
    reaches_remote(&mounts, roots)
}

#[cfg(target_os = "linux")]
fn table() -> Option<Vec<Mount>> {
    let mountinfo = match std::fs::read_to_string("/proc/self/mountinfo") {
        Ok(mountinfo) => mountinfo,
        Err(error) => {
            log::warn!("local: cannot read the mount table: {error}");
            return None;
        }
    };
    Some(mounts(&mountinfo))
}

#[cfg(target_os = "macos")]
fn platform(roots: &[PathBuf]) -> bool {
    let mounts = match table() {
        Some(mounts) => mounts,
        None => return false,
    };
    reaches_remote(&mounts, roots)
}

#[cfg(target_os = "macos")]
fn table() -> Option<Vec<Mount>> {
    use std::ffi::CStr;
    use std::os::unix::ffi::OsStrExt as _;

    let mut table: *mut libc::statfs = std::ptr::null_mut();
    // SAFETY: getmntinfo points `table` at a buffer it owns and returns how many entries it holds.
    let count = unsafe { libc::getmntinfo(&mut table, libc::MNT_NOWAIT) };
    let Ok(count) = usize::try_from(count) else {
        return None;
    };
    if table.is_null() {
        return None;
    }
    // SAFETY: the buffer holds `count` entries and stays valid until the next getmntinfo call.
    let table = unsafe { std::slice::from_raw_parts(table, count) };
    Some(
        table
            .iter()
            .map(|entry| {
                // SAFETY: f_mntonname is a NUL-terminated path the kernel filled in.
                let point = unsafe { CStr::from_ptr(entry.f_mntonname.as_ptr()) };
                Mount {
                    point: PathBuf::from(std::ffi::OsStr::from_bytes(point.to_bytes())),
                    remote: entry.f_flags & libc::MNT_LOCAL as u32 == 0,
                }
            })
            .collect(),
    )
}

#[cfg(windows)]
fn platform(roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| windows_remote(root))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn platform(_roots: &[PathBuf]) -> bool {
    false
}

/// Whether a folder on Windows is on a network share, either named by a UNC path or on a drive
/// letter mapped to one.
#[cfg(windows)]
fn windows_remote(root: &Path) -> bool {
    windows_share(&anchored(root)).is_some()
}

/// `text` without `prefix`, matched without regard to ASCII case.
#[cfg(windows)]
fn strip_ascii_prefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &text[prefix.len()..])
}

/// The `\\server\share` a UNC name starts with, from the text after the UNC introducer.
#[cfg(windows)]
fn unc_share(rest: &str) -> String {
    let mut parts = rest.split(['\\', '/']).filter(|part| !part.is_empty());
    let server = parts.next().unwrap_or("");
    let share = parts.next().unwrap_or("");
    format!(r"\\{server}\{share}")
}

/// The network share `path` lives on, as a `\\server\share` name or a mapped drive's volume
/// path, or `None` when the path is on this computer. Only the path's text is consulted for a
/// UNC or device name, so checking it does not touch the network.
#[cfg(windows)]
fn windows_share(path: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumePathNameW};

    let text = path.to_string_lossy();
    for prefix in [
        r"\\?\UNC\",
        r"\\.\UNC\",
        r"\\?\GLOBALROOT\Device\Mup\",
        r"\\.\GLOBALROOT\Device\Mup\",
    ] {
        if let Some(rest) = strip_ascii_prefix(&text, prefix) {
            return Some(unc_share(rest));
        }
    }
    if text.starts_with(r"\\") && !text.starts_with(r"\\?\") && !text.starts_with(r"\\.\") {
        return Some(unc_share(&text[2..]));
    }
    let plain = match strip_ascii_prefix(&text, r"\\?\").or_else(|| strip_ascii_prefix(&text, r"\\.\")) {
        Some(plain) => plain,
        None => &text,
    };
    // A device name in the `\\?\` or `\\.\` namespace that is not a drive path reaches
    // somewhere other than an ordinary local folder, so it counts as an unknown share.
    let drive = plain.as_bytes();
    let is_drive = drive.len() >= 2 && drive[0].is_ascii_alphabetic() && drive[1] == b':';
    if plain.len() != text.len() && !is_drive {
        return Some(format!("device:{}", text.to_ascii_lowercase()));
    }
    let name: Vec<u16> = std::ffi::OsStr::new(plain)
        .encode_wide()
        .chain([0])
        .collect();
    let mut volume = [0u16; VOLUME_PATH];
    // SAFETY: the name is NUL-terminated and the buffer's length is passed with it.
    if unsafe { GetVolumePathNameW(name.as_ptr(), volume.as_mut_ptr(), VOLUME_PATH as u32) } == 0 {
        return None;
    }
    // SAFETY: the call wrote a NUL-terminated volume path into the buffer.
    if unsafe { GetDriveTypeW(volume.as_ptr()) } != DRIVE_REMOTE {
        return None;
    }
    let end = volume.iter().position(|&unit| unit == 0).unwrap_or(volume.len());
    String::from_utf16(&volume[..end]).ok()
}

/// Every mount in a Linux `mountinfo` table, in the order they were mounted.
#[cfg(target_os = "linux")]
fn mounts(mountinfo: &str) -> Vec<Mount> {
    mountinfo
        .lines()
        .filter_map(|line| {
            let (before, after) = line.split_once(" - ")?;
            let point = before.split(' ').nth(4)?;
            let kind = after.split(' ').next()?;
            Some(Mount {
                point: PathBuf::from(unescape(point)),
                remote: is_network(kind),
            })
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn is_network(kind: &str) -> bool {
    NETWORK.contains(&kind)
}

/// A mount point with the octal escapes `mountinfo` writes for spaces, tabs, newlines and
/// backslashes turned back into those characters.
#[cfg(target_os = "linux")]
fn unescape(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let code = bytes
            .get(at + 1..at + 4)
            .filter(|_| bytes[at] == b'\\')
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 8).ok());
        match code {
            Some(code) => {
                out.push(code);
                at += 4;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The mount that holds `path`: the deepest one above it, and the last of several stacked on
/// one point.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn holder<'a>(mounts: &'a [Mount], path: &Path) -> Option<&'a Mount> {
    mounts
        .iter()
        .filter(|mount| holds(path, &mount.point))
        .max_by_key(|mount| mount.point.components().count())
}

/// Whether `point` is a leading run of components of `path`. macOS volumes are usually
/// case-insensitive, so their names compare without case there.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn holds(path: &Path, point: &Path) -> bool {
    let mut found = path.components();
    point.components().all(|wanted| {
        found
            .next()
            .is_some_and(|component| same(component, wanted))
    })
}

#[cfg(target_os = "linux")]
fn same(one: Component<'_>, other: Component<'_>) -> bool {
    one == other
}

#[cfg(target_os = "macos")]
fn same(one: Component<'_>, other: Component<'_>) -> bool {
    one.as_os_str().to_string_lossy().to_lowercase()
        == other.as_os_str().to_string_lossy().to_lowercase()
}

/// Keeps the paths whose filesystem is local or is the same network mount as `folder`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn filter_mounts(mounts: &[Mount], folder: &Path, paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let folder = anchored(folder);
    let owned = holder(mounts, &folder)
        .filter(|mount| mount.remote)
        .map(|mount| mount.point.clone());
    paths
        .into_iter()
        .filter(|path| match holder(mounts, &anchored(path)) {
            Some(mount) if mount.remote => {
                owned.as_ref().is_some_and(|owned| owned == &mount.point)
            }
            _ => true,
        })
        .collect()
}

/// Whether a root sits on a remote mount or a remote mount sits below a root. The mount that
/// holds a root is the deepest one above it, and the last of several stacked on one point.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn reaches_remote(mounts: &[Mount], roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| {
        let holder = holder(mounts, root);
        holder.is_some_and(|mount| mount.remote)
            || mounts
                .iter()
                .any(|mount| mount.remote && holds(&mount.point, root))
    })
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    #[test]
    fn a_unc_path_is_network_storage() {
        use super::{on_known_share, windows_remote};
        use std::path::{Path, PathBuf};

        assert!(windows_remote(Path::new(r"\\server\share\Music")));
        assert!(windows_remote(Path::new(r"\\?\UNC\server\share\Music")));
        assert!(windows_remote(Path::new(r"\\?\unc\server\share\Music")));
        assert!(windows_remote(Path::new(r"\\.\UNC\server\share\Music")));
        assert!(windows_remote(Path::new(
            r"\\?\GLOBALROOT\Device\Mup\server\share\Music"
        )));

        let local = Path::new(r"C:\Music");
        let kept = vec![PathBuf::from(r"C:\Music\a.mp3")];
        assert_eq!(on_known_share(local, kept.clone()), kept);

        let nas = Path::new(r"\\nas\music\playlists");
        let paths = vec![
            PathBuf::from(r"\\nas\music\a.mp3"),
            PathBuf::from(r"\\elsewhere\share\b.mp3"),
            PathBuf::from(r"C:\Music\c.mp3"),
        ];
        assert_eq!(
            on_known_share(nas, paths),
            [
                PathBuf::from(r"\\nas\music\a.mp3"),
                PathBuf::from(r"C:\Music\c.mp3")
            ]
        );
        assert!(
            on_known_share(local, vec![PathBuf::from(r"\\nas\music\a.mp3")]).is_empty()
        );
        for disguised in [
            r"\\?\unc\nas\music\a.mp3",
            r"\\.\UNC\nas\music\a.mp3",
            r"\\?\GLOBALROOT\Device\Mup\nas\music\a.mp3",
            r"\\.\PhysicalDrive0",
        ] {
            assert!(
                on_known_share(local, vec![PathBuf::from(disguised)]).is_empty(),
                "{disguised} was kept"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn mountinfo_marks_network_filesystems_and_decodes_escapes() {
        use super::{mounts, reaches_remote};
        use std::path::PathBuf;

        let table = "\
22 1 0:21 / /mnt/music rw - nfs4 server:/music rw
23 1 0:22 / /data rw - ext4 /dev/sdb1 rw";
        let mounts = mounts(table);
        assert_eq!(mounts.len(), 2);
        assert!(mounts[0].remote);
        assert!(!mounts[1].remote);
        assert_eq!(mounts[0].point, PathBuf::from("/mnt/music"));

        let under = [PathBuf::from("/mnt/music/albums")];
        assert!(reaches_remote(&mounts, &under));
        let local = [PathBuf::from("/data/albums")];
        assert!(!reaches_remote(&mounts, &local));

        let escaped = mounts("1 1 0:1 / /mnt/my\\040music rw - nfs server:/x rw");
        assert_eq!(escaped[0].point, PathBuf::from("/mnt/my music"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn playlist_entries_off_the_playlists_mount_are_left_out() {
        use super::{cleaned, filter_mounts, mounts};
        use std::path::{Path, PathBuf};

        let table = "\
22 1 0:21 / /mnt/music rw - nfs4 server:/music rw
23 1 0:22 / /home rw - ext4 /dev/sdb1 rw
24 1 0:23 / /mnt/other_share rw - cifs //other/share rw";
        let mounts = mounts(table);
        let paths = |list: &[&str]| -> Vec<PathBuf> {
            list.iter().map(PathBuf::from).collect()
        };

        let folder = Path::new("/mnt/music/playlists");
        let entries = paths(&[
            "/mnt/music/a.mp3",
            "/mnt/other_share/b.mp3",
            "/home/me/c.mp3",
        ]);
        // The entry on another remote mount is dropped; the same mount and local files stay.
        assert_eq!(
            filter_mounts(&mounts, folder, entries),
            [PathBuf::from("/mnt/music/a.mp3"), PathBuf::from("/home/me/c.mp3")]
        );

        let local = Path::new("/home/me");
        let escaped = paths(&["/home/me/../../mnt/music/a.mp3"]);
        assert!(filter_mounts(&mounts, local, escaped).is_empty());
        assert_eq!(
            cleaned(Path::new("/home/me/../you/a.mp3")),
            PathBuf::from("/home/you/a.mp3")
        );
    }
}
