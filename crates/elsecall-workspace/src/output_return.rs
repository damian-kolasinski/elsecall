//! The caller's side of declared outputs: what a run changed under each output is
//! applied, and nothing else, so other work writing in the same output is never
//! disturbed.
//!
//! Each file the run wrote arrives in a private area beside its output, from
//! content the caller already has at that path or content the member sends, and
//! nothing is applied until the transfer ended. A file that changed here while
//! the run ran is neither replaced nor removed, and noted. Then, output by output,
//! the paths the run removed are removed, except directories that still hold
//! something or were made here while the run ran; the directories the run created are
//! created; and each written file is moved into place, atomically, one by one.
//! Nothing is written or removed through a link. A file that did not arrive, or
//! whose place holds something of another kind, is left out, and the caller's
//! version stays; either is noted with its cause.
use crate::{
    confined::{Confined, Create, Kind, remove_at, temporary_name},
    digest::{Digest, Hasher},
    not_returned::{Cause, Shortfall},
    outputs::{Changed, sanitized},
    path::WorkspacePath,
};
use std::{
    collections::HashMap,
    ffi::CString,
    fs::File,
    io::{self, Read, Seek, Write},
    os::fd::{AsRawFd, OwnedFd},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

/// Where one written file stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arrival {
    /// The caller already has it, with the same content and permissions.
    Unchanged,
    /// Still to come from the member.
    Pending,
    /// In the area, ready to move into place.
    Ready,
    /// It did not arrive, and is noted.
    Failed,
    /// The caller's own changed here while the run ran, and stays.
    Kept,
}

struct Written {
    path: WorkspacePath,
    mode: u32,
    /// Its name in the area.
    name: CString,
    arrival: Arrival,
}

/// A private directory beside an output, for its files until they are placed.
struct Area {
    parent: Arc<OwnedFd>,
    name: CString,
    directory: Confined,
}

/// One output's changes, ready to apply.
struct Apply {
    output: WorkspacePath,
    /// Deepest first, so a directory comes after what it held.
    removed: Vec<WorkspacePath>,
    /// Shallowest first.
    directories: Vec<WorkspacePath>,
    written: Vec<Written>,
    /// `None` when nothing needs to arrive.
    area: Option<Area>,
    /// Set when the run removed the output whole and it stays, holding the
    /// caller's own.
    notes_output_kept: std::cell::Cell<bool>,
}

struct Wanted {
    digest: Digest,
    size: u64,
    /// The output and file each copy goes to.
    places: Vec<(usize, usize)>,
}

/// The caller's work of bringing changed outputs back.
pub struct Returning {
    applies: Vec<Apply>,
    wanted: Vec<Wanted>,
    /// Paths changed here after this moment are never removed.
    since_ns: i64,
    /// What will not come back, and why.
    pub shortfall: Shortfall,
}

/// How a return ended.
pub struct Returned {
    pub shortfall: Shortfall,
    /// What else happened, for the warnings, such as removals left undone.
    pub notes: Vec<String>,
}

/// A blob being received.
#[derive(Default)]
pub struct Receiving {
    file: Option<File>,
    hasher: Hasher,
    size: u64,
}

fn nanoseconds(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_nanos()).unwrap_or(i64::MAX),
        Err(before) => -i64::try_from(before.duration().as_nanos()).unwrap_or(i64::MAX),
    }
}

impl Area {
    fn create(confined: &Confined, output: &WorkspacePath) -> io::Result<Option<Self>> {
        let parent = match output.parent() {
            None => confined.directory(None, Create::No)?,
            Some(parent) => confined.directory(Some(&parent), Create::Directories)?,
        };
        let Some(parent) = parent else {
            return Ok(None);
        };
        let name = temporary_name()?;
        // SAFETY: valid descriptor and C string.
        if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) } < 0 {
            return Err(io::Error::last_os_error());
        }
        match Confined::open_at(&parent, &name) {
            Ok(directory) => Ok(Some(Self {
                parent,
                name,
                directory,
            })),
            Err(e) => {
                let _ = remove_at(&parent, &name);
                Err(e)
            }
        }
    }
}

impl Drop for Area {
    fn drop(&mut self) {
        let _ = remove_at(&self.parent, &self.name);
    }
}

impl Apply {
    fn area(&self) -> &Area {
        self.area
            .as_ref()
            .expect("only outputs with an area receive content")
    }

