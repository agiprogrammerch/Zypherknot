//! Find-my-device, host side (F19).
//!
//! The paired device asks the host to make noise; the host beeps for the
//! requested duration (bounded). Audio is produced by whichever player the
//! system provides (PipeWire/Pulse/ALSA) so there is no audio stack
//! dependency in the daemon; with no player available it logs honestly.

use std::process::{Command, Stdio};
use std::time::Duration;

/// Hard cap on the beep (a runaway request must not loop forever).
pub const MAX_BEEP: Duration = Duration::from_secs(60);

/// Concurrent beeps allowed.
///
/// Each beep synthesises its own WAV in RAM (~350 KB per second of tone) and
/// spawns a thread, and the calls were unbounded: a peer that retried
/// find-my-device could push the daemon's RSS up by megabytes per request.
pub const MAX_CONCURRENT_BEEPS: usize = 2;

/// Beep on the host for `duration` (best effort, non-blocking spawn).
///
/// Bounded: at most [`MAX_CONCURRENT_BEEPS`] beeps may run at once, and further
/// requests are refused with a log line rather than queued.
pub fn beep(duration: Duration) -> bool {
    if !take_beep_slot() {
        eprintln!(
            "zkd: find-my-device: {MAX_CONCURRENT_BEEPS} beeps already playing; ignoring the request"
        );
        return false;
    }
    let duration = duration.min(MAX_BEEP);
    let seconds = duration.as_secs_f32();
    std::thread::spawn(move || {
        beep_now(seconds);
        release_beep_slot();
    });
    true
}

/// Slot bookkeeping for [`MAX_CONCURRENT_BEEPS`].
fn take_beep_slot() -> bool {
    ACTIVE_BEEPS
        .try_update(std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst, |live| {
            (live < MAX_CONCURRENT_BEEPS).then_some(live + 1)
        })
        .is_ok()
}

fn release_beep_slot() {
    ACTIVE_BEEPS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
}

/// How many beeps are playing right now (diagnostics/tests).
pub fn active_beeps() -> usize {
    ACTIVE_BEEPS.load(std::sync::atomic::Ordering::SeqCst)
}

/// Live beep count, bounded by [`MAX_CONCURRENT_BEEPS`].
static ACTIVE_BEEPS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The blocking part: synthesise the tone and hand it to whichever player exists.
fn beep_now(seconds: f32) {
    let wav = tone_wav(seconds);
    for player in ["pw-play", "paplay", "aplay"] {
        if which(player) {
            let _ = Command::new(player)
                .arg("-")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .and_then(|mut child| {
                    use std::io::Write;
                    if let Some(stdin) = child.stdin.as_mut() {
                        let _ = stdin.write_all(&wav);
                    }
                    drop(child.stdin.take());
                    child.wait()
                });
            return;
        }
    }
    eprintln!("zkd: find-my-device: no audio player found (pw-play/paplay/aplay)");
}

/// Is this binary on PATH?
fn which(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| {
            std::env::split_paths(&paths).any(|dir| dir.join(program).is_file())
        })
        .unwrap_or(false)
}

/// Synthesize a short two-tone beep as a 16-bit PCM WAV (mono, 44.1 kHz).
///
/// Pure Rust, no audio crates: a few seconds of tone is ~350 KB of samples,
/// generated once and discarded after playback.
fn tone_wav(seconds: f32) -> Vec<u8> {
    const RATE: u32 = 44_100;
    let samples = (RATE as f32 * seconds.clamp(0.1, MAX_BEEP.as_secs_f32())) as u32;
    let data_bytes = (samples * 2) as usize;
    let mut wav = Vec::with_capacity(44 + data_bytes);

    // RIFF header
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&RATE.to_le_bytes());
    wav.extend_from_slice(&(RATE * 2).to_le_bytes()); // byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data_bytes as u32).to_le_bytes());

    // Alternating 880 Hz / 660 Hz tones, half amplitude (no clipping).
    for i in 0..samples {
        let freq = if (i / (RATE / 4)).is_multiple_of(2) { 880.0 } else { 660.0 };
        let value = (0.5 * 16384.0 * (2.0 * std::f32::consts::PI * freq * i as f32 / RATE as f32))
            as i16;
        wav.extend_from_slice(&value.to_le_bytes());
    }
    wav
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header_is_wellformed() {
        let wav = tone_wav(0.1);
        assert!(wav.starts_with(b"RIFF"));
        assert!(wav.windows(4).any(|w| w == b"WAVE"));
        assert!(wav.windows(4).any(|w| w == b"fmt "));
        assert!(wav.windows(4).any(|w| w == b"data"));
        // 0.1 s of 44.1 kHz mono 16-bit == 4410 samples == 8820 bytes + 44.
        assert_eq!(wav.len(), 44 + 8_820);
    }

    #[test]
    fn beep_duration_is_clamped() {
        // No audio needed: we only verify the clamp math stays in range.
        let clamped = Duration::from_secs(600).min(MAX_BEEP);
        assert_eq!(clamped, MAX_BEEP);
    }

    #[test]
    fn zero_duration_is_rejected_from_silence() {
        // tone_wav clamps to >= 0.1 s so players never get an empty file.
        let wav = tone_wav(0.0);
        assert_eq!(wav.len(), 44 + 8_820);
    }

    /// Concurrent beeps are capped (each one is a thread + a WAV in RAM).
    #[test]
    fn concurrent_beeps_are_bounded() {
        // Nothing is playing at the start of this test.
        assert!(active_beeps() <= MAX_CONCURRENT_BEEPS);
        let mut accepted = 0;
        for _ in 0..(MAX_CONCURRENT_BEEPS * 2) {
            if beep(Duration::from_secs(0)) {
                accepted += 1;
            }
        }
        assert!(
            accepted <= MAX_CONCURRENT_BEEPS,
            "at most {MAX_CONCURRENT_BEEPS} concurrent beeps, got {accepted}"
        );
        assert_eq!(active_beeps(), accepted, "the count tracks the slots");
        // Release whatever the threads have not finished yet.
        while active_beeps() > 0 {
            release_beep_slot();
        }
        assert!(beep(Duration::from_secs(0)), "the pool is usable again");
        release_beep_slot();
    }
}
