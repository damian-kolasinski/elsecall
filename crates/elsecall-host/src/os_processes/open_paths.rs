//! Which paths the processes of this machine use: their programs, working
//! directories, open files and arguments, and where they were started. Arguments can
//! hold secrets, so they are only ever compared, never kept or logged. Of the
//! environment only `PWD` is taken out; the rest is left where the kernel put it.
use crate::{
    cancellation::Cancellation,
    command_capture::{self, Program},
};
use std::{
    ffi::{CStr, OsStr},
    io,
    mem::{MaybeUninit, size_of},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::Duration,
};

/// What one process uses.
pub struct ProcessPaths {
    pub pid: u32,
    /// Its working directory; `None` for another account's process, of which the
    /// system does not tell.
    pub directory: Option<PathBuf>,
    /// The folder it was started in, as its `PWD` says, which it can have left since.
    /// `None` if it has none, or the system does not tell.
    pub started_in: Option<PathBuf>,
    /// Its program and open files. Of another account's process only the program.
    pub paths: Vec<PathBuf>,
    /// What it was started with. Another account's arguments come as one text, in
    /// which `ps` replaces what it takes for unprintable.
    pub arguments: Vec<Vec<u8>>,
}

/// From sys/proc_info.h; libc has the parts but not the whole.
#[repr(C)]
struct VnodeFdInfoWithPath {
    /// `struct proc_fileinfo`: flags, status, offset, type and guard flags.
    file: [u64; 3],
    vnode: libc::vnode_info_path,
}
const PROC_PIDFDVNODEPATHINFO: libc::c_int = 2;
const PROC_PIDT_SHORTBSDINFO: libc::c_int = 13;
const PS_TIMEOUT: Duration = Duration::from_secs(20);

/// Every process of this machine but the calling one. Fails if a process of this
/// account is alive but cannot be read, since it may use anything.
pub fn all(cancellation: &Cancellation) -> io::Result<Vec<ProcessPaths>> {
    let listed = command_capture::run_cancellable(
        Program {
            program: Path::new("/bin/ps"),
            arguments: &["-axww", "-o", "pid=,uid=,command="],
            directory: Path::new("/"),
            timeout: PS_TIMEOUT,
            remove_env: &[],
        },
        &[],
        None,
        cancellation,
    )
    .ok()
    .filter(|captured| captured.status.success())
    .ok_or_else(|| io::Error::other("the process list could not be read"))?;
    // SAFETY: geteuid has no preconditions.
    let account = unsafe { libc::geteuid() };
    let mut buffer = vec![0; ARGUMENTS_LIMIT];
    let mut processes = Vec::new();
    for line in listed.stdout.split(|b| *b == b'\n') {
        let Some((pid, uid, command)) = columns(line) else {
            continue;
        };
        if pid == std::process::id() {
            continue;
        }
        let id = pid as libc::c_int;
        let (directory, mut paths) = if uid == account {
            match used_by(id) {
                Ok((directory, paths)) => (Some(directory), paths),
                // Ended since it was listed, or a zombie: it uses nothing.
                Err(e) if e.raw_os_error() == Some(libc::ESRCH) => continue,
                // Became another account's since, as when it started a command
                // that runs as root.
                Err(_) if account_of(id).is_some_and(|now| now != account) => (None, Vec::new()),
                Err(e) => return Err(e),
            }
        } else {
            (None, Vec::new())
        };
        paths.extend(program_of(id));
        let (arguments, started_in) =
            start_of(id, &mut buffer).unwrap_or_else(|| (vec![command.to_owned()], None));
        processes.push(ProcessPaths {
            pid,
            directory,
            started_in,
            paths,
            arguments,
        });
    }
    Ok(processes)
}

fn columns(line: &[u8]) -> Option<(u32, libc::uid_t, &[u8])> {
    let line = line.trim_ascii_start();
    let end = line.iter().position(|b| *b == b' ')?;
    let (pid, rest) = line.split_at(end);
    let rest = rest.trim_ascii_start();
    let end = rest.iter().position(|b| *b == b' ').unwrap_or(rest.len());
    let (uid, command) = rest.split_at(end);
    let number = |digits| std::str::from_utf8(digits).ok()?.parse().ok();
    Some((number(pid)?, number(uid)?, command.trim_ascii_start()))
}

fn account_of(pid: libc::c_int) -> Option<libc::uid_t> {
    // SAFETY: proc_bsdshortinfo is plain old data that the call fills.
    let info: io::Result<libc::proc_bsdshortinfo> = unsafe {
        describe(size_of::<libc::proc_bsdshortinfo>(), |buffer, size| {
            libc::proc_pidinfo(pid, PROC_PIDT_SHORTBSDINFO, 0, buffer, size)
        })
    };
    info.ok().map(|info| info.pbsi_uid)
}