    fn create(&self, file: usize) -> io::Result<File> {
        // Created private; the listed mode is applied once every copy is made,
        // since a mode without read permission would stop copying from it.
        Confined::create_at(self.area().directory.root(), &self.written[file].name)
    }

    fn open(&self, file: usize) -> io::Result<File> {
        Confined::open_child_file(self.area().directory.root(), &self.written[file].name)
    }

    fn discard(&self, file: usize) {
        if let Some(area) = &self.area {
            let _ = remove_at(area.directory.root(), &self.written[file].name);
        }
    }

    /// Copies `source` into the area for `file`, keeping it only if it still has
    /// `digest`.
    fn reuse(&self, mut source: File, file: usize, digest: &Digest) -> io::Result<bool> {
        let mut target = self.create(file)?;
        let mut hasher = Hasher::default();
        let mut buffer = vec![0u8; 256 * 1024];
        loop {
            let n = source.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
            target.write_all(&buffer[..n])?;
        }
        if hasher.finish() == *digest {
            return Ok(true);
        }
        // The caller's file changed meanwhile: receive it after all.
        drop(target);
        self.discard(file);
        Ok(false)
    }

    /// Removes what the run removed, unless it changed here after `since_ns` or
    /// is a directory that still holds something; returns the paths kept for
    /// having changed.
    fn remove(
        &self,
        confined: &Confined,
        since_ns: i64,
        shortfall: &mut Shortfall,
    ) -> Vec<&WorkspacePath> {
        let mut kept = Vec::new();
        let written: HashMap<&WorkspacePath, Arrival> =
            self.written.iter().map(|w| (&w.path, w.arrival)).collect();
        for path in &self.removed {
            let status = match confined.stat(path) {
                Ok(Some(status)) => status,
                // Nothing there, or behind a link: nothing to remove.
                Ok(None) => continue,
                Err(e) => {
                    shortfall.add_error(&self.output, path, Cause::TransferError, &e);
                    continue;
                }
            };
            // What the run put in its place, of the kind the caller already
            // has there, takes care of it: a file is replaced or kept, a
            // directory stays.
            let directory = status.kind == Kind::Directory;
            if (directory && self.directories.binary_search(path).is_ok())
                || (!directory && written.contains_key(path))
            {
                if written.get(path) == Some(&Arrival::Kept) {
                    kept.push(path);
                }
                continue;
            }
            // A directory goes only when empty, and only if it was here before
            // the run: removing what it held changes it, so only its creation
            // tells whether other work made it meanwhile.
            let recent = if directory {
                status.born_ns > since_ns
            } else {
                status.changed_ns > since_ns
            };
            if recent {
                if !directory {
                    kept.push(path);
                }
                continue;
            }
            match confined.remove_entry(path) {
                Ok(false) if path == &self.output && directory => self.notes_output_kept.set(true),
                Ok(_) => (),
                Err(e) => shortfall.add_error(&self.output, path, Cause::TransferError, &e),
            }
        }
        for written in &self.written {
            if written.arrival == Arrival::Kept && !self.removed.contains(&written.path) {
                kept.push(&written.path);
            }
        }
        kept
    }

    fn create_directories(&self, confined: &Confined, shortfall: &mut Shortfall) {
        for path in &self.directories {
            match confined.directory(Some(path), Create::Directories) {
                Ok(Some(_)) => (),
                Ok(None) => blocked(confined, &self.output, path, shortfall),
                Err(e) => shortfall.add_error(&self.output, path, Cause::TransferError, &e),
            }
        }
    }

