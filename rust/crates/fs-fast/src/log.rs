//! One place where lines go: logcat (tag `blazer-fast`) on Android, stderr
//! (the journal, for a systemd unit) everywhere else.

#[cfg(target_os = "android")]
mod sys {
    use std::ffi::CString;
    use std::os::raw::{c_char, c_int};

    #[link(name = "log")]
    extern "C" {
        fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }

    const ANDROID_LOG_INFO: c_int = 4;

    pub fn write(line: &str) {
        let tag = c"blazer-fast";
        let Ok(text) = CString::new(line.replace('\0', " ")) else { return };
        // SAFETY: both pointers are valid NUL-terminated strings for the call.
        unsafe {
            __android_log_write(ANDROID_LOG_INFO, tag.as_ptr(), text.as_ptr());
        }
        // A test binary run from `adb shell` also wants to see it.
        if std::env::var_os("BLAZER_FAST_STDERR").is_some() {
            eprintln!("blazer-fast: {line}");
        }
    }
}

#[cfg(not(target_os = "android"))]
mod sys {
    pub fn write(line: &str) {
        eprintln!("blazer-fast: {line}");
    }
}

/// Log one line.
pub fn line(text: &str) {
    sys::write(text);
}
