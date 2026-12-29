//! Cells of an image that stays loaded (design D7 of `add-images`): one
//! starts from the image's files, a step at a time.

use super::*;
use alloc::vec::Vec;
use rhizo_abi::start::{NoStart, Starting};

/// A command of an image on its way to cell `id`, with its files.
pub struct Start {
    id: u32,
    work: Option<Starting>,
    files: Fs,
    envp: Vec<Vec<u8>>,
    used: Meter,
    /// The most frames it may take: its cell's limit, which holds before
    /// there is a cell.
    limit: u64,
}

impl Drop for Start {
    fn drop(&mut self) {
        if let Some(work) = self.work.take() {
            work.give_up::<Format>(&mut DirectMap, &mut cell_frames(&self.used));
        }
    }
}

impl Host {
    /// The files of template `id` for a cell of a domain of its own, whose
    /// writes copy as if others shared them, whatever becomes of the template.
    pub fn image_files(&mut self, id: u32) -> Option<Fs> {
        let (_, files, _) = self.templates.iter().find(|(c, ..)| c.id == id)?;
        let files = files.clone();
        self.copied_out(id);
        Some(files)
    }
}

impl Start {
    /// Of the program `argv` names in `files`, which `PATH` of `envp` says
    /// where to look for, in `memory` bytes. `None` once the kernel has no
    /// number left for it.
    pub fn new(files: Fs, argv: Vec<Vec<u8>>, envp: Vec<Vec<u8>>, memory: u64) -> Option<Self> {
        let path = envp.iter().find_map(|var| var.strip_prefix(b"PATH="));
        Some(Self {
            id: new_id()?,
            work: Some(Starting::new(argv, path.unwrap_or_default())),
            files,
            envp,
            used: Meter::new(0, u64::MAX),
            limit: memory / FRAME_SIZE,
        })
    }

    /// Goes on until `until_ns`, a step at least. Returns whether something
    /// is left.
    pub fn part(&mut self, until_ns: u64) -> Result<bool, NoStart> {
        let work = self.work.as_mut().expect("not finished");
        loop {
            let left = work.step::<Format, _, _>(
                &self.files,
                user::MACHINE,
                &mut DirectMap,
                &mut NewSpace,
                &mut cell_frames(&self.used),
                &mut KernelPages,
            )?;
            // No step takes more than 2 MiB.
            if self.used.used() > self.limit {
                let too_large = ElfError::OutOfMemory.into();
                return Err(NoStart::Refused(Vec::new(), too_large));
            }
            if !left || now_ns() >= until_ns {
                return Ok(left);
            }
        }
    }

    /// Makes the cell runnable in `host`, once nothing is left. Its output is
    /// kept.
    pub fn finish(mut self, host: &mut Host) -> Result<u32, NoStart> {
        let work = self.work.take().expect("not finished");
        let kernel = user::cell_kernel_half();
        let kernel_half = user::CELL_ROOT_HAS_KERNEL_HALF.then_some(&kernel);
        let envp: Vec<&[u8]> = self.envp.iter().map(Vec::as_slice).collect();
        let (cell, path) = work.finish::<Format>(
            self.id,
            user::MACHINE,
            kernel_half,
            &mut DirectMap,
            &mut cell_frames(&self.used),
            &envp,
            start_random(),
        )?;
        let mut files = fork_files(core::mem::take(&mut self.files), self.id);
        files.set_program(&path);
        host.admit_file(cell, files, self.used.used(), true, false)
            .map_err(|e| NoStart::Refused(path, e))
    }
}
