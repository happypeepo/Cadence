//! File jobs use an isolated, already-installed host. No IPC, microphone or history.
use crate::{config_dir, engine::EngineHost, paths, runnable_engines, segment, Speech};
use anyhow::{bail, ensure, Context, Result};
use std::io::{Read, Seek, SeekFrom};
use std::time::Duration;

fn wav<R: Read + Seek>(mut file: R) -> Result<impl Read> {
    let len = file.seek(SeekFrom::End(0))?;
    file.rewind()?;
    let mut header = [0; 12];
    file.read_exact(&mut header)?;
    ensure!(
        &header[..4] == b"RIFF"
            && &header[8..] == b"WAVE"
            && u32::from_le_bytes(header[4..8].try_into()?) as u64 + 8 == len,
        "Invalid WAV header or length"
    );
    let mut fmt = false;
    loop {
        let mut chunk = [0; 8];
        file.read_exact(&mut chunk).context("Missing WAV audio")?;
        let size = u32::from_le_bytes(chunk[4..].try_into()?) as u64;
        let end = file.stream_position()? + size + size % 2;
        ensure!(end <= len, "Truncated WAV chunk");
        match &chunk[..4] {
            b"fmt " => {
                ensure!(!fmt && size >= 16, "Invalid WAV format");
                let mut spec = [0; 16];
                file.read_exact(&mut spec)?;
                ensure!(spec == [1,0,1,0,128,62,0,0,0,125,0,0,2,0,16,0],
                    "Expected mono 16 kHz signed 16-bit PCM. Convert with ffmpeg -i INPUT -ac 1 -ar 16000 -f s16le - and use --transcribe -");
                fmt = true;
            }
            b"data" => {
                ensure!(fmt && size > 0 && size % 2 == 0, "Invalid WAV audio");
                return Ok(file.take(size));
            }
            _ => {}
        }
        file.seek(SeekFrom::Start(end))?;
    }
}

fn stream(mut input: impl Read, mut consume: impl FnMut(&[f32]) -> Result<()>) -> Result<()> {
    let mut seg = segment::Segmenter::new();
    let mut audio = Vec::new();
    let mut base = 0;
    let mut bytes = [0; 8192];
    let mut odd = 0;
    loop {
        let n = input.read(&mut bytes[odd..])?;
        if n == 0 {
            break;
        }
        let end = n + odd;
        let old = audio.len();
        audio.extend(
            bytes[..end]
                .chunks_exact(2)
                .map(|x| i16::from_le_bytes([x[0], x[1]]) as f32 / 32768.),
        );
        odd = end % 2;
        if odd != 0 {
            bytes[0] = bytes[end - 1];
        }
        for cut in seg.push(&audio[old..]) {
            let count = cut - base;
            consume(&audio[..count])?;
            audio.drain(..count);
            base = cut;
        }
    }
    ensure!(odd == 0, "Incomplete PCM sample");
    ensure!(base > 0 || !audio.is_empty(), "Empty audio");
    if !audio.is_empty() {
        consume(&audio)?;
    }
    Ok(())
}

pub fn transcribe(input: &str, engine: &str, language: Option<&str>) -> Result<String> {
    run(input, engine, language, |seconds| {
        if seconds > 0. {
            eprintln!("Processed {seconds:.1} s");
        }
        Ok(())
    })
}

pub(super) fn run(
    input: &str,
    engine: &str,
    language: Option<&str>,
    mut progress: impl FnMut(f64) -> Result<()>,
) -> Result<String> {
    let reader: Box<dyn Read> = if input == "-" {
        Box::new(std::io::stdin().lock())
    } else {
        let file = std::fs::File::open(input)?;
        ensure!(file.metadata()?.is_file(), "Expected a local WAV file");
        Box::new(wav(file)?)
    };
    let entry = runnable_engines()
        .iter()
        .find(|e| e.id == engine && matches!(e.runtime.as_str(), "rust" | "gguf"))
        .context("Choose an available local Nano engine")?;
    let p = paths();
    let root = if entry.model_path(&p.models).is_dir() {
        p.models.clone()
    } else {
        config_dir()
    };
    entry
        .verify_cached(&root)
        .context("Install or repair this model in Cadence first")?;
    progress(0.)?;
    let mut host = EngineHost::start(entry, &root, &p.hosts, Duration::from_secs(60))?;
    Speech::from_info(&host.info()?)
        .check(language)
        .map_err(anyhow::Error::msg)?;
    let mut parts = Vec::new();
    let mut samples = 0;
    stream(reader, |pcm| {
        progress(samples as f64 / segment::SR as f64)?;
        samples += pcm.len();
        if pcm.iter().any(|v| *v != 0.) {
            let reply = host.transcribe(pcm, language)?;
            let Some(text) = reply["text"].as_str() else {
                bail!("Missing host text")
            };
            parts.push(text.to_owned());
        }
        progress(samples as f64 / segment::SR as f64)
    })?;
    Ok(segment::join_segments(
        parts.iter().map(String::as_str),
        language,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_and_lossless() {
        let frames = segment::SR * 75 + 13;
        let data: Vec<u8> = (0..frames).flat_map(|n| (n as i16).to_le_bytes()).collect();
        let mut offset = 0;
        stream(std::io::BufReader::with_capacity(13, &data[..]), |pcm| {
            assert!(pcm.len() <= segment::MAX_SEGMENT);
            for v in pcm {
                assert_eq!(*v, (offset as i16) as f32 / 32768.);
                offset += 1;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(offset, frames);
        assert!(stream(&[1u8][..], |_| Ok(())).is_err());
        assert!(stream(&[][..], |_| Ok(())).is_err());
    }
    #[test]
    fn wav_metadata_and_truncation() {
        let mut bytes=b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\x04\0\0\0\x01\0\x02\0".to_vec();
        let mut samples = Vec::new();
        wav(std::io::Cursor::new(&bytes))
            .unwrap()
            .read_to_end(&mut samples)
            .unwrap();
        assert_eq!(samples, [1, 0, 2, 0]);
        bytes[22] = 2;
        assert!(wav(std::io::Cursor::new(&bytes)).is_err());
        bytes.pop();
        assert!(wav(std::io::Cursor::new(bytes)).is_err());
    }
}