/// The file it runs, wherever it was started from and whatever it called itself.
fn program_of(pid: libc::c_int) -> Option<PathBuf> {
    let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is writable for its whole length.
    let length = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    path.truncate(usize::try_from(length).ok().filter(|length| *length > 0)?);
    Some(PathBuf::from(OsStr::from_bytes(&path)))
}

/// The most a process can be started with, its environment included.
const ARGUMENTS_LIMIT: usize = 1 << 20;

/// A process's arguments, byte for byte, and the folder it was started in.
type Start = (Vec<Vec<u8>>, Option<PathBuf>);

/// `None` for another account's process.
fn start_of(pid: libc::c_int, buffer: &mut [u8]) -> Option<Start> {
    let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut length = buffer.len();
    // SAFETY: the name has three parts and the buffer is writable for `length` bytes.
    let failed = unsafe {
        libc::sysctl(
            name.as_mut_ptr(),
            3,
            buffer.as_mut_ptr().cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    (failed == 0).then_some(())?;
    read_start(buffer.get(..length)?)
}

/// Reads what `KERN_PROCARGS2` gives: the number of arguments, the program as it
/// was named, padding, then each argument ended by a nul, and the environment in the
/// same way. Only `PWD` is taken from that.
fn read_start(given: &[u8]) -> Option<Start> {
    let (count, rest) = given.split_first_chunk::<4>()?;
    let count = usize::try_from(i32::from_ne_bytes(*count)).ok()?;
    let named = rest.iter().position(|b| *b == 0)?;
    let padding = rest[named..].iter().position(|b| *b != 0)?;
    let mut texts = rest[named + padding..].split(|b| *b == 0);
    let arguments: Vec<_> = texts.by_ref().take(count).map(<[u8]>::to_owned).collect();
    let started_in = texts
        .take_while(|variable| !variable.is_empty())
        .find_map(|variable| variable.strip_prefix(b"PWD="))
        .filter(|folder| folder.starts_with(b"/"))
        .map(|folder| PathBuf::from(OsStr::from_bytes(folder)));
    (arguments.len() == count).then_some((arguments, started_in))
}

/// Its working directory, and its root and open files.
fn used_by(pid: libc::c_int) -> io::Result<(PathBuf, Vec<PathBuf>)> {
    let mut paths = Vec::new();
    // SAFETY: proc_vnodepathinfo is plain old data that the call fills.
    let directories: libc::proc_vnodepathinfo = unsafe {
        describe(size_of::<libc::proc_vnodepathinfo>(), |buffer, size| {
            libc::proc_pidinfo(pid, libc::PROC_PIDVNODEPATHINFO, 0, buffer, size)
        })?
    };
    let directory = path_of(&directories.pvi_cdir).unwrap_or_else(|| "/".into());
    paths.extend(path_of(&directories.pvi_rdir).filter(|root| root != Path::new("/")));
    for file in open_files(pid)? {
        if file.proc_fdtype != libc::PROX_FDTYPE_VNODE as u32 {
            continue;
        }
        // SAFETY: VnodeFdInfoWithPath is plain old data that the call fills.
        let info: io::Result<VnodeFdInfoWithPath> = unsafe {
            describe(size_of::<VnodeFdInfoWithPath>(), |buffer, size| {
                libc::proc_pidfdinfo(pid, file.proc_fd, PROC_PIDFDVNODEPATHINFO, buffer, size)
            })
        };
        // A file closed since it was listed is no longer used.
        if let Ok(info) = info {
            paths.extend(path_of(&info.vnode));
        }
    }
    Ok((directory, paths))
}

/// Fills a plain structure through one of libproc's calls.
///
/// # Safety
/// `T` must be valid for any bytes `call` writes, and `call` must write at most the
/// size it is given.
unsafe fn describe<T>(
    size: usize,
    call: impl FnOnce(*mut libc::c_void, libc::c_int) -> libc::c_int,
) -> io::Result<T> {
    let mut value = MaybeUninit::<T>::zeroed();
    let read = call(value.as_mut_ptr().cast(), size as libc::c_int);
    if read as usize != size {
        let error = io::Error::last_os_error();
        return Err(if read > 0 {
            io::ErrorKind::InvalidData.into()
        } else {
            error
        });
    }
    // SAFETY: the call filled the whole structure.
    Ok(unsafe { value.assume_init() })
}

fn open_files(pid: libc::c_int) -> io::Result<Vec<libc::proc_fdinfo>> {
    let each = size_of::<libc::proc_fdinfo>();
    let mut capacity = 256usize;
    loop {
        let mut files = Vec::<libc::proc_fdinfo>::with_capacity(capacity);
        let bytes = (capacity * each) as libc::c_int;
        // SAFETY: errno is this thread's own. A process without open files is told
        // from a failure only by errno, so an older failure must not linger.
        unsafe { *libc::__error() = 0 };
        // SAFETY: the buffer is writable for `bytes` bytes.
        let read = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDLISTFDS,
                0,
                files.as_mut_ptr().cast(),
                bytes,
            )
        };
        if read <= 0 {
            let error = io::Error::last_os_error();
            // No open files is not a failure.
            return if read == 0 && error.raw_os_error().unwrap_or(0) == 0 {
                Ok(Vec::new())
            } else {
                Err(error)
            };
        }
        let count = read as usize / each;
        // A full buffer may have cut the list short.
        if count >= capacity {
            capacity *= 4;
            continue;
        }
        // SAFETY: the call filled `count` entries.
        unsafe { files.set_len(count) };
        return Ok(files);
    }
}

