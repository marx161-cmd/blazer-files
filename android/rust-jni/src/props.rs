//! Properties, capacity and capabilities for the action column.

use fs_backend::{CancelToken, OpCtx};
use fs_types::{Caps, FsError, FsInfo, Location};

use crate::ctx::Ctx;
use crate::wireext::{encode_fsinfo, encode_properties, PropsInput};

pub fn properties(
    ctx: &Ctx,
    loc: &Location,
    recursive: bool,
) -> Result<Vec<u8>, FsError> {
    let (backend, path) = ctx.registry.resolve(loc)?;
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    let stat = backend.stat(path, false, &cx)?;
    let follow = backend.stat(path, true, &cx).ok();
    let link_target = if stat.is_symlink() {
        backend.read_link(path, &cx).ok()
    } else {
        None
    };
    let name = path.file_name().unwrap_or(b"/");
    let dir_size = if recursive && stat.is_dir() {
        fs_query::dir_size(&*backend, path, &cx, true, &mut |_| {}).ok()
    } else {
        None
    };
    Ok(encode_properties(
        &ctx.mime,
        PropsInput {
            name,
            stat: &stat,
            target_stat: follow.as_ref(),
            link_target: link_target.as_deref(),
            recursive: dir_size,
        },
    ))
}

pub fn statfs(ctx: &Ctx, loc: &Location) -> Result<Vec<u8>, FsError> {
    let (backend, path) = ctx.registry.resolve(loc)?;
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    let info: FsInfo = backend.statfs(path, &cx)?;
    Ok(encode_fsinfo(&info))
}

pub fn caps(ctx: &Ctx, loc: &Location) -> Result<u32, FsError> {
    let (backend, path) = ctx.registry.resolve(loc)?;
    Ok(backend.caps(path).0)
}

#[allow(dead_code)]
pub fn has(caps: Caps, other: Caps) -> bool {
    caps.contains(other)
}
