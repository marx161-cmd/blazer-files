//! Host tests for the network-place ABI: a place's secret travels as bytes and
//! is refused when it is not UTF-8, an empty secret means "none", and a place
//! can be cleared from the table.  Nothing here connects anywhere.

use blazer_fs_core::abi::*;
use blazer_fs_core::ctx::Ctx;
use fs_types::FsErrorKind;

/// `blazer_net_place_set` with no identity and no known_hosts.
fn set(ctx: *mut Ctx, id: u32, spec: &str, secret: Option<&[u8]>) -> i32 {
    let (ptr, len) = match secret {
        Some(s) => (s.as_ptr(), s.len()),
        None => (std::ptr::null(), 0),
    };
    blazer_net_place_set(
        ctx,
        id,
        spec.as_ptr(),
        spec.len(),
        std::ptr::null(),
        0,
        std::ptr::null(),
        0,
        ptr,
        len,
    )
}

#[test]
fn a_non_utf8_secret_is_refused_and_registers_nothing() {
    let ctx = blazer_ctx_new(1);
    assert!(!ctx.is_null());
    // A password that is not UTF-8 cannot be a `String`; it must be a typed
    // error, not a silent "this place has no secret".
    assert_eq!(
        set(ctx, 31, "smb://alice@nas:445", Some(&[0xff, 0xfe])),
        -FsErrorKind::InvalidName.code()
    );
    // Nothing was registered: the id is unknown to every place call.
    assert!(blazer_net_probe(ctx, 31, 100) < 0);
    assert!(blazer_net_place_clear(ctx, 31) < 0);
    blazer_ctx_free(ctx);
}

#[test]
fn a_utf8_secret_registers_and_an_empty_one_means_none() {
    let ctx = blazer_ctx_new(1);
    assert!(!ctx.is_null());
    assert_eq!(set(ctx, 32, "smb://alice@nas:445", Some(b"test-secret")), 0);
    assert_eq!(blazer_net_place_clear(ctx, 32), 0);
    // An empty buffer is "no secret", exactly as a Kotlin null is.
    assert_eq!(set(ctx, 33, "sftp://comrade@h:22", Some(b"")), 0);
    assert_eq!(blazer_net_place_clear(ctx, 33), 0);
    blazer_ctx_free(ctx);
}