fn path_of(info: &libc::vnode_info_path) -> Option<PathBuf> {
    // SAFETY: the kernel ends the path with a nul within its MAXPATHLEN bytes.
    let path = unsafe { CStr::from_ptr(info.vip_path.as_ptr().cast()) };
    (!path.is_empty()).then(|| PathBuf::from(OsStr::from_bytes(path.to_bytes())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    /// What a process this test started uses, once it runs its own program.
    fn found(child: &std::process::Child, arguments: usize) -> ProcessPaths {
        let work = Cancellation::within(Duration::from_secs(60));
        loop {
            let one = all(&work)
                .unwrap()
                .into_iter()
                .find(|p| p.pid == child.id());
            // Until it has replaced its starter it still has the starter's.
            if let Some(one) = one
                && one.arguments.len() == arguments
            {
                return one;
            }
            assert!(!work.is_over());
        }
    }

    #[test]
    fn finds_a_working_directory_an_open_file_and_the_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("here")).unwrap();
        std::fs::write(root.join("open"), "x").unwrap();
        let mut child = Command::new("/bin/sleep")
            .args(["600", "0"])
            .current_dir(root.join("here"))
            .stdin(Stdio::from(std::fs::File::open(root.join("open")).unwrap()))
            .spawn()
            .unwrap();
        let used = found(&child, 3);
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(used.directory, Some(root.join("here")));
        assert!(used.paths.contains(&root.join("open")));
        assert!(used.paths.contains(&PathBuf::from("/bin/sleep")));
        assert_eq!(used.arguments, [b"/bin/sleep".as_slice(), b"600", b"0"]);
    }

    #[test]
    fn finds_a_program_started_by_a_relative_path_that_moved_on() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        // A copy of a system program would be killed for its signature, so this
        // test runs itself: see `moves_on`.
        std::fs::copy(std::env::current_exe().unwrap(), root.join("süd")).unwrap();
        let mut child = Command::new("./süd")
            .args([
                "--exact",
                "os_processes::open_paths::tests::moves_on",
                "ä b",
            ])
            .current_dir(&root)
            .env("PWD", &root)
            .env("ELSECALL_TEST_MOVES_ON", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let used = found(&child, 4);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(used.paths.contains(&root.join("süd")), "{:?}", used.paths);
        assert_eq!(used.arguments[3], "ä b".as_bytes());
        assert_eq!(used.started_in, Some(root));
    }

    /// Not a test by itself: the program the one above starts.
    #[test]
    fn moves_on() {
        if std::env::var_os("ELSECALL_TEST_MOVES_ON").is_some() {
            std::env::set_current_dir("/").unwrap();
            let _ = io::Read::read(&mut io::stdin(), &mut [0]);
        }
    }

    #[test]
    fn reads_the_arguments_and_nothing_but_pwd_from_the_environment() {
        let mut given = 2i32.to_ne_bytes().to_vec();
        given.extend(b"/bin/x\0\0\0\0x\0PWD=/no\0SECRET=1\0PWD=/w/a b\0");
        let (arguments, started_in) = read_start(&given).unwrap();
        assert_eq!(arguments, [b"x".as_slice(), b"PWD=/no"]);
        assert_eq!(started_in, Some("/w/a b".into()));
        given.truncate(given.len() - b"PWD=/w/a b\0".len());
        given.extend(b"PWD=w\0");
        assert_eq!(read_start(&given).unwrap().1, None, "not a place");
        assert!(read_start(b"").is_none());
    }

    #[test]
    fn reads_the_columns_ps_prints() {
        assert_eq!(
            columns(b"  501   502 /bin/sh -c  x"),
            Some((501, 502, b"/bin/sh -c  x".as_slice()))
        );
        assert_eq!(columns(b"7 0"), Some((7, 0, b"".as_slice())));
        assert_eq!(columns(b""), None);
    }
}
