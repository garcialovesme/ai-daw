//! Runs real-time DSP with denormal floats flushed to zero.
//!
//! Its own crate because the audio engine forbids `unsafe`, and switching the CPU's float mode
//! needs it.

/// Run `body` with denormals flushed to zero on this thread, then restore the previous mode.
///
/// Denormals are the tiny numbers a decaying reverb or filter tail sinks into. CPUs handle them in
/// slow microcode, so an almost silent project could suddenly use many times its normal CPU.
pub fn flush_denormals<R>(body: impl FnOnce() -> R) -> R {
    // SAFETY: the closure only does audio arithmetic, which does not depend on denormal
    // precision, and the original mode is restored before returning.
    unsafe { no_denormals::no_denormals(body) }
}

#[cfg(test)]
mod tests {
    use std::hint::black_box;

    #[test]
    fn denormals_become_zero_inside_and_survive_outside() {
        let tiny = black_box(1.0e-38f32);
        let half = || black_box(tiny) * black_box(0.01f32);
        assert_eq!(super::flush_denormals(half), 0.0);
        assert!(half() > 0.0);
    }
}