    /// Moves every file that arrived into place, with the mode the member listed.
    fn place(&self, confined: &Confined, shortfall: &mut Shortfall) {
        for written in self.written.iter().filter(|w| w.arrival == Arrival::Ready) {
            let area = self.area();
            // SAFETY: valid descriptor and C string; never follows a link.
            let moded = unsafe {
                libc::fchmodat(
                    area.directory.root().as_raw_fd(),
                    written.name.as_ptr(),
                    written.mode as libc::mode_t,
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            };
            let placed = if moded < 0 {
                Err(io::Error::last_os_error())
            } else {
                confined.place(
                    area.directory.root(),
                    &written.name,
                    &written.path,
                    Create::Directories,
                )
            };
            match placed {
                Ok(true) => (),
                Ok(false) => blocked(confined, &self.output, &written.path, shortfall),
                Err(e) => {
                    shortfall.add_error(&self.output, &written.path, Cause::TransferError, &e)
                }
            }
        }
    }
}

/// Notes why `path` could not be placed: a link on its way, or something of
/// another kind in its place.
fn blocked(
    confined: &Confined,
    output: &WorkspacePath,
    path: &WorkspacePath,
    shortfall: &mut Shortfall,
) {
    let cause = if confined.link_on_the_way(path) {
        Cause::OutsideWorkspace
    } else {
        Cause::InTheWay
    };
    shortfall.add(output, path, cause, None);
}

/// The note for changes left undone because their paths changed here.
fn kept_note(output: &WorkspacePath, kept: &[&WorkspacePath]) -> Option<String> {
    let first = sanitized(kept.first()?.as_str(), 200);
    let output = sanitized(output.as_str(), 200);
    Some(match kept.len() {
        1 => format!(
            "{first}, which the run changed or removed in {output}, was kept: it changed here while the run ran."
        ),
        n => format!(
            "{first} and {} more, which the run changed or removed in {output}, were kept: they changed here while the run ran.",
            n - 1
        ),
    })
}

impl Returning {
    /// Prepares each output's changes, reusing content the caller already has at
    /// the same path, and lists what must still come from the member. `changes`
    /// must have passed `outputs::validate`. Paths changed here after `since`, when
    /// the run began, are never replaced or removed.
    pub fn prepare(confined: &Confined, changes: Vec<Changed>, since: SystemTime) -> Self {
        let mut returning = Returning {
            applies: Vec::new(),
            wanted: Vec::new(),
            since_ns: nanoseconds(since),
            shortfall: Shortfall::default(),
        };
        returning.shortfall.add_skipped(&changes);
        let mut wanted: HashMap<Digest, Wanted> = HashMap::new();
        for change in changes {
            let output = change.output;
            let mut removed = change.removed;
            // Every path sorts after the directories on its way.
            removed.sort_unstable_by(|a, b| b.cmp(a));
            let mut directories = change.directories;
            directories.sort_unstable();
            let mut apply = Apply {
                output: output.clone(),
                removed,
                directories,
                written: Vec::new(),
                area: None,
                notes_output_kept: std::cell::Cell::new(false),
            };
            let since_ns = returning.since_ns;
            // What the caller already has, or changed itself meanwhile, needs
            // nothing from the member.
            let mut reusable = HashMap::new();
            for (number, file) in change.files.iter().enumerate() {
                let here = confined.stat(&file.path).ok().flatten();
                let arrival = match here {
                    Some(status) if status.kind == Kind::Directory => Arrival::Pending,
                    Some(status) => match local(confined, &file.path, file.size, &file.digest) {
                        Some((_, mode)) if mode == file.mode => Arrival::Unchanged,
                        _ if status.changed_ns > since_ns => Arrival::Kept,
                        Some((source, _)) => {
                            reusable.insert(number, source);
                            Arrival::Pending
                        }
                        None => Arrival::Pending,
                    },
                    None => Arrival::Pending,
                };
                apply.written.push(Written {
                    path: file.path.clone(),
                    mode: file.mode,
                    name: CString::new(number.to_string()).expect("digits have no NUL"),
                    arrival,
                });
            }
            if apply.written.iter().any(|w| w.arrival == Arrival::Pending) {
                match Area::create(confined, &output) {
                    Ok(Some(area)) => apply.area = Some(area),
                    other => {
                        // Nothing can arrive: the files stay as they are here, and
                        // the removals and directories still apply.
                        for written in &mut apply.written {
                            if written.arrival != Arrival::Pending {
                                continue;
                            }
                            written.arrival = Arrival::Failed;
                            match &other {
                                Err(e) => returning.shortfall.add_error(
                                    &output,
                                    &written.path,
                                    Cause::TransferError,
                                    e,
                                ),
                                _ => blocked(
                                    confined,
                                    &output,
                                    &written.path,
                                    &mut returning.shortfall,
                                ),
                            }
                        }
                    }
                }
            }
            let index = returning.applies.len();
            for (at, file) in change.files.into_iter().enumerate() {
                if apply.written[at].arrival != Arrival::Pending {
                    continue;
                }
                if let Some(source) = reusable.remove(&at) {
                    match apply.reuse(source, at, &file.digest) {
                        Ok(true) => {
                            apply.written[at].arrival = Arrival::Ready;
                            continue;
                        }
                        Ok(false) => (),
                        Err(e) => {
                            returning.shortfall.add_error(
                                &output,
                                &file.path,
                                Cause::TransferError,
                                &e,
                            );
                            apply.written[at].arrival = Arrival::Failed;
                            continue;
                        }
                    }
                }
                wanted
                    .entry(file.digest)
                    .or_insert_with(|| Wanted {
                        digest: file.digest,
                        size: file.size,
                        places: Vec::new(),
                    })
                    .places
                    .push((index, at));
            }
            returning.applies.push(apply);
        }
        returning.wanted = wanted.into_values().collect();
        returning
    }

