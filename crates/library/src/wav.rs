//! 32-bit float WAV, as the library stores samples: a `fmt ` chunk of
//! format 3 (IEEE float), a `fact` chunk with the frame count and the
//! interleaved frames. Reading takes any 32-bit float WAV, skipping chunks
//! it does not know.
use crate::error::WavError;
use crate::sample::Audio;

const FLOAT: u16 = 3;
/// WAVE_FORMAT_EXTENSIBLE, whose sub-format starts with the format number.
const EXTENSIBLE: u16 = 0xfffe;

/// The bytes of `audio` as a WAV file.
///
/// # Errors
///
/// [`WavError::Channels`] for audio with no channels or more than a WAV file holds,
/// [`WavError::UnequalChannels`] when the channels differ in length, and [`WavError::TooLong`]
/// when the audio is too long for a WAV file's 32-bit sizes.
pub fn to_bytes(audio: &Audio) -> Result<Vec<u8>, WavError> {
    let channels = audio.channels.len();
    let frames = audio.frames();
    if channels == 0 || channels > u16::MAX as usize {
        return Err(WavError::Channels(channels));
    }
    if audio.channels.iter().any(|c| c.len() != frames) {
        return Err(WavError::UnequalChannels);
    }
    let data = channels * frames * 4;
    let size = |n: usize| u32::try_from(n).map_err(|_| WavError::TooLong);
    let mut out = Vec::with_capacity(58 + data);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&size(50 + data)?.to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&18u32.to_le_bytes());
    out.extend_from_slice(&FLOAT.to_le_bytes());
    out.extend_from_slice(&(channels as u16).to_le_bytes());
    out.extend_from_slice(&audio.rate.to_le_bytes());
    out.extend_from_slice(&size(audio.rate as usize * channels * 4)?.to_le_bytes());
    out.extend_from_slice(&(channels as u16 * 4).to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(b"fact");
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&size(frames)?.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&size(data)?.to_le_bytes());
    for i in 0..frames {
        for channel in &audio.channels {
            out.extend_from_slice(&channel[i].to_le_bytes());
        }
    }
    Ok(out)
}

/// The audio of a 32-bit float WAV file.
///
/// # Errors
///
/// [`WavError::NotWav`] for bytes that are not a RIFF/WAVE file, [`WavError::Truncated`] when a
/// chunk runs past the end, [`WavError::NoFormat`] or [`WavError::NoData`] when the format or
/// data chunk is missing, [`WavError::Format`] for anything but 32-bit float samples (or zero
/// channels), and [`WavError::PartialFrame`] when the data is not a whole number of frames.
pub fn from_bytes(bytes: &[u8]) -> Result<Audio, WavError> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(WavError::NotWav);
    }
    let u16_at = |b: &[u8], at: usize| u16::from_le_bytes([b[at], b[at + 1]]);
    let u32_at = |b: &[u8], at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    let (mut format, mut data) = (None, None);
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let len = u32_at(bytes, at + 4) as usize;
        let body = bytes.get(at + 8..at + 8 + len).ok_or(WavError::Truncated)?;
        match &bytes[at..at + 4] {
            b"fmt " if len >= 16 => format = Some(body),
            b"data" => data = Some(body),
            _ => {}
        }
        // Chunks are padded to an even length.
        at += 8 + len + (len & 1);
    }
    let format = format.ok_or(WavError::NoFormat)?;
    let data = data.ok_or(WavError::NoData)?;
    let tag = match u16_at(format, 0) {
        EXTENSIBLE if format.len() >= 26 => u16_at(format, 24),
        tag => tag,
    };
    let (channels, rate, bits) = (u16_at(format, 2) as usize, u32_at(format, 4), u16_at(format, 14));
    if tag != FLOAT || bits != 32 || channels == 0 {
        return Err(WavError::Format { tag, bits, channels });
    }
    if data.len() % (channels * 4) != 0 {
        return Err(WavError::PartialFrame);
    }
    let mut out = vec![Vec::with_capacity(data.len() / channels / 4); channels];
    for (i, value) in data.as_chunks::<4>().0.iter().enumerate() {
        out[i % channels].push(f32::from_le_bytes([value[0], value[1], value[2], value[3]]));
    }
    Ok(Audio { rate, channels: out })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_reads_back_bit_for_bit() {
        let audio =
            Audio { rate: 44_100, channels: vec![vec![0.5, -0.0, f32::MIN_POSITIVE / 2.0], vec![1.0, -1.0, 1e-30]] };
        let back = from_bytes(&to_bytes(&audio).unwrap()).unwrap();
        assert_eq!(back.rate, audio.rate);
        let bits = |a: &Audio| {
            a.channels.iter().map(|c| c.iter().map(|v| v.to_bits()).collect::<Vec<_>>()).collect::<Vec<_>>()
        };
        assert_eq!(bits(&back), bits(&audio));
    }

    #[test]
    fn an_empty_sample_keeps_its_channels() {
        let audio = Audio { rate: 48_000, channels: vec![Vec::new(); 2] };
        assert_eq!(from_bytes(&to_bytes(&audio).unwrap()).unwrap(), audio);
    }
}
