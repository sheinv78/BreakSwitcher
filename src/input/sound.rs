//! Короткий сигнал после подтверждения раскладки активного поля.
use super::{Focus, Layout, language, paused};
use std::{
    ptr::null_mut,
    sync::OnceLock,
    time::{Duration, Instant},
};
use windows_sys::Win32::Media::Audio::{
    PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT, SND_NOSTOP,
};

fn tone(hz: f32) -> Vec<u8> {
    // Монофонический PCM, 16 кГц, 16 бит. Плавные края убирают щелчки.
    const SAMPLES: u32 = 1200;
    let mut data = Vec::with_capacity(44 + 2 * SAMPLES as usize);
    data.extend(b"RIFF");
    data.extend((36 + 2 * SAMPLES).to_le_bytes());
    data.extend(b"WAVEfmt ");
    for value in [16u32, 0x00010001, 16000, 32000, 0x00100002] {
        data.extend(value.to_le_bytes());
    }
    data.extend(b"data");
    data.extend((2 * SAMPLES).to_le_bytes());
    for n in 0..SAMPLES {
        let wave = (std::f32::consts::TAU * hz * n as f32 / 16000.0).sin();
        let gain = (n as f32 / 80.0).min(1.0) * (1.0 - n as f32 / SAMPLES as f32).powi(2);
        data.extend(((wave * gain * 5200.0) as i16).to_le_bytes());
    }
    data
}

pub(super) fn confirm(focus: Focus, target: usize) {
    static ENGLISH: OnceLock<Vec<u8>> = OnceLock::new();
    static RUSSIAN: OnceLock<Vec<u8>> = OnceLock::new();
    let deadline = Instant::now() + Duration::from_millis(150);
    let expected = Focus {
        keyboard: target,
        ..focus
    };
    // WM_INPUTLANGCHANGEREQUEST обрабатывается асинхронно. При отказе
    // редактора или переходе в другое окно сохраняем тишину.
    while !paused() && Instant::now() < deadline {
        let Some(current) = Focus::current() else {
            return;
        };
        if current == expected {
            let data = match language(target) {
                Some(Layout::English) => ENGLISH.get_or_init(|| tone(660.0)),
                Some(Layout::Russian) => RUSSIAN.get_or_init(|| tone(880.0)),
                None => return,
            };
            // Буфер существует до конца процесса, в том числе во время воспроизведения.
            unsafe {
                PlaySoundW(
                    data.as_ptr().cast(),
                    null_mut(),
                    SND_MEMORY | SND_ASYNC | SND_NODEFAULT | SND_NOSTOP,
                );
            }
            return;
        }
        if current != focus {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_distinct_short_pcm_tones_with_silent_edges() {
        let english = tone(660.0);
        assert_ne!(english, tone(880.0));
        assert_eq!(&english[..4], b"RIFF");
        assert_eq!(&english[8..16], b"WAVEfmt ");
        assert_eq!(&english[36..40], b"data");
        let len = u32::from_le_bytes(english[40..44].try_into().unwrap());
        assert_eq!(len as usize, english.len() - 44);
        assert_eq!(&english[44..46], &[0, 0]);
        assert_eq!(&english[english.len() - 2..], &[0, 0]);
    }
}