    /// Content to ask the member for, in the order it will arrive.
    pub fn wanted(&self) -> Vec<Digest> {
        self.wanted.iter().map(|wanted| wanted.digest).collect()
    }

    /// Writes a chunk of the `index`th wanted blob.
    pub fn write(&self, index: usize, chunk: &[u8], state: &mut Receiving) -> io::Result<()> {
        let wanted = &self.wanted[index];
        let (apply, file) = wanted.places[0];
        if state.file.is_none() {
            state.file = Some(self.applies[apply].create(file)?);
        }
        state.size += chunk.len() as u64;
        if state.size > wanted.size {
            return Err(io::Error::other("an output arrived larger than listed"));
        }
        state.hasher.update(chunk);
        state.file.as_mut().expect("created").write_all(chunk)
    }

    /// Ends the `index`th wanted blob: checks it and copies it everywhere it goes.
    pub fn complete(&mut self, index: usize, state: &mut Receiving) -> io::Result<()> {
        let wanted = &self.wanted[index];
        let (apply, file) = wanted.places[0];
        let received = match state.file.take() {
            Some(received) => received,
            None => self.applies[apply].create(file)?,
        };
        drop(received);
        let digest = std::mem::take(&mut state.hasher).finish();
        let length = std::mem::take(&mut state.size);
        if length != wanted.size || digest != wanted.digest {
            return Err(io::Error::other(
                "an output arrived with other content than listed",
            ));
        }
        for &(other, other_file) in wanted.places.iter().skip(1) {
            let mut copy = self.applies[other].create(other_file)?;
            let mut source = self.applies[apply].open(file)?;
            io::copy(&mut source, &mut copy)?;
        }
        for &(apply, file) in &self.wanted[index].places {
            self.applies[apply].written[file].arrival = Arrival::Ready;
        }
        Ok(())
    }

    /// The `index`th wanted blob did not arrive, for `cause`: every place it goes
    /// is left out, and the caller's version stays.
    pub fn fail(&mut self, index: usize, cause: Cause, detail: Option<String>) {
        for (apply, file) in self.wanted[index].places.clone() {
            let apply = &mut self.applies[apply];
            apply.discard(file);
            apply.written[file].arrival = Arrival::Failed;
            self.shortfall.add(
                &apply.output,
                &apply.written[file].path,
                cause,
                detail.clone(),
            );
        }
    }

    /// Applies every output's changes, and removes the areas.
    pub fn finish(mut self, confined: &Confined) -> Returned {
        let mut shortfall = std::mem::take(&mut self.shortfall);
        let mut notes = Vec::new();
        for apply in &self.applies {
            let kept = apply.remove(confined, self.since_ns, &mut shortfall);
            notes.extend(kept_note(&apply.output, &kept));
            if apply.notes_output_kept.get() {
                notes.push(format!(
                    "{}, which the run removed, was kept: it holds files of yours.",
                    sanitized(apply.output.as_str(), 200)
                ));
            }
            apply.create_directories(confined, &mut shortfall);
            apply.place(confined, &mut shortfall);
        }
        Returned { shortfall, notes }
    }

    /// Abandons the return, as after a lost connection: nothing is applied.
    pub fn abandon(self) {}
}

/// The caller's own regular file at `path`, if it has `size` and `digest`, with
/// its permissions.
fn local(
    confined: &Confined,
    path: &WorkspacePath,
    size: u64,
    digest: &Digest,
) -> Option<(File, u32)> {
    let status = confined.stat(path).ok()??;
    if status.kind != Kind::File || status.size != size {
        return None;
    }
    let mut file = confined.open_file(path).ok()??;
    let (found, _) = Digest::of_reader(&file).ok()?;
    if found != *digest {
        return None;
    }
    file.seek(io::SeekFrom::Start(0)).ok()?;
    Some((file, status.mode & 0o777))
}

#[cfg(test)]
mod tests;
