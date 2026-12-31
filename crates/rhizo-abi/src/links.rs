//! `symlink`, `readlink` and their `at` forms (design D2 of `add-images`).

use super::*;
use crate::files::{ENOSPC, NAME_BYTES, dirfd, err, path};

/// Makes the path at `addr`, from `dir`, a link to the path at `target`.
/// Its name and target count against the cell's memory.
pub(crate) fn symlinkat<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    target: u64,
    dir: u64,
    addr: u64,
) -> i64 {
    let mut run = || -> Result<i64, i64> {
        let target = path(cx, target)?;
        let dir = dirfd(dir)?;
        let name = path(cx, addr)?;
        let before = cx.held();
        let most = NAME_BYTES + target.len() as u64;
        if !cx.store(most) {
            return Err(-ENOSPC);
        }
        let made = cx.copying(|cx| cx.fs.on(|t| t.symlink(&target, dir, &name)));
        cx.settle(most, before);
        made.map_err(err)?;
        Ok(0)
    };
    run().unwrap_or_else(|e| e)
}

/// Writes at most `len` bytes of the target of the link `dir` and the path at
/// `addr` name to `out`, without a zero byte: how many it wrote.
pub(crate) fn readlinkat<F: EntryFormat, M: PhysicalMemory, T, A, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    dir: u64,
    addr: u64,
    out: u64,
    len: u64,
) -> i64 {
    let mut run = || -> Result<i64, i64> {
        if len as i32 <= 0 {
            return Err(-EINVAL);
        }
        let dir = dirfd(dir)?;
        let name = path(cx, addr)?;
        let target = cx.fs.look(|t| t.readlink(dir, &name)).map_err(err)?;
        let n = target.len().min(len as u32 as usize);
        cx.write(out, &target[..n]).map_err(|_| -EFAULT)?;
        Ok(n as i64)
    };
    run().unwrap_or_else(|e| e)
}
